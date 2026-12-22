package dev

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"net"
	"slices"
	"strings"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/devworkflow"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

const nativeConfirmationTimeout = 90 * time.Second

func (w *watcher) runNative(ctx context.Context, report Result, seed, want theme.Tree, listener net.Listener) (result Result, err error) {
	s := w.s
	result = report
	// Switching transport never retires an old operation. The initial complete
	// observation may acknowledge it; anything left must be reviewed first.
	pending, err := s.pendingUploads(true)
	if err != nil {
		return result, err
	}
	if len(pending) > 0 {
		result.PendingPaths = pending
		return result, fmt.Errorf("%w: observe previous native or explicit uploads at %v before starting the native writer", errRuntimeUnsettled, pending)
	}
	for _, entry := range report.Plan.Entries {
		if s.policy.Match(entry.Path) || entry.Status == "unchanged" || entry.Status == "accepted" && report.Applied != nil {
			continue
		}
		if !strings.HasSuffix(entry.Path, ".json") {
			if _, known := w.managed[entry.Path]; !known {
				continue
			}
			return result, fmt.Errorf("%w: review remote change at %s before starting the native writer", errRuntimeUnsettled, entry.Path)
		}
		w.nativeBlocked = append(w.nativeBlocked, entry.Path)
	}
	// Offline source changes to owned JSON must reach the target before the
	// native CLI's keep-remote reconciliation. Reuse the exact scoped upload
	// transaction once, including its independent readback and unknown outcome.
	var startupJSON []string
	for _, name := range different(w.remote, want) {
		if _, present := want[name]; present && w.managed[name] && strings.HasSuffix(name, ".json") && !s.policy.Match(name) {
			startupJSON = append(startupJSON, name)
		}
	}
	if err = w.uploadSelected(ctx, report, want, startupJSON); err != nil {
		return result, err
	}
	// Match the native preserving publisher: removal from source alone does not
	// delete an existing Development file. Exact-tree builds remain separate.
	initial := maps.Clone(seed)
	maps.Copy(initial, want)
	preview := w.o.Preview
	w.o.Preview = "local"
	err = w.stage(ctx, report, seed, initial)
	w.o.Preview = preview
	if err != nil {
		return result, err
	}
	fresh, err := s.sample(ctx, backfill.ActiveDev)
	if err != nil {
		return result, err
	}
	if fresh.Origin.Target == nil || *fresh.Origin.Target != *report.Target || theme.RawDigest(fresh.Candidate) != theme.RawDigest(w.remote) {
		return result, fmt.Errorf("development theme changed while preparing runtime; %s", recovery)
	}
	initialPending, err := s.pendingUploads(true)
	if err != nil {
		return result, err
	}
	if listener == nil {
		listener, err = net.Listen("tcp", "127.0.0.1:0")
		if err != nil {
			return result, err
		}
		defer listener.Close()
		w.o.Port = listener.Addr().(*net.TCPAddr).Port
	}
	if err = s.recordServer(w.runID, w.o.Port); err != nil {
		return result, err
	}
	child, cancel := context.WithCancel(ctx)
	w.nativeTarget = *report.Target
	events := make(chan devworkflow.WatchEvent, 32)
	watchReady := make(chan struct{})
	nativeReconciled := make(chan struct{})
	watched := make(chan error, 1)
	go func() {
		watched <- w.watchNative(child, func() error {
			// Keep the pre-CLI baseline, but do not publish while keep-remote
			// can still download the initial JSON into this same runtime.
			close(watchReady)
			select {
			case <-nativeReconciled:
				return nil
			case <-child.Done():
				return child.Err()
			}
		}, events)
	}()
	var exited chan struct{}
	var nativeDone chan error
	eventSequence := 0
	ownerApplied := false
	recordEvent := func(event devworkflow.WatchEvent) error {
		ownerApplied = ownerApplied || event.Type == devworkflow.WatchEventRuntimeJSONApplied
		eventSequence++
		body, err := json.Marshal(struct {
			ObservedAt time.Time `json:"observed_at"`
			devworkflow.WatchEvent
		}{time.Now().UTC(), event})
		if err == nil {
			err = w.run.AddEvidence(fmt.Sprintf("runtime/%06d.json", eventSequence), body)
		}
		if err == nil && w.o.OnRuntime != nil {
			w.o.OnRuntime(event)
		}
		return err
	}
	defer func() {
		cancel()
		for watched != nil || exited != nil {
			select {
			case watchErr := <-watched:
				if watchErr != nil && !onlyCanceled(watchErr) {
					err = errors.Join(err, watchErr)
				}
				watched = nil
			case <-exited:
				exited = nil
			case event := <-events:
				err = errors.Join(err, recordEvent(event))
			}
		}
		for len(events) > 0 {
			err = errors.Join(err, recordEvent(<-events))
		}
		if nativeDone != nil {
			if nativeErr := <-nativeDone; nativeErr != nil && !onlyCanceled(nativeErr) {
				err = errors.Join(nativeErr, err)
			}
		}
		// The writer and watcher have stopped while the physical target lease
		// remains held. A fresh readback settles only bytes actually observed;
		// a timeout leaves the witnesses available for the ordinary recovery.
		b, readErr := s.binding()
		if readErr == nil && (len(b.Sent) > 0 || ownerApplied) {
			if errors.Is(err, shopify.ErrAuthentication) || errors.Is(err, shopify.ErrPermission) {
				// The official CLI has explicitly lost its ability to authenticate.
				// Retain witnesses until login is restored instead of starting
				// another non-interactive authentication attempt during shutdown.
				err = errors.Join(err, errRuntimeUnsettled)
				return
			}
			readErr = observeNativeStop(ctx, func(observe context.Context) error {
				seen, readErr := s.sample(observe, backfill.ActiveDev)
				if readErr == nil && result.Ready && ctx.Err() == context.Canceled && onlyCanceled(err) {
					readErr = w.confirmNativeStop(observe, &seen)
				}
				if readErr == nil && ownerApplied {
					readErr = w.confirmNativeOwners(observe, seen)
				}
				return readErr
			})
		}
		if readErr != nil {
			err = errors.Join(err, errRuntimeUnsettled, readErr)
		}
	}()
	select {
	case <-ctx.Done():
		return result, ctx.Err()
	case err = <-watched:
		watched = nil
		return result, err
	case <-watchReady:
	}
	// The runtime JSON baseline now exists before the CLI can reconcile any
	// startup Editor change into the local runtime.
	if err = listener.Close(); err != nil {
		return result, err
	}
	started := make(chan shopify.Links, 1)
	nativeDone = make(chan error, 1)
	exited = make(chan struct{})
	go func() {
		defer close(exited)
		nativeDone <- s.c.Dev(child, s.sel, w.dir, report.Target.ID, shopify.DevOptions{
			Port: w.o.Port, Lease: w.lease, Name: s.name,
			Ready:             func(l shopify.Links) { started <- l },
			ProtectedPatterns: s.policy.Patterns(), PreservePaths: s.protectedPaths(w.remote),
			Warning: func(warning shopify.DevWarning) {
				if warning == shopify.DevWarningAuthentication {
					// Shutdown drains events until this writer exits, preserving the
					// first warning even when it coincides with user cancellation.
					events <- devworkflow.WatchEvent{
						Type: devworkflow.WatchEventWarning, Reason: string(warning),
						Message: "Shopify CLI 仍在运行；本次首次认证诊断不代表同步成功，修改仍待确认。轮询重试由官方 CLI 处理，单文件上传不保证自动重发。",
					}
				}
			},
		})
		cancel()
	}()
	startup, stopStartup := context.WithTimeout(child, nativeConfirmationTimeout)
	defer stopStartup()
	startupDone := startup.Done()
	for {
		select {
		case <-ctx.Done():
			return result, ctx.Err()
		case err = <-nativeDone:
			nativeDone = nil
			return result, err
		case err = <-watched:
			watched = nil
			if err == nil {
				switch {
				case ctx.Err() != nil:
					err = ctx.Err()
				case child.Err() != nil:
					err = child.Err()
				default:
					err = errors.New("native development watcher stopped")
				}
			}
			return result, err
		case links := <-started:
			// Links follow initial JSON reconciliation. Deferred uploads still
			// need the independent confirmation below.
			close(nativeReconciled)
			if len(initialPending) > 0 {
				if err = w.confirmNativeStart(startup, initialPending); err != nil {
					select {
					case nativeErr := <-nativeDone:
						nativeDone = nil
						err = errors.Join(nativeErr, err)
					default:
					}
					return result, err
				}
			}
			startupDone = nil
			stopStartup()
			result.Ready, result.Links = true, links
			if err = w.run.RecordStep(runstate.Step{Name: "dev-ready", Status: runstate.Succeeded}); err != nil {
				return result, err
			}
			if w.o.OnReady != nil {
				w.o.OnReady(result)
			}
		case <-startupDone:
			return result, errors.New("Shopify dev startup was not confirmed")
		case event := <-events:
			if err = recordEvent(event); err != nil {
				return result, err
			}
		}
	}
}

func observeNativeStop(ctx context.Context, observe func(context.Context) error) error {
	// One budget covers target checks, complete readback and local confirmation.
	observation, done := context.WithTimeout(context.WithoutCancel(ctx), nativeConfirmationTimeout)
	defer done()
	if err := observe(observation); err != nil {
		return &stopObservationError{err: err}
	}
	return nil
}

// Called after joining this run's native writer and source watcher, while the
// target lease is still held. The run stays Running until shutdown completes.
func (w *watcher) confirmNativeStop(ctx context.Context, seen *backfill.Inputs) error {
	b, err := w.s.binding()
	if err != nil {
		return err
	}
	if seen.Origin.Target == nil || b.Target != *seen.Origin.Target || b.Target != w.nativeTarget {
		return ErrTargetChanged
	}
	base := maps.Clone(seen.Base)
	retired, err := w.s.settleStopped(ctx, &b, base, seen.Candidate, w.runID)
	if err != nil || !retired {
		return err
	}
	if err = w.s.saveBase(ctx, &b, base); err != nil {
		return err
	}
	seen.Base = base
	seen.Origin.BaseRef = w.s.ref(b.Target.ID, "base", b.Base)
	return nil
}

func (w *watcher) confirmNativeOwners(ctx context.Context, seen backfill.Inputs) error {
	current, err := w.build(ctx)
	if err != nil {
		return err
	}
	b, err := w.s.binding()
	if err != nil {
		return err
	}
	if seen.Origin.Target == nil || b.Target != *seen.Origin.Target {
		return ErrTargetChanged
	}
	base := maps.Clone(seen.Base)
	known := maps.Clone(base)
	maps.Copy(known, current.Tree)
	// A native Editor write is a local owner decision. Advance the recovery
	// anchor only after independent readback agrees with the composed owner;
	// pending or later divergent source content retains its previous anchor.
	for name := range known {
		if !w.s.policy.Match(name) && len(b.Sent[name]) == 0 && equal(current.Tree, seen.Candidate, name) {
			choose(base, seen.Candidate, name)
		}
	}
	if theme.RawDigest(base) == b.Base {
		return nil
	}
	return w.s.saveBase(ctx, &b, base)
}

func (w *watcher) confirmNativeStart(ctx context.Context, initial []string) error {
	pending := slices.Clone(initial)
	for attempt := 1; len(pending) > 0; attempt++ {
		b, seen, readErr := w.observeNativeStart(ctx)
		paths := make(map[string]string, len(pending))
		var waiting, conflicts []string
		for _, name := range pending {
			observed := contentID(seen.Candidate, name)
			switch {
			case readErr != nil:
				paths[name] = "unobserved"
			case slices.ContainsFunc(b.Sent[name], func(v sentVersion) bool { return v.Content == observed }):
				paths[name] = "confirmed"
			case equal(w.remote, seen.Candidate, name):
				// The official dev banner can precede deferred asset uploads.
				// Keep the writer alive and observe again; never send again.
				paths[name] = "preimage"
				waiting = append(waiting, name)
			default:
				paths[name] = "conflict"
				conflicts = append(conflicts, name)
			}
		}
		body, err := json.Marshal(struct {
			Readback string            `json:"readback_snapshot,omitempty"`
			Paths    map[string]string `json:"paths"`
		}{seen.Origin.Cursor, paths})
		if err == nil {
			err = w.run.AddEvidence(fmt.Sprintf("native-start/%06d-readback.json", attempt), body)
		}
		if err != nil || readErr != nil {
			return errors.Join(errRuntimeUnsettled, readErr, err)
		}
		if len(conflicts) > 0 {
			return fmt.Errorf("%w: initial native upload has an independent remote conflict at %v", errRuntimeUnsettled, conflicts)
		}
		pending = waiting
		if len(pending) > 0 {
			timer := time.NewTimer(time.Second)
			select {
			case <-ctx.Done():
				timer.Stop()
				return errors.Join(errRuntimeUnsettled, ctx.Err())
			case <-timer.C:
			}
		}
	}
	return w.run.RecordStep(runstate.Step{Name: "dev-initial-readback", Status: runstate.Succeeded})
}

func (w *watcher) observeNativeStart(ctx context.Context) (binding, backfill.Inputs, error) {
	// Serialize each binding update with publication witnesses, allowing newer
	// source publications between observations of deferred native uploads.
	w.nativeMu.Lock()
	defer w.nativeMu.Unlock()
	b, err := w.s.binding()
	if err != nil {
		return b, backfill.Inputs{}, err
	}
	seen, err := w.s.sample(ctx, backfill.ActiveDev)
	return b, seen, err
}

// The native CLI owns remote transport. This watcher only observes final-path
// runtime JSON and publishes governed local source through the shared workflow.
func (w *watcher) watchNative(ctx context.Context, started func() error, events chan<- devworkflow.WatchEvent) error {
	if w.nativeTarget.ID == "" && w.run.Manifest.Target != nil {
		w.nativeTarget = *w.run.Manifest.Target
	}
	owners := w.nativeOwners
	if owners == nil {
		build, err := w.build(ctx)
		if err != nil {
			return err
		}
		owners = build.MaterializedOwners()
	}
	return devworkflow.Watch(ctx, devworkflow.WatchOptions{
		Options: devworkflow.Options{
			Root: w.s.p.ConfigRoot, Store: w.s.store, Out: w.dir,
			SessionRuntime: true, BeforePublish: w.recordNativePublication,
			AcquireSourceRead: func(ctx context.Context) (func(), error) {
				return backfill.AcquireSourceRead(ctx, w.s.p)
			},
			AcquireSourceWrite: func(ctx context.Context) (func(), error) {
				return backfill.AcquireSourceWrite(ctx, w.s.p)
			},
		},
		InitialOwners: owners, InitialBlocked: w.nativeBlocked, RebuildOnStart: true, RetainEvents: true,
		Interval: w.o.Interval, OnStarted: started,
		BeforeObserve: w.validateNativeScope, ReviewRuntime: w.o.Backflow != "apply",
	}, events)
}

func (w *watcher) validateNativeScope(ctx context.Context) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	s, err := selectScope(w.s.p, w.s.c, Options{Store: w.s.store, Context: w.s.context})
	if err != nil || s.identity != w.s.identity {
		return errors.Join(ErrTargetChanged, err)
	}
	b, err := s.binding()
	if err != nil {
		return err
	}
	if b.Target != w.nativeTarget {
		return ErrTargetChanged
	}
	return nil
}

// Record the frozen publication before it can be observed by the native writer.
// These are pending witnesses, not upload receipts. Only an independent target
// observation may acknowledge them on stop, snapshot or restart.
func (w *watcher) recordNativePublication(ctx context.Context, inspection *overlay.Inspection, root string) error {
	w.nativeMu.Lock()
	defer w.nativeMu.Unlock()
	if err := w.validateNativeScope(ctx); err != nil {
		return err
	}
	before, err := theme.ReadObserved(ctx, root, false)
	if err != nil {
		return err
	}
	want := theme.Tree{}
	for _, f := range inspection.FrozenFiles() {
		mode, err := overlay.GitFileModePermissions(f.Mode)
		if err != nil {
			return err
		}
		want[f.Path] = theme.File{Bytes: f.Bytes, Mode: mode}
	}
	for _, name := range different(before, want) {
		// The preserving publisher never deletes a previous runtime path.
		// Protected and ownerless files are not in the frozen managed output.
		if _, present := want[name]; !present || w.s.policy.Match(name) {
			continue
		}
		if err := w.s.recordSent(w.nativeTarget, w.runID, name, want, w.remote); err != nil {
			return errors.Join(errRuntimeUnsettled, err)
		}
	}
	return nil
}
