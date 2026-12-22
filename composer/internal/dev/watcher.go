package dev

import (
	"context"
	"errors"
	"fmt"
	"maps"
	"os"
	"slices"
	"sync"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

type watcher struct {
	s              scope
	run            *runstate.Run
	lease          *os.File
	source         string
	attempt        int
	o              Options
	runID, dir     string
	lastReview     string
	staged, remote theme.Tree
	managed        map[string]bool
	nativeBlocked  []string
	nativeOwners   []overlay.MaterializedOwner
	nativeTarget   runstate.Target
	nativeMu       sync.Mutex
}

func choose(dst, src theme.Tree, k string) {
	if f, ok := src[k]; ok {
		dst[k] = f
	} else {
		delete(dst, k)
	}
}
func (w *watcher) build(ctx context.Context) (theme.Build, error) {
	s, err := selectScope(w.s.p, w.s.c, Options{Store: w.s.store, Context: w.s.context})
	if err != nil || s.identity != w.s.identity {
		return theme.Build{}, errors.Join(ErrTargetChanged, err)
	}
	return s.compose(ctx)
}
func (w *watcher) reconcile(ctx context.Context) (Result, theme.Tree, error) {
	s := w.s
	r, in, e := s.plan(ctx, backfill.ActiveDev)
	if e != nil {
		return r, nil, e
	}
	r.RunID = w.runID
	r.Runtime = w.dir
	r.PendingPaths, e = s.pendingUploads(w.o.Preview == "remote")
	if e != nil {
		return r, nil, e
	}
	if len(r.PendingPaths) > 0 {
		return r, nil, fmt.Errorf("%w: unresolved upload at %v, review %s and observe the previous run", errRuntimeUnsettled, r.PendingPaths, r.ReviewFile)
	}
	accepted := false
	review := false
	for _, entry := range r.Plan.Entries {
		if entry.Status == "accepted" {
			accepted = true
		}
		if entry.Status != "unchanged" {
			review = true
		}
	}
	applied := accepted && w.o.Backflow == "apply"
	if applied {
		appliedResult, err := s.apply(ctx, backfill.ActiveDev, r.Plan)
		if err != nil {
			return r, nil, err
		}
		r.Applied = &appliedResult
	}
	current, e := w.build(ctx)
	if e != nil {
		return r, nil, e
	}
	if !applied && current.SourceDigest != r.Plan.Source {
		return r, nil, errors.New("source changed during dev reconciliation; retry")
	}
	if applied {
		if err := backfill.VerifyApplied(r.Plan, current); err != nil {
			return r, nil, errors.Join(errBackfillUnsettled, err)
		}
	}
	w.source = current.SourceDigest
	w.nativeOwners = current.MaterializedOwners()
	desired := theme.Tree{}
	base := maps.Clone(in.Base)
	w.managed = map[string]bool{}
	planEntries := make(map[string]backfill.Entry, len(r.Plan.Entries))
	for _, e := range r.Plan.Entries {
		planEntries[e.Path] = e
	}
	known := maps.Clone(current.Tree)
	maps.Copy(known, w.staged)
	maps.Copy(known, in.Base)
	// Only paths known to the governed runtime may be mirrored from remote.
	// Newly observed ownerless paths stay remote until a reviewed write grants
	// ownership. Shopify never needs these bytes in its upload directory.
	for _, k := range theme.Paths(known) {
		entry := planEntries[k]
		if s.policy.Match(k) {
			continue
		}
		choose(desired, in.Candidate, k)
		switch {
		case equal(current.Tree, in.Candidate, k):
			choose(base, in.Candidate, k)
		case equal(in.Base, in.Candidate, k):
			choose(desired, current.Tree, k)
		case applied && entry.Status == "accepted":
			choose(desired, current.Tree, k)
			choose(base, in.Candidate, k)
		case entry.Status == "unchanged":
			choose(desired, current.Tree, k)
			choose(base, in.Candidate, k)
		}
		w.managed[k] = equal(desired, current.Tree, k)
		if w.o.Preview == "remote" && (entry.Status == "rejected" || entry.Status == "conflict" || entry.Status == "accepted" && !applied) {
			w.managed[k] = false
		}
	}
	for _, entry := range r.Plan.Entries {
		if applied && entry.Status == "accepted" && entry.Delete {
			choose(base, in.Candidate, entry.Path)
		}
	}
	if theme.RawDigest(base) != r.Plan.Base {
		if e = s.bind(ctx, *r.Target, base); e != nil {
			return r, nil, e
		}
	}
	w.remote = in.Candidate
	if review && w.lastReview != r.Plan.Digest && w.o.OnReview != nil {
		w.o.OnReview(r)
	}
	w.lastReview = r.Plan.Digest
	return r, desired, nil
}
func (w *watcher) stage(ctx context.Context, r Result, before, want theme.Tree) error {
	actual := maps.Clone(before)
	deletes := []string{}
	for _, k := range different(before, want) {
		if !equal(before, w.staged, k) && !equal(before, w.remote, k) {
			return fmt.Errorf("runtime has an unconfirmed edit at %s; preserved at %s; %s", k, w.dir, recovery)
		}
		if e := writeManaged(ctx, w.dir, k, before, want); e != nil {
			return e
		}
		if w.o.Preview != "remote" && w.managed[k] {
			if _, keep := want[k]; !keep {
				if _, present := w.remote[k]; present {
					deletes = append(deletes, k)
				}
			}
			if e := w.s.recordSent(*r.Target, w.runID, k, want, w.remote); e != nil {
				return errors.Join(errRuntimeUnsettled, e)
			}
		}
		choose(actual, want, k)
	}
	if len(deletes) > 0 {
		if e := w.deleteManaged(ctx, *r.Target, want, deletes); e != nil {
			return errors.Join(errRuntimeUnsettled, e)
		}
	}
	w.staged = actual
	if w.o.Preview == "remote" {
		return w.uploadRemote(ctx, r, want)
	}
	return nil
}
func (w *watcher) deleteManaged(ctx context.Context, target runstate.Target, want theme.Tree, paths []string) error {
	s := w.s
	latest, err := s.sample(ctx, backfill.ActiveDev)
	if err != nil || latest.Origin.Target == nil || *latest.Origin.Target != target {
		return errors.Join(ErrTargetChanged, err)
	}
	selected := []string{}
	for _, name := range paths {
		if _, exists := latest.Candidate[name]; !exists {
			continue
		}
		if !equal(w.remote, latest.Candidate, name) || s.policy.Match(name) {
			return fmt.Errorf("remote development file changed before deletion: %s", name)
		}
		selected = append(selected, name)
	}
	if len(selected) == 0 {
		return nil
	}
	dir, cleanup, err := theme.TemporaryToolInput(ctx, want)
	if err != nil {
		return err
	}
	defer cleanup()
	pushErr := w.push(ctx, target, dir, selected, latest.Candidate)
	seen, readErr := w.observeUpload(ctx, target)
	if readErr != nil {
		return errors.Join(pushErr, readErr)
	}
	for _, name := range selected {
		if _, exists := seen.Candidate[name]; exists {
			return errors.Join(fmt.Errorf("development deletion is not confirmed: %s", name), pushErr)
		}
	}
	return definitiveUploadError(pushErr)
}

// A write result (including a lost response) and an independent exact-target
// observation are distinct facts for both remote sync and native deletions.
func (w *watcher) push(ctx context.Context, target runstate.Target, dir string, selected []string, before theme.Tree) error {
	s := w.s
	_, pushErr := s.c.PushWithPolicy(ctx, s.sel, dir, target.ID, target.Role, shopify.PushScope{
		Lease: w.lease, Patterns: s.policy.Patterns(), Preserve: s.protectedPaths(before), Selected: selected,
	})
	return pushErr
}

func (w *watcher) observeUpload(ctx context.Context, target runstate.Target) (backfill.Inputs, error) {
	seen, readErr := w.s.sample(ctx, backfill.ActiveDev)
	if readErr == nil && (seen.Origin.Target == nil || *seen.Origin.Target != target) {
		readErr = ErrTargetChanged
	}
	return seen, readErr
}

func definitiveUploadError(pushErr error) error {
	if errors.Is(pushErr, shopify.ErrPushResponse) || errors.Is(pushErr, shopify.ErrTargetRole) ||
		errors.Is(pushErr, shopify.ErrPermission) || errors.Is(pushErr, shopify.ErrAuthentication) {
		return pushErr
	}
	return nil
}

func (s scope) protectedPaths(tree theme.Tree) []string {
	paths := []string{}
	for name := range tree {
		if s.policy.Match(name) {
			paths = append(paths, name)
		}
	}
	slices.Sort(paths)
	return paths
}
