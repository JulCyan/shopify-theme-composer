package devworkflow

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"testing"
	"testing/synctest"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
)

func nativeObservationFixture(t *testing.T) (Options, runtimeBuildResult) {
	t.Helper()
	project := newFixture(t)
	writeFile(t, filepath.Join(project, "stores", "beta", "templates", "index.json"), `{"store":"beta"}`)
	opts := Options{
		Root: project, Store: "alpha", SessionRuntime: true,
		Out: filepath.Join(project, ".composer", "dev", "alpha", "fixture", "sessions", "native", "theme"),
	}
	initial, err := buildRuntimeWithOwnersContext(t.Context(), opts)
	if err != nil {
		t.Fatal(err)
	}
	return opts, initial
}

func TestNativeEditorGuardOnlyRunsOnChanges(t *testing.T) {
	opts, initial := nativeObservationFixture(t)
	ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
	defer cancel()
	frames := 0
	blocked := errors.New("exclusive write blocked")
	opts.AcquireSourceWrite = func(context.Context) (func(), error) { return nil, blocked }
	err := Watch(ctx, WatchOptions{
		Options: opts, InitialOwners: initial.RuntimeOwners, Interval: 5 * time.Millisecond,
		BeforeObserve: func(context.Context) error {
			frames++
			if frames == 3 {
				writeFile(t, filepath.Join(initial.RuntimeRoot, "templates", "index.json"), `{"editor":true}`)
			}
			return nil
		},
	}, nil)
	if !errors.Is(err, blocked) || frames != 3 {
		t.Fatalf("guard did not intercept the first edit: frames=%d err=%v", frames, err)
	}
}

func TestSourceGuardEndsBeforeNativePublication(t *testing.T) {
	opts, _ := nativeObservationFixture(t)
	acquired, released, published := 0, 0, 0
	opts.AcquireSourceRead = func(context.Context) (func(), error) {
		acquired++
		return func() { released++ }, nil
	}
	opts.BeforePublish = func(context.Context, *overlay.Inspection, string) error {
		published++
		if acquired != 1 || released != 1 {
			t.Fatalf("guard during publication: acquired=%d released=%d", acquired, released)
		}
		return nil
	}
	if _, err := buildRuntimeWithOwnersContext(t.Context(), opts); err != nil || published != 1 {
		t.Fatalf("native publication: published=%d err=%v", published, err)
	}
	opts.Store = "absent"
	if _, err := ResolveRuntimeOwners(opts); err == nil || acquired != 2 || released != 2 {
		t.Fatalf("guard after failed inspection: acquired=%d released=%d err=%v", acquired, released, err)
	}
}

func TestNativeWatchObservesEditorSaveAfterPublication(t *testing.T) {
	for _, cleanupWarning := range []bool{false, true} {
		name := "success"
		if cleanupWarning {
			name = "published_cleanup_warning"
		}
		t.Run(name, func(t *testing.T) {
			opts, initial := nativeObservationFixture(t)
			runtimePath := filepath.Join(initial.RuntimeRoot, "templates", "index.json")
			ownerPath := filepath.Join(opts.Root, "stores", "alpha", "templates", "index.json")
			const editor = `{"sections":{},"order":[],"value":"saved-after-publication"}`
			original := watchBuildRuntime
			injected := false
			watchBuildRuntime = func(ctx context.Context, options Options) (runtimeBuildResult, error) {
				result, err := original(ctx, options)
				if err != nil || injected {
					return result, err
				}
				injected = true
				// The native CLI can finish an Editor download after the publisher
				// commits, before Watch updates its next observation baseline.
				if err := os.WriteFile(runtimePath, []byte(editor), 0o644); err != nil {
					return result, err
				}
				if cleanupWarning {
					err = &overlay.PublishedCleanupError{Cause: errors.New("injected cleanup warning")}
				}
				return result, err
			}
			t.Cleanup(func() { watchBuildRuntime = original })
			synctest.Test(t, func(t *testing.T) {
				ctx, cancel := context.WithCancel(t.Context())
				events := make(chan WatchEvent, 64)
				done := make(chan error, 1)
				go func() {
					done <- Watch(ctx, WatchOptions{
						Options: opts, InitialOwners: initial.RuntimeOwners,
						Interval: 10 * time.Millisecond, Debounce: 10 * time.Millisecond,
					}, events)
				}()
				defer func() {
					cancel()
					if err := <-done; err != nil && !errors.Is(err, context.Canceled) {
						t.Errorf("watch failed: %v", err)
					}
				}()
				waitForWatchEvent(t, events, WatchEventStart)
				writeFile(t, filepath.Join(opts.Root, "theme", "layout", "theme.liquid"), "trigger publication")
				event := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONApplied)
				if event.SourcePath != "stores/alpha/templates/index.json" {
					t.Fatalf("wrong Editor owner: %+v", event)
				}
				assertFile(t, ownerPath, editor)
				assertFile(t, filepath.Join(opts.Root, "stores", "beta", "templates", "index.json"), `{"store":"beta"}`)
			})
		})
	}
}

func TestNativeWatchPreservesEditorSaveBeforePublication(t *testing.T) {
	opts, initial := nativeObservationFixture(t)
	runtimePath := filepath.Join(initial.RuntimeRoot, "templates", "index.json")
	const editor = `{"sections":{},"order":[],"value":"saved-after-watch-frame"}`
	opts.BeforePublish = func(_ context.Context, _ *overlay.Inspection, _ string) error {
		// This is an external native Editor write after Watch observed runtime
		// and froze the build, but before the preserving output transaction.
		return os.WriteFile(runtimePath, []byte(editor), 0o644)
	}
	original := watchBuildRuntime
	t.Cleanup(func() { watchBuildRuntime = original })
	synctest.Test(t, func(t *testing.T) {
		attempted := make(chan struct{}, 1)
		watchBuildRuntime = func(ctx context.Context, options Options) (runtimeBuildResult, error) {
			result, err := original(ctx, options)
			select {
			case attempted <- struct{}{}:
			default:
			}
			return result, err
		}
		ctx, cancel := context.WithCancel(t.Context())
		events := make(chan WatchEvent, 64)
		done := make(chan error, 1)
		go func() {
			done <- Watch(ctx, WatchOptions{
				Options: opts, InitialOwners: initial.RuntimeOwners,
				Interval: 10 * time.Millisecond, Debounce: 10 * time.Millisecond,
			}, events)
		}()
		defer func() { cancel(); <-done }()
		waitForWatchEvent(t, events, WatchEventStart)
		writeFile(t, filepath.Join(opts.Root, "theme", "layout", "theme.liquid"), "trigger publication")
		select {
		case <-attempted:
		case <-time.After(2 * time.Second):
			t.Fatal("publication was not attempted")
		}
		assertFile(t, runtimePath, editor)
		assertFile(t, filepath.Join(opts.Root, "stores", "beta", "templates", "index.json"), `{"store":"beta"}`)
	})
}

func TestNativeReviewKeepsPendingRemoteDeletionBlocked(t *testing.T) {
	opts, initial := nativeObservationFixture(t)
	runtimePath := filepath.Join(initial.RuntimeRoot, "templates", "index.json")
	// Startup readback found a deleted remote document. Plan mode retains its
	// local owner while carrying the unresolved deletion into the watcher.
	if err := os.Remove(runtimePath); err != nil {
		t.Fatal(err)
	}
	synctest.Test(t, func(t *testing.T) {
		ctx, cancel := context.WithCancel(t.Context())
		events := make(chan WatchEvent, 64)
		done := make(chan error, 1)
		go func() {
			done <- Watch(ctx, WatchOptions{
				Options: opts, InitialOwners: initial.RuntimeOwners,
				InitialBlocked: []string{"templates/index.json"}, ReviewRuntime: true,
				Interval: 10 * time.Millisecond, Debounce: 10 * time.Millisecond,
			}, events)
		}()
		defer func() { cancel(); <-done }()
		waitForWatchEvent(t, events, WatchEventStart)
		writeFile(t, filepath.Join(opts.Root, "theme", "layout", "theme.liquid"), "unrelated source edit")
		time.Sleep(100 * time.Millisecond)
		synctest.Wait()
		if _, err := os.Lstat(runtimePath); !os.IsNotExist(err) {
			t.Fatalf("a pending remote deletion was recreated by unrelated source edit: %v", err)
		}
		assertFile(t, filepath.Join(opts.Root, "stores", "alpha", "templates", "index.json"), `{"sections":{},"order":[]}`)
	})
}

func TestNativeInitialConflictKeepsLocalOwnerAfterLaterEditorSave(t *testing.T) {
	opts, _ := nativeObservationFixture(t)
	ownerPath := filepath.Join(opts.Root, "stores", "alpha", "templates", "index.json")
	const local = `{"sections":{},"order":[],"value":"unresolved-local-edit"}`
	writeFile(t, ownerPath, local)
	initial, err := buildRuntimeWithOwnersContext(t.Context(), opts)
	if err != nil {
		t.Fatal(err)
	}
	runtimePath := filepath.Join(initial.RuntimeRoot, "templates", "index.json")
	// Startup reconciliation retained the conflicting remote document in
	// runtime and retained the user's different local document in its owner.
	writeFile(t, runtimePath, `{"sections":{},"order":[],"value":"conflicting-remote-edit"}`)
	synctest.Test(t, func(t *testing.T) {
		ctx, cancel := context.WithCancel(t.Context())
		events := make(chan WatchEvent, 64)
		done := make(chan error, 1)
		go func() {
			done <- Watch(ctx, WatchOptions{
				Options: opts, InitialOwners: initial.RuntimeOwners,
				InitialBlocked: []string{"templates/index.json"},
				Interval:       10 * time.Millisecond, Debounce: 10 * time.Millisecond,
			}, events)
		}()
		defer func() { cancel(); <-done }()
		waitForWatchEvent(t, events, WatchEventStart)
		writeFile(t, runtimePath, `{"sections":{},"order":[],"value":"later-editor-save"}`)
		event := waitForRuntimeJSONDecision(t, events)
		if event.Type != WatchEventRuntimeJSONBlocked {
			t.Fatalf("a later Editor save bypassed the unresolved startup conflict: %+v", event)
		}
		assertFile(t, ownerPath, local)
	})
}
