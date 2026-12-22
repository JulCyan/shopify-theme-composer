package dev

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io/fs"
	"maps"
	"path"
	"slices"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

// Called only after producers have stopped, under the physical target lock.
// joinedNativeRun identifies the current supervisor whose writer and watcher
// were joined before readback; other producers must have terminal manifests.
// Preserve witnesses before retiring a final value matching source and readback.
func (s scope) settleStopped(ctx context.Context, b *binding, base, remote theme.Tree, joinedNativeRun string) (bool, error) {
	if len(b.Sent) == 0 {
		return false, nil
	}
	build, e := theme.ComposeContext(ctx, s.p, s.store)
	if e != nil {
		return false, e
	}
	retired := map[string][]sentVersion{}
	known := map[string]bool{}
	for k, queue := range b.Sent {
		if explicitUpload(queue) || queue[len(queue)-1].Content != contentID(remote, k) || !equal(build.Tree, remote, k) {
			continue
		}
		stopped, err := s.stoppedProducers(b.Target, queue, known, joinedNativeRun)
		if err != nil {
			return false, err
		}
		if stopped {
			retired[k] = queue
			choose(base, remote, k)
			delete(b.Sent, k)
		}
	}
	if len(retired) == 0 {
		return false, nil
	}
	record := struct {
		Version  int                      `json:"version"`
		Name     string                   `json:"scope"`
		Target   runstate.Target          `json:"target"`
		Readback string                   `json:"observed_digest"`
		Joined   string                   `json:"joined_native_run,omitempty"`
		Final    map[string][]sentVersion `json:"retired_staging_witnesses"`
	}{1, s.name, b.Target, theme.RawDigest(remote), joinedNativeRun, retired}
	data, e := json.Marshal(record)
	if e != nil {
		return false, e
	}
	dir := path.Join(s.dir, "stopped")
	if e = fsutil.MkdirAll(s.p.Root, dir, 0700); e != nil {
		return false, e
	}
	name := path.Join(dir, fsutil.Hash(data)+".json")
	e = fsutil.AtomicCreate(s.p.Root, name, data, 0600)
	if errors.Is(e, fs.ErrExist) {
		old, err := fsutil.ReadFile(s.p.Root, name)
		if err != nil {
			return false, err
		}
		if !bytes.Equal(old, data) {
			return false, errors.New("stopped observation record differs")
		}
		e = nil
	}
	return true, e
}

func (s scope) stoppedProducers(target runstate.Target, queue []sentVersion, known map[string]bool, joinedNativeRun string) (bool, error) {
	for _, v := range queue {
		stopped, seen := known[v.Run]
		if !seen {
			r, err := runstate.Load(s.p, s.store, v.Run)
			if err != nil && !errors.Is(err, fs.ErrNotExist) {
				return false, err
			}
			if err == nil {
				m := r.Manifest
				joined := m.ID == joinedNativeRun && m.Status == runstate.Running
				stopped = m.Command == "dev" && (m.Status.Terminal() || joined) && m.Target != nil && *m.Target == target
			}
			known[v.Run] = stopped
		}
		if !stopped {
			return false, nil
		}
	}
	return true, nil
}

// Review a dev-origin plan only after acquiring the same lock as its producer.
// A running server holds the lease and performs its own reviews via OnReview.
func ReviewStoppedDev(ctx context.Context, p project.Project, c shopify.Client, o Options) (Result, error) {
	s, unlock, e := snapshotLock(ctx, p, c, o)
	if e != nil {
		return Result{}, e
	}
	defer unlock()
	r, _, e := s.plan(ctx, backfill.ActiveDev)
	return r, e
}
func ApplyStoppedDev(ctx context.Context, p project.Project, c shopify.Client, o Options, pl backfill.BackfillPlan) (backfill.ApplyResult, error) {
	if e := pl.ValidateScope(p, o.Store); e != nil {
		return backfill.ApplyResult{}, e
	}
	if pl.Origin.Target == nil || pl.Origin.Kind != backfill.ActiveDev || o.ExpectedTarget != nil && *o.ExpectedTarget != *pl.Origin.Target {
		return backfill.ApplyResult{}, ErrTargetChanged
	}
	o.ExpectedTarget = pl.Origin.Target
	s, unlock, e := snapshotLock(ctx, p, c, o)
	if e != nil {
		return backfill.ApplyResult{}, e
	}
	defer unlock()
	return s.apply(ctx, backfill.ActiveDev, pl)
}

// ValidateObservation checks local frozen evidence before probing tools or
// querying a store. ObserveRun repeats it in the context lock.
func ValidateObservation(ctx context.Context, p project.Project, m runstate.Manifest) error {
	s, e := selectScope(p, shopify.Client{}, Options{Store: m.Store, Context: m.Context, ExpectedTarget: m.Target})
	if e != nil {
		return e
	}
	return s.validateObservation(ctx, m)
}
func (s scope) validateObservation(ctx context.Context, m runstate.Manifest) error {
	if m.Version != 2 || m.ThemeKey != s.p.Config.Theme.Key || m.Store != s.store || m.Context != s.context || m.Project != s.p.Config.Project || m.Command != "dev" && m.Command != "dev-observe" {
		return ErrTargetChanged
	}
	if a := m.Actor; a != nil && a.AuthAlias != s.sel.AuthAlias {
		return ErrTargetChanged
	}
	if t := m.Target; t != nil && (t.Store != s.store || t.Domain != s.sel.Domain || t.Role != "development" || t.Context != s.context) {
		return ErrTargetChanged
	}
	digest := s.sel.Digest()
	if m.StoreConfig != "" && m.StoreConfig != digest {
		return ErrTargetChanged
	}
	binding, bindErr := s.binding()
	if bindErr != nil && !errors.Is(bindErr, fs.ErrNotExist) {
		return bindErr
	}
	if bindErr == nil && m.Target != nil && *m.Target != binding.Target {
		return ErrTargetChanged
	}
	provisional := m.Target == nil || errors.Is(bindErr, fs.ErrNotExist)
	if provisional || m.StoreConfig == "" {
		i, e := s.intent()
		if e != nil || i.Run != m.ID || i.Digest != m.InputDigest || i.Config != s.p.Config.Digest() {
			return errors.Join(ErrTargetChanged, e)
		}
		if provisional {
			_, current, e := s.creationInput(ctx)
			if e != nil || current != i.Digest {
				return errors.Join(ErrTargetChanged, e)
			}
		}
	}
	return nil
}

// ObserveRun acquires both the context and physical target locks. For an
// uncertain creation, the original durable intent and its frozen input are
// required before establishing a binding without another Shopify write.
func ObserveRun(ctx context.Context, p project.Project, c shopify.Client, old runstate.Manifest) (Result, string, error) {
	s, e := selectScope(p, c, Options{Store: old.Store, Context: old.Context})
	if e != nil {
		return Result{}, "", e
	}
	configLease, e := runstate.DevelopmentConfigLease(p, true)
	if e != nil {
		return Result{}, "", e
	}
	defer configLease.Close()
	unlock, e := runstate.AcquireLock(p, s.store, s.context, "")
	if e != nil {
		return Result{}, "", s.held(e)
	}
	defer unlock()
	original, e := runstate.Load(p, s.store, old.ID)
	if e != nil {
		return Result{}, "", e
	}
	old = original.Manifest
	if old.Command != "dev" && old.Command != "dev-observe" {
		return Result{}, "", errors.New("expected a development session")
	}
	if e = s.validateObservation(ctx, old); e != nil {
		return Result{}, "", e
	}
	s, release, e := snapshotLock(ctx, s.p, c, Options{Store: s.store, Context: s.context, ExpectedTarget: old.Target})
	if e != nil {
		return Result{}, "", e
	}
	defer release()
	seen, e := s.inspect(ctx)
	if e != nil {
		return seen, "", e
	}
	if seen.Target == nil {
		return seen, "", ErrTargetChanged
	}
	input, digest, e := s.creationInput(ctx)
	if e != nil {
		return seen, "", e
	}
	_, bindingErr := s.binding()
	if bindingErr != nil && !errors.Is(bindingErr, fs.ErrNotExist) {
		return seen, digest, bindingErr
	}
	if old.Target == nil || bindingErr != nil {
		intent, e := s.intent()
		if e != nil || intent.Run != old.ID || intent.Config != s.p.Config.Digest() || intent.Digest != old.InputDigest || digest != intent.Digest {
			return seen, digest, errors.Join(ErrTargetChanged, e)
		}
		if e = s.bootstrap(ctx, seen, input); e != nil {
			return seen, digest, e
		}
	}
	if !old.Status.Terminal() {
		if old.Status == runstate.Planned {
			if e = original.Start(); e != nil {
				return seen, digest, e
			}
		}
		if e = original.Finish(runstate.Incomplete, "development supervisor stopped before recording an outcome", "review the independent stopped observation"); e != nil {
			return seen, digest, e
		}
	}
	result, _, e := s.plan(ctx, backfill.DevSnapshot)
	if e != nil {
		return seen, digest, e
	}
	binding, e := s.binding()
	if e != nil {
		return result, digest, e
	}
	result.Links = seen.Links
	result.PendingPaths = slices.Sorted(maps.Keys(binding.Sent))
	return result, digest, nil
}
