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
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
)

func TestNativeAuthenticationWarningPreservesRunningAndClosingObservation(t *testing.T) {
	f := setup(t)
	exe := f.client.Runner.Executable
	const listener = `exec "$COMPOSER_DEV_BINARY" -test.run='^TestFakeListener$'`
	script := contents(exe)
	if strings.Count(script, listener) != 1 {
		t.Fatal("fixture listener hook is not unique")
	}
	write(t, exe, strings.Replace(script, listener, `
 "$COMPOSER_DEV_BINARY" -test.run='^TestFakeListener$' &
 while [ ! -f "$r/emit-warning" ];do sleep 0.01;done
 printf '%s\n' 'Error while polling for changes. private-output' 'The currently available CLI credentials are invalid.' 'The CLI is currently unable to prompt for reauthentication.'
 wait`, 1))
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	f.o.OnReady = func(Result) { write(t, filepath.Join(f.remote, "emit-warning"), "1") }
	warnings := 0
	f.o.OnRuntime = func(event devworkflow.WatchEvent) {
		if event.Type == devworkflow.WatchEventWarning && event.Reason == "native_authentication_unconfirmed" {
			warnings++
			if !strings.Contains(event.Message, "仍在运行") || !strings.Contains(event.Message, "不代表同步成功") || !strings.Contains(event.Message, "待确认") {
				t.Error("warning did not explain the native lifecycle and unconfirmed synchronization", event.Message)
			}
			write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "source edit after warning")
		}
		if event.Type == devworkflow.WatchEventRebuild && contents(filepath.Join(event.RuntimeRoot, "assets/base.css")) == "source edit after warning" {
			waitFor(t, func() bool {
				return contents(filepath.Join(f.remote, "tree/assets/base.css")) == "source edit after warning"
			})
			cancel()
		}
	}
	r, err := Run(ctx, f.p, f.client, f.o)
	if !r.Ready || !onlyCanceled(err) || warnings != 1 || len(r.PendingPaths) != 0 {
		t.Fatalf("warning interrupted native recovery or closing confirmation: ready=%v warnings=%d pending=%v err=%v", r.Ready, warnings, r.PendingPaths, err)
	}
	run := assertNativeWarningEvidence(t, f, r)
	if run.Manifest.Status != runstate.Succeeded {
		t.Fatal("an earlier warning changed a confirmed user stop", run.Manifest.Status, run.Manifest.Error)
	}
	if got := contents(filepath.Join(f.p.Root, "theme/assets/base.css")); got != "source edit after warning" {
		t.Fatal("the source edit after warning was lost", got)
	}
}

func TestNativeAuthenticationWarningCannotAcknowledgeInitialUpload(t *testing.T) {
	f := setup(t)
	_, stop := f.start(t)
	stop()
	write(t, filepath.Join(f.remote, "no-native-upload"), "1")
	write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "unconfirmed initial asset")
	exe := f.client.Runner.Executable
	const listener = `exec "$COMPOSER_DEV_BINARY" -test.run='^TestFakeListener$'`
	script := contents(exe)
	if strings.Count(script, listener) != 1 {
		t.Fatal("fixture listener hook is not unique")
	}
	write(t, exe, strings.Replace(script, listener, `
 printf '%s\n' 'Failed to upload file assets/base.css to remote theme. private-output' 'The currently available CLI credentials are invalid.' 'The CLI is currently unable to prompt for reauthentication.'
 `+listener, 1))
	f.o.OnReady = func(Result) { t.Error("a recoverable warning or CLI links acknowledged unknown startup bytes") }
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	r, err := Run(ctx, f.p, f.client, f.o)
	if r.Ready || !errors.Is(err, errRuntimeUnsettled) || errors.Is(err, shopify.ErrAuthentication) {
		t.Fatalf("startup warning bypassed observation or replaced cancellation: ready=%v err=%v", r.Ready, err)
	}
	if len(r.PendingPaths) != 1 || r.PendingPaths[0] != "assets/base.css" || contents(filepath.Join(f.remote, "tree/assets/base.css")) == "unconfirmed initial asset" {
		t.Fatal("unobserved startup bytes lost their pending witness", r.PendingPaths)
	}
	run := assertNativeWarningEvidence(t, f, r)
	if run.Manifest.Status != runstate.Incomplete {
		t.Fatal("unknown initial upload was reported complete", run.Manifest.Status)
	}
}

func TestNativeOldAuthenticationWarningDoesNotSkipClosingObservation(t *testing.T) {
	f := setup(t)
	write(t, filepath.Join(f.remote, "no-native-upload"), "1")
	exe := f.client.Runner.Executable
	const listener = `exec "$COMPOSER_DEV_BINARY" -test.run='^TestFakeListener$'`
	const pull = `cp -R "$r/tree/." "$dir"`
	script := contents(exe)
	if strings.Count(script, listener) != 1 || strings.Count(script, pull) != 1 {
		t.Fatal("fixture hooks are not unique")
	}
	script = strings.Replace(script, pull, `if [ -f "$r/fatal-emitted" ];then touch "$r/closing-readback";fi; `+pull, 1)
	script = strings.Replace(script, listener, `
 "$COMPOSER_DEV_BINARY" -test.run='^TestFakeListener$' &
 while [ ! -f "$r/emit-warning" ];do sleep 0.01;done
 printf '%s\n' 'Error while polling for changes. private-output' 'The currently available CLI credentials are invalid.' 'The CLI is currently unable to prompt for reauthentication.'
 while [ ! -f "$r/fail-now" ];do sleep 0.01;done
 touch "$r/fatal-emitted"
 printf '%s\n' 'Polling for changes succeeded.' 'Error while polling for changes. request failed ECONNRESET' 'Too many polling errors...'
 wait`, 1)
	write(t, exe, script)
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	f.o.OnReady = func(Result) { write(t, filepath.Join(f.remote, "emit-warning"), "1") }
	f.o.OnRuntime = func(event devworkflow.WatchEvent) {
		if event.Type == devworkflow.WatchEventWarning && event.Reason == "native_authentication_unconfirmed" {
			write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "pending after warning")
		}
		if event.Type == devworkflow.WatchEventRebuild && contents(filepath.Join(event.RuntimeRoot, "assets/base.css")) == "pending after warning" {
			write(t, filepath.Join(f.remote, "fail-now"), "1")
		}
	}
	r, err := Run(ctx, f.p, f.client, f.o)
	if !r.Ready || !errors.Is(err, shopify.ErrExternal) || errors.Is(err, shopify.ErrAuthentication) {
		t.Fatalf("old warning replaced the later terminal cause: ready=%v err=%v", r.Ready, err)
	}
	if _, err := os.Stat(filepath.Join(f.remote, "closing-readback")); err != nil {
		t.Fatal("historical authentication warning skipped closing observation", err)
	}
	if len(r.PendingPaths) != 1 || r.PendingPaths[0] != "assets/base.css" || contents(filepath.Join(f.p.Root, "theme/assets/base.css")) != "pending after warning" {
		t.Fatal("closing observation lost unconfirmed source bytes", r.PendingPaths)
	}
	assertFailureEvidence(t, f, r, "native-dev", "theme.dev", "stream", "")
}

func assertNativeWarningEvidence(t *testing.T, f fixture, result Result) *runstate.Run {
	t.Helper()
	run, err := runstate.Load(f.p, "alpha", result.RunID)
	if err != nil {
		t.Fatal(err)
	}
	warnings := 0
	for _, evidence := range run.Manifest.Evidence {
		if evidence.Path == "external-failure.json" {
			t.Fatal("a nonterminal warning fabricated external failure evidence")
		}
		if !strings.HasPrefix(evidence.Path, "runtime/") {
			continue
		}
		body, err := run.ReadEvidence(evidence.Path)
		if err != nil {
			t.Fatal(err)
		}
		var event struct {
			ObservedAt time.Time `json:"observed_at"`
			devworkflow.WatchEvent
		}
		if err := json.Unmarshal(body, &event); err != nil {
			t.Fatal(err)
		}
		if event.Type == devworkflow.WatchEventWarning && event.Reason == "native_authentication_unconfirmed" {
			warnings++
			if event.ObservedAt.IsZero() {
				t.Fatal("native warning lost its observation time")
			}
		}
	}
	if warnings != 1 {
		t.Fatal("first native warning was not retained exactly once", warnings)
	}
	if err := filepath.WalkDir(run.Dir(), func(path string, entry os.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		body, err := os.ReadFile(path)
		if err == nil && (strings.Contains(string(body), "private-output") || strings.Contains(string(body), "currently available CLI credentials")) {
			t.Errorf("raw native output entered persistent evidence %s", entry.Name())
		}
		return err
	}); err != nil {
		t.Fatal(err)
	}
	return run
}
