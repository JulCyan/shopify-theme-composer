// Package dev manages a worktree-scoped development theme and its local runtime.
package dev

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"path"
	"strings"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/devworkflow"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

type Options struct {
	Tools                             runstate.ToolVersions
	ExpectedTarget                    *runstate.Target
	Store, Context, Backflow, Preview string
	Port                              int
	Execute                           bool
	Interval                          time.Duration
	RemoteInterval                    time.Duration
	OnReady                           func(Result)
	OnReview                          func(Result)
	OnRuntime                         func(devworkflow.WatchEvent)
}
type Result struct {
	PendingPaths               []string
	Ready                      bool
	Applied                    *backfill.ApplyResult
	Name                       string
	Target                     *runstate.Target
	Links                      shopify.Links
	RunID, Runtime, ReviewFile string
	Plan                       backfill.BackfillPlan
}

type scope struct {
	expected                  *runstate.Target
	p                         project.Project
	c                         shopify.Client
	store, context, name, dir string
	sel                       project.Store
	policy                    pathpolicy.Policy
	identity                  string
}

func ContextName(p project.Project, store, requested string) (string, error) {
	alias, selected, err := p.SelectStore(store)
	if err != nil {
		return "", err
	}
	if requested != "" {
		if !fsutil.Segment(requested) || len(requested) > 50 {
			return "", errors.New("invalid development context")
		}
		return requested, nil
	}
	identity, err := developmentIdentity(p, alias, selected)
	if err != nil {
		return "", err
	}
	return "composer-" + identity[:36], nil
}

func developmentIdentity(p project.Project, alias string, selected project.Store) (string, error) {
	c, err := p.ThemeContext()
	if err != nil {
		return "", err
	}
	return fsutil.Hash([]byte(strings.Join([]string{p.Config.Project, c.Identity(), alias, selected.Domain, selected.AuthAlias}, "\x00"))), nil
}

func selectScope(p project.Project, c shopify.Client, o Options) (scope, error) {
	current, err := project.Load(p.ConfigRoot)
	if err != nil {
		return scope{}, err
	}
	if current.Config.Project != p.Config.Project || current.Config.Theme != p.Config.Theme || current.Root != p.Root {
		return scope{}, ErrTargetChanged
	}
	alias, selected, err := current.SelectStore(o.Store)
	if err != nil {
		return scope{}, err
	}
	name, err := ContextName(current, alias, o.Context)
	if err != nil {
		return scope{}, err
	}
	identity, err := developmentIdentity(current, alias, selected)
	if err != nil {
		return scope{}, err
	}
	policy, err := current.RemotePolicy(alias)
	if err != nil {
		return scope{}, err
	}
	key := fsutil.Hash([]byte(identity + "\x00" + name))
	s := scope{p: current, c: c, store: alias, context: name, name: name, sel: selected,
		dir: path.Join(project.StateDir, "dev", alias, key), identity: identity, policy: policy}
	if p.Config.Digest() != current.Config.Digest() {
		return s, ErrTargetChanged
	}
	if t := o.ExpectedTarget; t != nil {
		if t.Store != alias || t.Domain != selected.Domain || t.Context != s.context || t.Role != "development" || !project.ValidThemeID(t.ID) {
			return s, ErrTargetChanged
		}
		expected := *t
		s.expected = &expected
	}
	return s, nil
}

func (s scope) observe(ctx context.Context) (Result, error) {
	now, err := selectScope(s.p, s.c, Options{Store: s.store, Context: s.context})
	if err != nil {
		return Result{}, err
	}
	if now.name != s.name || now.sel.AuthAlias != s.sel.AuthAlias {
		return Result{}, ErrTargetChanged
	}
	result := Result{Name: s.name}
	list, err := s.c.List(ctx, s.sel, s.name)
	if err != nil {
		return result, err
	}
	if len(list) == 0 {
		if s.expected != nil {
			return result, ErrTargetChanged
		}
		return result, nil
	}
	if len(list) != 1 {
		return result, ErrAmbiguousTarget
	}
	if list[0].Role != "development" {
		return result, ErrTargetRole
	}
	if s.expected != nil && s.expected.ID != list[0].ID {
		return result, ErrTargetChanged
	}
	t, err := s.c.Info(ctx, s.sel, list[0].ID)
	if err != nil {
		return result, err
	}
	if t.Role != "development" {
		return result, ErrTargetRole
	}
	if t.Name != s.name {
		return result, ErrTargetChanged
	}
	result.Target = &runstate.Target{Store: s.store, Domain: s.sel.Domain, ID: t.ID, Role: t.Role, Context: s.context}
	if s.expected != nil && *s.expected != *result.Target {
		return result, ErrTargetChanged
	}
	result.Links = t.Links
	return result, nil
}

type binding struct {
	Version    int                      `json:"version"`
	Identity   string                   `json:"identity"`
	Rules      string                   `json:"rules_sha256"`
	Name       string                   `json:"name"`
	Target     runstate.Target          `json:"target"`
	Base       string                   `json:"base_digest"`
	Sent       map[string][]sentVersion `json:"sent,omitempty"`
	PolicyPlan string                   `json:"policy_plan,omitempty"`
	Seal       string                   `json:"checksum,omitempty"`
}

func (s scope) binding() (binding, error) {
	if err := s.noPolicyTransition(); err != nil {
		return binding{}, err
	}
	return s.readBinding(s.policy.SHA256())
}

// Policy migration alone may verify a binding against its frozen previous rules.
func (s scope) readBinding(rules string) (binding, error) {
	var b binding
	data, err := fsutil.ReadFile(s.p.Root, path.Join(s.dir, "binding.json"))
	if err != nil {
		return b, err
	}
	if err = fsutil.DecodeRecord(data, &b); err != nil {
		return b, errors.New("invalid development binding")
	}
	if b.Version != 2 || b.Identity != s.identity || b.Rules != rules || b.PolicyPlan != "" && !fsutil.SHA256(b.PolicyPlan) || b.Name != s.name || !fsutil.SHA256(b.Base) || b.Target.Store != s.store || b.Target.Domain != s.sel.Domain || b.Target.Context != s.context || b.Target.Role != "development" || !project.ValidThemeID(b.Target.ID) {
		return b, errors.New("development binding differs from current scope")
	}
	if b.Version == 2 {
		if !fsutil.SHA256(b.Seal) || b.checksum() != b.Seal {
			return b, errors.New("development binding checksum mismatch")
		}
		for k, versions := range b.Sent {
			if !theme.IsThemePath(k) || len(versions) == 0 {
				return b, errors.New("invalid managed staging record")
			}
			for _, v := range versions {
				if v.Intent != "" && (!fsutil.SHA256(v.Intent) || v.Before == "") || v.Before != "" && v.Before != "absent" && !fsutil.SHA256(v.Before) || !fsutil.Segment(v.Run) || v.Content != "absent" && !fsutil.SHA256(v.Content) {
					return b, errors.New("invalid managed staging witness")
				}
			}
		}
	}
	return b, nil
}
func (s scope) inspect(ctx context.Context) (Result, error) {
	b, e := s.binding()
	if e == nil {
		if s.expected != nil && *s.expected != b.Target {
			return Result{}, ErrTargetChanged
		}
		s.expected = &b.Target
	} else if !errors.Is(e, fs.ErrNotExist) {
		return Result{}, e
	}
	return s.observe(ctx)
}
func Inspect(ctx context.Context, p project.Project, c shopify.Client, o Options) (Result, error) {
	s, err := selectScope(p, c, o)
	if err != nil {
		return Result{}, err
	}
	return s.inspect(ctx)
}
func (s scope) ref(id, kind, digest string) string {
	return strings.Join([]string{"dev", path.Base(s.dir), id, kind, digest}, "/")
}

func (s scope) saveTree(ctx context.Context, ref string, tree theme.Tree) error {
	files := shopify.TransferTree(tree)
	for k, f := range files {
		f.SourcePath = k
		f.Owner = theme.OwnerSource
		files[k] = f
	}
	return backfill.SaveSnapshot(ctx, s.p, s.store, ref, files)
}
func (s scope) bind(ctx context.Context, t runstate.Target, tree theme.Tree) error {
	if s.expected != nil && *s.expected != t {
		return ErrTargetChanged
	}
	binding, err := s.binding()
	if errors.Is(err, fs.ErrNotExist) {
		binding.Version = 2
		binding.Identity = s.identity
		binding.Rules = s.policy.SHA256()
		binding.Name = s.name
		binding.Target = t
	} else if err != nil {
		return err
	}
	if binding.Target != t {
		return ErrTargetChanged
	}
	return s.saveBase(ctx, &binding, shopify.TransferTree(tree))
}
func (s scope) sample(ctx context.Context, kind string) (backfill.Inputs, error) {
	r, err := s.inspect(ctx)
	if err != nil {
		return backfill.Inputs{}, err
	}
	if r.Target == nil {
		return backfill.Inputs{}, errors.New("development theme missing")
	}
	b, err := s.binding()
	if err != nil {
		return backfill.Inputs{}, err
	}
	if b.Target != *r.Target {
		return backfill.Inputs{}, ErrTargetChanged
	}
	baseRef := s.ref(r.Target.ID, "base", b.Base)
	base, err := backfill.LoadSnapshot(ctx, s.p, s.store, baseRef)
	if err != nil {
		return backfill.Inputs{}, err
	}
	if theme.RawDigest(base) != b.Base {
		return backfill.Inputs{}, errors.New("base snapshot differs from runtime provenance")
	}
	files, err := s.c.Pull(ctx, s.sel, r.Target.ID, r.Target.Role)
	if err != nil {
		return backfill.Inputs{}, err
	}
	check, err := s.inspect(ctx)
	if err != nil {
		return backfill.Inputs{}, err
	}
	if check.Target == nil || *check.Target != *r.Target {
		return backfill.Inputs{}, ErrTargetChanged
	}
	// A v1 baseline may have recorded a previous machine's pull modes.
	base = shopify.TransferTree(base)
	retracted, err := s.retractUnsent(ctx, &b)
	if err != nil {
		return backfill.Inputs{}, err
	}
	normalized, err := s.settleNormalized(ctx, &b, base, files)
	if err != nil {
		return backfill.Inputs{}, err
	}
	changed := acknowledge(&b, base, files) || normalized
	if kind == backfill.DevSnapshot {
		retired, e := s.settleStopped(ctx, &b, base, files, "")
		if e != nil {
			return backfill.Inputs{}, e
		}
		changed = changed || retired
	}
	if changed || theme.RawDigest(base) != b.Base {
		if err = s.saveBase(ctx, &b, base); err != nil {
			return backfill.Inputs{}, err
		}
		baseRef = s.ref(r.Target.ID, "base", b.Base)
	} else if retracted {
		if err = s.saveBinding(b); err != nil {
			return backfill.Inputs{}, err
		}
	}
	cursor := s.ref(r.Target.ID, "candidate", theme.RawDigest(files))
	if err = s.saveTree(ctx, cursor, files); err != nil {
		return backfill.Inputs{}, err
	}
	return backfill.Inputs{Origin: backfill.Origin{Kind: kind, BaseRef: baseRef, Cursor: cursor, Target: check.Target}, Base: base, Candidate: files}, nil
}

func (s scope) plan(ctx context.Context, kind string) (Result, backfill.Inputs, error) {
	in, err := s.sample(ctx, kind)
	if err != nil {
		return Result{}, in, err
	}
	release, err := backfill.AcquireSourceRead(ctx, s.p)
	if err != nil {
		return Result{}, in, err
	}
	plan, err := backfill.Plan(ctx, s.p, s.store, in)
	release()
	if err != nil {
		return Result{}, in, err
	}
	file := path.Join(s.dir, "reviews", plan.Digest+".json")
	if err = fsutil.MkdirAll(s.p.Root, path.Dir(file), 0700); err != nil {
		return Result{}, in, err
	}
	data, err := json.Marshal(plan)
	if err != nil {
		return Result{}, in, err
	}
	if err = fsutil.AtomicCreate(s.p.Root, file, data, 0600); errors.Is(err, fs.ErrExist) {
		old, e := fsutil.ReadFile(s.p.Root, file)
		if e != nil {
			return Result{}, in, e
		}
		if string(old) != string(data) {
			return Result{}, in, errors.New("stored dev review differs")
		}
		err = nil
	}
	return Result{Name: s.name, Target: in.Origin.Target, Plan: plan, ReviewFile: path.Join(s.p.Root, file)}, in, err
}
func (s scope) apply(ctx context.Context, kind string, plan backfill.BackfillPlan) (backfill.ApplyResult, error) {
	fresh, err := s.sample(ctx, kind)
	if err != nil {
		return backfill.ApplyResult{}, err
	}
	pending, err := s.pendingUploads(false)
	if err != nil {
		return backfill.ApplyResult{}, err
	}
	if len(pending) > 0 {
		return backfill.ApplyResult{}, fmt.Errorf("%w: awaiting independent readback for %v", errRuntimeUnsettled, pending)
	}
	result, err := backfill.Apply(ctx, s.p, s.store, plan, fresh)
	// A clean preflight cancellation or a confirmed rollback returns just the
	// cancellation. A joined rollback error must keep the run incomplete.
	if result.Outcome == backfill.Unconfirmed || result.Outcome == backfill.CommittedCleanupPending || errors.Is(err, context.Canceled) && !onlyCanceled(err) {
		err = errors.Join(errBackfillUnsettled, err)
	}
	return result, err
}

func snapshotLock(ctx context.Context, p project.Project, c shopify.Client, o Options) (scope, func() error, error) {
	s, err := selectScope(p, c, o)
	if err != nil {
		return s, nil, err
	}
	r, err := s.inspect(ctx)
	if err != nil {
		return s, nil, err
	}
	if r.Target == nil {
		return s, nil, fmt.Errorf("no development theme for context %s", s.context)
	}
	unlock, err := runstate.AcquireLock(s.p, s.store, s.context, r.Target.ID)
	if err != nil {
		return s, nil, s.held(err)
	}
	locked := *r.Target
	s.expected = &locked
	check, e := s.inspect(ctx)
	if e != nil {
		unlock()
		return s, nil, e
	}
	if check.Target == nil || *check.Target != locked {
		unlock()
		return s, nil, ErrTargetChanged
	}
	return s, unlock, nil
}
func Snapshot(ctx context.Context, p project.Project, c shopify.Client, o Options) (Result, error) {
	s, release, err := snapshotLock(ctx, p, c, o)
	if err != nil {
		return Result{}, err
	}
	defer release()
	r, _, err := s.plan(ctx, backfill.DevSnapshot)
	return r, err
}
func ApplySnapshot(ctx context.Context, p project.Project, c shopify.Client, o Options, plan backfill.BackfillPlan) (backfill.ApplyResult, error) {
	if e := plan.ValidateScope(p, o.Store); e != nil {
		return backfill.ApplyResult{}, e
	}
	if plan.Origin.Target == nil || plan.Origin.Kind != backfill.DevSnapshot || o.ExpectedTarget != nil && *o.ExpectedTarget != *plan.Origin.Target {
		return backfill.ApplyResult{}, ErrTargetChanged
	}
	o.ExpectedTarget = plan.Origin.Target
	s, release, err := snapshotLock(ctx, p, c, o)
	if err != nil {
		return backfill.ApplyResult{}, err
	}
	defer release()
	return s.apply(ctx, backfill.DevSnapshot, plan)
}

// This record identifies the last attempted local server. A port or record alone
// is never proof of ownership and is never used to signal a process.
type serverRecord struct {
	Version  int    `json:"version"`
	Identity string `json:"identity"`
	Name     string `json:"name"`
	RunID    string `json:"run_id"`
	Port     int    `json:"port"`
}

func (s scope) recordServer(id string, port int) error {
	b, err := json.Marshal(serverRecord{Version: 2, Identity: s.identity, Name: s.name, RunID: id, Port: port})
	if err != nil {
		return err
	}
	return fsutil.AtomicWrite(s.p.Root, path.Join(s.dir, "server.json"), b, 0600)
}
func (s scope) held(err error) error {
	if !errors.Is(err, runstate.ErrLocked) {
		return err
	}
	b, e := fsutil.ReadFile(s.p.Root, path.Join(s.dir, "server.json"))
	if e != nil {
		return err
	}
	var rec serverRecord
	if json.Unmarshal(b, &rec) != nil || rec.Version != 2 || rec.Identity != s.identity || rec.Name != s.name || !fsutil.Segment(rec.RunID) || rec.Port < 1 || rec.Port > 65535 {
		return err
	}
	return fmt.Errorf("%w; last recorded dev run %s used local port %d; inspect the existing server before retrying", err, rec.RunID, rec.Port)
}
