//go:build darwin || linux

package dev

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/devworkflow"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
)

func TestExternalFailureEvidenceBeforeReady(t *testing.T) {
	for _, code := range []string{"23", "0"} {
		t.Run("exit-"+code, func(t *testing.T) {
			f := setup(t)
			exe := f.client.Runner.Executable
			write(t, exe, strings.Replace(contents(exe), "dev) test", "dev) echo private-output >&2; exit "+code+"; test", 1))
			r, err := Run(t.Context(), f.p, f.client, f.o)
			if err == nil || r.Ready {
				t.Fatalf("unexpected startup result: ready=%v err=%v", r.Ready, err)
			}
			assertFailureEvidence(t, f, r, "native-dev", "theme.dev", "exit", code)
		})
	}
}

func TestExternalFailureEvidenceKeepsPullWhenDevIsCanceled(t *testing.T) {
	f := setup(t)
	write(t, filepath.Join(f.remote, "no-native-upload"), "1")
	exe := f.client.Runner.Executable
	write(t, exe, strings.Replace(contents(exe), "pull) test", `pull) if [ -f "$r/fail-pull" ]; then echo private-output >&2; exit 27; fi; test`, 1))
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	f.o.OnReady = func(Result) { write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "pending native upload") }
	f.o.OnRuntime = func(event devworkflow.WatchEvent) {
		if event.Type == devworkflow.WatchEventRebuild && contents(filepath.Join(event.RuntimeRoot, "assets/base.css")) == "pending native upload" {
			write(t, filepath.Join(f.remote, "fail-pull"), "yes")
			cancel()
		}
	}
	r, err := Run(ctx, f.p, f.client, f.o)
	if !r.Ready || !errors.Is(err, process.ErrExternal) || onlyCanceled(err) {
		t.Fatalf("lost primary pull failure: ready=%v err=%v", r.Ready, err)
	}
	assertFailureEvidence(t, f, r, "native-dev", "theme.pull", "exit", "27")
	run, loadErr := runstate.Load(f.p, "alpha", r.RunID)
	if loadErr != nil {
		t.Fatal(loadErr)
	}
	if !strings.Contains(run.Manifest.Error, "stopped independent observation failed (theme.pull)") || !strings.Contains(run.Manifest.Error, "pending") || !strings.Contains(run.Manifest.NextAction, "run resume") {
		t.Fatal("closing readback failure was hidden by the stop signal", run.Manifest.Error, run.Manifest.NextAction)
	}
	if len(r.PendingPaths) != 1 || r.PendingPaths[0] != "assets/base.css" || contents(filepath.Join(f.p.Root, "theme/assets/base.css")) != "pending native upload" {
		t.Fatal("failed closing observation lost pending source content", r.PendingPaths)
	}
}

func TestExternalFailureEvidenceDuringBootstrap(t *testing.T) {
	f := setup(t)
	exe := f.client.Runner.Executable
	write(t, exe, strings.Replace(contents(exe), "pull) test", "pull) echo private-output >&2; exit 28; test", 1))
	r, err := Run(t.Context(), f.p, f.client, f.o)
	if err == nil || r.Ready {
		t.Fatalf("unexpected bootstrap result: ready=%v err=%v", r.Ready, err)
	}
	assertFailureEvidence(t, f, r, "bootstrap", "theme.pull", "exit", "28")
}

func TestExternalFailureEvidenceAfterReady(t *testing.T) {
	f := setup(t)
	exe := f.client.Runner.Executable
	script := strings.Replace(contents(exe), `exec "$COMPOSER_DEV_BINARY" -test.run='^TestFakeListener$'`, `"$COMPOSER_DEV_BINARY" -test.run='^TestFakeListener$' & while [ ! -f "$r/exit-now" ]; do sleep 0.01; done; echo private-output >&2; exit 29`, 1)
	write(t, exe, script)
	f.o.OnReady = func(Result) { write(t, filepath.Join(f.remote, "exit-now"), "yes") }
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	r, err := Run(ctx, f.p, f.client, f.o)
	if err == nil || !r.Ready {
		t.Fatalf("expected failure after ready: ready=%v err=%v", r.Ready, err)
	}
	assertFailureEvidence(t, f, r, "native-dev", "theme.dev", "exit", "29")
}

func TestExternalFailureEvidenceForSuccessfulMalformedResponse(t *testing.T) {
	f := setup(t)
	exe := f.client.Runner.Executable
	write(t, exe, strings.Replace(contents(exe), "list) if", "list) echo private-output; exit 0; if", 1))
	r, err := Run(t.Context(), f.p, f.client, f.o)
	if err == nil || r.Ready {
		t.Fatalf("malformed list accepted: %v", err)
	}
	assertFailureEvidence(t, f, r, "bootstrap", "theme.list", "response", "0")
}

func TestExternalFailureEvidenceForRejectedBootstrapUpload(t *testing.T) {
	for _, name := range []string{"malformed", "warning"} {
		t.Run(name, func(t *testing.T) {
			f := setup(t)
			if name == "warning" {
				write(t, filepath.Join(f.remote, "warning"), "yes")
			} else {
				exe := f.client.Runner.Executable
				write(t, exe, strings.Replace(contents(exe), "else info;fi;;", "else echo private-output;fi;;", 1))
			}
			r, err := Run(t.Context(), f.p, f.client, f.o)
			if err == nil || r.Ready {
				t.Fatalf("rejected upload accepted: %v", err)
			}
			assertFailureEvidence(t, f, r, "bootstrap", "theme.push", "response", "0")
		})
	}
}

func assertFailureEvidence(t *testing.T, f fixture, result Result, source, action, phase, code string) {
	t.Helper()
	run, err := runstate.Load(f.p, "alpha", result.RunID)
	if err != nil {
		t.Fatal(err)
	}
	if run.Manifest.Status != runstate.Incomplete || run.Manifest.Version != 2 {
		t.Fatalf("unexpected terminal manifest: %s v%d", run.Manifest.Status, run.Manifest.Version)
	}
	data, err := os.ReadFile(filepath.Join(run.Dir(), "evidence", "external-failure.json"))
	if err != nil {
		t.Fatalf("external failure was not retained: %v", err)
	}
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(data, &fields); err != nil {
		t.Fatal(err)
	}
	for key := range fields {
		switch key {
		case "source", "action", "phase", "exit_code", "signal", "category", "reason":
		default:
			t.Fatalf("unexpected diagnostic field: %s", key)
		}
	}
	if string(fields["source"]) != `"`+source+`"` || string(fields["action"]) != `"`+action+`"` ||
		string(fields["phase"]) != `"`+phase+`"` || string(fields["exit_code"]) != code {
		t.Fatalf("lost failure identity: %s", data)
	}
	linked := false
	for _, evidence := range run.Manifest.Evidence {
		if evidence.Path == "external-failure.json" {
			linked = true
		}
	}
	if !linked {
		t.Fatal("failure evidence was not linked before Finish")
	}
	// The run directory includes input snapshots; the marker exists only in the
	// fake tool's stderr and must never enter any persistent run record.
	if err := filepath.WalkDir(run.Dir(), func(path string, entry os.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		body, err := os.ReadFile(path)
		if err == nil && strings.Contains(string(body), "private-output") {
			t.Errorf("private output persisted in %s", entry.Name())
		}
		return err
	}); err != nil {
		t.Fatal(err)
	}
}
