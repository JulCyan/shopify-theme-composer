//go:build darwin || linux

package dev

import (
	"bytes"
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
	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

// Hold the external process after Composer has captured its owner/input/runtime
// baseline, but before the CLI performs its initial keep-remote download.
func holdNativeInitialSync(t *testing.T, f fixture) func() {
	t.Helper()
	const listener = `exec "$COMPOSER_DEV_BINARY" -test.run='^TestFakeListener$'`
	const pull = `cp -R "$r/tree/." "$dir"`
	script := contents(f.client.Runner.Executable)
	if strings.Count(script, listener) != 1 || strings.Count(script, pull) != 1 {
		t.Fatal("fixture startup hooks are not unique")
	}
	script = strings.Replace(script, listener, `
 echo 1 > "$r/native-initial-waiting"
 while [ -f "$r/hold-native-initial" ];do sleep 0.01;done
 if [ -f "$r/fail-native-initial" ];then exit 23;fi
 echo 1 > "$r/native-initial-released"
 `+listener, 1)
	script = strings.Replace(script, pull, `
 if [ -f "$r/native-initial-released" ];then echo 1 > "$r/native-initial-readback";fi
 `+pull, 1)
	write(t, f.client.Runner.Executable, script)
	write(t, filepath.Join(f.remote, "hold-native-initial"), "1")
	return func() {
		t.Helper()
		if err := os.Remove(filepath.Join(f.remote, "hold-native-initial")); err != nil {
			t.Fatal(err)
		}
	}
}

func TestNativeInitialReconciliationPrecedesLocalPublication(t *testing.T) {
	f := setup(t)
	f.o.Backflow = "apply"
	_, stop := f.start(t)
	stop()
	write(t, filepath.Join(f.remote, "tree/templates/index.json"), `{"sections":{},"order":[],"value":9}`)
	holdNativeInitialSync(t, f)
	f.o.OnReady = func(Result) { t.Error("reported Ready before native initial synchronization") }
	f.o.OnRuntime = func(event devworkflow.WatchEvent) {
		if event.Type == devworkflow.WatchEventRebuild {
			t.Error("local publisher ran before native initial synchronization")
		}
	}
	// This deadline exercises a stalled official initializer. It does not release
	// either writer or select which writer wins a timing race.
	ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
	defer cancel()
	r, err := Run(ctx, f.p, f.client, f.o)
	if !errors.Is(err, context.DeadlineExceeded) || r.Ready {
		t.Fatal("stalled native initialization did not terminate", r.Ready, err)
	}
	if contents(filepath.Join(f.remote, "native-initial-waiting")) != "1\n" {
		t.Fatal("the external initializer was never reached")
	}
	if got := contents(filepath.Join(r.Runtime, "templates/index.json")); got != `{"sections":{},"order":[],"value":9}` {
		t.Fatalf("local publication changed the initial remote bytes: %q", got)
	}
}

func TestNativeStartupPreservesEditsAndUnconfirmedWrites(t *testing.T) {
	for _, test := range []struct {
		name, source, remote  string
		cancel, exit, pending bool
	}{
		{name: "unchanged"},
		{name: "local-json", source: `{"sections":{},"order":[],"value":10}`},
		{name: "editor-json", remote: `{"sections":{},"order":[],"value":11}`},
		{name: "both-json", source: `{"sections":{},"order":[],"value":10}`, remote: `{"sections":{},"order":[],"value":11}`},
		{name: "cancel-before-links", cancel: true},
		{name: "exit-before-links", exit: true},
		{name: "pending-unconfirmed", pending: true},
	} {
		t.Run(test.name, func(t *testing.T) {
			f := setup(t)
			f.o.Backflow = "apply"
			_, stop := f.start(t)
			stop()
			write(t, filepath.Join(f.remote, "tree/templates/index.json"), `{"sections":{},"order":[],"value":9}`)
			if test.pending {
				write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "unconfirmed startup")
				write(t, filepath.Join(f.remote, "no-native-upload"), "1")
			}
			release := holdNativeInitialSync(t, f)
			ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
			type outcome struct {
				result Result
				err    error
			}
			done := make(chan outcome, 1)
			ready := make(chan Result, 1)
			events := make(chan devworkflow.WatchEvent, 32)
			f.o.OnReady = func(r Result) { ready <- r }
			f.o.OnRuntime = func(event devworkflow.WatchEvent) { events <- event }
			go func() {
				r, err := Run(ctx, f.p, f.client, f.o)
				done <- outcome{r, err}
			}()
			var finished *outcome
			finish := func() outcome {
				t.Helper()
				if finished == nil {
					select {
					case out := <-done:
						finished = &out
					case <-time.After(5 * time.Second):
						t.Fatal("native startup did not terminate")
					}
				}
				return *finished
			}
			defer func() { cancel(); finish() }()
			waitFor(t, func() bool { return contents(filepath.Join(f.remote, "native-initial-waiting")) == "1\n" })
			runtime := strings.TrimSpace(contents(filepath.Join(f.remote, "runtime")))
			owner := filepath.Join(f.p.Root, "stores/alpha/templates/index.json")
			remote := filepath.Join(f.remote, "tree/templates/index.json")
			if test.source != "" {
				write(t, owner, test.source)
			}
			if test.remote != "" {
				write(t, remote, test.remote)
			}
			if test.cancel {
				cancel()
				out := finish()
				if out.result.Ready || !onlyCanceled(out.err) {
					t.Fatal("cancellation did not release the startup watcher", out.result.Ready, out.err)
				}
				return
			}
			if test.exit {
				write(t, filepath.Join(f.remote, "fail-native-initial"), "1")
			}
			release()
			if test.exit {
				out := finish()
				var failure *process.Failure
				if out.result.Ready || !errors.Is(out.err, shopify.ErrExternal) || !errors.As(out.err, &failure) {
					t.Fatal("native exit did not release the startup watcher", out.result.Ready, out.err)
				}
				if code, ok := failure.ExitCode(); !ok || code != 23 {
					t.Fatal("native exit status was replaced", code, ok)
				}
				return
			}
			if test.pending {
				waitFor(t, func() bool { return contents(filepath.Join(f.remote, "native-initial-readback")) == "1\n" })
				cancel()
				out := finish()
				if out.result.Ready || !errors.Is(out.err, errRuntimeUnsettled) || len(out.result.PendingPaths) != 1 || out.result.PendingPaths[0] != "assets/base.css" {
					t.Fatal("native links acknowledged unconfirmed initial bytes", out.result.Ready, out.result.PendingPaths, out.err)
				}
				return
			}
			var result Result
			select {
			case result = <-ready:
			case out := <-done:
				finished = &out
				t.Fatal("startup exited before Ready", out.err)
			case <-time.After(5 * time.Second):
				t.Fatal("startup did not become Ready")
			}
			conflicting := test.source != "" && test.remote != ""
			expectedEvent := devworkflow.WatchEventRebuild
			if conflicting {
				expectedEvent = devworkflow.WatchEventRuntimeJSONBlocked
			}
			awaitEvent := func() {
				t.Helper()
				deadline := time.After(5 * time.Second)
				for {
					select {
					case event := <-events:
						if event.Type == devworkflow.WatchEventError || event.Type == devworkflow.WatchEventWarning {
							t.Fatal("startup reconciliation failed", event)
						}
						if event.Type == expectedEvent {
							return
						}
					case <-deadline:
						t.Fatal("startup reconciliation did not produce", expectedEvent)
					}
				}
			}
			awaitEvent()
			if conflicting {
				if contents(owner) != test.source || contents(filepath.Join(runtime, "templates/index.json")) != test.remote || contents(remote) != test.remote {
					t.Fatal("simultaneous startup edits were overwritten")
				}
			} else {
				expected := `{"sections":{},"order":[],"value":9}`
				if test.source != "" {
					expected = test.source
				} else if test.remote != "" {
					expected = test.remote
				}
				matches := func(file string) bool {
					var compact bytes.Buffer
					return json.Compact(&compact, []byte(contents(file))) == nil && compact.String() == expected
				}
				waitFor(t, func() bool {
					return matches(owner) && matches(filepath.Join(runtime, "templates/index.json")) && matches(remote)
				})
			}
			if contents(filepath.Join(f.p.Root, "theme/templates/index.json")) != `{"sections":{},"order":[],"value":1}` {
				t.Fatal("startup reconciliation changed shared source")
			}
			cancel()
			out := finish()
			if out.err != nil && !onlyCanceled(out.err) {
				t.Fatal("startup did not stop cleanly", out.err)
			}
			run, err := runstate.Load(f.p, "alpha", result.RunID)
			if err != nil {
				t.Fatal(err)
			}
			if run.Manifest.Status != runstate.Succeeded {
				t.Fatal("startup did not settle", run.Manifest.Status, run.Manifest.Error)
			}
		})
	}
}

func TestNativeStartupWaitsForDeferredAssetUpload(t *testing.T) {
	f, w := nativeFixture(t)
	write(t, filepath.Join(f.remote, "name"), w.s.name)
	if err := os.MkdirAll(filepath.Join(f.remote, "tree"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := theme.WriteTree(t.Context(), filepath.Join(f.remote, "tree"), w.remote); err != nil {
		t.Fatal(err)
	}
	want := maps.Clone(w.remote)
	want["assets/base.css"] = theme.File{Bytes: []byte("deferred native upload"), Mode: 0o644}
	if err := w.s.recordSent(*w.run.Manifest.Target, w.runID, "assets/base.css", want, w.remote); err != nil {
		t.Fatal(err)
	}
	// The official dev banner can precede deferred asset uploads. Make the
	// first independent pull see the preimage, then let the background writer
	// finish before a second observation. This uses only the fixture CLI.
	script, err := os.ReadFile(f.client.Runner.Executable)
	if err != nil {
		t.Fatal(err)
	}
	const copyRemote = `cp -R "$r/tree/." "$dir"`
	if strings.Count(string(script), copyRemote) != 1 {
		t.Fatal("fake pull hook is not unique")
	}
	const finishUpload = `
 if [ -f "$r/deferred-native-upload" ];then
  cat "$r/deferred-native-upload" > "$r/tree/assets/base.css"
  rm "$r/deferred-native-upload"
 fi`
	updated := strings.Replace(string(script), copyRemote, copyRemote+finishUpload, 1)
	if err := os.WriteFile(f.client.Runner.Executable, []byte(updated), 0o700); err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(f.remote, "deferred-native-upload"), "deferred native upload")
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	if err := w.confirmNativeStart(ctx, []string{"assets/base.css"}); err != nil {
		t.Fatalf("normal deferred upload was rejected after its first preimage: %v", err)
	}
	binding, err := w.s.binding()
	if err != nil || len(binding.Sent) != 0 {
		t.Fatalf("confirmed native startup retained pending uploads: %v, %v", binding.Sent, err)
	}
	if got := strings.Count(contents(filepath.Join(f.remote, "log")), "pull\n"); got < 2 {
		t.Fatalf("startup did not independently reobserve deferred upload: %d pulls", got)
	}
}

func TestNativePollingExhaustionInterruptsInitialObservationAndPreservesPending(t *testing.T) {
	f := setup(t)
	_, stop := f.start(t)
	stop()
	if err := os.Remove(filepath.Join(f.remote, "runtime")); err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(f.remote, "no-native-upload"), "1")
	write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "pending initial asset")
	script := contents(f.client.Runner.Executable)
	const pull = `cp -R "$r/tree/." "$dir"`
	const listener = `exec "$COMPOSER_DEV_BINARY" -test.run='^TestFakeListener$'`
	if strings.Count(script, pull) != 1 || strings.Count(script, listener) != 1 {
		t.Fatal("fixture hooks are not unique")
	}
	script = strings.Replace(script, pull, `
 if [ -f "$r/fatal-emitted" ];then touch "$r/read-after-exhaustion";fi
 if [ -f "$r/runtime" ] && [ ! -f "$r/fatal-emitted" ];then touch "$r/initial-readback-started";sleep 15;fi
 `+pull, 1)
	script = strings.Replace(script, listener, `
 "$COMPOSER_DEV_BINARY" -test.run='^TestFakeListener$' &
 while [ ! -f "$r/initial-readback-started" ];do sleep 0.01;done
 touch "$r/fatal-emitted"
 printf '%s\n' 'Failed to upload file "assets/base.css" to remote theme.' 'The currently available CLI credentials are invalid.' 'The CLI is currently unable to prompt for reauthentication.' 'Too many polling errors...'
 wait`, 1)
	write(t, f.client.Runner.Executable, script)
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	r, err := Run(ctx, f.p, f.client, f.o)
	if !errors.Is(err, shopify.ErrExternal) || errors.Is(err, shopify.ErrAuthentication) || r.Ready || ctx.Err() != nil {
		t.Fatal("native failure did not promptly interrupt readiness with its real cause", r.Ready, err, ctx.Err())
	}
	if len(r.PendingPaths) == 0 {
		t.Fatal("unknown publication lost its recovery witness")
	}
	if _, err := os.Stat(filepath.Join(f.remote, "read-after-exhaustion")); err != nil {
		t.Fatal("unknown terminal cause skipped the closing observation", err)
	}
	run, err := runstate.Load(f.p, "alpha", r.RunID)
	if err != nil {
		t.Fatal(err)
	}
	body, err := run.ReadEvidence("external-failure.json")
	if err != nil || !strings.Contains(string(body), `"action":"theme.dev"`) || !strings.Contains(string(body), `"category":"external"`) || !strings.Contains(string(body), `"reason":"polling_exhausted"`) {
		t.Fatal("primary native exhaustion was replaced by canceled readback", string(body), err)
	}
}
