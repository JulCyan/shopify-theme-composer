//go:build darwin || linux

package dev

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"net"
	"net/http"
	"os"
	"os/exec"
	"os/signal"
	"path"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/devworkflow"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func TestFakeListener(t *testing.T) {
	if os.Getenv("COMPOSER_DEV_LISTENER") != "1" {
		return
	}
	ln, e := net.Listen("tcp", "127.0.0.1:"+os.Getenv("COMPOSER_DEV_PORT"))
	if e != nil {
		os.Exit(4)
	}
	defer ln.Close()
	remote := os.Getenv("COMPOSER_FAKE_REMOTE")
	write(t, filepath.Join(remote, "child-pid"), strconv.Itoa(os.Getpid()))
	transport := fakeNativeTransport{
		t: t, runtime: os.Getenv("COMPOSER_DEV_RUNTIME"), remote: remote,
		ignore: strings.Fields(os.Getenv("COMPOSER_DEV_IGNORE")),
	}
	transport.reconcile()
	ctx, stop := signal.NotifyContext(t.Context(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	server := &http.Server{Handler: http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.WriteHeader(http.StatusOK)
		_, _ = w.Write([]byte("<!doctype html><title>Neutral development preview</title>"))
	})}
	served := make(chan error, 1)
	go func() { served <- server.Serve(ln) }()
	defer server.Close()
	fmt.Printf("Preview your theme http://%s\nhttps://example.myshopify.com/?preview_theme_id=42\n", ln.Addr())
	ticker := time.NewTicker(20 * time.Millisecond)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case err := <-served:
			if !errors.Is(err, http.ErrServerClosed) {
				t.Fatal(err)
			}
			return
		case <-ticker.C:
			transport.tick()
		}
	}
}

// This fixture models the native CLI's file transport, independently of the
// Composer owner and backfill implementations. It never acknowledges runstate.
type fakeNativeTransport struct {
	t               *testing.T
	runtime, remote string
	ignore          []string
	local, observed map[string]string
}

func (f *fakeNativeTransport) ignored(name string) bool {
	for _, pattern := range f.ignore {
		if strings.HasPrefix(pattern, "/^") && strings.HasSuffix(pattern, "$/") {
			if regexp.MustCompile(pattern[1 : len(pattern)-1]).MatchString(name) {
				return true
			}
			continue
		}
		matched, err := path.Match(pattern, name)
		if err != nil {
			f.t.Fatal(err)
		}
		if matched {
			return true
		}
	}
	return false
}

func (f *fakeNativeTransport) read(root string) map[string]string {
	files := map[string]string{}
	err := filepath.WalkDir(root, func(name string, entry fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		rel, err := filepath.Rel(root, name)
		if err != nil || rel == "." {
			return err
		}
		rel = filepath.ToSlash(rel)
		first, _, _ := strings.Cut(rel, "/")
		if !slices.Contains([]string{"assets", "blocks", "config", "layout", "locales", "sections", "snippets", "templates"}, first) {
			if entry.IsDir() {
				return filepath.SkipDir
			}
			return nil
		}
		if entry.IsDir() || f.ignored(rel) {
			return nil
		}
		if !entry.Type().IsRegular() {
			return fmt.Errorf("fake transport refuses nonregular file %s", rel)
		}
		data, err := os.ReadFile(name)
		if errors.Is(err, os.ErrNotExist) {
			return nil // The producer may replace a final path between observations.
		}
		if err == nil {
			files[rel] = string(data)
		}
		return err
	})
	if err != nil {
		f.t.Fatal(err)
	}
	return files
}

func (f *fakeNativeTransport) publish(root, name, data string) {
	file := filepath.Join(root, filepath.FromSlash(name))
	if err := os.MkdirAll(filepath.Dir(file), 0755); err != nil {
		f.t.Fatal(err)
	}
	staged, err := os.CreateTemp(filepath.Dir(root), ".native-*")
	if err != nil {
		f.t.Fatal(err)
	}
	if _, err = staged.WriteString(data); err == nil {
		err = staged.Chmod(0644)
	}
	err = errors.Join(err, staged.Close())
	if err == nil {
		err = os.Rename(staged.Name(), file)
	}
	if err != nil {
		f.t.Fatal(err)
	}
}

func (f *fakeNativeTransport) upload(observed map[string]string, name, data string) {
	if _, err := os.Stat(filepath.Join(f.remote, "no-native-upload")); err == nil {
		return
	}
	f.publish(filepath.Join(f.remote, "tree"), name, data)
	log, err := os.OpenFile(filepath.Join(f.remote, "native-selected"), os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0644)
	if err != nil {
		f.t.Fatal(err)
	}
	_, err = fmt.Fprintln(log, name)
	if err = errors.Join(err, log.Close()); err != nil {
		f.t.Fatal(err)
	}
	// Only our own successful uploads can advance the snapshot. A second
	// scan would also acknowledge Editor saves we have not downloaded.
	observed[name] = data
}

func (f *fakeNativeTransport) reconcile() {
	remote := f.read(filepath.Join(f.remote, "tree"))
	local := f.read(f.runtime)
	for name, data := range remote {
		if strings.HasSuffix(name, ".json") {
			if previous, exists := local[name]; !exists || previous != data {
				f.publish(f.runtime, name, data)
			}
		}
	}
	f.local = f.read(f.runtime)
	for name, data := range f.local {
		if previous, exists := remote[name]; !exists || previous != data {
			f.upload(remote, name, data)
		}
	}
	f.observed = remote
}

func (f *fakeNativeTransport) tick() {
	f.syncFrame(f.read(filepath.Join(f.remote, "tree")))
}

func (f *fakeNativeTransport) syncFrame(remote map[string]string) {
	for name, data := range remote {
		if previous, exists := f.observed[name]; strings.HasSuffix(name, ".json") && (!exists || previous != data) {
			f.publish(f.runtime, name, data)
			f.local[name] = data // Downloading an Editor save must not echo an upload.
		}
	}
	local := f.read(f.runtime)
	for name, data := range local {
		if previous, exists := f.local[name]; !exists || previous != data {
			if current, exists := remote[name]; !exists || current != data {
				f.upload(remote, name, data)
			}
		}
	}
	// --nodelete: a missing runtime file never deletes its remote counterpart.
	f.local, f.observed = local, remote
}

type fixture struct {
	p      project.Project
	client shopify.Client
	remote string
	o      Options
}

func write(t *testing.T, file, data string) {
	t.Helper()
	if e := os.MkdirAll(filepath.Dir(file), 0755); e != nil {
		t.Fatal(e)
	}
	if e := os.WriteFile(file, []byte(data), 0644); e != nil {
		t.Fatal(e)
	}
}
func contents(file string) string { data, _ := os.ReadFile(file); return string(data) }
func setup(t *testing.T) fixture {
	t.Helper()
	p, e := project.Init(project.InitOptions{Root: t.TempDir(), Project: "alpha"})
	if e != nil {
		t.Fatal(e)
	}
	write(t, filepath.Join(p.Root, "theme/layout/theme.liquid"), "layout")
	write(t, filepath.Join(p.Root, "theme/assets/base.css"), "alpha")
	write(t, filepath.Join(p.Root, "theme/config/settings_schema.json"), `[{"name":"theme_info","theme_name":"Example","theme_author":"Example","theme_version":"1.0.0"}]`)
	write(t, filepath.Join(p.Root, "theme/templates/index.json"), `{"sections":{},"order":[],"value":1}`)
	write(t, filepath.Join(p.Root, "stores/alpha/templates/index.json"), `{"sections":{},"order":[],"value":1}`)
	remote := t.TempDir()
	t.Setenv("COMPOSER_FAKE_REMOTE", remote)
	t.Setenv("COMPOSER_DEV_BINARY", os.Args[0])
	exe := filepath.Join(t.TempDir(), "fake-shopify")
	write(t, exe, `#!/bin/sh
set -eu
r=$COMPOSER_FAKE_REMOTE
action=$2; shift 2
printf '%s\n' "$action" >> "$r/log"
name=;id=;dir=;port=;only=;nodelete=;ignore=;editor_sync=;strategy=
while [ "$#" -gt 0 ];do case "$1" in
 --store) test "$2" = example.myshopify.com;shift 2;;
 --name|--development-context) name=$2;shift 2;;
 --theme) id=$2;shift 2;;
 --path) dir=$2;shift 2;;
 --port) port=$2;shift 2;;
 --only) only="$only
$2";shift 2;;
 --ignore) ignore="$ignore
$2";shift 2;;
 --host|--auth-alias|--live-reload) shift 2;;
 --reconciliation-strategy) strategy=$2;test "$strategy" = keep-remote;shift 2;;
 --theme-editor-sync) editor_sync=yes;shift;;
 --nodelete) nodelete=yes;shift;;
 --development|--no-input|--json) shift;;
 *) exit 30;;
 esac; done
info(){
 theme=$(cat "$r/name")
 role=development; if [ -f "$r/role" ];then role=$(cat "$r/role");fi
 printf '{"theme":{"id":42,"name":"%s","role":"%s","shop":"example.myshopify.com","preview_url":"https://example.myshopify.com/?preview_theme_id=42","editor_url":"https://example.myshopify.com/admin/themes/42/editor"}}\n' "$theme" "$role"
}
case "$action" in
list) if [ -n "$name" ] && [ ! -f "$r/name" ];then echo "No themes on the store example.myshopify.com match the ID or name" >&2;exit 1;fi; if [ -f "$r/list" ];then cat "$r/list";elif [ -f "$r/name" ];then printf '[{"id":42,"name":"%s","role":"development"}]\n' "$(cat "$r/name")";else echo '[]';fi;;
info) test "$id" = 42
 if [ -f "$r/before-writer" ] && [ -n "$(find "$COMPOSER_TEST_INTENTS" -name '*-intent.json' -print -quit)" ]; then
  mode=$(cat "$r/before-writer"); rm "$r/before-writer"
  if [ "$mode" = info ];then exit 24;fi
  # Keep only the session FD after this successful final info process exits.
  touch "$r/hold-session"
  python3 - "$r/hold-session" <<'KEEPER'
import subprocess, sys
worker = """import os, sys, time
deadline = time.monotonic() + 20
while os.path.exists(sys.argv[1]) and time.monotonic() < deadline:
    time.sleep(0.02)
"""
subprocess.Popen([sys.executable, "-c", worker, sys.argv[1]], start_new_session=True,
                 pass_fds=(4,), stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
KEEPER
  echo $$ > "$r/last-info"
 fi
 info;;
push) if [ -z "$name" ]; then
 test "$id" = 42; test -n "$only"
 if [ -f "$r/check-leases" ];then [ -e /dev/fd/3 ] && [ -e /dev/fd/4 ] || exit 35;fi
 echo "$only" >> "$r/selected"
 for pattern in $only;do
  file=$(printf '%s' "$pattern" | sed 's@^/\^@@;s@\$/$@@;s@\\@@g')
  case "$file" in assets/*.css|templates/*.json) ;; *) exit 33;; esac
  if [ -f "$r/no-write" ];then continue;fi
  if [ -f "$r/partial" ] && [ "$file" != assets/a.css ] && [ "$file" != templates/a.json ];then continue;fi
  if [ -f "$r/third" ];then case "$file" in *.json) echo '{"external":true}' > "$r/tree/$file";; *) echo external > "$r/tree/$file";; esac;continue;fi
  if [ -f "$dir/$file" ];then cp "$dir/$file" "$r/tree/$file";else rm -f "$r/tree/$file";fi
 done
 if [ -f "$r/lost-read" ];then touch "$r/fail-pull";fi
 if [ -f "$r/lost-reply" ];then exit 21;fi
 info; exit
 fi
 test "$nodelete" = yes; if [ -f "$r/no-create" ];then exit 20;fi
 echo "$name" > "$r/name"; mkdir -p "$r/tree"; cp -R "$dir/." "$r/tree"
 if [ -f "$r/normalize-index" ];then cp "$r/normalize-index" "$r/tree/templates/index.json";fi
 if [ -f "$r/permission" ];then echo "ACCESS_DENIED" >&2;exit 1;fi; if [ -f "$r/unknown" ];then exit 21;fi; if [ -f "$r/warning" ];then info | sed 's/"role":/"warning":"failed","role":/';if [ -f "$r/nonzero" ];then exit 21;fi;else info;fi;;
pull) test "$id" = 42; test ! -f "$r/fail-pull"
 if [ -f "$r/hold-pull" ];then echo 1 > "$r/pulling";while [ -f "$r/hold-pull" ];do sleep 0.02;done;fi
 cp -R "$r/tree/." "$dir"
 if [ -f "$r/mask" ];then umask "$(cat "$r/mask")"; for f in assets/base.css templates/index.json;do rm "$dir/$f";cat "$r/tree/$f" > "$dir/$f";done;fi;;
dev) test "$id" = 42; test "$nodelete" = yes; test "$editor_sync" = yes; test "$strategy" = keep-remote; if [ -f "$r/check-hydration" ];then cmp "$dir/assets/base.css" "$r/tree/assets/base.css" || exit 32;fi
 if [ -f "$r/check-reconciliation" ];then cmp "$dir/templates/index.json" "$r/tree/templates/index.json" || exit 36;fi
 mkdir -p "$r/.shopify";echo "$dir" > "$r/runtime";export COMPOSER_DEV_LISTENER=1 COMPOSER_DEV_PORT="$port" COMPOSER_DEV_RUNTIME="$dir" COMPOSER_DEV_IGNORE="$ignore";exec "$COMPOSER_DEV_BINARY" -test.run='^TestFakeListener$';;
*) exit 22;;
esac
`)
	if e = os.Chmod(exe, 0700); e != nil {
		t.Fatal(e)
	}
	ln, e := net.Listen("tcp", "127.0.0.1:0")
	if e != nil {
		t.Fatal(e)
	}
	port := ln.Addr().(*net.TCPAddr).Port
	ln.Close()
	return fixture{p, shopify.Client{Runner: process.Runner{Executable: exe}}, remote, Options{Preview: "local", Store: "alpha", Context: "alpha", Port: port, Execute: true, Interval: 30 * time.Millisecond, RemoteInterval: 250 * time.Millisecond}}
}
func waitFor(t *testing.T, test func() bool) {
	t.Helper()
	for deadline := time.Now().Add(15 * time.Second); time.Now().Before(deadline); {
		if test() {
			return
		}
		time.Sleep(30 * time.Millisecond)
	}
	t.Fatal("timed out waiting for observation")
}
func (f fixture) start(t *testing.T) (Result, func()) {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 35*time.Second)
	ready := make(chan Result, 1)
	done := make(chan error, 1)
	o := f.o
	o.OnReady = func(r Result) { ready <- r }
	go func() { _, e := Run(ctx, f.p, f.client, o); done <- e }()
	select {
	case r := <-ready:
		var once sync.Once
		stop := func() {
			once.Do(func() {
				cancel()
				select {
				case e := <-done:
					if e != nil && !errors.Is(e, context.Canceled) {
						t.Fatal(e)
					}
				case <-time.After(10 * time.Second):
					t.Fatal("dev shutdown timeout")
				}
			})
		}
		t.Cleanup(stop)
		return r, stop
	case e := <-done:
		cancel()
		t.Fatalf("unexpected termination %v", e)
	case <-ctx.Done():
		cancel()
		t.Fatal("dev start timeout")
	}
	return Result{}, nil
}
func TestLifecycleAndStoppedSnapshot(t *testing.T) {
	f := setup(t)
	f.o.Backflow = "apply"
	appliedEvents := make(chan devworkflow.WatchEvent, 8)
	f.o.OnRuntime = func(event devworkflow.WatchEvent) {
		if event.Type == devworkflow.WatchEventRuntimeJSONApplied {
			appliedEvents <- event
		}
	}
	write(t, filepath.Join(f.remote, "unknown"), "1")
	got, stop := f.start(t)
	defer stop()
	if !got.Ready || got.Links.Preview == "" || got.Links.Editor == "" || got.Target.ID != "42" {
		t.Fatal(got)
	}
	css := filepath.Join(got.Runtime, "assets/base.css")
	write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "beta")
	waitFor(t, func() bool { return contents(css) == "beta" })
	// The native transport must upload the local runtime; the Editor save is
	// an independent remote input mirrored back into the runtime.
	waitFor(t, func() bool { return contents(filepath.Join(f.remote, "tree/assets/base.css")) == "beta" })
	write(t, filepath.Join(f.remote, "tree/templates/index.json"), `{"sections":{},"order":[],"value":2}`)
	data := filepath.Join(f.p.Root, "stores/alpha/templates/index.json")
	waitFor(t, func() bool { return strings.Contains(contents(data), "2") })
	waitFor(t, func() bool {
		select {
		case event := <-appliedEvents:
			return event.RuntimePath == "templates/index.json" && event.SourcePath == "stores/alpha/templates/index.json"
		default:
			return false
		}
	})
	stop()
	if contents(filepath.Join(f.p.Root, "theme/templates/index.json")) != `{"sections":{},"order":[],"value":1}` {
		t.Fatal("source overwritten")
	}
	if count := strings.Count(contents(filepath.Join(f.remote, "log")), "push\n"); count != 1 {
		t.Fatalf("created %d times", count)
	}
	write(t, filepath.Join(f.remote, "tree/templates/index.json"), `{"sections":{},"order":[],"value":3}`)
	snap, e := Snapshot(t.Context(), f.p, f.client, f.o)
	if e != nil {
		t.Fatal(e)
	}
	if snap.Plan.Origin.Kind != backfill.DevSnapshot {
		t.Fatal(snap.Plan.Origin)
	}
	write(t, filepath.Join(f.remote, "tree/templates/index.json"), `{"sections":{},"order":[],"value":4}`)
	if _, e = ApplySnapshot(t.Context(), f.p, f.client, f.o, snap.Plan); e == nil {
		t.Fatal("stale snapshot applied")
	}
	snap, e = Snapshot(t.Context(), f.p, f.client, f.o)
	if e != nil {
		t.Fatal(e)
	}
	applied, e := ApplySnapshot(t.Context(), f.p, f.client, f.o, snap.Plan)
	if e != nil || applied.Accepted != 1 {
		t.Fatalf("stopped Editor change was not accepted: %+v, %v; entries=%+v", applied, e, snap.Plan.Entries)
	}
	applied, e = ApplySnapshot(t.Context(), f.p, f.client, f.o, snap.Plan)
	if e != nil || !applied.Replayed {
		t.Fatal(applied, e)
	}
	b, e := theme.Compose(f.p, "alpha")
	if e != nil || !strings.Contains(string(b.Tree["templates/index.json"].Bytes), "4") {
		t.Fatal(e)
	}
	write(t, filepath.Join(f.remote, "tree/assets/base.css"), "editor-review")
	got, e = Run(t.Context(), f.p, f.client, f.o)
	if !errors.Is(e, errRuntimeUnsettled) || got.Ready || got.ReviewFile == "" {
		t.Fatal("known remote CSS change did not block native startup", e)
	}
	if contents(filepath.Join(f.remote, "tree/assets/base.css")) != "editor-review" || contents(filepath.Join(f.p.Root, "theme/assets/base.css")) != "beta" {
		t.Fatal("restart overwrote either side of the unhandled remote edit")
	}
}
func TestInspectIsolationAndCollision(t *testing.T) {
	f := setup(t)
	inspected, e := Inspect(t.Context(), f.p, f.client, f.o)
	if e != nil {
		t.Fatal(e)
	}
	name := inspected.Name
	other := f.o
	other.Context = "beta"
	inspected, e = Inspect(t.Context(), f.p, f.client, other)
	if e != nil || name == inspected.Name {
		t.Fatal(e)
	}
	p, e := project.Init(project.InitOptions{Root: t.TempDir(), Project: "alpha"})
	if e != nil {
		t.Fatal(e)
	}
	defaultOne, e := ContextName(f.p, "alpha", "")
	if e != nil {
		t.Fatal(e)
	}
	defaultTwo, e := ContextName(p, "alpha", "")
	if e != nil || defaultOne == defaultTwo {
		t.Fatal("default contexts shared across worktrees", e)
	}
	for _, extra := range []string{fmt.Sprintf(`,{"id":43,"name":"%s","role":"development"}`, name), "live"} {
		role := "development"
		if extra == "live" {
			role = "live"
			extra = ""
		}
		write(t, filepath.Join(f.remote, "list"), fmt.Sprintf(`[{"id":42,"name":"%s","role":"%s"}%s]`, name, role, extra))
		if _, e = Run(t.Context(), f.p, f.client, f.o); e == nil {
			t.Fatal("ambiguous target accepted")
		}
	}
	if strings.Contains(contents(filepath.Join(f.remote, "log")), "push") {
		t.Fatal("unauthorized creation")
	}
}
func TestNoBlindCreateOrPortCollision(t *testing.T) {
	f := setup(t)
	f.o.Execute = false
	if _, e := Run(t.Context(), f.p, f.client, f.o); e == nil {
		t.Fatal("execute ignored")
	}
	f.o.Execute = true
	ln, e := net.Listen("tcp", "127.0.0.1:"+strconv.Itoa(f.o.Port))
	if e != nil {
		t.Fatal(e)
	}
	if _, e = Run(t.Context(), f.p, f.client, f.o); e == nil {
		t.Fatal("occupied port")
	}
	ln.Close()
	write(t, filepath.Join(f.remote, "no-create"), "1")
	for range 2 {
		if _, e = Run(t.Context(), f.p, f.client, f.o); e == nil {
			t.Fatal("unknown creation accepted")
		}
	}
	log := contents(filepath.Join(f.remote, "log"))
	if strings.Count(log, "push\n") != 1 || strings.Contains(log, "dev\n") {
		t.Fatal(log)
	}
}
func TestExistingTargetWithoutBaseDrift(t *testing.T) {
	f := setup(t)
	inspected, e := Inspect(t.Context(), f.p, f.client, f.o)
	if e != nil {
		t.Fatal(e)
	}
	write(t, filepath.Join(f.remote, "name"), inspected.Name)
	write(t, filepath.Join(f.remote, "tree/assets/base.css"), "remote-only")
	if _, e := Run(t.Context(), f.p, f.client, f.o); e == nil || !strings.Contains(e.Error(), "assets/base.css") {
		t.Fatalf("missing bootstrap review: %v", e)
	}
	if strings.Contains(contents(filepath.Join(f.remote, "log")), "dev\n") {
		t.Fatal("unsafe dev start")
	}
}
func TestExplicitUploadErrorRemainsFailure(t *testing.T) {
	f := setup(t)
	write(t, filepath.Join(f.remote, "warning"), "1")
	ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
	defer cancel()
	_, e := Run(ctx, f.p, f.client, f.o)
	if e == nil || strings.Contains(contents(filepath.Join(f.remote, "log")), "dev\n") {
		t.Fatalf("Shopify upload warning incorrectly recovered: %v", e)
	}
}
func TestRestartHydratesObservedTreeBeforeManagedEdits(t *testing.T) {
	f := setup(t)
	f.o.Backflow = "apply"
	_, stop := f.start(t)
	stop()
	write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "beta")
	write(t, filepath.Join(f.remote, "tree/templates/index.json"), `{"sections":{},"order":[],"value":2}`)
	r, stop := f.start(t)
	defer stop()
	if contents(filepath.Join(r.Runtime, "assets/base.css")) != "beta" || contents(filepath.Join(f.remote, "tree/assets/base.css")) != "beta" {
		t.Fatal("new managed source was not independently observed before ready")
	}
	for _, root := range []string{r.Runtime, filepath.Join(f.p.Root, "stores/alpha"), filepath.Join(f.remote, "tree")} {
		if !strings.Contains(contents(filepath.Join(root, "templates/index.json")), "2") {
			t.Fatalf("hydrated Editor content was lost at %s", root)
		}
	}
}

func TestSignalStopsServerAndKeepsTarget(t *testing.T) {
	if projectRoot := os.Getenv("COMPOSER_SIGNAL_PROJECT"); projectRoot != "" {
		p, e := project.Load(projectRoot)
		if e != nil {
			t.Fatal(e)
		}
		port, e := strconv.Atoi(os.Getenv("COMPOSER_SIGNAL_PORT"))
		if e != nil {
			t.Fatal(e)
		}
		ctx, stop := signal.NotifyContext(t.Context(), os.Interrupt)
		defer stop()
		o := Options{Preview: "local", Context: "alpha", Store: "alpha", Port: port, Execute: true, OnReady: func(Result) { write(t, filepath.Join(os.Getenv("COMPOSER_FAKE_REMOTE"), "ready"), "1") }}
		_, e = Run(ctx, p, shopify.Client{Runner: process.Runner{Executable: os.Getenv("COMPOSER_SIGNAL_SHOPIFY")}}, o)
		if !errors.Is(e, context.Canceled) {
			t.Fatal(e)
		}
		return
	}
	f := setup(t)
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, os.Args[0], "-test.run=^TestSignalStopsServerAndKeepsTarget$")
	cmd.Env = append(os.Environ(), "COMPOSER_SIGNAL_PROJECT="+f.p.Root, "COMPOSER_SIGNAL_PORT="+strconv.Itoa(f.o.Port), "COMPOSER_SIGNAL_SHOPIFY="+f.client.Runner.Executable)
	var out bytes.Buffer
	cmd.Stdout = &out
	cmd.Stderr = &out
	if e := cmd.Start(); e != nil {
		t.Fatal(e)
	}
	waitFor(t, func() bool { return contents(filepath.Join(f.remote, "ready")) == "1" })
	if e := cmd.Process.Signal(os.Interrupt); e != nil {
		t.Fatal(e)
	}
	if e := cmd.Wait(); e != nil {
		t.Fatal(e, out.String())
	}
	ln, e := net.Listen("tcp", "127.0.0.1:"+strconv.Itoa(f.o.Port))
	if e != nil {
		t.Fatal(e)
	}
	ln.Close()
	snap, e := Snapshot(t.Context(), f.p, f.client, f.o)
	if e != nil || snap.Target.ID != "42" {
		t.Fatal(snap, e)
	}
}
func TestReviewBlocksNativeWriterAndPreservesOtherManagedChanges(t *testing.T) {
	f := setup(t)
	_, stop := f.start(t)
	stop()
	write(t, filepath.Join(f.remote, "tree/assets/base.css"), "editor")
	write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "local")
	write(t, filepath.Join(f.p.Root, "theme/assets/other.css"), "managed")
	reviews := make(chan Result, 20)
	f.o.OnReview = func(r Result) { reviews <- r }
	r, err := Run(t.Context(), f.p, f.client, f.o)
	if !errors.Is(err, errRuntimeUnsettled) || r.Ready {
		t.Fatal("native writer started over an unhandled managed CSS conflict", err)
	}
	select {
	case review := <-reviews:
		found := false
		for _, entry := range review.Plan.Entries {
			if entry.Path == "assets/base.css" && entry.Status == "rejected" {
				found = true
			}
		}
		if !found || review.ReviewFile == "" {
			t.Fatal("missing CSS review")
		}
	case <-time.After(time.Second):
		t.Fatal("review was not reported")
	}
	if contents(filepath.Join(f.remote, "tree/assets/base.css")) != "editor" || contents(filepath.Join(f.p.Root, "theme/assets/base.css")) != "local" || contents(filepath.Join(f.p.Root, "theme/assets/other.css")) != "managed" {
		t.Fatal("review did not preserve the independent local and remote edits")
	}
	if strings.Count(contents(filepath.Join(f.remote, "log")), "dev\n") != 1 || strings.Contains(contents(filepath.Join(f.remote, "native-selected")), "other.css") {
		t.Fatal("review unexpectedly launched the native writer")
	}
}
func TestDefaultReviewAndDifferentStoreScope(t *testing.T) {
	f := setup(t)
	_, stop := f.start(t)
	stop()
	write(t, filepath.Join(f.remote, "tree/templates/index.json"), `{"sections":{},"order":[],"value":2}`)
	r, stop := f.start(t)
	stop()
	if strings.Contains(contents(filepath.Join(f.p.Root, "stores/alpha/templates/index.json")), "2") {
		t.Fatal("plan mode wrote back")
	}
	p, e := project.Init(project.InitOptions{Root: t.TempDir(), Project: "alpha", Stores: map[string]project.Store{"alpha": {Domain: "example.myshopify.com"}, "beta": {Domain: "example.myshopify.com"}}})
	if e != nil {
		t.Fatal(e)
	}
	o := f.o
	o.Context = ""
	scopeA, e := selectScope(p, f.client, o)
	if e != nil {
		t.Fatal(e)
	}
	o.Store = "beta"
	scopeB, e := selectScope(p, f.client, o)
	if e != nil || scopeA.name == scopeB.name || scopeA.name == r.Name {
		t.Fatal(scopeA.name, scopeB.name, e)
	}
}

func TestOrphanedDevHoldsTargetUntilServerExits(t *testing.T) {
	f := setup(t)
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, os.Args[0], "-test.run=^TestSignalStopsServerAndKeepsTarget$")
	cmd.Env = append(os.Environ(), "COMPOSER_SIGNAL_PROJECT="+f.p.Root, "COMPOSER_SIGNAL_PORT="+strconv.Itoa(f.o.Port), "COMPOSER_SIGNAL_SHOPIFY="+f.client.Runner.Executable)
	if e := cmd.Start(); e != nil {
		t.Fatal(e)
	}
	waitFor(t, func() bool { return contents(filepath.Join(f.remote, "ready")) == "1" })
	pid, e := strconv.Atoi(contents(filepath.Join(f.remote, "child-pid")))
	if e != nil {
		t.Fatal(e)
	}
	server, e := os.FindProcess(pid)
	if e != nil {
		t.Fatal(e)
	}
	defer server.Kill()
	if e = cmd.Process.Kill(); e != nil {
		t.Fatal(e)
	}
	_ = cmd.Wait()
	release, e := runstate.AcquireLock(f.p, "alpha", "beta", "42")
	if e == nil {
		release()
		t.Fatal("orphaned Shopify dev lost its target lock")
	}
	if !errors.Is(e, runstate.ErrLocked) {
		t.Fatal(e)
	}
	ln, e := net.Listen("tcp", "127.0.0.1:0")
	if e != nil {
		t.Fatal(e)
	}
	other := f.o
	other.Port = ln.Addr().(*net.TCPAddr).Port
	ln.Close()
	if _, e = Run(t.Context(), f.p, f.client, other); !errors.Is(e, runstate.ErrLocked) || !strings.Contains(e.Error(), strconv.Itoa(f.o.Port)) {
		t.Fatalf("missing orphan server diagnostics: %v", e)
	}
	if e = server.Kill(); e != nil {
		t.Fatal(e)
	}
	waitFor(t, func() bool {
		release, e := runstate.AcquireLock(f.p, "alpha", "beta", "42")
		if e != nil {
			return false
		}
		release()
		return true
	})
}

func TestRemoteDriftDuringRestartPreventsStaleStartup(t *testing.T) {
	f := setup(t)
	_, stop := f.start(t)
	stop()
	remote := filepath.Join(f.remote, "tree/assets/base.css")
	write(t, remote, "first-editor")
	f.o.OnReview = func(r Result) { write(t, remote, "second-editor") }
	ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
	defer cancel()
	_, e := Run(ctx, f.p, f.client, f.o)
	if e == nil || strings.Count(contents(filepath.Join(f.remote, "log")), "dev\n") != 1 {
		t.Fatalf("started with stale readback: %v", e)
	}
}

func TestPersistentRecordsHaveVersionedJSONSchema(t *testing.T) {
	f := setup(t)
	r, stop := f.start(t)
	stop()
	s, err := selectScope(f.p, f.client, f.o)
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"binding.json", "create.json", "server.json"} {
		var record map[string]any
		file := filepath.Join(f.p.Root, s.dir, name)
		if e := json.Unmarshal([]byte(contents(file)), &record); e != nil {
			t.Fatal(e)
		}
		if record["version"] != float64(2) || record["identity"] != s.identity || record["name"] != r.Name {
			t.Fatalf("missing versioned schema in %s", name)
		}
	}
}

func TestFailedRunRecordsActionablePermissionCategory(t *testing.T) {
	f := setup(t)
	write(t, f.client.Runner.Executable, "#!/bin/sh\necho 'ACCESS_DENIED private-value' >&2;exit 1\n")
	r, e := Run(t.Context(), f.p, f.client, f.o)
	if !errors.Is(e, shopify.ErrPermission) {
		t.Fatal(e)
	}
	run, e := runstate.Load(f.p, "alpha", r.RunID)
	if e != nil {
		t.Fatal(e)
	}
	if !strings.Contains(run.Manifest.Error, "permission") || !strings.Contains(run.Manifest.NextAction, "access") || strings.Contains(run.Manifest.Error+run.Manifest.NextAction, "private-value") {
		t.Fatal(run.Manifest.Error, run.Manifest.NextAction)
	}
}

func TestKnownCreationPermissionFailureDoesNotStartServer(t *testing.T) {
	f := setup(t)
	write(t, filepath.Join(f.remote, "permission"), "1")
	ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
	defer cancel()
	_, err := Run(ctx, f.p, f.client, f.o)
	if !errors.Is(err, shopify.ErrPermission) || strings.Contains(contents(filepath.Join(f.remote, "log")), "dev\n") {
		t.Fatal(err)
	}
}

func TestNonzeroPushWithWarningDoesNotReachReady(t *testing.T) {
	f := setup(t)
	write(t, filepath.Join(f.remote, "warning"), "1")
	write(t, filepath.Join(f.remote, "nonzero"), "1")
	ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
	defer cancel()
	_, err := Run(ctx, f.p, f.client, f.o)
	if !errors.Is(err, shopify.ErrPushResponse) || strings.Contains(contents(filepath.Join(f.remote, "log")), "dev\n") {
		t.Fatalf("known rejection lost: %v", err)
	}
}
func TestReadbackModesDuringBootstrapSnapshotAndRestart(t *testing.T) {
	f := setup(t)
	local := filepath.Join(f.p.Root, "theme/assets/base.css")
	if err := os.Chmod(local, 0755); err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(f.remote, "mask"), "077")
	_, stop := f.start(t)
	stop()
	first, err := Snapshot(t.Context(), f.p, f.client, f.o)
	if err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(f.remote, "mask"), "022")
	second, err := Snapshot(t.Context(), f.p, f.client, f.o)
	if err != nil || first.Plan.Digest != second.Plan.Digest {
		t.Fatal("host umask altered snapshot", err)
	}
	if _, err = ApplySnapshot(t.Context(), f.p, f.client, f.o, first.Plan); err != nil {
		t.Fatal(err)
	}
	_, stop = f.start(t)
	stop()
	st, err := os.Stat(local)
	if err != nil || st.Mode().Perm() != 0755 {
		t.Fatal("source mode changed", err)
	}
}
func TestReadyCancelCompletesIndependentStopReadback(t *testing.T) {
	f := setup(t)
	ctx, cancel := context.WithTimeout(t.Context(), 20*time.Second)
	defer cancel()
	ready := make(chan Result, 1)
	done := make(chan error, 1)
	f.o.OnReady = func(r Result) { ready <- r }
	go func() { _, err := Run(ctx, f.p, f.client, f.o); done <- err }()
	var r Result
	select {
	case r = <-ready:
	case err := <-done:
		t.Fatal(err)
	case <-ctx.Done():
		t.Fatal("native startup timed out")
	}
	write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "changed")
	waitFor(t, func() bool { return contents(filepath.Join(f.remote, "tree/assets/base.css")) == "changed" })
	write(t, filepath.Join(f.remote, "hold-pull"), "1")
	cancel()
	waitFor(t, func() bool { return contents(filepath.Join(f.remote, "pulling")) != "" })
	if err := os.Remove(filepath.Join(f.remote, "hold-pull")); err != nil {
		t.Fatal(err)
	}
	select {
	case err := <-done:
		if !errors.Is(err, context.Canceled) {
			t.Fatal(err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("stop did not finish its independent observation")
	}
	run, err := runstate.Load(f.p, "alpha", r.RunID)
	if err != nil || run.Manifest.Status != runstate.Succeeded {
		t.Fatalf("read-only stop recorded as %s / %s", run.Manifest.Status, run.Manifest.Error)
	}
}
func TestTargetRefusalsHaveDistinctPersistentReasons(t *testing.T) {
	for _, expected := range []string{"ambiguous", "role"} {
		t.Run(expected, func(t *testing.T) {
			f := setup(t)
			i, err := Inspect(t.Context(), f.p, f.client, f.o)
			if err != nil {
				t.Fatal(err)
			}
			row := fmt.Sprintf(`{"id":42,"name":"%s","role":"development"}`, i.Name)
			if expected == "role" {
				row = strings.Replace(row, "development", "live", 1)
			} else {
				row += "," + row
			}
			write(t, filepath.Join(f.remote, "list"), "["+row+"]")
			r, err := Run(t.Context(), f.p, f.client, f.o)
			if err == nil {
				t.Fatal("target not refused")
			}
			run, err := runstate.Load(f.p, "alpha", r.RunID)
			if err != nil || run.Manifest.Status != runstate.Failed || !strings.Contains(run.Manifest.Error, expected) {
				t.Fatalf("%s: status %s / %s", expected, run.Manifest.Status, run.Manifest.Error)
			}
		})
	}
}

func TestDevCreationAndRuntimeRespectRemoteOwned(t *testing.T) {
	f := setup(t)
	cfg := filepath.Join(f.p.Root, "composer.yaml")
	write(t, cfg, contents(cfg)+"        remote_owned_patterns: [templates/index.json]\n")
	var err error
	f.p, err = project.Load(f.p.Root)
	if err != nil {
		t.Fatal(err)
	}
	got, stop := f.start(t)
	defer stop()
	for _, dir := range []string{filepath.Join(f.remote, "tree"), got.Runtime} {
		if _, err := os.Stat(filepath.Join(dir, "templates/index.json")); !errors.Is(err, os.ErrNotExist) {
			t.Errorf("protected file at %s: %v", dir, err)
		}
	}
	write(t, filepath.Join(f.p.Root, "theme/templates/index.json"), `{"protected":true}`)
	write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "updated")
	waitFor(t, func() bool { return contents(filepath.Join(got.Runtime, "assets/base.css")) == "updated" })
	if _, err := os.Stat(filepath.Join(got.Runtime, "templates/index.json")); !errors.Is(err, os.ErrNotExist) {
		t.Errorf("runtime uploaded protected edit: %v", err)
	}
}

func TestNativeEditorChangeRequiresStoreOwner(t *testing.T) {
	f := setup(t)
	f.o.Backflow = "apply"
	owner := filepath.Join(f.p.Root, "stores/alpha/templates/index.json")
	if err := os.Remove(owner); err != nil {
		t.Fatal(err)
	}
	blocked := make(chan devworkflow.WatchEvent, 8)
	f.o.OnRuntime = func(event devworkflow.WatchEvent) {
		if event.Type == devworkflow.WatchEventRuntimeJSONBlocked {
			blocked <- event
		}
	}
	r, stop := f.start(t)
	defer stop()
	write(t, filepath.Join(f.remote, "tree/templates/index.json"), `{"sections":{},"order":[],"value":2}`)
	select {
	case event := <-blocked:
		if event.RuntimePath != "templates/index.json" || event.Reason == "" {
			t.Fatal("owner refusal did not identify the retained Editor path", event)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("source-only template was silently accepted")
	}
	if contents(filepath.Join(r.Runtime, "templates/index.json")) != `{"sections":{},"order":[],"value":2}` || contents(filepath.Join(f.p.Root, "theme/templates/index.json")) != `{"sections":{},"order":[],"value":1}` {
		t.Fatal("owner refusal lost the Editor copy or changed shared source")
	}
	if _, err := os.Stat(owner); !errors.Is(err, os.ErrNotExist) {
		t.Fatal("runtime invented a store owner", err)
	}
}

func TestLegacyDevIntentOwnership(t *testing.T) {
	for _, protected := range []bool{false, true} {
		f := setup(t)
		if protected {
			cfg := filepath.Join(f.p.Root, "composer.yaml")
			write(t, cfg, contents(cfg)+"        remote_owned_patterns: [templates/index.json]\n")
			var e error
			f.p, e = project.Load(f.p.Root)
			if e != nil {
				t.Fatal(e)
			}
		}
		s, e := selectScope(f.p, f.client, f.o)
		if e != nil {
			t.Fatal(e)
		}
		original, e := theme.Compose(f.p, "alpha")
		if e != nil {
			t.Fatal(e)
		}
		if e = s.saveTree(t.Context(), s.ref("pending", "input", original.Digest), original.Tree); e != nil {
			t.Fatal(e)
		}
		record, e := json.Marshal(createIntent{Version: 1, Name: s.name, Digest: original.Digest})
		if e != nil {
			t.Fatal(e)
		}
		write(t, filepath.Join(f.p.Root, s.dir, "create.json"), string(record))
		write(t, filepath.Join(f.remote, "name"), s.name)
		if e := os.MkdirAll(filepath.Join(f.remote, "tree"), 0755); e != nil {
			t.Fatal(e)
		}
		if e := theme.WriteTree(t.Context(), filepath.Join(f.remote, "tree"), original.Tree); e != nil {
			t.Fatal(e)
		}
		if _, e := Run(t.Context(), f.p, f.client, f.o); e == nil {
			t.Fatal("legacy intent was accepted")
		}
		if _, e := s.binding(); !errors.Is(e, os.ErrNotExist) {
			t.Fatalf("legacy baseline claimed: %v", e)
		}
		if strings.Contains(contents(filepath.Join(f.remote, "log")), "push\n") {
			t.Fatal("legacy recovery created target")
		}
	}
}

func TestSourceRemovalPreservesDevelopmentAndUnknownRemoteFiles(t *testing.T) {
	f := setup(t)
	cfg := filepath.Join(f.p.Root, "composer.yaml")
	write(t, cfg, contents(cfg)+"        remote_owned_patterns: [templates/apps/*.json]\n")
	var err error
	f.p, err = project.Load(f.p.ConfigRoot)
	if err != nil {
		t.Fatal(err)
	}
	_, stop := f.start(t)
	stop()
	for name, value := range map[string]string{
		"assets/unknown.css":        "from remote",
		"templates/apps/owner.json": `{"external":true}`,
	} {
		write(t, filepath.Join(f.remote, "tree", name), value)
	}
	r, stop := f.start(t)
	defer stop()
	if err := os.Remove(filepath.Join(f.p.Root, "theme/assets/base.css")); err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(f.p.Root, "theme/assets/control.css"), "managed edit after removal")
	waitFor(t, func() bool {
		return contents(filepath.Join(f.remote, "tree/assets/control.css")) == "managed edit after removal"
	})
	if contents(filepath.Join(r.Runtime, "assets/base.css")) != "alpha" || contents(filepath.Join(f.remote, "tree/assets/base.css")) != "alpha" {
		t.Fatal("preserving native publication deleted a previous Development file")
	}
	for _, name := range []string{"assets/unknown.css", "templates/apps/owner.json"} {
		if _, err := os.Stat(filepath.Join(r.Runtime, name)); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("remote-only path copied into native dev upload: %s %v", name, err)
		}
		if _, err := os.Stat(filepath.Join(f.remote, "tree", name)); err != nil {
			t.Fatalf("remote-only path lost: %s %v", name, err)
		}
	}
}

func TestDevBindsShopifyEditorNormalizationAndKeepsLocalSource(t *testing.T) {
	const name = "templates/index.json"
	const original = `{"sections":{"hero":{"type":"example","blocks":{"item":{"type":"item","settings":{"title":"Keep","obsolete":"Legacy"}}}},"empty":{"type":"example","blocks":{},"block_order":[]}},"order":["hero","empty"]}`
	const normalized = `{"sections":{"hero":{"type":"example","settings":{},"blocks":{"item":{"type":"item","settings":{"title":"Keep"}}}},"empty":{"type":"example","settings":{}}},"order":["hero","empty"]}`
	const schema = `{% schema %}{"settings":[],"blocks":[{"type":"item","settings":[{"type":"text","id":"title"}]}]}{% endschema %}`
	for _, backflow := range []string{"plan", "apply"} {
		t.Run(backflow, func(t *testing.T) {
			f := setup(t)
			f.o.Backflow = backflow
			runtimeEvents := make(chan devworkflow.WatchEvent, 32)
			f.o.OnRuntime = func(event devworkflow.WatchEvent) {
				switch event.Type {
				case devworkflow.WatchEventRebuild, devworkflow.WatchEventError, devworkflow.WatchEventWarning, devworkflow.WatchEventStop:
					runtimeEvents <- event
				}
			}
			write(t, filepath.Join(f.p.Root, "theme", name), original)
			write(t, filepath.Join(f.p.Root, "stores/alpha", name), original)
			write(t, filepath.Join(f.p.Root, "theme/sections/example.liquid"), schema)
			write(t, filepath.Join(f.remote, "normalize-index"), normalized)
			r, stop := f.start(t)
			defer stop()
			if backflow == "apply" {
				timer := time.NewTimer(5 * time.Second)
				defer timer.Stop()
				select {
				case event := <-runtimeEvents:
					if event.Type != devworkflow.WatchEventRebuild {
						t.Fatalf("startup ended before a settled rebuild: %+v", event)
					}
				case <-timer.C:
					t.Fatal("initial rebuild did not finish before bounded observation")
				}
			}
			got := contents(filepath.Join(r.Runtime, name))
			if backflow == "apply" {
				// Applying semantic changes formats the owner. A startup rebuild
				// may publish those same ordered JSON tokens before this assertion.
				var compact bytes.Buffer
				if err := json.Compact(&compact, []byte(got)); err != nil {
					t.Fatal(err)
				}
				got = compact.String()
			}
			if got != normalized {
				t.Fatalf("normalized runtime was rewritten: %q", got)
			}
			if got := contents(filepath.Join(f.p.Root, "theme", name)); got != original {
				t.Fatalf("shared source was changed: %q", got)
			}
			owner := filepath.Join(f.p.Root, "stores", "alpha", name)
			if backflow == "apply" {
				if r.Applied == nil || r.Applied.Accepted != 1 || strings.Contains(contents(owner), "obsolete") ||
					!strings.Contains(contents(owner), `"title": "Keep"`) {
					t.Fatalf("accepted normalization did not materialize in its store: %+v %q", r.Applied, contents(owner))
				}
			} else if contents(owner) != original || r.Plan.Entries == nil {
				t.Fatal("plan mode should retain a review without changing its existing owner")
			}
			stop()
			run, err := runstate.Load(f.p, "alpha", r.RunID)
			if err != nil {
				t.Fatal(err)
			}
			if run.Manifest.Status != runstate.Succeeded {
				t.Fatalf("normal stop was not fully settled: %s %s", run.Manifest.Status, run.Manifest.Error)
			}
		})
	}
}

func TestDevRejectsDefinedSettingLostOnInitialReadback(t *testing.T) {
	f := setup(t)
	write(t, filepath.Join(f.p.Root, "theme/sections/example.liquid"),
		`{% schema %}{"settings":[],"blocks":[{"type":"item","settings":[{"type":"text","id":"title"}]}]}{% endschema %}`)
	const template = `{"sections":{"hero":{"type":"example","blocks":{"item":{"type":"item","settings":{"title":"Keep"}}}}},"order":["hero"]}`
	write(t, filepath.Join(f.p.Root, "theme/templates/index.json"), template)
	write(t, filepath.Join(f.p.Root, "stores/alpha/templates/index.json"), template)
	write(t, filepath.Join(f.remote, "normalize-index"), strings.Replace(template, `"title":"Keep"`, "", 1))
	if _, err := Run(t.Context(), f.p, f.client, f.o); !errors.Is(err, ErrReviewBaseline) {
		t.Fatalf("defined setting lost without review: %v", err)
	}
	if strings.Contains(contents(filepath.Join(f.remote, "log")), "dev\n") {
		t.Fatal("startup accepted a removed defined setting")
	}
}
