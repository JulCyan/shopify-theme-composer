// Policy migration changes one stopped context's binding after independently
// freezing both sides under their existing ownership.
package dev

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"os"
	"path"
	"slices"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

var ErrPolicyMaintenance = errors.New("development configuration maintenance requires stopped sessions")

type PolicyInputs struct {
	Source     string `json:"source_sha256"`
	Owners     string `json:"owners_sha256"`
	Evaluation string `json:"evaluation_sha256"`
}

type PolicyPlan struct {
	Version             int                   `json:"version"`
	Project             string                `json:"project"`
	Theme               project.Theme         `json:"theme"`
	Identity            string                `json:"identity"`
	AuthAlias           string                `json:"auth_alias"`
	Target              runstate.Target       `json:"target"`
	BeforeConfig        string                `json:"before_config_sha256"`
	AfterConfig         string                `json:"after_config_sha256"`
	BeforeStore         []string              `json:"before_store_patterns"`
	StorePatterns       []string              `json:"remote_owned_patterns"`
	BeforeRules         []string              `json:"before_effective_patterns"`
	AfterRules          []string              `json:"after_effective_patterns"`
	BindingSeal         string                `json:"binding_sha256"`
	Base                string                `json:"base_sha256"`
	BeforeInputs        PolicyInputs          `json:"before_inputs"`
	AfterInputs         PolicyInputs          `json:"after_inputs"`
	Remote              string                `json:"remote_sha256"`
	OtherContexts       []string              `json:"other_affected_contexts"`
	MaintenanceContexts []string              `json:"maintenance_contexts,omitempty"`
	Producer            runstate.ToolVersions `json:"producer"`
	Digest              string                `json:"digest,omitempty"`
}

func (pl PolicyPlan) checksum() string {
	pl.Digest = ""
	data, _ := json.Marshal(pl)
	return fsutil.Hash(data)
}

func policyConfig(p project.Project, alias string, patterns []string) project.Config {
	config := p.Config
	config.Stores = maps.Clone(config.Stores)
	store := config.Stores[alias]
	store.RemoteOwnedPatterns = patterns
	config.Stores[alias] = store
	return config
}

// Only evaluation receives a policy override; identity, source roots and all
// operational checks continue to come from the currently loaded project.
func (s scope) policyInputs(ctx context.Context, patterns []string) (PolicyInputs, error) {
	tc, err := s.p.ThemeContext()
	if err != nil {
		return PolicyInputs{}, err
	}
	inspect, err := overlay.Inspect(ctx, overlay.InspectOptions{Context: tc, Store: s.store, Purpose: overlay.PurposeDev, RemoteOwnedPatterns: patterns})
	if err != nil {
		return PolicyInputs{}, err
	}
	if inspect.PreflightStatus() != overlay.PreflightReady {
		return PolicyInputs{}, fmt.Errorf("development policy evaluation blocked: %+v", inspect.Report().Findings)
	}
	source, err := overlay.HashThemeFiles(inspect.FrozenSourceFiles())
	if err != nil {
		return PolicyInputs{}, err
	}
	report, err := overlay.MarshalEvaluationJSON(inspect.ExpectedMaterializationReport())
	if err != nil {
		return PolicyInputs{}, err
	}
	owners, err := json.Marshal(inspect.MaterializedOwners())
	if err != nil {
		return PolicyInputs{}, err
	}
	return PolicyInputs{source, fsutil.Hash(owners), fsutil.Hash(report)}, nil
}

func (s scope) observePolicy(ctx context.Context, freeze bool) (string, error) {
	before, err := s.observe(ctx)
	if err != nil {
		return "", err
	}
	if before.Target == nil || s.expected == nil || *before.Target != *s.expected {
		return "", ErrTargetChanged
	}
	remote, err := s.c.Pull(ctx, s.sel, s.expected.ID, s.expected.Role)
	if err != nil {
		return "", err
	}
	after, err := s.observe(ctx)
	if err != nil {
		return "", err
	}
	if after.Target == nil || *after.Target != *before.Target {
		return "", ErrTargetChanged
	}
	digest := theme.RawDigest(remote)
	if freeze {
		if err = s.saveTree(ctx, s.ref(before.Target.ID, "policy", digest), remote); err != nil {
			return "", err
		}
	}
	return digest, nil
}

func (s scope) lockPolicyTarget(target runstate.Target) (func(), error) {
	lease, err := runstate.AcquireTargetLease(s.p, s.store, s.context, target.ID)
	if err != nil {
		return nil, err
	}
	unlock, err := backfill.LockIdleTheme(s.p, s.store)
	if err != nil {
		lease.Close()
		return nil, err
	}
	return func() { unlock(); lease.Close() }, nil
}

func (s scope) verifyPolicyIdle(ctx context.Context, b binding) error {
	if len(b.Sent) > 0 {
		return fmt.Errorf("%w: first reconcile queued paths %v", errRuntimeUnsettled, slices.Sorted(maps.Keys(b.Sent)))
	}
	runs, err := runstate.List(s.p, s.store)
	if err != nil {
		return err
	}
	for _, r := range runs {
		if r.Version == 2 && r.Context == s.context && (r.Command == "dev" || r.Command == "dev-observe") && !r.Status.Terminal() {
			return fmt.Errorf("inspect and resume stopped development run %s under its original configuration", r.ID)
		}
	}
	base, err := backfill.LoadSnapshot(ctx, s.p, s.store, s.ref(b.Target.ID, "base", b.Base))
	if err != nil {
		return err
	}
	if theme.RawDigest(base) != b.Base {
		return errors.New("binding base snapshot differs")
	}
	data, err := fsutil.ReadFile(s.p.Root, path.Join(s.dir, "create.json"))
	if errors.Is(err, fs.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	var i createIntent
	if err = fsutil.DecodeRecord(data, &i); err != nil {
		return err
	}
	if i.Version != 2 || i.Identity != s.identity || i.Name != s.name || !fsutil.SHA256(i.Config) || !fsutil.SHA256(i.Digest) || !fsutil.Segment(i.Run) {
		return errors.New("creation intent lacks scoped evidence")
	}
	run, err := runstate.Load(s.p, s.store, i.Run)
	if err != nil {
		return err
	}
	m := run.Manifest
	if m.Command != "dev" || m.Context != s.context || !m.Status.Terminal() || m.InputDigest != i.Digest || m.Target != nil && *m.Target != b.Target {
		return ErrTargetChanged
	}
	if _, err = receivedUpload(run, b.Target, i.Digest); err != nil {
		return err
	}
	input, err := backfill.LoadSnapshot(ctx, s.p, s.store, s.ref("pending", "input", i.Digest))
	if err != nil {
		return err
	}
	if theme.RawDigest(input) != i.Digest {
		return errors.New("creation input differs from recorded intent")
	}
	return nil
}

func (s scope) policyBindings() ([]binding, error) {
	parent := path.Dir(s.dir)
	dir, err := fsutil.Resolve(s.p.Root, parent)
	if err != nil {
		return nil, err
	}
	entries, err := os.ReadDir(dir)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var result []binding
	for _, entry := range entries {
		if !fsutil.SHA256(entry.Name()) {
			continue
		}
		data, err := fsutil.ReadFile(s.p.Root, path.Join(parent, entry.Name(), "binding.json"))
		if errors.Is(err, fs.ErrNotExist) {
			// An interrupted creation can predate the first binding. Its
			// recovery still needs the original full configuration.
			raw, e := fsutil.ReadFile(s.p.Root, path.Join(parent, entry.Name(), "create.json"))
			if errors.Is(e, fs.ErrNotExist) {
				continue
			}
			if e != nil {
				return nil, e
			}
			var intent createIntent
			if e = fsutil.DecodeRecord(raw, &intent); e != nil {
				return nil, e
			}
			if intent.Identity == s.identity {
				if !fsutil.Segment(intent.Name) || !fsutil.Segment(intent.Run) {
					return nil, ErrTargetChanged
				}
				return nil, fmt.Errorf("%w: observe %s/%s run %s", ErrPolicyMaintenance, s.store, intent.Name, intent.Run)
			}
			continue
		}
		if err != nil {
			return nil, err
		}
		var b binding
		if err := fsutil.DecodeRecord(data, &b); err != nil {
			return nil, err
		}
		if b.Identity != s.identity {
			continue
		}
		other, err := selectScope(s.p, s.c, Options{Store: s.store, Context: b.Name, ExpectedTarget: &b.Target})
		if err != nil {
			return nil, err
		}
		if path.Base(other.dir) != entry.Name() {
			return nil, ErrTargetChanged
		}
		if err = other.noPolicyTransition(); err != nil {
			return nil, err
		}
		if b, err = other.readBinding(b.Rules); err != nil {
			return nil, err
		}
		// An inactive historical binding with different rules was already
		// outside this plan. An unresolved upload still needs its old policy.
		if b.Rules == s.policy.SHA256() || len(b.Sent) > 0 {
			result = append(result, b)
		}
	}
	return result, nil
}

// Even a stopped supervisor can have a live write or an unobserved run.
func (s scope) maintenanceContexts() (all, sameStore []string, err error) {
	var blockers []string
	sameStore = []string{}
	for _, alias := range slices.Sorted(maps.Keys(s.p.Config.Stores)) {
		store, err := selectScope(s.p, s.c, Options{Store: alias})
		if err != nil {
			return nil, nil, err
		}
		runs, err := runstate.List(store.p, alias)
		if err != nil {
			return nil, nil, err
		}
		for _, r := range runs {
			if r.Version == 2 && (r.Command == "dev" || r.Command == "dev-observe") && !r.Status.Terminal() {
				blockers = append(blockers, alias+"/"+r.Context+" run "+r.ID)
			}
		}
		bindings, err := store.policyBindings()
		if err != nil {
			return nil, nil, err
		}
		for _, b := range bindings {
			name := alias + "/" + b.Name
			all = append(all, name)
			if alias == s.store && b.Name != s.name {
				sameStore = append(sameStore, b.Name)
			}
			if len(b.Sent) > 0 {
				blockers = append(blockers, name+" pending upload")
			}
		}
	}
	if len(blockers) > 0 {
		return nil, nil, fmt.Errorf("%w: %v", ErrPolicyMaintenance, blockers)
	}
	slices.Sort(all)
	slices.Sort(sameStore)
	return all, sameStore, nil
}

func PlanPolicy(ctx context.Context, p project.Project, c shopify.Client, o Options, add []string) (PolicyPlan, error) {
	var pl PolicyPlan
	s, err := selectScope(p, c, o)
	if err != nil {
		return pl, err
	}
	// Claim the configuration before scanning. If a new watcher has not yet
	// created its manifest, it still holds the shared side of this lease.
	configLease, leaseErr := runstate.DevelopmentConfigLease(p, false)
	if leaseErr != nil && !errors.Is(leaseErr, runstate.ErrLocked) {
		return pl, leaseErr
	}
	if configLease != nil {
		defer configLease.Close()
	}
	contexts, others, err := s.maintenanceContexts()
	if leaseErr != nil {
		return pl, errors.Join(ErrPolicyMaintenance, leaseErr, err)
	}
	if err != nil {
		return pl, err
	}
	unlock, err := runstate.AcquireLock(p, s.store, s.context, "")
	if err != nil {
		return pl, err
	}
	defer unlock()
	b, err := s.binding()
	if err != nil {
		return pl, fmt.Errorf("policy plan requires an established binding: %w", err)
	}
	if s.expected != nil && *s.expected != b.Target {
		return pl, ErrTargetChanged
	}
	locked := b.Target
	s.expected = &locked
	release, err := s.lockPolicyTarget(locked)
	if err != nil {
		return pl, err
	}
	defer release()
	b, err = s.binding()
	if err != nil {
		return pl, err
	}
	if b.Target != *s.expected {
		return pl, ErrTargetChanged
	}
	if err = s.verifyPolicyIdle(ctx, b); err != nil {
		return pl, err
	}
	patterns := slices.Clone(s.sel.RemoteOwnedPatterns)
	for _, rule := range add {
		if !slices.Contains(patterns, rule) {
			patterns = append(patterns, rule)
		}
	}
	after, err := pathpolicy.New(append(slices.Clone(s.p.Config.RemoteOwnedPatterns), patterns...))
	if err != nil {
		return pl, err
	}
	if after.SHA256() == s.policy.SHA256() {
		return pl, errors.New("add at least one new effective remote-owned pattern")
	}
	pl = PolicyPlan{Version: 1, Project: p.Config.Project, Theme: p.Config.Theme, Identity: s.identity, AuthAlias: s.sel.AuthAlias, Target: b.Target,
		BeforeConfig: p.Config.Digest(), AfterConfig: policyConfig(p, s.store, patterns).Digest(), BeforeStore: s.sel.RemoteOwnedPatterns, StorePatterns: patterns,
		BeforeRules: s.policy.Patterns(), AfterRules: after.Patterns(), BindingSeal: b.Seal, Base: b.Base, Producer: policyTools(o)}
	pl.MaintenanceContexts, pl.OtherContexts = contexts, others
	if pl.BeforeInputs, err = s.policyInputs(ctx, pl.BeforeRules); err != nil {
		return pl, err
	}
	if pl.AfterInputs, err = s.policyInputs(ctx, pl.AfterRules); err != nil {
		return pl, err
	}
	if pl.BeforeInputs.Source != pl.AfterInputs.Source {
		return pl, errors.New("source changed while freezing policy plan")
	}
	if pl.Remote, err = s.observePolicy(ctx, true); err != nil {
		return pl, err
	}
	pl.Digest = pl.checksum()
	if err := storePolicyRecord(p, pl.File(), pl); err != nil {
		return pl, err
	}
	return pl, nil
}
