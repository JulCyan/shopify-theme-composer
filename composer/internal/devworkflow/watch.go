package devworkflow

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"path/filepath"
	"sort"
	"strings"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/devsync"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themefs"
)

type WatchOptions struct {
	Options       Options
	InitialOwners []overlay.MaterializedOwner
	Interval      time.Duration
	Debounce      time.Duration
	// ReconcileSession hands runtime and source observations to the product
	// transaction boundary. The default in-process source writer is disabled.
	ReconcileSession func(context.Context) error
	// OnStarted runs after inputs and runtime are observed and before the first tick.
	OnStarted      func() error
	RemoteInterval time.Duration
	BeforeObserve  func(context.Context) error
	ReviewRuntime  bool
	InitialBlocked []string
	RebuildOnStart bool
	// RetainEvents requires the caller to drain events through Watch completion.
	// Completed source writes must remain auditable even during cancellation.
	RetainEvents bool
}

type WatchEventType string

const (
	WatchEventStart              WatchEventType = "start"
	WatchEventRebuild            WatchEventType = "rebuild"
	WatchEventWarning            WatchEventType = "warning"
	WatchEventError              WatchEventType = "error"
	WatchEventStop               WatchEventType = "stop"
	WatchEventRuntimeJSONApplied WatchEventType = "runtime-json-applied"
	WatchEventRuntimeJSONNoop    WatchEventType = "runtime-json-noop"
	WatchEventRuntimeJSONBlocked WatchEventType = "runtime-json-blocked"
)

type WatchEvent struct {
	Type        WatchEventType     `json:"type"`
	Message     string             `json:"message,omitempty"`
	RuntimeRoot string             `json:"runtime_root,omitempty"`
	Rebuilds    int                `json:"rebuilds,omitempty"`
	RuntimePath string             `json:"runtime_path,omitempty"`
	SourcePath  string             `json:"source_path,omitempty"`
	ChangeKind  devsync.ChangeKind `json:"change_kind,omitempty"`
	Reason      string             `json:"reason,omitempty"`
}

var watchBuildRuntime = buildRuntimeWithOwnersContext

func Watch(ctx context.Context, opts WatchOptions, events chan<- WatchEvent) error {
	return watch(ctx, opts, events, inputSignature, captureSessionJSON)
}

func watch(ctx context.Context, opts WatchOptions, events chan<- WatchEvent, signatureOf func(Options) (string, error), observe func(context.Context, string) (devsync.Snapshot, error)) error {
	emit, emitDecision := emitWatchEvent, emitRuntimeJSONDecision
	if opts.RetainEvents {
		retain := func(ctx context.Context, events chan<- WatchEvent, event WatchEvent) {
			emitRuntimeJSONDecision(context.WithoutCancel(ctx), events, event)
		}
		emit, emitDecision = retain, retain
	}
	interval := opts.Interval
	if interval <= 0 {
		interval = 500 * time.Millisecond
	}
	debounce := opts.Debounce
	if debounce <= 0 {
		debounce = 300 * time.Millisecond
	}

	projectRoot := opts.Options.Root
	if projectRoot == "" {
		projectRoot = "."
	}
	cfg, err := project.LoadView(projectRoot)
	if err != nil {
		return err
	}
	projectRoot = cfg.Context.ThemeRoot
	opts.Options.Root = cfg.Project.ConfigRoot
	store, ok := cfg.Store(opts.Options.Store)
	if !ok {
		return fmt.Errorf("store %q is not defined in %s", opts.Options.Store, project.ConfigName)
	}
	var runtimeRoot string
	if opts.ReconcileSession == nil && !opts.Options.SessionRuntime {
		runtimeRoot, err = resolveRuntimeRoot(opts.Options)
	} else {
		runtimeRoot, err = resolveSessionRoot(cfg.Context, store.ID, opts.Options.Out)
	}
	if err != nil {
		return err
	}
	owners := materializedOwnerIndex(opts.InitialOwners)
	blockedRuntimePaths := make(map[string]struct{})
	initialBlockedPaths := make(map[string]bool)
	for _, name := range opts.InitialBlocked {
		blockedRuntimePaths[name] = struct{}{}
		initialBlockedPaths[name] = true
	}
	if opts.ReconcileSession == nil && len(owners) == 0 {
		resolved, err := resolveRuntimeOwners(ctx, opts.Options)
		if err != nil {
			return err
		}
		owners = materializedOwnerIndex(resolved)
	}
	capture := devsync.Capture
	applyChange := func(change devsync.Change, owner *overlay.MaterializedOwner) (devsync.Decision, error) {
		review := opts.ReviewRuntime || initialBlockedPaths[change.Path]
		if !review && opts.Options.AcquireSourceWrite != nil {
			release, err := opts.Options.AcquireSourceWrite(ctx)
			if err != nil {
				return devsync.Decision{}, err
			}
			defer release()
		}
		if !review && !store.RemotePolicy.Match(change.Path) && (owner == nil || owner.RuntimeSyncWritable) {
			if err := validateEditorReferences(store, owners, change); err != nil {
				d := devsync.Decision{Status: devsync.StatusBlocked, Reason: "runtime_reference_invalid", Message: err.Error(), RuntimePath: change.Path, ChangeKind: change.Kind, Owner: owner}
				if owner != nil {
					d.SourcePath = owner.SourcePath
				}
				return d, nil
			}
		}
		return watchRuntimeJSONChange(review, projectRoot, store, change, owner), nil
	}
	if opts.ReconcileSession != nil || opts.Options.SessionRuntime {
		capture = func(root string) (devsync.Snapshot, error) { return observe(ctx, root) }
	}
	// A session frame is usable only when both observations complete.
	captureFrame := func(withInputs bool) (devsync.Snapshot, string, error) {
		if opts.BeforeObserve != nil {
			if err := opts.BeforeObserve(ctx); err != nil {
				return nil, "", err
			}
		}
		runtime, err := capture(runtimeRoot)
		if err != nil || !withInputs {
			return runtime, "", err
		}
		signature, err := signatureOf(opts.Options)
		return runtime, signature, err
	}
	timer := time.NewTimer(interval)
	defer timer.Stop()
	var signature string
	var runtimeSnapshot devsync.Snapshot
	for {
		if ctx.Err() != nil {
			return nil
		}
		runtimeSnapshot, signature, err = captureFrame(true)
		if err == nil {
			break
		}
		if opts.ReconcileSession == nil || !errors.Is(err, themefs.ErrObservedFileChanged) {
			return err
		}
		// No complete initial frame exists yet. Keep readiness pending and
		// observe from scratch after one poll, or exit on cancellation.
		timer.Reset(interval)
		select {
		case <-ctx.Done():
			return nil
		case <-timer.C:
		}
	}
	if ctx.Err() != nil {
		return nil
	}
	if opts.OnStarted != nil {
		if err := opts.OnStarted(); err != nil {
			return err
		}
	}
	emit(ctx, events, WatchEvent{Type: WatchEventStart})

	pending := opts.ReconcileSession != nil || opts.RebuildOnStart
	blockedRecheckPending := false
	var deadline time.Time
	var lastRemoteCheck, nextPoll, burstCheck time.Time
	remoteInterval := opts.RemoteInterval
	if remoteInterval <= 0 {
		remoteInterval = 15 * time.Second
	}
	rebuilds := 0
	for {
		wait := interval
		if opts.ReconcileSession != nil {
			if !nextPoll.IsZero() {
				wait = time.Until(nextPoll)
			}
			if !burstCheck.IsZero() {
				wait = min(wait, time.Until(burstCheck))
			}
			switch {
			case pending && !deadline.IsZero():
				wait = min(wait, time.Until(deadline))
			case !pending && !lastRemoteCheck.IsZero():
				wait = min(wait, time.Until(lastRemoteCheck.Add(remoteInterval)))
			}
		}
		timer.Reset(wait)
		select {
		case <-ctx.Done():
			emit(context.Background(), events, WatchEvent{Type: WatchEventStop, Rebuilds: rebuilds})
			return nil
		case <-timer.C:
			if ctx.Err() != nil {
				continue
			}
			currentRuntime, next, err := captureFrame(opts.ReconcileSession != nil)
			if err != nil {
				if opts.ReconcileSession != nil || opts.Options.SessionRuntime {
					if errors.Is(err, themefs.ErrObservedFileChanged) {
						// A save overlapped this scan. Keep the last complete frame;
						// no reconcile or upload has been attempted.
						pending = true
						now := time.Now()
						deadline = now.Add(debounce)
						if burstCheck.IsZero() || !now.Before(nextPoll) {
							nextPoll = now.Add(interval)
						}
						burstCheck = time.Time{}
						continue
					}
					return err
				}
				emit(ctx, events, WatchEvent{Type: WatchEventError, Message: err.Error(), RuntimeRoot: runtimeRoot, Rebuilds: rebuilds})
				continue
			}
			changes := devsync.Diff(runtimeSnapshot, currentRuntime)
			runtimeSnapshot = currentRuntime
			if opts.ReconcileSession != nil {
				now := time.Now()
				// A slow callback may span the next poll. Observe immediately
				// on return, then use a fresh clock for any new quiet period.
				if burstCheck.IsZero() || !now.Before(nextPoll) {
					nextPoll = now.Add(interval)
				}
				burstCheck = time.Time{}
				if next != signature || len(changes) > 0 {
					// Sample once early in a new burst without postponing
					// the regular poll. Every observed edit restarts quiet.
					if !pending || deadline.IsZero() {
						burstCheck = now.Add(50 * time.Millisecond)
					}
					signature = next
					pending = true
					deadline = now.Add(debounce)
				}
				if now.Before(deadline) || !pending && now.Sub(lastRemoteCheck) < remoteInterval {
					continue
				}
				if err := opts.ReconcileSession(ctx); err != nil {
					return err
				}
				// Keep the pre-callback frame. A later frame may contain an
				// independent runtime edit while the product applied its batch.
				pending = false
				lastRemoteCheck = time.Now()
				continue
			}
			for _, change := range changes {
				owner, found := owners[change.Path]
				var ownerPtr *overlay.MaterializedOwner
				if found {
					ownerCopy := owner
					ownerPtr = &ownerCopy
				}
				decision, err := applyChange(change, ownerPtr)
				if err != nil {
					return err
				}
				emitDecision(ctx, events, watchEventFromDecision(decision, runtimeRoot, rebuilds))
				switch decision.Status {
				case devsync.StatusBlocked:
					blockedRuntimePaths[change.Path] = struct{}{}
				case devsync.StatusApplied, devsync.StatusNoop:
					delete(blockedRuntimePaths, change.Path)
				}
				if decision.Status == devsync.StatusApplied && change.Kind == devsync.ChangeDelete {
					delete(owners, change.Path)
				} else if decision.Status != devsync.StatusBlocked && decision.Owner != nil {
					updatedOwner := *decision.Owner
					if decision.SourceSHA256 != "" {
						updatedOwner.SourceSHA256 = decision.SourceSHA256
					}
					owners[change.Path] = updatedOwner
				}
			}

			next, err = signatureOf(opts.Options)
			if err != nil {
				emit(ctx, events, WatchEvent{Type: WatchEventError, Message: err.Error(), Rebuilds: rebuilds})
				continue
			}
			now := time.Now()
			if next != signature {
				signature = next
				pending = true
				blockedRecheckPending = true
				deadline = now.Add(debounce)
			}
			if pending && !now.Before(deadline) {
				if len(blockedRuntimePaths) > 0 {
					if blockedRecheckPending {
						var refreshedOwners map[string]overlay.MaterializedOwner
						refreshedOwnersLoaded := false
						paths := make([]string, 0, len(blockedRuntimePaths))
						for path := range blockedRuntimePaths {
							paths = append(paths, path)
						}
						sort.Strings(paths)
						for _, path := range paths {
							runtimeFile, exists := currentRuntime[path]
							if !exists {
								// An absent managed file can be a pending Editor
								// deletion. Rebuilding it would undo that decision.
								if owner, managed := owners[path]; managed && (opts.ReviewRuntime || initialBlockedPaths[path] || owner.RuntimeSyncWritable) {
									if !refreshedOwnersLoaded {
										resolved, resolveErr := resolveRuntimeOwners(ctx, opts.Options)
										if resolveErr != nil {
											emit(ctx, events, WatchEvent{Type: WatchEventError, Message: resolveErr.Error(), Rebuilds: rebuilds})
										} else {
											refreshedOwners = materializedOwnerIndex(resolved)
										}
										refreshedOwnersLoaded = true
									}
									if _, remains := refreshedOwners[path]; remains || refreshedOwners == nil {
										continue
									}
									delete(owners, path)
								}
								delete(blockedRuntimePaths, path)
								continue
							}
							owner, found := owners[path]
							refreshedOwner := false
							var ownerPtr *overlay.MaterializedOwner
							if found {
								ownerCopy := owner
								ownerPtr = &ownerCopy
							} else {
								if !refreshedOwnersLoaded {
									resolved, resolveErr := resolveRuntimeOwners(ctx, opts.Options)
									if resolveErr != nil {
										emit(ctx, events, WatchEvent{Type: WatchEventError, Message: resolveErr.Error(), Rebuilds: rebuilds})
									} else {
										refreshedOwners = materializedOwnerIndex(resolved)
									}
									refreshedOwnersLoaded = true
								}
								if resolvedOwner, ok := refreshedOwners[path]; ok {
									owner = resolvedOwner
									refreshedOwner = true
									ownerCopy := resolvedOwner
									ownerCopy.RuntimeSyncWritable = false
									ownerCopy.BlockedReason = "source_changed_since_materialization"
									ownerPtr = &ownerCopy
								}
							}
							runtimeCopy := runtimeFile
							decision, err := applyChange(devsync.Change{
								Kind: devsync.ChangeModify, Path: path, After: &runtimeCopy,
							}, ownerPtr)
							if err != nil {
								return err
							}
							if decision.Status == devsync.StatusBlocked {
								continue
							}
							delete(blockedRuntimePaths, path)
							emitDecision(ctx, events, watchEventFromDecision(decision, runtimeRoot, rebuilds))
							if refreshedOwner {
								owners[path] = owner
							} else if decision.Owner != nil {
								updatedOwner := *decision.Owner
								if decision.SourceSHA256 != "" {
									updatedOwner.SourceSHA256 = decision.SourceSHA256
								}
								owners[path] = updatedOwner
							}
						}
						blockedRecheckPending = false
					}
					if len(blockedRuntimePaths) > 0 {
						continue
					}
				}
				buildOptions := opts.Options
				buildOptions.observedJSON = make(map[string]string, len(currentRuntime))
				for name, file := range currentRuntime {
					buildOptions.observedJSON[name] = file.SHA256
				}
				build, err := watchBuildRuntime(ctx, buildOptions)
				if err != nil {
					var cleanupErr *overlay.PublishedCleanupError
					if errors.As(err, &cleanupErr) {
						rebuilds++
						if len(build.RuntimeOwners) > 0 {
							owners = materializedOwnerIndex(build.RuntimeOwners)
						}
						if build.RuntimeRoot != "" {
							runtimeRoot = build.RuntimeRoot
						}
						advancePublishedJSON(runtimeSnapshot, build.PublishedJSON)
						emit(ctx, events, WatchEvent{Type: WatchEventWarning, Message: err.Error(), RuntimeRoot: runtimeRoot, Rebuilds: rebuilds})
						pending = false
						continue
					}
					emit(ctx, events, WatchEvent{Type: WatchEventError, Message: err.Error(), Rebuilds: rebuilds})
					if stopWatcherAfterMaterializeError(err) {
						return err
					}
					continue
				}
				rebuilds++
				pending = false
				runtimeRoot = build.RuntimeRoot
				owners = materializedOwnerIndex(build.RuntimeOwners)
				advancePublishedJSON(runtimeSnapshot, build.PublishedJSON)
				emit(ctx, events, WatchEvent{
					Type:        WatchEventRebuild,
					RuntimeRoot: runtimeRoot,
					Rebuilds:    rebuilds,
				})
			}
		}
	}
}

func advancePublishedJSON(observed, published devsync.Snapshot) {
	for name, file := range published {
		observed[name] = file
	}
}

// The Shopify subprocess can maintain hidden metadata in the runtime.
// Observe only actual theme files in the product's isolated session.
func captureSessionJSON(ctx context.Context, root string) (devsync.Snapshot, error) {
	tree, err := theme.ReadObservedJSON(ctx, root)
	if err != nil {
		return nil, err
	}
	snapshot := make(devsync.Snapshot)
	for name, file := range tree {
		snapshot[name] = devsync.RuntimeJSONFile{Path: name, SHA256: theme.FileDigest(file.Bytes), Bytes: file.Bytes}
	}
	return snapshot, nil
}

// Use the published owner set under the source lease. Only sibling JSON
// files can inherit from the edit. Never treat another pending runtime
// change as already accepted, or start a new build during cancellation.
func validateEditorReferences(store project.StoreView, owners map[string]overlay.MaterializedOwner, change devsync.Change) error {
	if change.Path != "config/settings_data.json" && !strings.HasPrefix(change.Path, "templates/") && !strings.HasPrefix(change.Path, "sections/") {
		return nil
	}
	selected := theme.Tree{}
	if change.Kind != devsync.ChangeDelete {
		if change.After == nil {
			return nil
		}
		data, err := shopifyjson.SourceBytes(change.After.Bytes)
		if err != nil {
			return nil
		} // devsync reports malformed runtime JSON separately.
		selected[change.Path] = theme.File{Bytes: data}
	}
	dir := filepath.Dir(change.Path)
	for name, owner := range owners {
		if name == change.Path {
			continue
		}
		switch {
		case strings.HasSuffix(name, ".liquid"):
			selected[name] = theme.File{}
		case dir != "config" && strings.HasSuffix(name, ".json") && filepath.Dir(name) == dir:
			body, err := fsutil.ReadFile(store.Context.RepoRoot, owner.SourcePath)
			if err != nil {
				return fmt.Errorf("%s: cannot confirm selected reference", name)
			}
			selected[name] = theme.File{Bytes: body}
		}
	}
	if err := theme.ValidateReferences(selected); err != nil {
		return err
	}
	if dir == "config" {
		return nil
	}
	var current []byte
	if owner, ok := owners[change.Path]; ok {
		var err error
		current, err = fsutil.ReadFile(store.Context.RepoRoot, owner.SourcePath)
		if err != nil {
			return fmt.Errorf("%s: cannot confirm current reference", change.Path)
		}
	}
	if !selected.UnchangedInheritedApps(change.Path, current, selected[change.Path].Bytes) {
		return fmt.Errorf("%s: 继承的 app-owned 节点变化需审阅", change.Path)
	}
	return nil
}

func applyRuntimeJSONChange(projectRoot string, store project.StoreView, change devsync.Change, owner *overlay.MaterializedOwner) devsync.Decision {
	if owner != nil {
		return devsync.Apply(store.Context, change, owner)
	}
	classification := backfill.ClassifyRuntimePath(change.Path, store.OverlayPath, store.RemotePolicy)
	if classification.IsRemoteOwnedPreserve() && change.Kind != devsync.ChangeDelete {
		return devsync.Decision{
			Status:      devsync.StatusNoop,
			RuntimePath: change.Path,
			ChangeKind:  change.Kind,
			Reason:      "remote_owned_runtime_preserved",
		}
	}
	if sourcePath, accepted := classification.AcceptedStoreJSONTarget(); accepted && change.Kind != devsync.ChangeDelete {
		repoPath, err := store.Context.RepoPath(sourcePath)
		if err != nil {
			return devsync.Decision{Status: devsync.StatusBlocked, Reason: "owner_source_path_invalid", RuntimePath: change.Path, ChangeKind: change.Kind}
		}
		return devsync.ApplyOwnerlessStoreJSON(store.Context, change, repoPath)
	}
	return devsync.Apply(store.Context, change, nil)
}

func watchRuntimeJSONChange(review bool, root string, store project.StoreView, change devsync.Change, owner *overlay.MaterializedOwner) devsync.Decision {
	if review && !store.RemotePolicy.Match(change.Path) {
		return devsync.Decision{Status: devsync.StatusBlocked, RuntimePath: change.Path, ChangeKind: change.Kind, Reason: "backflow_review_required", Owner: owner}
	}
	return applyRuntimeJSONChange(root, store, change, owner)
}

func watchEventFromDecision(decision devsync.Decision, runtimeRoot string, rebuilds int) WatchEvent {
	eventType := WatchEventRuntimeJSONBlocked
	switch decision.Status {
	case devsync.StatusApplied:
		eventType = WatchEventRuntimeJSONApplied
	case devsync.StatusNoop:
		eventType = WatchEventRuntimeJSONNoop
	}
	return WatchEvent{
		Type: eventType, RuntimeRoot: runtimeRoot, Rebuilds: rebuilds,
		RuntimePath: decision.RuntimePath, SourcePath: decision.SourcePath,
		ChangeKind: decision.ChangeKind, Reason: decision.Reason, Message: decision.Message,
	}
}

func materializedOwnerIndex(owners []overlay.MaterializedOwner) map[string]overlay.MaterializedOwner {
	index := make(map[string]overlay.MaterializedOwner, len(owners))
	for _, owner := range owners {
		index[owner.RuntimePath] = owner
	}
	return index
}

func stopWatcherAfterMaterializeError(err error) bool {
	var rollbackErr *overlay.RollbackFailedError
	var publicationErr *publicationObserverError
	return errors.As(err, &rollbackErr) || errors.As(err, &publicationErr)
}

func emitWatchEvent(ctx context.Context, events chan<- WatchEvent, event WatchEvent) {
	if events == nil {
		return
	}
	select {
	case events <- event:
	case <-ctx.Done():
	default:
	}
}

func emitRuntimeJSONDecision(ctx context.Context, events chan<- WatchEvent, event WatchEvent) {
	if events == nil {
		return
	}
	select {
	case events <- event:
	case <-ctx.Done():
	}
}

func inputSignature(opts Options) (string, error) {
	return inputSignatureWithWalk(opts, filepath.WalkDir)
}

func inputSignatureWithWalk(opts Options, walk func(string, fs.WalkDirFunc) error) (string, error) {
	root := opts.Root
	if root == "" {
		root = "."
	}
	cfg, err := project.LoadView(root)
	if err != nil {
		return "", err
	}
	root = cfg.Context.ThemeRoot
	opts.Root = root
	store, ok := cfg.Store(opts.Store)
	if !ok {
		return "", fmt.Errorf("store %q is not defined in %s", opts.Store, project.ConfigName)
	}

	var builder strings.Builder
	for _, required := range []string{cfg.Context.SourceDir, "overlays"} {
		if err := appendTreeSignature(&builder, filepath.Join(root, required), false, walk); err != nil {
			return "", err
		}
	}
	// Git omits empty directories. The selected store layer can first appear
	// when the Editor backflow or the theme author adds a store-specific file.
	if err := appendTreeSignature(&builder, filepath.Join(root, store.OverlayPath), true, walk); err != nil {
		return "", err
	}
	return builder.String(), nil
}

func appendTreeSignature(builder *strings.Builder, root string, allowMissingRoot bool, walk func(string, fs.WalkDirFunc) error) error {
	return walk(root, func(path string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			if allowMissingRoot && path == root && entry == nil && errors.Is(walkErr, fs.ErrNotExist) {
				return nil
			}
			if (path != root || allowMissingRoot) && errors.Is(walkErr, fs.ErrNotExist) {
				return fmt.Errorf("%w: %s", themefs.ErrObservedFileChanged, path)
			}
			return walkErr
		}
		if entry.Type()&fs.ModeSymlink != 0 {
			return fmt.Errorf("symbolic link in theme input: %s", path)
		}
		if path == root && !entry.IsDir() {
			return fmt.Errorf("theme input root must be a directory: %s", root)
		}
		rel, err := filepath.Rel(root, path)
		if err != nil {
			return err
		}
		if rel == "." || entry.IsDir() {
			return nil
		}
		info, err := entry.Info()
		if errors.Is(err, fs.ErrNotExist) {
			return fmt.Errorf("%w: %s", themefs.ErrObservedFileChanged, path)
		}
		if err != nil {
			return err
		}
		if info.Mode()&fs.ModeSymlink != 0 {
			return fmt.Errorf("symbolic link in theme input: %s", path)
		}
		builder.WriteString(filepath.ToSlash(root))
		builder.WriteString("/")
		builder.WriteString(filepath.ToSlash(rel))
		builder.WriteString("|")
		builder.WriteString(fmt.Sprint(info.Size()))
		builder.WriteString("|")
		builder.WriteString(fmt.Sprint(info.ModTime().UnixNano()))
		builder.WriteString("\n")
		return nil
	})
}
