package devworkflow

import (
	"context"
	"os"
	"path/filepath"
	"testing"
	"testing/synctest"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/devsync"
)

func TestNativeRetainsCompletedOwnerDecisionDuringCancellation(t *testing.T) {
	opts, initial := nativeObservationFixture(t)
	const editor = `{"sections":{},"order":[],"value":"saved-at-cancellation"}`
	synctest.Test(t, func(t *testing.T) {
		ctx, cancel := context.WithCancel(t.Context())
		defer cancel()
		frames := 0
		observe := func(_ context.Context, root string) (devsync.Snapshot, error) {
			frames++
			if frames == 2 {
				if err := os.WriteFile(filepath.Join(root, "templates/index.json"), []byte(editor), 0644); err != nil {
					return nil, err
				}
			}
			frame, err := captureSessionJSON(context.Background(), root)
			if frames == 2 {
				cancel()
			}
			return frame, err
		}
		// The start event fills the only slot. The owner decision then completes
		// with cancellation already signalled, before the consumer begins draining.
		events := make(chan WatchEvent, 1)
		done := make(chan error, 1)
		go func() {
			done <- watch(ctx, WatchOptions{
				Options: opts, InitialOwners: initial.RuntimeOwners, RetainEvents: true,
				Interval: 10 * time.Millisecond, Debounce: 10 * time.Millisecond,
			}, events, inputSignature, observe)
		}()
		time.Sleep(20 * time.Millisecond)
		synctest.Wait()
		assertFile(t, filepath.Join(opts.Root, "stores/alpha/templates/index.json"), editor)
		select {
		case err := <-done:
			t.Fatalf("watch stopped before the completed decision was consumed: %v", err)
		default:
		}
		found := false
		for {
			select {
			case event := <-events:
				if event.Type == WatchEventRuntimeJSONApplied && event.SourcePath == "stores/alpha/templates/index.json" {
					found = true
				}
			case err := <-done:
				if err != nil || !found {
					t.Fatalf("completed decision was not retained: found=%v err=%v", found, err)
				}
				return
			}
		}
	})
}

func TestNativeInitialReviewKeepsReadonlySchemaDeletionBlocked(t *testing.T) {
	opts, initial := nativeObservationFixture(t)
	const name = "config/settings_schema.json"
	if err := os.Remove(filepath.Join(initial.RuntimeRoot, name)); err != nil {
		t.Fatal(err)
	}
	synctest.Test(t, func(t *testing.T) {
		ctx, cancel := context.WithCancel(t.Context())
		events := make(chan WatchEvent, 32)
		done := make(chan error, 1)
		go func() {
			done <- Watch(ctx, WatchOptions{
				Options: opts, InitialOwners: initial.RuntimeOwners, InitialBlocked: []string{name},
				Interval: 10 * time.Millisecond, Debounce: 10 * time.Millisecond,
			}, events)
		}()
		defer func() { cancel(); <-done }()
		waitForWatchEvent(t, events, WatchEventStart)
		writeFile(t, filepath.Join(opts.Root, "theme/layout/theme.liquid"), "unrelated source change")
		time.Sleep(100 * time.Millisecond)
		synctest.Wait()
		if _, err := os.Lstat(filepath.Join(initial.RuntimeRoot, name)); !os.IsNotExist(err) {
			t.Fatalf("unreviewed startup deletion was restored from its readonly owner: %v", err)
		}
	})
}
