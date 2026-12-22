package devworkflow

import (
	"bytes"
	"context"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/devsync"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themefs"
)

func TestSessionJSONDoesNotReadAssetContent(t *testing.T) {
	root := t.TempDir()
	for _, dir := range []string{"assets", "templates"} {
		if err := os.Mkdir(filepath.Join(root, dir), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	asset := filepath.Join(root, "assets", "large.css")
	if err := os.WriteFile(asset, []byte(strings.Repeat("x", 2<<20)), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(asset, 0); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.Chmod(asset, 0o600) })
	if _, err := os.ReadFile(asset); err == nil {
		t.Skip("filesystem permits reading a mode-zero file")
	}
	const invalid = `{"sections":`
	if err := os.WriteFile(filepath.Join(root, "templates", "index.json"), []byte(invalid), 0o644); err != nil {
		t.Fatal(err)
	}
	snapshot, err := captureSessionJSON(t.Context(), root)
	if err != nil || len(snapshot) != 1 || string(snapshot["templates/index.json"].Bytes) != invalid {
		t.Fatalf("JSON observation read unrelated asset bytes or lost review input: %v, %v", snapshot, err)
	}
	if _, err := theme.ReadObserved(t.Context(), root, false); err == nil {
		t.Fatal("full observation no longer reads asset contents")
	}
}

func TestSessionJSONKeepsStructuralChecksForExcludedFiles(t *testing.T) {
	root := t.TempDir()
	if err := os.Mkdir(filepath.Join(root, "assets"), 0o755); err != nil {
		t.Fatal(err)
	}
	outside := filepath.Join(t.TempDir(), "outside.css")
	if err := os.WriteFile(outside, []byte("outside"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, filepath.Join(root, "assets", "linked.css")); err != nil {
		t.Skipf("cannot create symlink: %v", err)
	}
	if _, err := captureSessionJSON(t.Context(), root); err == nil {
		t.Fatal("JSON-only observation ignored an unsafe excluded file")
	}
}

func TestSessionJSONObservesDeletion(t *testing.T) {
	root := t.TempDir()
	if err := os.Mkdir(filepath.Join(root, "templates"), 0o755); err != nil {
		t.Fatal(err)
	}
	file := filepath.Join(root, "templates", "index.json")
	if err := os.WriteFile(file, []byte(`{"sections":{}}`), 0o644); err != nil {
		t.Fatal(err)
	}
	before, err := captureSessionJSON(t.Context(), root)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(file); err != nil {
		t.Fatal(err)
	}
	after, err := captureSessionJSON(t.Context(), root)
	if err != nil {
		t.Fatal(err)
	}
	changes := devsync.Diff(before, after)
	if len(changes) != 1 || changes[0].Path != "templates/index.json" || changes[0].Kind != devsync.ChangeDelete {
		t.Fatalf("JSON deletion not observed: %+v", changes)
	}
}

func TestWatchSessionQuietDeadline(t *testing.T) {
	for _, scenario := range []string{"stable", "second edit", "cancel pending", "slow initial callback", "edit during scan"} {
		t.Run(scenario, func(t *testing.T) {
			project := newFixture(t)
			source := filepath.Join(project, "theme", "layout", "theme.liquid")
			runtime := filepath.Join(project, ".composer", "dev", "alpha", "identity", "sessions", "run", "theme")
			editor := filepath.Join(runtime, "templates", "index.json")
			writeFile(t, editor, "{}")
			synctest.Test(t, func(t *testing.T) {
				const poll = 750 * time.Millisecond
				ctx, cancel := context.WithCancel(t.Context())
				defer cancel()
				done := make(chan error, 1)
				var calls atomic.Int64
				var interruptScan atomic.Bool
				observe := func(ctx context.Context, root string) (devsync.Snapshot, error) {
					if interruptScan.Swap(false) {
						return nil, themefs.ErrObservedFileChanged
					}
					return captureSessionJSON(ctx, root)
				}
				go func() {
					done <- watch(ctx, WatchOptions{
						Options: Options{Root: project, Store: "alpha", Out: runtime}, Interval: poll,
						ReconcileSession: func(context.Context) error {
							calls.Add(1)
							if calls.Load() == 1 && scenario == "slow initial callback" {
								time.Sleep(3 * poll)
							}
							return nil
						},
					}, nil, inputSignature, observe)
				}()
				step := func(elapsed time.Duration, want int64) {
					t.Helper()
					time.Sleep(elapsed)
					synctest.Wait()
					if calls.Load() != want {
						t.Fatalf("after %s, callbacks = %d, want %d", elapsed, calls.Load(), want)
					}
				}
				synctest.Wait()
				step(poll, 1)
				if scenario == "slow initial callback" {
					writeFile(t, editor, `{"editor":true}`)
					step(3*poll, 1)
				} else if scenario == "edit during scan" {
					interruptScan.Store(true)
				} else {
					writeFile(t, source, "first edit")
				}
				if scenario != "slow initial callback" {
					step(poll, 1)
				}
				if scenario == "second edit" {
					step(150*time.Millisecond, 1)
					writeFile(t, source, "second edit")
					step(150*time.Millisecond, 1)
				}
				step(299*time.Millisecond, 1)
				if scenario == "cancel pending" {
					cancel()
					step(time.Second, 1)
				} else {
					step(time.Millisecond, 2)
					step(poll, 2)
					cancel()
				}
				if err := <-done; err != nil {
					t.Fatal(err)
				}
			})
		})
	}
}

func TestWatchSessionIdleAfterSlowCallback(t *testing.T) {
	project := newFixture(t)
	root := filepath.Join(project, ".composer", "dev", "alpha", "identity", "sessions", "run", "theme")
	writeFile(t, filepath.Join(root, "templates", "index.json"), `{"sections":{},"order":[]}`)
	synctest.Test(t, func(t *testing.T) {
		const poll = 750 * time.Millisecond
		ctx, cancel := context.WithCancel(t.Context())
		defer cancel()
		var calls, scans atomic.Int64
		done := make(chan error, 1)
		go func() {
			done <- watch(ctx, WatchOptions{
				Options: Options{Root: project, Store: "alpha", Out: root}, Interval: poll,
				ReconcileSession: func(context.Context) error {
					calls.Add(1)
					if calls.Load() == 1 {
						time.Sleep(3 * poll)
					}
					return nil
				},
			}, nil, inputSignature, func(ctx context.Context, root string) (devsync.Snapshot, error) {
				scans.Add(1)
				return captureSessionJSON(ctx, root)
			})
		}()
		synctest.Wait()
		time.Sleep(4 * poll)
		synctest.Wait()
		if calls.Load() != 1 || scans.Load() != 3 {
			t.Fatalf("after callback: calls=%d scans=%d, want 1/3", calls.Load(), scans.Load())
		}
		time.Sleep(poll - time.Millisecond)
		synctest.Wait()
		if calls.Load() != 1 || scans.Load() != 3 {
			t.Fatalf("idle loop rescanned early: calls=%d scans=%d", calls.Load(), scans.Load())
		}
		time.Sleep(time.Millisecond)
		synctest.Wait()
		if calls.Load() != 1 || scans.Load() != 4 {
			t.Fatalf("next poll: calls=%d scans=%d, want 1/4", calls.Load(), scans.Load())
		}
		time.Sleep(15*time.Second - poll)
		synctest.Wait()
		if calls.Load() != 2 {
			t.Fatalf("idle remote check after 15s: calls=%d, want 2", calls.Load())
		}
		cancel()
		if err := <-done; err != nil {
			t.Fatal(err)
		}
	})
}

func TestWatchSessionCallbackNeverWritesRuntimeJSONToOwner(t *testing.T) {
	project := newFixture(t)
	runtime := filepath.Join(project, ".composer", "dev", "alpha", "identity", "sessions", "run", "theme")
	file := filepath.Join(runtime, "templates", "index.json")
	writeFile(t, file, "{}")
	writeFile(t, filepath.Join(runtime, ".shopify", "metadata.json"), "{}")
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	events := make(chan WatchEvent, 10)
	calls := make(chan bool, 10)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:  Options{Root: project, Store: "alpha", Out: runtime},
			Interval: 10 * time.Millisecond, Debounce: 10 * time.Millisecond, RemoteInterval: time.Hour,
			ReconcileSession: func(context.Context) error {
				body, err := os.ReadFile(file)
				if err != nil {
					return err
				}
				calls <- bytes.Contains(body, []byte("editor"))
				return nil
			},
		}, events)
	}()
	waitForWatchEvent(t, events, WatchEventStart)
	select {
	case changed := <-calls:
		if changed {
			t.Fatal("initial observation was modified")
		}
	case <-time.After(2 * time.Second):
		t.Fatal("product session did not start")
	}
	writeFile(t, file, `{"value":"editor"}`)
	select {
	case changed := <-calls:
		if !changed {
			t.Fatal("product watcher did not observe edited runtime JSON")
		}
	case err := <-done:
		t.Fatalf("watcher stopped before second observation: %v", err)
	case <-time.After(2 * time.Second):
		t.Fatal("product reconcile callback was not called")
	}
	cancel()
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	assertFile(t, filepath.Join(project, "stores", "alpha", "templates", "index.json"), `{"sections":{},"order":[]}`)
}

func TestWatchSessionTracksMissingStoreLayer(t *testing.T) {
	project := newFixture(t)
	layer := filepath.Join(project, "stores", "alpha")
	file := filepath.Join(layer, "templates", "index.json")
	removeLayer := func() {
		t.Helper()
		for _, name := range []string{file, filepath.Dir(file), layer, filepath.Dir(layer)} {
			if err := os.Remove(name); err != nil {
				t.Fatal(err)
			}
		}
	}
	removeLayer()
	runtime := filepath.Join(project, ".composer", "dev", "alpha", "identity", "sessions", "run", "theme")
	writeFile(t, filepath.Join(runtime, "templates", "index.json"), `{"sections":{},"order":[]}`)
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	calls := make(chan bool, 8)
	done := make(chan error, 1)
	go func() {
		done <- Watch(ctx, WatchOptions{
			Options:  Options{Root: project, Store: "alpha", Out: runtime},
			Interval: 10 * time.Millisecond, Debounce: 10 * time.Millisecond, RemoteInterval: time.Hour,
			ReconcileSession: func(context.Context) error {
				_, err := os.Stat(file)
				if err != nil && !errors.Is(err, os.ErrNotExist) {
					return err
				}
				calls <- err == nil
				return nil
			},
		}, nil)
	}()
	check := func(wantFile bool) {
		t.Helper()
		select {
		case got := <-calls:
			if got != wantFile {
				t.Fatalf("store input exists = %t, want %t", got, wantFile)
			}
		case err := <-done:
			t.Fatalf("watcher stopped before store input observation: %v", err)
		case <-time.After(2 * time.Second):
			t.Fatalf("watcher did not observe store input existence %t", wantFile)
		}
	}
	check(false)
	writeFile(t, file, "{}")
	check(true)
	removeLayer()
	check(false)
	cancel()
	if err := <-done; err != nil {
		t.Fatalf("watcher failed on cancellation: %v", err)
	}
}

func TestInputSignatureRejectsSymlinkedStoreParent(t *testing.T) {
	project := newFixture(t)
	stores := filepath.Join(project, "stores")
	saved := filepath.Join(t.TempDir(), "stores")
	if err := os.Rename(stores, saved); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(saved, stores); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	if _, err := inputSignature(Options{Root: project, Store: "alpha"}); err == nil || !strings.Contains(err.Error(), "symbolic link") {
		t.Fatalf("symlinked store parent error = %v", err)
	}
}

func TestWatchSessionFirstCaptureOverlap(t *testing.T) {
	for _, scenario := range []string{"stable retry", "cancel before retry"} {
		t.Run(scenario, func(t *testing.T) {
			project := newFixture(t)
			root := filepath.Join(project, ".composer", "dev", "alpha", "identity", "sessions", "run", "theme")
			writeFile(t, filepath.Join(root, "templates", "index.json"), `{"sections":{},"order":[]}`)
			synctest.Test(t, func(t *testing.T) {
				const poll = 750 * time.Millisecond
				ctx, cancel := context.WithCancel(t.Context())
				defer cancel()
				var started, calls, scans atomic.Int64
				done := make(chan error, 1)
				go func() {
					done <- watch(ctx, WatchOptions{
						Options: Options{Root: project, Store: "alpha", Out: root}, Interval: poll,
						OnStarted:        func() error { started.Add(1); return nil },
						ReconcileSession: func(context.Context) error { calls.Add(1); return nil },
					}, nil, inputSignature, func(ctx context.Context, root string) (devsync.Snapshot, error) {
						scans.Add(1)
						if scans.Load() == 1 {
							return nil, themefs.ErrObservedFileChanged
						}
						return captureSessionJSON(ctx, root)
					})
				}()
				synctest.Wait()
				time.Sleep(poll - time.Millisecond)
				synctest.Wait()
				if scans.Load() != 1 || calls.Load() != 0 || started.Load() != 0 {
					t.Fatalf("transient first frame reported ready or busy retried: %d/%d/%d", scans.Load(), calls.Load(), started.Load())
				}
				select {
				case err := <-done:
					t.Fatalf("watch stopped before complete frame: %v", err)
				default:
				}
				if scenario == "stable retry" {
					time.Sleep(time.Millisecond)
					synctest.Wait()
					if scans.Load() != 2 || started.Load() != 1 || calls.Load() != 0 {
						t.Fatalf("after valid first frame: scans/start/calls=%d/%d/%d", scans.Load(), started.Load(), calls.Load())
					}
					time.Sleep(poll)
					synctest.Wait()
					if calls.Load() != 1 {
						t.Fatalf("initial pending callbacks=%d, want 1", calls.Load())
					}
				}
				cancel()
				if err := <-done; err != nil {
					t.Fatal(err)
				}
				if scenario == "cancel before retry" && (scans.Load() != 1 || started.Load() != 0 || calls.Load() != 0) {
					t.Fatalf("cancellation performed extra work: %d/%d/%d", scans.Load(), started.Load(), calls.Load())
				}
			})
		})
	}
}

func TestSessionSourceDisappearsAfterEnumeration(t *testing.T) {
	for _, phase := range []string{"first", "running", "cancel first retry"} {
		t.Run(phase, func(t *testing.T) {
			project := newFixture(t)
			source := filepath.Join(project, "theme/assets/save.tmp")
			if phase != "running" {
				writeFile(t, source, "old")
			}
			root := filepath.Join(project, ".composer/dev/alpha/id/sessions/run/theme")
			editor := filepath.Join(root, "templates/index.json")
			writeFile(t, editor, "{}")
			synctest.Test(t, func(t *testing.T) {
				ctx, cancel := context.WithCancel(t.Context())
				defer cancel()
				const poll = time.Second
				var overlap atomic.Bool
				overlap.Store(phase != "running")
				var starts, calls, lost atomic.Int32
				done := make(chan error, 1)
				walk := func(dir string, visit fs.WalkDirFunc) error {
					return filepath.WalkDir(dir, func(name string, d fs.DirEntry, err error) error {
						if name == source && err == nil && overlap.Swap(false) {
							lost.Add(1)
							if e := os.Remove(name); e != nil {
								return e
							}
						}
						return visit(name, d, err)
					})
				}
				go func() {
					done <- watch(ctx, WatchOptions{
						Options: Options{Root: project, Store: "alpha", Out: root}, Interval: poll,
						OnStarted:        func() error { starts.Add(1); return nil },
						ReconcileSession: func(context.Context) error { calls.Add(1); return nil },
					}, nil, func(o Options) (string, error) { return inputSignatureWithWalk(o, walk) }, captureSessionJSON)
				}()
				step := func(d time.Duration) { time.Sleep(d); synctest.Wait() }
				synctest.Wait()
				if phase == "running" {
					step(poll)
					if starts.Load() != 1 || calls.Load() != 1 {
						t.Fatalf("initial frame starts=%d calls=%d", starts.Load(), calls.Load())
					}
					overlap.Store(true)
					// This transient file will be gone again on the next complete
					// frame. Only the retained runtime change can reset the deadline.
					writeFile(t, source, "temporary save")
					writeFile(t, editor, `{"remote":1}`)
					step(poll)
				}
				select {
				case err := <-done:
					t.Fatalf("watcher exited on source save: %v", err)
				default:
				}
				if lost.Load() != 1 || phase != "running" && (starts.Load() != 0 || calls.Load() != 0) {
					t.Fatalf("incomplete frame lost=%d starts=%d calls=%d", lost.Load(), starts.Load(), calls.Load())
				}
				if phase != "cancel first retry" {
					if phase == "running" {
						step(300 * time.Millisecond)
						if calls.Load() != 1 {
							t.Fatalf("incomplete source frame consumed runtime change: calls=%d", calls.Load())
						}
					}
					step(poll)
					step(poll)
					want := int32(1)
					if phase == "running" {
						want = 2
					}
					if starts.Load() != 1 || calls.Load() != want {
						t.Fatalf("complete frame starts=%d calls=%d want=%d", starts.Load(), calls.Load(), want)
					}
				}
				cancel()
				synctest.Wait()
				if err := <-done; err != nil {
					t.Fatal(err)
				}
				if phase == "cancel first retry" && (starts.Load() != 0 || calls.Load() != 0) {
					t.Fatal("canceled retry ran")
				}
			})
		})
	}
}

func TestWatchSessionBurstObservation(t *testing.T) {
	for _, tt := range []struct {
		name      string
		edits     []int
		reconcile int
	}{
		{"before first poll", []int{5, 32, 62}, 550},
		{"straddles first poll", []int{225, 260, 290}, 600},
		{"after early observation", []int{249, 335}, 800},
		{"continuous edits", []int{10, 110, 210, 310, 410, 510, 610, 710, 810, 910, 1010}, 1550},
	} {
		t.Run(tt.name, func(t *testing.T) {
			project := newFixture(t)
			root := filepath.Join(project, ".composer", "dev", "alpha", "identity", "sessions", "run", "theme")
			writeFile(t, filepath.Join(root, "templates", "index.json"), `{"sections":{},"order":[]}`)
			synctest.Test(t, func(t *testing.T) {
				ctx, cancel := context.WithCancel(t.Context())
				defer cancel()
				var source, runtime, calls atomic.Int64
				done := make(chan error, 1)
				go func() {
					done <- watch(ctx, WatchOptions{
						Options: Options{Root: project, Store: "alpha", Out: root}, Interval: 250 * time.Millisecond,
						ReconcileSession: func(context.Context) error { calls.Add(1); return nil },
					}, nil, func(Options) (string, error) {
						return strconv.FormatInt(source.Load(), 10), nil
					}, func(context.Context, string) (devsync.Snapshot, error) {
						return devsync.Snapshot{"templates/index.json": {SHA256: strconv.FormatInt(runtime.Load(), 10)}}, nil
					})
				}()
				synctest.Wait()
				time.Sleep(250 * time.Millisecond)
				synctest.Wait()
				origin := time.Now()
				wait := func(ms int, want int64) {
					t.Helper()
					time.Sleep(time.Until(origin.Add(time.Duration(ms) * time.Millisecond)))
					synctest.Wait()
					if calls.Load() != want {
						t.Fatalf("at +%dms got %d callbacks, want %d", ms, calls.Load(), want)
					}
				}
				for i, ms := range tt.edits {
					wait(ms, 1)
					if i%2 == 0 {
						source.Add(1)
					} else {
						runtime.Add(1)
					}
				}
				wait(tt.reconcile-1, 1)
				wait(tt.reconcile, 2)
				wait(tt.reconcile+1000, 2)
				cancel()
				if err := <-done; err != nil {
					t.Fatal(err)
				}
			})
		})
	}
}

func TestWatchSessionBurstDriftKeepsRegularPoll(t *testing.T) {
	project := newFixture(t)
	root := filepath.Join(project, ".composer", "dev", "alpha", "identity", "sessions", "run", "theme")
	writeFile(t, filepath.Join(root, "templates", "index.json"), `{"sections":{},"order":[]}`)
	synctest.Test(t, func(t *testing.T) {
		const poll = 250 * time.Millisecond
		ctx, cancel := context.WithCancel(t.Context())
		defer cancel()
		origin := time.Now().Add(poll) // Initial reconciliation completes here.
		var source atomic.Int64
		var calls atomic.Int64
		var drift atomic.Bool
		var runtimeAt, sourceAt atomic.Int64
		done := make(chan error, 1)
		go func() {
			done <- watch(ctx, WatchOptions{
				Options: Options{Root: project, Store: "alpha", Out: root}, Interval: poll,
				ReconcileSession: func(context.Context) error { calls.Add(1); return nil },
			}, nil, func(Options) (string, error) {
				sourceAt.Store(int64(time.Since(origin)))
				if drift.Load() {
					return "", themefs.ErrObservedFileChanged
				}
				return strconv.FormatInt(source.Load(), 10), nil
			}, func(context.Context, string) (devsync.Snapshot, error) {
				runtimeAt.Store(int64(time.Since(origin)))
				return nil, nil
			})
		}()
		until := func(ms int) {
			time.Sleep(time.Until(origin.Add(time.Duration(ms) * time.Millisecond)))
			synctest.Wait()
		}
		frameAt := func(ms int) {
			t.Helper()
			want := time.Duration(ms) * time.Millisecond
			runtime, source := time.Duration(runtimeAt.Load()), time.Duration(sourceAt.Load())
			if runtime != want || source != want {
				t.Fatalf("last runtime/source capture = %s/%s, want %s", runtime, source, want)
			}
		}
		synctest.Wait()
		until(0)
		source.Store(1)
		until(250)
		frameAt(250)
		drift.Store(true)
		until(300)
		frameAt(300)
		source.Store(2)
		drift.Store(false)
		until(499)
		frameAt(300)
		until(500)
		frameAt(500)
		until(799)
		if calls.Load() != 1 {
			t.Fatalf("callbacks before quiet deadline = %d, want 1", calls.Load())
		}
		until(800)
		frameAt(800)
		if calls.Load() != 2 {
			t.Fatalf("callbacks at quiet deadline = %d, want 2", calls.Load())
		}
		// Drift on a due regular poll gets a cancellable interval before retry.
		drift.Store(true)
		until(1050)
		frameAt(1050)
		until(1299)
		frameAt(1050)
		cancel()
		if err := <-done; err != nil {
			t.Fatal(err)
		}
	})
}
