package delivery

import (
	"context"
	"crypto/rand"
	"errors"
	"fmt"
	"io/fs"

	"path"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/quality"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

type CreateOptions struct{ Store, Context, Name, Role, CheckConfigPath string }
type createIntent struct {
	ThemeCheckConfig *CheckConfig `json:"theme_check_config,omitempty"`
	Attempt          string       `json:"attempt"`
	Version          int          `json:"version"`
	Scope            string       `json:"scope"`
	Config           string       `json:"config"`
	Domain           string       `json:"domain"`
	Name             string       `json:"name"`
	Source           string       `json:"source"`
	Context          string       `json:"context"`
}

func (i createIntent) digest() string { return fsutil.Hash(jsonBytes(i)) }
func (s scope) creationLock(name string) (func() error, error) {
	// Unknown-ID creation is serialized across aliases and requested contexts by
	// the same actual domain and exact unpublished name.
	key := fsutil.Hash([]byte(s.store.Domain + "\x00" + name))
	return runstate.AcquireLock(s.p, s.alias, s.context, "create-"+key)
}
func (s scope) createKey(name string) string {
	return path.Join(project.StateDir, "delivery-by-name", fsutil.Hash([]byte(s.store.Domain+"\x00"+name))+".json")
}

// A new draft has no remote bytes to retain. Only locally managed paths can
// seed the initial tree; this also applies when checking a creation on resume.
func (s scope) initialTree(b theme.Build) theme.Tree {
	return s.managed(b.Tree)
}
func (svc Service) TargetCreate(ctx context.Context, o CreateOptions, auth Authorization) (result Result, err error) {
	if !auth.Execute {
		return Result{}, ErrAuthorization
	}
	if o.Role != "unpublished" || !fsutil.Segment(o.Name) {
		return Result{}, errors.New("target creation requires an exact new name and unpublished role")
	}
	s, e := svc.scope(o.Store, o.Context)
	if e != nil {
		return Result{}, e
	}
	policy, e := ReadCheckConfig(s.p, o.CheckConfigPath)
	if e != nil {
		return Result{}, e
	}
	if policy != nil {
		defer func() { result.PolicyReview = policy.Review() }()
	}
	unlock, e := s.creationLock(o.Name)
	if e != nil {
		return Result{}, e
	}
	defer unlock()
	rows, e := s.api.List(ctx, s.store, o.Name)
	if e != nil {
		return Result{}, e
	}
	if len(rows) != 0 {
		return Result{}, fmt.Errorf("%w: theme name already exists", ErrConflict)
	}
	key := s.createKey(o.Name)
	if data, readErr := fsutil.ReadFile(s.p.Root, key); readErr == nil {
		var prev creationClaim
		if e = strict(data, &prev); e != nil {
			return Result{}, e
		}
		if prev.Version != 1 || prev.Verified == "" {
			return Result{}, fmt.Errorf("%w: inspect prior creation run %s", ErrConflict, prev.Run)
		}
		prior, e := runstate.Load(s.p, prev.Store, prev.Verified)
		if e != nil || prior.Manifest.Target == nil || prior.Manifest.Target.Domain != s.store.Domain || prior.Manifest.Status != runstate.Succeeded || prior.Manifest.InputDigest != prev.Intent {
			return Result{}, errors.Join(ErrConflict, e)
		}
	} else if !errors.Is(readErr, fs.ErrNotExist) {
		return Result{}, readErr
	}
	b, e := theme.ComposeContext(ctx, s.p, s.alias)
	if e != nil {
		return Result{}, e
	}
	initial := s.initialTree(b)
	dir, clean, e := theme.TemporaryToolInput(ctx, initial)
	if e != nil {
		return Result{}, e
	}
	defer clean()
	qualityPlan := DeploymentPlan{Artifact: freeze(initial), ThemeCheckConfig: policy}
	check, e := s.evaluateQuality(ctx, qualityPlan)
	if e != nil {
		return Result{}, errors.Join(errors.New("creation artifact did not pass Theme Check"), e)
	}
	i := createIntent{ThemeCheckConfig: policy, Version: 1, Attempt: rand.Text(), Scope: s.key(), Config: s.config(), Domain: s.store.Domain, Name: o.Name, Source: b.SourceDigest, Context: s.context}
	r, e := s.start("target-create", i.digest(), nil)
	if e != nil {
		return Result{}, e
	}
	out := Result{}
	if e = s.persist(path.Join("intents", i.digest()+".json"), i, true); e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	if e = policy.record(r); e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	if e = r.AddEvidence("theme-check.json", jsonBytes(check)); e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	if e = step(r, "create-attempt", runstate.Running); e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	fresh, e := svc.scope(s.alias, s.context)
	if e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	latest, e := theme.ComposeContext(ctx, fresh.p, fresh.alias)
	if e != nil || latest.SourceDigest != i.Source || fresh.config() != i.Config {
		return stop(r, out, runstate.Failed, errors.Join(ErrConflict, e))
	}
	if e = policy.Recheck(fresh.p); e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	if e = quality.VerifyFrozenThemeCheck(ctx, fresh.qualityOptions(qualityPlan), check); e != nil {
		return stop(r, out, runstate.Failed, errors.Join(ErrConflict, e))
	}
	if e = s.claim(i.Name, creationClaim{Version: 1, Store: s.alias, Run: r.Manifest.ID, Intent: i.digest()}); e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	v, createErr := s.api.Create(ctx, s.store, dir, o.Name, "unpublished")
	if v.ID != "" {
		if !project.ValidThemeID(v.ID) || v.Role != "unpublished" || v.Domain != i.Domain || v.Name != i.Name {
			return stop(r, out, runstate.Incomplete, errors.Join(ErrConflict, createErr))
		}
		t := runstate.Target{Store: s.alias, Domain: i.Domain, Context: s.context, ID: v.ID, Role: "unpublished"}
		if e = r.BindTarget(t); e != nil {
			return stop(r, out, runstate.Incomplete, errors.Join(e, createErr))
		}
	}
	if e = recordAttempt(r, "create-attempt", createErr); e != nil {
		return stop(r, out, runstate.Incomplete, errors.Join(e, createErr))
	}
	if rejected(createErr) {
		return stop(r, out, runstate.Incomplete, createErr)
	}
	return s.observeCreation(ctx, r, i, initial, r.Manifest.Target)
}

// CheckCreationIntent performs local preflight before the CLI probes its tools.
func (svc Service) CheckCreationIntent(old *runstate.Run) error {
	s, err := svc.scope(old.Manifest.Store, old.Manifest.Context)
	if err != nil {
		return err
	}
	_, err = s.loadCreationIntent(old)
	return err
}

func (s scope) loadCreationIntent(old *runstate.Run) (createIntent, error) {
	var i createIntent
	digest := old.Manifest.InputDigest
	data, err := fsutil.ReadFile(s.p.Root, path.Join(s.dir(), "intents", digest+".json"))
	if err != nil {
		return i, err
	}
	if err = strict(data, &i); err != nil {
		return i, err
	}
	if i.Version != 1 || i.digest() != digest || i.Scope != s.key() || i.Domain != s.store.Domain || i.Config != s.config() || i.Context != old.Manifest.Context {
		return i, ErrConflict
	}
	if err = i.ThemeCheckConfig.valid(); err != nil {
		return i, err
	}
	return i, i.ThemeCheckConfig.Recheck(s.p)
}

func (svc Service) resumeCreate(ctx context.Context, s scope, old *runstate.Run) (result Result, err error) {
	digest := old.Manifest.InputDigest
	i, e := s.loadCreationIntent(old)
	if e != nil {
		return Result{}, e
	}
	if i.ThemeCheckConfig != nil {
		defer func() { result.PolicyReview = i.ThemeCheckConfig.Review() }()
	}
	s.context = i.Context
	unlock, e := s.creationLock(i.Name)
	if e != nil {
		return Result{}, e
	}
	defer unlock()
	s, e = svc.scope(s.alias, s.context)
	if e != nil {
		return Result{}, e
	}
	if i.Domain != s.store.Domain || i.Config != s.config() {
		return Result{}, ErrConflict
	}
	if e = i.ThemeCheckConfig.Recheck(s.p); e != nil {
		return Result{}, e
	}
	if e = s.closeInterrupted(old.Manifest.ID); e != nil {
		return Result{}, e
	}
	data, e := fsutil.ReadFile(s.p.Root, s.createKey(i.Name))
	if e != nil {
		return Result{}, e
	}
	var claim creationClaim
	if e = strict(data, &claim); e != nil || claim.Version != 1 || claim.Intent != i.digest() || claim.Store != s.alias {
		return Result{}, errors.Join(ErrConflict, e)
	}
	b, e := theme.ComposeContext(ctx, s.p, s.alias)
	if e != nil {
		return Result{}, e
	}
	if i.Source != b.SourceDigest {
		return Result{}, ErrConflict
	}
	r, e := s.start("create-resume", digest, old.Manifest.Target)
	if e != nil {
		return Result{}, e
	}
	if e = i.ThemeCheckConfig.record(r); e != nil {
		return stop(r, Result{}, runstate.Failed, e)
	}
	if e = r.AddEvidence("parent.json", jsonBytes(map[string]any{"version": 1, "run": old.Manifest.ID})); e != nil {
		return stop(r, Result{}, runstate.Failed, e)
	}
	return s.observeCreation(ctx, r, i, s.initialTree(b), old.Manifest.Target)
}
func (s scope) observeCreation(ctx context.Context, r *runstate.Run, i createIntent, tree theme.Tree, known *runstate.Target) (Result, error) {
	out := Result{}
	rows, e := s.api.List(ctx, s.store, i.Name)
	if e != nil || len(rows) != 1 {
		return stop(r, out, runstate.Incomplete, errors.Join(errors.New("creation needs one exact named theme"), e))
	}
	v := rows[0]
	if v.Name != i.Name || v.Domain != i.Domain || v.Role != "unpublished" || !project.ValidThemeID(v.ID) || known != nil && known.ID != v.ID {
		return stop(r, out, runstate.Incomplete, ErrConflict)
	}
	unlock, e := runstate.AcquireLock(s.p, s.alias, s.context, v.ID)
	if e != nil {
		return stop(r, out, runstate.Incomplete, e)
	}
	defer unlock()
	actual, e := s.api.Info(ctx, s.store, v.ID)
	if e != nil || actual.Domain != i.Domain || actual.ID != v.ID || actual.Name != i.Name || actual.Role != "unpublished" {
		return stop(r, out, runstate.Incomplete, errors.Join(ErrConflict, e))
	}
	t := runstate.Target{Store: s.alias, Domain: i.Domain, ID: v.ID, Role: actual.Role, Context: s.context}
	links := actual.Links
	if e = r.BindTarget(t); e != nil {
		return stop(r, out, runstate.Incomplete, e)
	}
	if e = s.persist(path.Join("resolved", i.digest()+".json"), t, true); e != nil {
		return stop(r, out, runstate.Incomplete, errors.Join(ErrConflict, e))
	}
	got, e := s.pull(ctx, t)
	if e != nil {
		return stop(r, out, runstate.Incomplete, e)
	}
	ok, e := verified(got, tree)
	if !ok || e != nil {
		return stop(r, out, runstate.Incomplete, errors.Join(ErrConflict, e))
	}
	if e = r.AddEvidence("creation.json", jsonBytes(map[string]any{"version": 1, "target": t, "name": i.Name, "observed_raw": theme.RawDigest(got), "links": links, "publish": false})); e != nil {
		return stop(r, out, runstate.Incomplete, e)
	}
	if e = step(r, "readback", runstate.Succeeded); e != nil {
		return stop(r, out, runstate.Incomplete, e)
	}
	e = r.Finish(runstate.Succeeded, "", "")
	out.Run = r.Manifest
	out.Links = links
	out.Verified = e == nil
	if e != nil {
		return out, e
	}
	return out, s.claim(i.Name, creationClaim{Version: 1, Verified: r.Manifest.ID, Run: r.Manifest.ID, Store: s.alias, Intent: i.digest()})
}

type creationClaim struct {
	Version  int    `json:"version"`
	Store    string `json:"store"`
	Run      string `json:"run"`
	Intent   string `json:"intent"`
	Verified string `json:"verified,omitempty"`
}

func (s scope) claim(name string, c creationClaim) error {
	key := s.createKey(name)
	if e := fsutil.MkdirAll(s.p.Root, path.Dir(key), 0700); e != nil {
		return e
	}
	return fsutil.AtomicWrite(s.p.Root, key, jsonBytes(c), 0600)
}
