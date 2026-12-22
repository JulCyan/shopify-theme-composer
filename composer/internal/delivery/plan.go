package delivery

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"path"
	"reflect"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

type baseline struct {
	Version int    `json:"version"`
	Plan    string `json:"plan"`
	Run     string `json:"run"`
	Ref     string `json:"ref"`
}

func (s scope) baselinePath(t runstate.Target) string {
	return path.Join("baselines", s.key(), fsutil.Hash([]byte(t.Domain+"\x00"+t.ID))+".json")
}
func (s scope) baseline(ctx context.Context, t runstate.Target) (baseline, theme.Tree, error) {
	var b baseline
	data, e := fsutil.ReadFile(s.p.Root, path.Join(s.dir(), s.baselinePath(t)))
	if errors.Is(e, fs.ErrNotExist) {
		return b, nil, nil
	}
	if e != nil {
		return b, nil, e
	}
	if e = strict(data, &b); e != nil {
		return b, nil, e
	}
	if b.Version != 1 || !fsutil.SHA256(b.Plan) || b.Ref != "delivery/"+b.Run {
		return b, nil, errors.New("invalid deployment baseline")
	}
	r, e := runstate.Load(s.p, s.alias, b.Run)
	if e != nil {
		return b, nil, e
	}
	m := r.Manifest
	if m.Status != runstate.Succeeded || m.Target == nil || m.Target.Domain != t.Domain || m.Target.ID != t.ID || m.InputDigest != b.Plan {
		return b, nil, errors.New("baseline does not reference a verified target run")
	}
	tree, e := backfill.LoadSnapshot(ctx, s.p, s.alias, b.Ref)
	return b, tree, e
}
func (svc Service) Plan(ctx context.Context, o Options) (DeploymentPlan, error) {
	s, e := svc.scope(o.Store, o.Context)
	if e != nil {
		return DeploymentPlan{}, e
	}
	policy, e := ReadCheckConfig(s.p, o.CheckConfigPath)
	if e != nil {
		return DeploymentPlan{}, e
	}
	if e = s.dependency(ctx, o.Mode); e != nil {
		return DeploymentPlan{}, e
	}
	id, e := s.id(o)
	if e != nil {
		return DeploymentPlan{}, e
	}
	unlock, e := runstate.AcquireLock(s.p, s.alias, s.context, id)
	if e != nil {
		return DeploymentPlan{}, e
	}
	defer unlock()
	s.stage("远端快照")
	t, _, e := s.observe(ctx, id)
	if e != nil {
		return DeploymentPlan{}, e
	}
	if o.Mode == "connector" && t.Role != "unpublished" {
		return DeploymentPlan{}, shopify.ErrTargetRole
	}
	r, e := s.pull(ctx, t)
	if e != nil {
		return DeploymentPlan{}, e
	}
	s.stage("准备")
	b, e := theme.ComposeForPurpose(ctx, s.p, s.alias, overlay.PurposeDeploy)
	if e != nil {
		return DeploymentPlan{}, e
	}
	base, old, e := s.baseline(ctx, t)
	if e != nil {
		return DeploymentPlan{}, e
	}
	identity := s.identity()
	pl := DeploymentPlan{
		Version: deliverySchema, Theme: &identity, Evaluation: &b.Evaluation, Artifact: freeze(b.Tree),
		ThemeCheckConfig: policy, Mode: o.Mode, Scope: s.key(), Config: s.config(), Source: b.SourceDigest, Target: t,
		Remote: freeze(r), Baseline: base.Plan, BaselineRun: base.Run,
		TakeLocal: sorted(o.TakeLocal), RemoteOwned: s.policy.Patterns(), RemoteOwnedPolicy: s.policy.SHA256(),
		Expires: time.Now().UTC().Add(24 * time.Hour),
	}
	final := pl.classify(b.Tree, r, old, s.policy)
	if len(pl.Conflicts) > 0 {
		return pl, ErrConflict
	}
	if o.Mode == "connector" {
		pl.Connector, e = s.connector(ctx, final, r, old, &pl)
		if e != nil {
			return pl, e
		}
	}
	pl.FinalTree = freeze(final)
	s.stage("Theme Check")
	evidence, e := s.evaluateQuality(ctx, pl)
	pl.Quality = &evidence
	if e != nil {
		return pl, e
	}

	pl.Digest = pl.checksum()
	if e = pl.valid(); e != nil {
		return pl, e
	}
	return pl, s.persist(path.Join("plans", pl.Digest+".json"), pl, true)
}
func same(a theme.Tree, b theme.Tree, k string) bool {
	x, xok := a[k]
	y, yok := b[k]
	return xok == yok && bytes.Equal(x.Bytes, y.Bytes)
}
func (p *DeploymentPlan) classify(local, remote, base theme.Tree, owned pathpolicy.Policy) theme.Tree {
	final := maps.Clone(local)
	all := maps.Clone(local)
	maps.Copy(all, remote)
	maps.Copy(all, base)
	p.Changes = []Change{}
	p.Conflicts = []Change{}
	take := map[string]bool{}
	for _, k := range p.TakeLocal {
		_, ok := local[k]
		if !theme.IsThemePath(k) || !ok || owned.Match(k) || take[k] {
			p.Conflicts = append(p.Conflicts, Change{k, "invalid-local-choice"})
		}
		take[k] = true
	}
	for _, k := range theme.Paths(all) {
		_, l := local[k]
		r, present := remote[k]
		before, tracked := base[k]
		managed := tracked && before.Owner != theme.OwnerRemote
		switch {
		case owned.Match(k):
			if present {
				r.Owner = theme.OwnerRemote
				r.SourcePath = k
				final[k] = r
			} else {
				delete(final, k)
			}
		case same(remote, local, k): // Already converged, including a removal on both sides.
		case managed && same(remote, base, k):
		case take[k] && l:
		case !present && !managed:
		default:
			reason := "remote-drift"
			if !managed {
				reason = "unknown-ownership"
			}
			p.Conflicts = append(p.Conflicts, Change{k, reason})
			continue
		}
		if same(final, remote, k) {
			continue
		}
		action := "update"
		if _, ok := final[k]; !ok {
			action = "delete"
		} else if !present {
			action = "add"
		}
		p.Changes = append(p.Changes, Change{k, action})
	}
	return final
}
func sameRemote(a, b theme.Tree) bool {
	return a != nil && b != nil && theme.RawDigest(shopify.TransferTree(a)) == theme.RawDigest(shopify.TransferTree(b))
}
func verifiedDeployment(mode string, a, b theme.Tree) (bool, error) {
	if mode == "connector" {
		return sameRemote(a, b), nil
	}
	return verified(a, b)
}

func verified(a, b theme.Tree) (bool, error) {
	if a == nil || b == nil {
		return false, errors.New("readback requires both complete trees")
	}
	x, e := theme.SemanticDigest(shopify.TransferTree(a))
	if e != nil {
		return false, e
	}
	y, e := theme.SemanticDigest(shopify.TransferTree(b))
	return x == y, e
}

type Comparison struct {
	Target      runstate.Target `json:"target"`
	Links       shopify.Links   `json:"links"`
	Expected    string          `json:"expected"`
	Observed    string          `json:"observed"`
	Verified    bool            `json:"verified"`
	Differences []string        `json:"differences"`
}

func (svc Service) TargetInspect(ctx context.Context, o Options) (shopify.Theme, error) {
	s, e := svc.scope(o.Store, o.Context)
	if e != nil {
		return shopify.Theme{}, e
	}
	if o.Mode == "" {
		o.Mode = "direct"
	}
	if e = s.dependency(ctx, o.Mode); e != nil {
		return shopify.Theme{}, e
	}
	id, e := s.id(o)
	if e != nil {
		return shopify.Theme{}, e
	}
	return s.api.Info(ctx, s.store, id)
}

// Readback compares an exact target with a persisted delivery plan or a fresh local build.
func (svc Service) Readback(ctx context.Context, o Options, pl *DeploymentPlan) (Comparison, error) {
	var out Comparison
	if pl != nil {
		if o.Store == "" {
			o.Store = pl.Target.Store
		}
		if o.Context == "" {
			o.Context = pl.Target.Context
		}
		if o.ThemeID == "" {
			o.ThemeID = pl.Target.ID
		}
		if o.Mode == "" {
			o.Mode = pl.Mode
		}
	}
	if o.Mode == "" {
		o.Mode = "direct"
	}
	s, e := svc.scope(o.Store, o.Context)
	if e != nil {
		return out, e
	}
	if pl != nil {
		if e = pl.ValidateScope(s.p, s.alias); e != nil {
			return out, e
		}
		if pl.Scope != s.key() || pl.Config != s.config() || pl.Target.Domain != s.store.Domain || pl.Target.Store != s.alias || pl.Target.Context != o.Context || pl.Target.ID != o.ThemeID || pl.Mode != o.Mode {
			return out, ErrConflict
		}
	}
	if e = s.dependency(ctx, o.Mode); e != nil {
		return out, e
	}
	id, e := s.id(o)
	if e != nil {
		return out, e
	}
	unlock, e := runstate.AcquireLock(s.p, s.alias, s.context, id)
	if e != nil {
		return out, e
	}
	defer unlock()
	out.Target, out.Links, e = s.observe(ctx, id)
	if e != nil {
		return out, e
	}
	var want theme.Tree
	if pl != nil {
		if pl.Target != out.Target {
			return out, ErrConflict
		}
		want = pl.FinalTree.tree()
	} else {
		b, e := theme.ComposeForPurpose(ctx, s.p, s.alias, overlay.PurposeDeploy)
		if e != nil {
			return out, e
		}
		want = b.Tree
	}
	got, e := s.pull(ctx, out.Target)
	if e != nil {
		return out, e
	}
	out.Expected = theme.RawDigest(shopify.TransferTree(want))
	out.Observed = theme.RawDigest(got)
	keys := maps.Clone(want)
	maps.Copy(keys, got)
	out.Differences = []string{}
	for _, k := range theme.Paths(keys) {
		a, ok := want[k]
		b, ok2 := got[k]
		if ok && ok2 {
			if o.Mode == "connector" && bytes.Equal(a.Bytes, b.Bytes) {
				continue
			}
			if o.Mode == "connector" {
				out.Differences = append(out.Differences, k)
				continue
			}
			aHash, ea := theme.FileSemanticDigest(k, a.Bytes)
			bHash, eb := theme.FileSemanticDigest(k, b.Bytes)
			if ea == nil && eb == nil && aHash == bHash {
				continue
			}
		}
		out.Differences = append(out.Differences, k)
	}
	out.Verified = len(out.Differences) == 0
	return out, nil
}
func (s scope) recheck(ctx context.Context, p DeploymentPlan) (shopify.Links, error) {
	if e := p.ThemeCheckConfig.Recheck(s.p); e != nil {
		return shopify.Links{}, e
	}
	if e := p.ValidateScope(s.p, s.alias); e != nil {
		return shopify.Links{}, e
	}
	t, links, e := s.observe(ctx, p.Target.ID)
	if e != nil {
		return links, e
	}
	if t != p.Target {
		return links, ErrConflict
	}
	b, e := theme.ComposeForPurpose(ctx, s.p, s.alias, overlay.PurposeDeploy)
	if e != nil {
		return links, e
	}
	if b.SourceDigest != p.Source {
		return links, fmt.Errorf("%w: source inputs changed", ErrConflict)
	}
	if !reflect.DeepEqual(b.Evaluation, *p.Evaluation) {
		return links, fmt.Errorf("%w: governed evaluation changed", ErrConflict)
	}
	if p.Connector != nil {
		source, err := s.gitText(ctx, "rev-parse", "--verify", "HEAD")
		if err != nil || source != p.Connector.SourceCommit {
			return links, errors.Join(ErrConflict, err)
		}
	}
	return links, nil
}
