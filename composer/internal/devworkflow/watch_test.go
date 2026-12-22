package devworkflow

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/devsync"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
)

func TestWatchRebuildsRuntimeWhenSourceChanges(t *testing.T) {
	project := newFixture(t)
	buildInitialRuntime(t, project)
	_, err := inspectWatchFixture(project)
	if err != nil {
		t.Fatalf("inspect runtime owners: %v", err)
	}

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	events := make(chan WatchEvent, 8)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:  Options{Root: project, Store: "alpha"},
			Interval: 10 * time.Millisecond,
			Debounce: 10 * time.Millisecond,
		}, events)
	}()

	waitForWatchEvent(t, events, WatchEventStart)
	writeFile(t, filepath.Join(project, "theme", "layout", "theme.liquid"), "source changed")

	deadline := time.After(2 * time.Second)
	for {
		select {
		case event := <-events:
			if event.Type == WatchEventRebuild {
				assertFile(t, filepath.Join(project, ".composer", "runtime", "alpha", "layout", "theme.liquid"), "source changed")
				cancel()
				if err := <-done; err != nil {
					t.Fatalf("Watch returned error: %v", err)
				}
				return
			}
			if event.Type == WatchEventError {
				t.Fatalf("Watch emitted error: %s", event.Message)
			}
		case <-deadline:
			cancel()
			t.Fatal("timed out waiting for rebuild event")
		}
	}
}

func TestWatchAppliesRuntimeJSONToMaterializedOwnerAndConverges(t *testing.T) {
	project := newFixture(t)
	buildInitialRuntime(t, project)
	plan, err := inspectWatchFixture(project)
	if err != nil {
		t.Fatalf("inspect runtime owners: %v", err)
	}
	if len(plan.RuntimeOwners) == 0 {
		t.Fatal("Prepare returned no runtime owners")
	}

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	events := make(chan WatchEvent, 32)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:       Options{Root: project, Store: "alpha"},
			InitialOwners: plan.RuntimeOwners,
			Interval:      10 * time.Millisecond,
			Debounce:      10 * time.Millisecond,
		}, events)
	}()
	waitForWatchEvent(t, events, WatchEventStart)
	runtimePath := filepath.Join(project, ".composer", "runtime", "alpha", "templates", "index.json")
	sourcePath := filepath.Join(project, "stores", "alpha", "templates", "index.json")
	remote := "{\n  \"sections\": {\"main\": {\"type\": \"hero\"}},\n  \"order\": [\"main\"]\n}\n"
	writeFile(t, runtimePath, remote)

	event := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONApplied)
	if event.RuntimePath != "templates/index.json" || event.SourcePath != "stores/alpha/templates/index.json" || event.ChangeKind != "modify" || event.Reason != "source_updated" {
		t.Fatalf("runtime JSON event = %+v", event)
	}
	assertFile(t, sourcePath, remote)

	deadline := time.After(300 * time.Millisecond)
	for {
		select {
		case event := <-events:
			if event.Type == WatchEventRuntimeJSONApplied {
				t.Fatalf("runtime JSON applied more than once: %+v", event)
			}
		case <-deadline:
			cancel()
			if err := <-done; err != nil {
				t.Fatalf("Watch returned error: %v", err)
			}
			return
		}
	}
}

func TestWatchAcceptsConsecutiveShopifyHeaderJSONBeforeRebuild(t *testing.T) {
	project := newFixture(t)
	buildInitialRuntime(t, project)
	plan, err := inspectWatchFixture(project)
	if err != nil {
		t.Fatalf("inspect runtime owners: %v", err)
	}

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	events := make(chan WatchEvent, 32)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:       Options{Root: project, Store: "alpha"},
			InitialOwners: plan.RuntimeOwners,
			Interval:      10 * time.Millisecond,
			Debounce:      500 * time.Millisecond,
		}, events)
	}()
	waitForWatchEvent(t, events, WatchEventStart)

	runtimePath := filepath.Join(plan.RuntimeRoot, "templates", "index.json")
	sourcePath := filepath.Join(project, "stores", "alpha", "templates", "index.json")
	header := "/*\n * ------------------------------------------------------------\n * IMPORTANT: The contents of this file are auto-generated.\n * ------------------------------------------------------------\n */\n"
	firstBody := "{\n  \"sections\": {}, \"order\": [], \"value\": \"first\"\n}\n"
	secondBody := "{\n  \"sections\": {}, \"order\": [], \"value\": \"second\"\n}\n"

	writeFile(t, runtimePath, header+firstBody)
	if event := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONApplied); event.Reason != "source_updated" {
		t.Fatalf("first runtime JSON event = %+v", event)
	}
	assertFile(t, sourcePath, firstBody)

	writeFile(t, runtimePath, header+secondBody)
	if event := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONApplied); event.Reason != "source_updated" {
		t.Fatalf("second runtime JSON event = %+v", event)
	}
	assertFile(t, sourcePath, secondBody)

	cancel()
	if err := <-done; err != nil {
		t.Fatalf("Watch returned error: %v", err)
	}
}

func TestWatchProcessesRuntimeJSONBeforeConcurrentSourceRebuild(t *testing.T) {
	project := newFixture(t)
	buildInitialRuntime(t, project)
	plan, err := inspectWatchFixture(project)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	events := make(chan WatchEvent, 32)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:       Options{Root: project, Store: "alpha"},
			InitialOwners: plan.RuntimeOwners,
			Interval:      20 * time.Millisecond,
			Debounce:      20 * time.Millisecond,
		}, events)
	}()
	waitForWatchEvent(t, events, WatchEventStart)
	sourcePath := filepath.Join(project, "stores", "alpha", "templates", "index.json")
	runtimePath := filepath.Join(project, ".composer", "runtime", "alpha", "templates", "index.json")
	local := `{"sections":{},"order":[],"local":true}`
	writeFile(t, sourcePath, local)
	writeFile(t, runtimePath, `{"sections":{},"order":[],"remote":true}`)

	event := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONBlocked)
	if event.Reason != "source_changed_since_materialization" || event.RuntimePath != "templates/index.json" {
		t.Fatalf("blocked event = %+v", event)
	}
	assertFile(t, sourcePath, local)
	deadline := time.After(100 * time.Millisecond)
	waiting := true
	for waiting {
		select {
		case event := <-events:
			if event.Type == WatchEventRebuild {
				t.Fatalf("watcher rebuilt over unresolved runtime JSON: %+v", event)
			}
		case <-deadline:
			assertFile(t, runtimePath, `{"sections":{},"order":[],"remote":true}`)
			waiting = false
		}
	}
	writeFile(t, runtimePath, local)
	if event := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONNoop); event.Reason != "bytes_equal" {
		t.Fatalf("resolved runtime JSON event = %+v", event)
	}
	waitForWatchEvent(t, events, WatchEventRebuild)
	assertFile(t, runtimePath, local)
	cancel()
	if err := <-done; err != nil {
		t.Fatalf("Watch returned error: %v", err)
	}
}

func TestWatchRechecksBlockedRuntimeAfterSourceMatchesRuntime(t *testing.T) {
	project := newFixture(t)
	buildInitialRuntime(t, project)
	plan, err := inspectWatchFixture(project)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	events := make(chan WatchEvent, 32)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:       Options{Root: project, Store: "alpha"},
			InitialOwners: plan.RuntimeOwners,
			Interval:      20 * time.Millisecond,
			Debounce:      20 * time.Millisecond,
		}, events)
	}()
	waitForWatchEvent(t, events, WatchEventStart)

	sourcePath := filepath.Join(project, "stores", "alpha", "templates", "index.json")
	runtimePath := filepath.Join(plan.RuntimeRoot, "templates", "index.json")
	writeFile(t, sourcePath, `{"sections":{},"order":[],"local":true}`)
	writeFile(t, runtimePath, `{"sections":{},"order":[],"remote":true}`)
	blocked := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONBlocked)
	if blocked.Reason != "source_changed_since_materialization" {
		t.Fatalf("blocked event = %+v", blocked)
	}

	writeFile(t, sourcePath, `{"sections":{},"order":[],"remote":true}`)
	waitForWatchEvent(t, events, WatchEventRebuild)
	assertFile(t, runtimePath, `{"sections":{},"order":[],"remote":true}`)
	cancel()
	if err := <-done; err != nil {
		t.Fatalf("Watch returned error: %v", err)
	}
}

func TestWatchRechecksOwnerlessAcceptedRuntimeAfterConflictingSourceRemoved(t *testing.T) {
	project := newFixture(t)
	buildInitialRuntime(t, project)
	plan, err := inspectWatchFixture(project)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	events := make(chan WatchEvent, 32)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:       Options{Root: project, Store: "alpha"},
			InitialOwners: plan.RuntimeOwners,
			Interval:      10 * time.Millisecond,
			Debounce:      500 * time.Millisecond,
		}, events)
	}()
	waitForWatchEvent(t, events, WatchEventStart)

	sourcePath := filepath.Join(project, "stores", "alpha", "templates", "new-template.json")
	runtimePath := filepath.Join(plan.RuntimeRoot, "templates", "new-template.json")
	const runtimeBody = `{"sections":{},"order":[],"remote":true}`
	writeFile(t, sourcePath, `{"sections":{},"order":[],"local":true}`)
	time.Sleep(50 * time.Millisecond)
	writeFile(t, runtimePath, runtimeBody)
	blocked := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONBlocked)
	if blocked.RuntimePath != "templates/new-template.json" || blocked.Reason != "source_changed_since_materialization" {
		t.Fatalf("blocked event = %+v", blocked)
	}

	if err := os.Remove(sourcePath); err != nil {
		t.Fatal(err)
	}
	applied := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONApplied)
	if applied.RuntimePath != "templates/new-template.json" || applied.SourcePath != "stores/alpha/templates/new-template.json" || applied.Reason != "source_created" {
		t.Fatalf("rechecked runtime JSON event = %+v", applied)
	}
	waitForWatchEvent(t, events, WatchEventRebuild)
	assertFile(t, sourcePath, runtimeBody)
	assertFile(t, runtimePath, runtimeBody)
	cancel()
	if err := <-done; err != nil {
		t.Fatalf("Watch returned error: %v", err)
	}
}

func TestWatchClearsBlockedRuntimeDeleteBeforeSourceRebuild(t *testing.T) {
	project := newFixture(t)
	buildInitialRuntime(t, project)
	plan, err := inspectWatchFixture(project)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	events := make(chan WatchEvent, 32)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:       Options{Root: project, Store: "alpha"},
			InitialOwners: plan.RuntimeOwners,
			Interval:      20 * time.Millisecond,
			Debounce:      20 * time.Millisecond,
		}, events)
	}()
	waitForWatchEvent(t, events, WatchEventStart)

	runtimePath := filepath.Join(plan.RuntimeRoot, "config", "settings_schema.json")
	sourcePath := filepath.Join(project, "theme", "config", "settings_schema.json")
	wantRuntime := string(readFile(t, sourcePath))
	if err := os.Remove(runtimePath); err != nil {
		t.Fatal(err)
	}
	blocked := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONBlocked)
	if blocked.RuntimePath != "config/settings_schema.json" || blocked.ChangeKind != devsync.ChangeDelete {
		t.Fatalf("blocked delete event = %+v", blocked)
	}

	writeFile(t, filepath.Join(project, "theme", "layout", "theme.liquid"), "source after blocked runtime delete")
	waitForWatchEvent(t, events, WatchEventRebuild)
	assertFile(t, runtimePath, wantRuntime)
	cancel()
	if err := <-done; err != nil {
		t.Fatalf("Watch returned error: %v", err)
	}
}

func TestWatchReportsInvalidAndGovernedRuntimeJSONWithoutChangingSource(t *testing.T) {
	tests := []struct {
		name        string
		runtimePath string
		sourcePath  string
		remote      string
		wantReason  string
	}{
		{
			name:        "missing section",
			runtimePath: "templates/index.json", sourcePath: "stores/alpha/templates/index.json",
			remote: `{"sections":{"a":{"type":"absent"}},"order":["a"]}`, wantReason: "runtime_reference_invalid",
		},
		{
			name:        "missing block",
			runtimePath: "templates/index.json", sourcePath: "stores/alpha/templates/index.json",
			remote: `{"sections":{"a":{"type":"hero","block_order":["lost"]}},"order":["a"]}`, wantReason: "runtime_reference_invalid",
		},
		{
			name:        "inherited app",
			runtimePath: "templates/index.context.ca.json", sourcePath: "stores/alpha/templates/index.context.ca.json",
			remote: `{"parent":"index.json","sections":{"s":{"blocks":{"badge":{"settings":{"title":"new"}}}}}}`, wantReason: "runtime_reference_invalid",
		},
		{
			name:        "missing saved block",
			runtimePath: "config/settings_data.json", sourcePath: "stores/alpha/config/settings_data.json",
			remote: `{"current":{"sections":{"header":{"block_order":["missing"]}}}}`, wantReason: "runtime_reference_invalid",
		},
		{
			name:        "invalid store JSON",
			runtimePath: "templates/index.json",
			sourcePath:  "stores/alpha/templates/index.json",
			remote:      `{"broken":`,
			wantReason:  "runtime_json_invalid",
		},
		{
			name:        "source owner requires review",
			runtimePath: "config/settings_schema.json",
			sourcePath:  "theme/config/settings_schema.json",
			remote:      `[{"name":"remote"}]`,
			wantReason:  "source_owner_requires_review",
		},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			project := newFixture(t)
			writeFile(t, filepath.Join(project, "stores/alpha/config/settings_data.json"), `{"current":{}}`)
			if test.runtimePath == "templates/index.context.ca.json" {
				writeFile(t, filepath.Join(project, "stores/alpha/templates/index.json"), `{"sections":{"s":{"type":"hero","blocks":{"badge":{"type":"@app"}},"block_order":["badge"]}},"order":["s"]}`)
				writeFile(t, filepath.Join(project, test.sourcePath), `{"parent":"index.json","sections":{}}`)
			}
			buildInitialRuntime(t, project)
			plan, err := inspectWatchFixture(project)
			if err != nil {
				t.Fatal(err)
			}
			ctx, cancel := context.WithCancel(context.Background())
			events := make(chan WatchEvent, 16)
			done := make(chan error, 1)
			go func() {
				done <- Watch(ctx, WatchOptions{
					Options:       Options{Root: project, Store: "alpha"},
					InitialOwners: plan.RuntimeOwners,
					Interval:      10 * time.Millisecond,
					Debounce:      10 * time.Millisecond,
				}, events)
			}()
			waitForWatchEvent(t, events, WatchEventStart)
			source := filepath.Join(project, filepath.FromSlash(test.sourcePath))
			before := string(readFile(t, source))
			writeFile(t, filepath.Join(plan.RuntimeRoot, filepath.FromSlash(test.runtimePath)), test.remote)
			event := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONBlocked)
			if event.Reason != test.wantReason || event.SourcePath != test.sourcePath {
				t.Fatalf("blocked event = %+v", event)
			}
			assertFile(t, source, before)
			cancel()
			if err := <-done; err != nil {
				t.Fatalf("Watch returned error: %v", err)
			}
		})
	}
}

func TestWatchAdoptsOwnerlessAcceptedRuntimeJSONAndKeepsOwner(t *testing.T) {
	project := newFixture(t)
	buildInitialRuntime(t, project)
	plan, err := inspectWatchFixture(project)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	events := make(chan WatchEvent, 16)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:       Options{Root: project, Store: "alpha"},
			InitialOwners: plan.RuntimeOwners,
			Interval:      10 * time.Millisecond,
			Debounce:      10 * time.Millisecond,
		}, events)
	}()
	waitForWatchEvent(t, events, WatchEventStart)
	const firstBody = `{"sections":{},"order":[]}`
	const secondBody = `{"sections":{"hero":{"type":"hero"}},"order":["hero"]}`
	runtimePath := filepath.Join(plan.RuntimeRoot, "templates", "new-template.json")
	sourcePath := filepath.Join(project, "stores", "alpha", "templates", "new-template.json")
	writeFile(t, runtimePath, firstBody)
	event := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONApplied)
	if event.RuntimePath != "templates/new-template.json" || event.ChangeKind != devsync.ChangeCreate || event.Reason != "source_created" || event.SourcePath != "stores/alpha/templates/new-template.json" {
		t.Fatalf("created runtime JSON event = %+v", event)
	}
	assertFile(t, sourcePath, firstBody)

	writeFile(t, runtimePath, secondBody)
	event = waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONApplied)
	if event.RuntimePath != "templates/new-template.json" || event.ChangeKind != devsync.ChangeModify || event.Reason != "source_updated" || event.SourcePath != "stores/alpha/templates/new-template.json" {
		t.Fatalf("second runtime JSON event = %+v", event)
	}
	assertFile(t, sourcePath, secondBody)
	waitForWatchEvent(t, events, WatchEventRebuild)
	assertFile(t, runtimePath, secondBody)
	cancel()
	if err := <-done; err != nil {
		t.Fatalf("Watch returned error: %v", err)
	}
}

func TestWatchAdoptsModifiedPulledOwnerlessStoreJSON(t *testing.T) {
	project := newFixture(t)
	buildInitialRuntime(t, project)
	runtimePath := filepath.Join(project, ".composer", "runtime", "alpha", "sections", "header-group.json")
	writeFile(t, runtimePath, `{"type":"header","sections":{},"order":[]}`)
	plan, err := inspectWatchFixture(project)
	if err != nil {
		t.Fatal(err)
	}

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	events := make(chan WatchEvent, 16)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:       Options{Root: project, Store: "alpha"},
			InitialOwners: plan.RuntimeOwners,
			Interval:      10 * time.Millisecond,
			Debounce:      10 * time.Millisecond,
		}, events)
	}()
	waitForWatchEvent(t, events, WatchEventStart)

	const changedBody = `{"type":"header","sections":{"announcement":{"type":"announcement-bar"}},"order":["announcement"]}`
	writeFile(t, runtimePath, changedBody)
	event := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONApplied)
	if event.RuntimePath != "sections/header-group.json" || event.ChangeKind != devsync.ChangeModify || event.Reason != "source_created" || event.SourcePath != "stores/alpha/sections/header-group.json" {
		t.Fatalf("modified pulled JSON event = %+v", event)
	}
	assertFile(t, filepath.Join(project, "stores", "alpha", "sections", "header-group.json"), changedBody)
	waitForWatchEvent(t, events, WatchEventRebuild)
	assertFile(t, runtimePath, changedBody)

	cancel()
	if err := <-done; err != nil {
		t.Fatalf("Watch returned error: %v", err)
	}
}

func TestWatchPreservesRemoteAppRuntimeJSONWithoutBlockingRebuild(t *testing.T) {
	project := newFixture(t)
	buildInitialRuntime(t, project)
	existingPath := filepath.Join(project, ".composer", "runtime", "alpha", "templates", "product.external-existing.json")
	writeFile(t, existingPath, `{"remoteapp":"initial"}`)
	plan, err := inspectWatchFixture(project)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	events := make(chan WatchEvent, 32)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:       Options{Root: project, Store: "alpha"},
			InitialOwners: plan.RuntimeOwners,
			Interval:      10 * time.Millisecond,
			Debounce:      10 * time.Millisecond,
		}, events)
	}()
	waitForWatchEvent(t, events, WatchEventStart)

	const modifiedBody = `{"remoteapp":"modified"}`
	writeFile(t, existingPath, modifiedBody)
	modified := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONNoop)
	if modified.RuntimePath != "templates/product.external-existing.json" || modified.ChangeKind != devsync.ChangeModify || modified.Reason != "remote_owned_runtime_preserved" || modified.SourcePath != "" {
		t.Fatalf("modified RemoteApp event = %+v", modified)
	}

	createdPath := filepath.Join(plan.RuntimeRoot, "templates", "page.remoteapp-campaign.json")
	const createdBody = `{"remoteapp":"created"}`
	writeFile(t, createdPath, createdBody)
	created := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONNoop)
	if created.RuntimePath != "templates/page.remoteapp-campaign.json" || created.ChangeKind != devsync.ChangeCreate || created.Reason != "remote_owned_runtime_preserved" || created.SourcePath != "" {
		t.Fatalf("created RemoteApp event = %+v", created)
	}

	writeFile(t, filepath.Join(project, "theme", "layout", "theme.liquid"), "source after RemoteApp changes")
	waitForWatchEvent(t, events, WatchEventRebuild)
	assertFile(t, existingPath, modifiedBody)
	assertFile(t, createdPath, createdBody)
	if _, err := os.Stat(filepath.Join(project, "stores", "alpha", "templates", "product.external-existing.json")); !os.IsNotExist(err) {
		t.Fatalf("modified RemoteApp JSON entered stores: %v", err)
	}
	if _, err := os.Stat(filepath.Join(project, "stores", "alpha", "templates", "page.remoteapp-campaign.json")); !os.IsNotExist(err) {
		t.Fatalf("created RemoteApp JSON entered stores: %v", err)
	}
	cancel()
	if err := <-done; err != nil {
		t.Fatalf("Watch returned error: %v", err)
	}
}

func TestWatchKeepsOwnerSnapshotBoundToPublishedRuntime(t *testing.T) {
	project := newFixture(t)
	buildInitialRuntime(t, project)
	plan, err := inspectWatchFixture(project)
	if err != nil {
		t.Fatal(err)
	}
	sourcePath := filepath.Join(project, "stores", "alpha", "templates", "index.json")
	runtimePath := filepath.Join(plan.RuntimeRoot, "templates", "index.json")
	original := watchBuildRuntime
	injectedConcurrentEdit := false
	watchBuildRuntime = func(_ context.Context, opts Options) (runtimeBuildResult, error) {
		build, buildErr := buildRuntimeWithOwners(opts)
		if buildErr == nil && !injectedConcurrentEdit {
			injectedConcurrentEdit = true
			writeFile(t, sourcePath, `{"sections":{},"order":[],"value":"newer-local-edit"}`)
		}
		return build, buildErr
	}
	t.Cleanup(func() { watchBuildRuntime = original })

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	events := make(chan WatchEvent, 32)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:       Options{Root: project, Store: "alpha"},
			InitialOwners: plan.RuntimeOwners,
			Interval:      10 * time.Millisecond,
			Debounce:      500 * time.Millisecond,
		}, events)
	}()
	waitForWatchEvent(t, events, WatchEventStart)
	writeFile(t, sourcePath, `{"sections":{},"order":[],"value":"published-runtime"}`)
	waitForWatchEvent(t, events, WatchEventRebuild)
	runtimeUpdate := runtimePath + ".editor-update"
	writeFile(t, runtimeUpdate, `{"sections":{},"order":[],"value":"editor-update"}`)
	if err := os.Rename(runtimeUpdate, runtimePath); err != nil {
		t.Fatal(err)
	}
	event := waitForRuntimeJSONDecision(t, events)
	if event.Type != WatchEventRuntimeJSONBlocked || event.Reason != "source_changed_since_materialization" {
		t.Fatalf("runtime JSON decision = %+v, want concurrent source edit protection", event)
	}
	if got := string(readFile(t, sourcePath)); got != `{"sections":{},"order":[],"value":"newer-local-edit"}` {
		t.Fatalf("source = %q, want concurrent local edit preserved", got)
	}
	cancel()
	if err := <-done; err != nil {
		t.Fatalf("Watch returned error: %v", err)
	}
}

func TestWatchAppliesRuntimeJSONDeletion(t *testing.T) {
	project := newFixture(t)
	buildInitialRuntime(t, project)
	plan, err := inspectWatchFixture(project)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	events := make(chan WatchEvent, 16)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:       Options{Root: project, Store: "alpha"},
			InitialOwners: plan.RuntimeOwners,
			Interval:      10 * time.Millisecond,
			Debounce:      10 * time.Millisecond,
		}, events)
	}()
	waitForWatchEvent(t, events, WatchEventStart)
	if err := os.Remove(filepath.Join(plan.RuntimeRoot, "templates", "index.json")); err != nil {
		t.Fatal(err)
	}
	event := waitForRuntimeJSONEvent(t, events, WatchEventRuntimeJSONApplied)
	if event.ChangeKind != "delete" || event.Reason != "source_deleted" {
		t.Fatalf("delete event = %+v", event)
	}
	if _, err := os.Stat(filepath.Join(project, "stores", "alpha", "templates", "index.json")); !os.IsNotExist(err) {
		t.Fatalf("source was not deleted: %v", err)
	}
	cancel()
	if err := <-done; err != nil {
		t.Fatalf("Watch returned error: %v", err)
	}
}

func TestWatchReportsPublishedCleanupAsWarningAndKeepsRunning(t *testing.T) {
	project := newFixture(t)
	buildInitialRuntime(t, project)
	if _, err := inspectWatchFixture(project); err != nil {
		t.Fatalf("inspect runtime owners: %v", err)
	}
	original := watchBuildRuntime
	watchBuildRuntime = func(_ context.Context, opts Options) (runtimeBuildResult, error) {
		return runtimeBuildResult{RuntimeRoot: filepath.Join(project, ".composer", "runtime", "alpha")}, &overlay.PublishedCleanupError{
			Cause: errors.New("injected cleanup failure"), RecoveryPaths: []string{"retained-backup"},
		}
	}
	t.Cleanup(func() { watchBuildRuntime = original })

	ctx, cancel := context.WithCancel(context.Background())
	events := make(chan WatchEvent, 8)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:  Options{Root: project, Store: "alpha"},
			Interval: 10 * time.Millisecond, Debounce: 10 * time.Millisecond,
		}, events)
	}()
	waitForWatchEvent(t, events, WatchEventStart)
	writeFile(t, filepath.Join(project, "theme", "layout", "theme.liquid"), "trigger cleanup warning")
	deadline := time.After(2 * time.Second)
	for {
		select {
		case event := <-events:
			if event.Type == WatchEventError {
				t.Fatalf("cleanup success emitted error: %+v", event)
			}
			if event.Type == WatchEventWarning {
				if event.Rebuilds != 1 || event.RuntimeRoot == "" || !strings.Contains(event.Message, "cleanup failed") {
					t.Fatalf("warning event = %+v", event)
				}
				cancel()
				if err := <-done; err != nil {
					t.Fatalf("Watch returned error after cleanup warning: %v", err)
				}
				return
			}
		case <-deadline:
			cancel()
			t.Fatal("timed out waiting for cleanup warning")
		}
	}
}

func TestWatchPassesCancellationContextToRuntimeRebuild(t *testing.T) {
	project := newFixture(t)
	buildInitialRuntime(t, project)
	if _, err := inspectWatchFixture(project); err != nil {
		t.Fatalf("inspect runtime owners: %v", err)
	}

	type watchContextKey struct{}
	const watchContextValue = "watch-rebuild"
	original := watchBuildRuntime
	receivedContext := make(chan context.Context, 1)
	watchBuildRuntime = func(buildCtx context.Context, _ Options) (runtimeBuildResult, error) {
		receivedContext <- buildCtx
		<-buildCtx.Done()
		return runtimeBuildResult{}, buildCtx.Err()
	}
	t.Cleanup(func() { watchBuildRuntime = original })

	baseCtx := context.WithValue(context.Background(), watchContextKey{}, watchContextValue)
	ctx, cancel := context.WithCancel(baseCtx)
	events := make(chan WatchEvent, 8)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:  Options{Root: project, Store: "alpha"},
			Interval: 10 * time.Millisecond,
			Debounce: 10 * time.Millisecond,
		}, events)
	}()
	waitForWatchEvent(t, events, WatchEventStart)
	writeFile(t, filepath.Join(project, "theme", "layout", "theme.liquid"), "trigger cancellable rebuild")

	select {
	case buildCtx := <-receivedContext:
		if got := buildCtx.Value(watchContextKey{}); got != watchContextValue {
			t.Fatalf("rebuild context value = %v, want %q", got, watchContextValue)
		}
	case <-time.After(2 * time.Second):
		cancel()
		t.Fatal("timed out waiting for runtime rebuild")
	}
	cancel()
	if err := <-done; err != nil {
		t.Fatalf("Watch returned error after cancellation: %v", err)
	}
	for len(events) > 0 {
		if event := <-events; event.Type == WatchEventRebuild {
			t.Fatalf("canceled runtime publication emitted rebuild event: %+v", event)
		}
	}
}

func TestWatchConsecutiveRebuildsReuseRuntimeWithoutRewritingContextOrTOML(t *testing.T) {
	project := newFixture(t)
	buildInitialRuntime(t, project)
	_, err := inspectWatchFixture(project)
	if err != nil {
		t.Fatalf("inspect runtime owners: %v", err)
	}
	contextPath := filepath.Join(project, ".composer", "runtime", "worktree-dev.json")
	tomlPath := filepath.Join(project, "shopify.theme.toml")
	runtimeRoot := filepath.Join(project, ".composer", "runtime", "alpha")
	writeFile(t, contextPath, "existing worktree identity")
	writeFile(t, tomlPath, "[environments.other]")
	beforeContext := string(readFile(t, contextPath))
	beforeTOML := string(readFile(t, tomlPath))

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	events := make(chan WatchEvent, 8)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:  Options{Root: project, Store: "alpha"},
			Interval: 10 * time.Millisecond,
			Debounce: 10 * time.Millisecond,
		}, events)
	}()

	waitForWatchEvent(t, events, WatchEventStart)
	sourcePath := filepath.Join(project, "theme", "layout", "theme.liquid")
	writeFile(t, sourcePath, "source changed without lease 1")

	deadline := time.After(2 * time.Second)
	for {
		select {
		case event := <-events:
			if event.Type == WatchEventRebuild {
				if event.RuntimeRoot != runtimeRoot {
					t.Fatalf("rebuild runtime root = %q, want %q", event.RuntimeRoot, runtimeRoot)
				}
				assertFile(t, filepath.Join(runtimeRoot, "layout", "theme.liquid"), fmt.Sprintf("source changed without lease %d", event.Rebuilds))
				if got := string(readFile(t, contextPath)); got != beforeContext {
					t.Fatalf("context changed during watch rebuild:\nBefore:%s\nAfter:%s", beforeContext, got)
				}
				if got := string(readFile(t, tomlPath)); got != beforeTOML {
					t.Fatalf("shopify.theme.toml changed during watch rebuild:\nBefore:%s\nAfter:%s", beforeTOML, got)
				}
				if event.Rebuilds == 1 {
					writeFile(t, sourcePath, "source changed without lease 2")
					continue
				}
				if event.Rebuilds != 2 {
					t.Fatalf("rebuild count = %d, want exactly 2", event.Rebuilds)
				}
				cancel()
				if err := <-done; err != nil {
					t.Fatalf("Watch returned error: %v", err)
				}
				return
			}
			if event.Type == WatchEventError {
				t.Fatalf("Watch emitted error: %s", event.Message)
			}
		case <-deadline:
			cancel()
			t.Fatal("timed out waiting for rebuild event")
		}
	}
}

func TestInputSignatureAlwaysTracksManagedOverlayControlsAndPayloads(t *testing.T) {
	tests := []struct {
		name   string
		mutate func(t *testing.T, project string)
	}{
		{
			name: "manifest control",
			mutate: func(t *testing.T, project string) {
				writeFile(t, filepath.Join(project, "overlays", "manifest.json"), `{"version":2,"id":"changed-overlay-runtime-alpha","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}`)
			},
		},
		{
			name: "patch registry control",
			mutate: func(t *testing.T, project string) {
				writeFile(t, filepath.Join(project, "overlays", "patches.json"), "{\n  \"version\": 1,\n  \"patches\": []\n}\n")
			},
		},
		{
			name: "registered payload root",
			mutate: func(t *testing.T, project string) {
				writeFile(t, filepath.Join(project, "overlays", "sections", "main-product.liquid"), "payload bytes\n")
			},
		},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			project := newFixture(t)
			before, err := inputSignature(Options{Root: project, Store: "alpha"})
			if err != nil {
				t.Fatalf("inputSignature returned error: %v", err)
			}
			test.mutate(t, project)
			after, err := inputSignature(Options{Root: project, Store: "alpha"})
			if err != nil {
				t.Fatalf("inputSignature returned error: %v", err)
			}
			if after == before {
				t.Fatalf("default signature did not change after %s edit", test.name)
			}
		})
	}
}

func TestWatchPreservesLastGoodOnReviewRequiredAndRecovers(t *testing.T) {
	project := newFixture(t)
	vendorBody, payloadBody := configureReviewedPatchFixture(t, project)
	buildInitialRuntime(t, project)
	if _, err := inspectWatchFixture(project); err != nil {
		t.Fatalf("initial inspect runtime owners: %v", err)
	}
	runtimePayload := filepath.Join(project, ".composer", "runtime", "alpha", "sections", "main-product.liquid")
	assertFile(t, runtimePayload, string(payloadBody))

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	events := make(chan WatchEvent, 16)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:  Options{Root: project, Store: "alpha"},
			Interval: 10 * time.Millisecond, Debounce: 10 * time.Millisecond,
		}, events)
	}()
	waitForWatchEvent(t, events, WatchEventStart)
	vendorPath := filepath.Join(project, "theme", "sections", "main-product.liquid")
	writeFile(t, vendorPath, "vendor drift that requires review\n")

	deadline := time.After(2 * time.Second)
	for {
		select {
		case event := <-events:
			if event.Type != WatchEventError {
				continue
			}
			assertFile(t, runtimePayload, string(payloadBody))
			writeFile(t, vendorPath, string(vendorBody))
			goto waitForRecovery
		case <-deadline:
			cancel()
			t.Fatal("timed out waiting for review-required watcher error")
		}
	}

waitForRecovery:
	deadline = time.After(2 * time.Second)
	for {
		select {
		case event := <-events:
			if event.Type == WatchEventRebuild {
				assertFile(t, runtimePayload, string(payloadBody))
				cancel()
				if err := <-done; err != nil {
					t.Fatalf("Watch returned error after recovery: %v", err)
				}
				return
			}
		case <-deadline:
			cancel()
			t.Fatal("timed out waiting for watcher recovery rebuild")
		}
	}
}

func TestWatcherStopsOnlyAfterAmbiguousRollbackFailure(t *testing.T) {
	if stopWatcherAfterMaterializeError(&overlay.PublishedCleanupError{Cause: errors.New("cleanup")}) {
		t.Fatal("watcher stopped the valid published runtime for a cleanup-only warning")
	}
	if !stopWatcherAfterMaterializeError(&overlay.RollbackFailedError{Cause: errors.New("rollback"), RecoveryPaths: []string{"backup"}}) {
		t.Fatal("watcher would retry a rollback-failed materialization")
	}
	if stopWatcherAfterMaterializeError(errors.New("preflight")) {
		t.Fatal("watcher stopped permanently for a recoverable preflight error")
	}
}

func TestRuntimeJSONDecisionWaitsForConsumerInsteadOfDroppingEvent(t *testing.T) {
	events := make(chan WatchEvent)
	done := make(chan struct{})
	go func() {
		emitRuntimeJSONDecision(context.Background(), events, WatchEvent{Type: WatchEventRuntimeJSONBlocked, RuntimePath: "templates/index.json"})
		close(done)
	}()
	select {
	case <-done:
		t.Fatal("runtime JSON decision returned before an unbuffered consumer received the event")
	case <-time.After(20 * time.Millisecond):
	}
	event := <-events
	if event.Type != WatchEventRuntimeJSONBlocked || event.RuntimePath != "templates/index.json" {
		t.Fatalf("event = %+v", event)
	}
	select {
	case <-done:
	case <-time.After(time.Second):
		t.Fatal("runtime JSON decision did not return after consumer received event")
	}
}

func waitForWatchEvent(t *testing.T, events <-chan WatchEvent, eventType WatchEventType) {
	t.Helper()
	deadline := time.After(2 * time.Second)
	for {
		select {
		case event := <-events:
			if event.Type == eventType {
				return
			}
			if event.Type == WatchEventError {
				t.Fatalf("Watch emitted error while waiting for %s: %s", eventType, event.Message)
			}
		case <-deadline:
			t.Fatalf("timed out waiting for watch event %s", eventType)
		}
	}
}

func waitForRuntimeJSONEvent(t *testing.T, events <-chan WatchEvent, eventType WatchEventType) WatchEvent {
	t.Helper()
	deadline := time.After(2 * time.Second)
	for {
		select {
		case event := <-events:
			if event.Type == eventType {
				return event
			}
			if event.Type == WatchEventError {
				t.Fatalf("Watch emitted error while waiting for %s: %s", eventType, event.Message)
			}
		case <-deadline:
			t.Fatalf("timed out waiting for runtime JSON event %s", eventType)
		}
	}
}

func waitForRuntimeJSONDecision(t *testing.T, events <-chan WatchEvent) WatchEvent {
	t.Helper()
	deadline := time.After(2 * time.Second)
	for {
		select {
		case event := <-events:
			switch event.Type {
			case WatchEventRuntimeJSONApplied, WatchEventRuntimeJSONNoop, WatchEventRuntimeJSONBlocked:
				return event
			case WatchEventError:
				t.Fatalf("Watch emitted error while waiting for runtime JSON decision: %s", event.Message)
			}
		case <-deadline:
			t.Fatal("timed out waiting for runtime JSON decision")
		}
	}
}
