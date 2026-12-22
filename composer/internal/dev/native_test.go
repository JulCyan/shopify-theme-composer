//go:build darwin || linux

package dev

import (
	"context"
	"encoding/json"
	"errors"
	"maps"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/devworkflow"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func nativeFixture(t *testing.T) (fixture, *watcher) {
	t.Helper()
	return nativeFixtureFrom(t, setup(t))
}

func nativeFixtureFrom(t *testing.T, f fixture) (fixture, *watcher) {
	t.Helper()
	f.o.Preview, f.o.Backflow = "local", "apply"
	write(t, filepath.Join(f.p.Root, "stores/alpha/templates/index.json"), `{"sections":{},"order":[],"value":1}`)
	s, err := selectScope(f.p, f.client, f.o)
	if err != nil {
		t.Fatal(err)
	}
	build, err := theme.ComposeContext(t.Context(), f.p, s.store)
	if err != nil {
		t.Fatal(err)
	}
	target := runstate.Target{Store: s.store, Domain: s.sel.Domain, ID: "42", Role: "development", Context: s.context}
	if err = os.MkdirAll(filepath.Join(f.p.Root, s.dir), 0700); err != nil {
		t.Fatal(err)
	}
	if err = s.bind(t.Context(), target, build.Tree); err != nil {
		t.Fatal(err)
	}
	run, err := runstate.Create(f.p, runstate.Options{Store: s.store, Context: s.context, Command: "dev", Target: &target})
	if err != nil {
		t.Fatal(err)
	}
	if err = run.Start(); err != nil {
		t.Fatal(err)
	}
	lease, err := runstate.AcquireTargetLease(f.p, s.store, s.context, target.ID)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = lease.Close() })
	dir := filepath.Join(f.p.Root, s.dir, "sessions", run.Manifest.ID, "theme")
	if err = os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	if err = theme.WriteTree(t.Context(), dir, build.Tree); err != nil {
		t.Fatal(err)
	}
	w := &watcher{s: s, o: f.o, run: run, lease: lease, runID: run.Manifest.ID, dir: dir, staged: build.Tree, remote: build.Tree}
	return f, w
}

func startNativeWatcher(t *testing.T, w *watcher) func() {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	ready := make(chan struct{})
	done := make(chan error, 1)
	events := make(chan devworkflow.WatchEvent, 128)
	go func() { done <- w.watchNative(ctx, func() error { close(ready); return nil }, events) }()
	select {
	case <-ready:
	case err := <-done:
		cancel()
		t.Fatal(err)
	case <-ctx.Done():
		cancel()
		t.Fatal("native watcher did not capture its initial runtime")
	}
	return func() {
		cancel()
		if err := <-done; err != nil && !errors.Is(err, context.Canceled) {
			t.Fatal(err)
		}
		close(events)
		for event := range events {
			if event.Type == devworkflow.WatchEventError || event.Type == devworkflow.WatchEventRuntimeJSONBlocked {
				t.Logf("native event: %+v", event)
			}
		}
	}
}

func TestNativeSourceAndEditorLoopMakesNoRemoteCommands(t *testing.T) {
	f, w := nativeFixture(t)
	stop := startNativeWatcher(t, w)
	defer stop()
	write(t, filepath.Join(f.remote, "log"), "")
	write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "native edit")
	waitFor(t, func() bool { return contents(filepath.Join(w.dir, "assets/base.css")) == "native edit" })
	// Model the official --theme-editor-sync final-path write, not a fake
	// response to a Composer pull. The source watcher observes these bytes.
	write(t, filepath.Join(w.dir, "templates/index.json"), `{"sections":{},"order":[],"value":2}`)
	waitFor(t, func() bool {
		return contents(filepath.Join(f.p.Root, "stores/alpha/templates/index.json")) == `{"sections":{},"order":[],"value":2}`
	})
	if got := contents(filepath.Join(f.remote, "log")); got != "" {
		t.Fatalf("the active local file loop called remote commands: %q", got)
	}
	if got := contents(filepath.Join(f.p.Root, "theme/templates/index.json")); got != `{"sections":{},"order":[],"value":1}` {
		t.Fatal("Editor data changed shared source", got)
	}
	b, err := w.s.binding()
	if err != nil || len(b.Sent["assets/base.css"]) == 0 {
		t.Fatal("local publication lacks a staging witness", b.Sent, err)
	}
}

func TestNativePlanModePreservesEditorAndSource(t *testing.T) {
	f, w := nativeFixture(t)
	w.o.Backflow = "plan"
	stop := startNativeWatcher(t, w)
	defer stop()
	write(t, filepath.Join(w.dir, "templates/index.json"), `{"sections":{},"order":[],"value":2}`)
	write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "waiting for review")
	time.Sleep(650 * time.Millisecond)
	if got := contents(filepath.Join(f.p.Root, "stores/alpha/templates/index.json")); got != `{"sections":{},"order":[],"value":1}` {
		t.Fatal("review mode wrote source", got)
	}
	if got := contents(filepath.Join(w.dir, "templates/index.json")); got != `{"sections":{},"order":[],"value":2}` {
		t.Fatal("review mode overwrote Editor data", got)
	}
}

func TestNativeRestartPublishesOwnedJSONBeforeReconciliation(t *testing.T) {
	f := setup(t)
	f.o.Backflow = "apply"
	data := filepath.Join(f.p.Root, "stores/alpha/templates/index.json")
	write(t, data, `{"sections":{},"order":[],"value":1}`)
	_, stop := f.start(t)
	stop()
	write(t, data, `{"sections":{},"order":[],"value":2}`)
	write(t, filepath.Join(f.remote, "tree/templates/unknown.json"), `{"sections":{},"order":[],"remote":true}`)
	write(t, filepath.Join(f.remote, "check-reconciliation"), "1")
	r, stop := f.start(t)
	stop()
	if got := contents(filepath.Join(f.remote, "tree/templates/index.json")); got != `{"sections":{},"order":[],"value":2}` {
		t.Fatalf("offline owned JSON was not independently confirmed before ready: %s", got)
	}
	if got := contents(filepath.Join(f.remote, "tree/templates/unknown.json")); got != `{"sections":{},"order":[],"remote":true}` {
		t.Fatal("remote-only JSON was lost", got)
	}
	if got := strings.TrimSpace(contents(filepath.Join(f.remote, "selected"))); got != `/^templates/index\.json$/` {
		t.Fatalf("startup upload escaped the owned JSON delta: %q", got)
	}
	s, err := selectScope(f.p, f.client, f.o)
	if err != nil {
		t.Fatal(err)
	}
	b, err := s.binding()
	if err != nil || len(b.Sent) != 0 || !r.Ready {
		t.Fatal("restart did not settle its initial upload", b.Sent, r.Ready, err)
	}
}

func TestNativeReadyRequiresIndependentStartupObservation(t *testing.T) {
	f := setup(t)
	write(t, filepath.Join(f.remote, "no-native-upload"), "1")
	_, stop := f.start(t)
	stop()
	write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "offline source edit")
	f.o.OnReady = func(Result) { t.Error("CLI links alone acknowledged an upload") }
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	r, err := Run(ctx, f.p, f.client, f.o)
	if !errors.Is(err, errRuntimeUnsettled) || r.Ready {
		t.Fatal("the fake renderer did not upload, so readiness must remain pending", r.Ready, err)
	}
	if len(r.PendingPaths) != 1 || r.PendingPaths[0] != "assets/base.css" {
		t.Fatal("unobserved initial content lost its recovery witness", r.PendingPaths)
	}
}

func TestNativeInitialObservationAcceptsNewerStagedContent(t *testing.T) {
	f, w := nativeFixture(t)
	write(t, filepath.Join(f.remote, "name"), w.s.name)
	newer := maps.Clone(w.remote)
	newer["assets/base.css"] = theme.File{Bytes: []byte("C"), Mode: 0644}
	if err := os.MkdirAll(filepath.Join(f.remote, "tree"), 0700); err != nil {
		t.Fatal(err)
	}
	if err := theme.WriteTree(t.Context(), filepath.Join(f.remote, "tree"), newer); err != nil {
		t.Fatal(err)
	}
	for _, value := range []string{"B", "C"} {
		files := maps.Clone(w.remote)
		files["assets/base.css"] = theme.File{Bytes: []byte(value), Mode: 0644}
		if err := w.s.recordSent(*w.run.Manifest.Target, w.runID, "assets/base.css", files, w.remote); err != nil {
			t.Fatal(err)
		}
	}
	if err := w.confirmNativeStart(t.Context(), []string{"assets/base.css"}); err != nil {
		t.Fatal("newer content should settle the native coalesced publication", err)
	}
	b, err := w.s.binding()
	if err != nil || len(b.Sent) > 0 {
		t.Fatal("independently observed newer value was not acknowledged", b.Sent, err)
	}
}

func TestNativeInitialSourceChangeIsNotAbsorbedIntoWatchBaseline(t *testing.T) {
	f, w := nativeFixture(t)
	build, err := w.build(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	w.nativeOwners = build.MaterializedOwners()
	write(t, filepath.Join(f.p.Root, "stores/alpha/templates/index.json"), `{"sections":{},"order":[],"value":3}`)
	stop := startNativeWatcher(t, w)
	defer stop()
	waitFor(t, func() bool {
		return contents(filepath.Join(w.dir, "templates/index.json")) == `{"sections":{},"order":[],"value":3}`
	})
	if got := contents(filepath.Join(f.p.Root, "stores/alpha/templates/index.json")); got != `{"sections":{},"order":[],"value":3}` {
		t.Fatal("the startup owner frame overwrote a newer source edit", got)
	}
}

func TestNativeRuntimeEventsRemainAuditableAfterStop(t *testing.T) {
	f := setup(t)
	f.o.Backflow = "apply"
	data := filepath.Join(f.p.Root, "stores/alpha/templates/index.json")
	write(t, data, `{"sections":{},"order":[],"value":1}`)
	r, stop := f.start(t)
	write(t, filepath.Join(r.Runtime, "templates/index.json"), `{"sections":{},"order":[],"value":2}`)
	waitFor(t, func() bool { return contents(data) == `{"sections":{},"order":[],"value":2}` })
	stop()
	run, err := runstate.Load(f.p, "alpha", r.RunID)
	if err != nil {
		t.Fatal(err)
	}
	found := false
	for _, evidence := range run.Manifest.Evidence {
		if !strings.HasPrefix(evidence.Path, "runtime/") {
			continue
		}
		body, err := run.ReadEvidence(evidence.Path)
		if err != nil {
			t.Fatal(err)
		}
		var event devworkflow.WatchEvent
		if err = json.Unmarshal(body, &event); err != nil {
			t.Fatal(err)
		}
		if event.Type == devworkflow.WatchEventRuntimeJSONApplied {
			found = event.RuntimePath == "templates/index.json" && event.SourcePath == "stores/alpha/templates/index.json"
		}
	}
	if !found {
		t.Fatal("applied owner event was lost at shutdown")
	}
}
