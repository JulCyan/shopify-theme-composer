//go:build darwin || linux

package dev

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/devworkflow"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func TestRemoteDefaultSyncsBeforeReadyAndWatches(t *testing.T) {
	f := setup(t)
	// An occupied default native port never prevents remote startup.
	if ln, e := net.Listen("tcp", "127.0.0.1:9292"); e == nil {
		defer ln.Close()
	}
	cfg := filepath.Join(f.p.Root, project.ConfigName)
	write(t, cfg, contents(cfg)+"        remote_owned_patterns: [assets/keep.css, templates/keep.json]\n")
	var err error
	f.p, err = project.Load(f.p.ConfigRoot)
	if err != nil {
		t.Fatal(err)
	}
	f.o.Preview, f.o.Port = "", 0
	f.o.Backflow = "apply"
	_, stop := f.start(t)
	stop()
	if !strings.Contains(contents(filepath.Join(f.remote, "log")), "dev\n") {
		t.Fatal("remote preview did not use the native transport")
	}
	write(t, filepath.Join(f.remote, "check-leases"), "1")
	write(t, filepath.Join(f.remote, "tree/assets/keep.css"), "external")
	write(t, filepath.Join(f.remote, "tree/templates/keep.json"), `{"sections":{},"order":[],"value":9}`)
	write(t, filepath.Join(f.remote, "tree/assets/unowned.css"), "external")
	write(t, filepath.Join(f.p.Root, "theme/assets/keep.css"), "protected local")
	write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "changed")
	write(t, filepath.Join(f.p.Root, "theme/assets/added.css"), "new")
	var eventMu sync.Mutex
	var recentEvents []string
	eventCount := 0
	previousOnRuntime := f.o.OnRuntime
	f.o.OnRuntime = func(event devworkflow.WatchEvent) {
		body, _ := json.Marshal(event)
		eventMu.Lock()
		eventCount++
		if len(recentEvents) == 16 {
			copy(recentEvents, recentEvents[1:])
			recentEvents = recentEvents[:15]
		}
		recentEvents = append(recentEvents, remoteWatchDiagnosticText(string(body)))
		eventMu.Unlock()
		if previousOnRuntime != nil {
			previousOnRuntime(event)
		}
	}
	r, stop := f.start(t)
	defer stop()
	// Preserve the failure scene before stop performs its independent readback.
	defer func() {
		if !t.Failed() {
			return
		}
		eventMu.Lock()
		events, count := slices.Clone(recentEvents), eventCount
		eventMu.Unlock()
		t.Logf("native watch failure before stop: run=%s runtime=%s recent_events=%d/%d", r.RunID, r.Runtime, len(events), count)
		for _, event := range events {
			t.Logf("runtime event: %s", event)
		}
		for _, name := range []string{"assets/base.css", "assets/live.css", "assets/added.css"} {
			t.Logf("%s source=%q runtime=%q remote=%q", name,
				remoteWatchDiagnosticFile(filepath.Join(f.p.Root, "theme", name)),
				remoteWatchDiagnosticFile(filepath.Join(r.Runtime, name)),
				remoteWatchDiagnosticFile(filepath.Join(f.remote, "tree", name)))
		}
		t.Logf("native-selected=%q", remoteWatchDiagnosticFile(filepath.Join(f.remote, "native-selected")))
		run, err := runstate.Load(f.p, f.o.Store, r.RunID)
		if err != nil {
			t.Logf("run state unavailable: %s", remoteWatchDiagnosticText(err.Error()))
			return
		}
		t.Logf("run state: status=%s error=%q", run.Manifest.Status, remoteWatchDiagnosticText(run.Manifest.Error))
	}()
	if !r.Ready || r.Links.Preview != "https://example.myshopify.com/?preview_theme_id=42" || r.Links.Editor != "https://example.myshopify.com/admin/themes/42/editor" || contents(filepath.Join(f.remote, "tree/assets/base.css")) != "changed" || contents(filepath.Join(f.remote, "tree/assets/added.css")) != "new" {
		t.Fatal("ready before independent initial sync", r.Links)
	}
	write(t, filepath.Join(f.p.Root, "theme/assets/base.css"), "watch")
	write(t, filepath.Join(f.p.Root, "theme/assets/live.css"), "live")
	if e := os.Remove(filepath.Join(f.p.Root, "theme/assets/added.css")); e != nil {
		t.Fatal(e)
	}
	waitFor(t, func() bool {
		return contents(filepath.Join(f.remote, "tree/assets/added.css")) == "new" && contents(filepath.Join(f.remote, "tree/assets/base.css")) == "watch" && contents(filepath.Join(f.remote, "tree/assets/live.css")) == "live"
	})
	write(t, filepath.Join(f.remote, "tree/templates/index.json"), "{\"sections\":{},\"order\":[],\"value\":3}")
	waitFor(t, func() bool {
		return strings.Contains(contents(filepath.Join(f.p.Root, "stores/alpha/templates/index.json")), "3")
	})
	if _, e := os.Stat(filepath.Join(f.p.Root, "stores/alpha/templates/keep.json")); !errors.Is(e, os.ErrNotExist) {
		t.Fatal("protected Editor data was imported", e)
	}
	selected := contents(filepath.Join(f.remote, "selected")) + contents(filepath.Join(f.remote, "native-selected"))
	if strings.Contains(selected, "keep") || strings.Contains(selected, "unowned") || contents(filepath.Join(f.remote, "tree/assets/keep.css")) != "external" || contents(filepath.Join(f.p.Root, "theme/assets/keep.css")) != "protected local" {
		t.Fatal(selected)
	}
}

func remoteWatchDiagnosticText(value string) string {
	const limit = 1024
	if len(value) > limit {
		return value[:limit] + " [truncated]"
	}
	return value
}

func remoteWatchDiagnosticFile(name string) string {
	file, err := os.Open(name)
	if err != nil {
		return remoteWatchDiagnosticText("read error: " + err.Error())
	}
	defer file.Close()
	body, err := io.ReadAll(io.LimitReader(file, 1025))
	if err != nil {
		return remoteWatchDiagnosticText("read error: " + err.Error())
	}
	return remoteWatchDiagnosticText(string(body))
}

func TestInitialJSONUploadIncompleteNeverReplays(t *testing.T) {
	for _, failure := range []string{"partial", "no-write", "lost-read", "third"} {
		t.Run(failure, func(t *testing.T) {
			f := setup(t)
			f.o.Preview, f.o.Port = "", 0
			_, stop := f.start(t)
			stop()
			write(t, filepath.Join(f.remote, failure), "1")
			write(t, filepath.Join(f.p.Root, "stores/alpha/templates/index.json"), `{"sections":{},"order":[],"value":2}`)
			write(t, filepath.Join(f.p.Root, "stores/alpha/templates/a.json"), `{"sections":{},"order":[],"value":"added"}`)
			ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
			defer cancel()
			r, err := Run(ctx, f.p, f.client, f.o)
			if err == nil || r.Ready || r.RunID == "" {
				t.Fatalf("unexpected ready or missing run: %v, %v", r.Ready, err)
			}
			run, e := runstate.Load(f.p, "alpha", r.RunID)
			if e != nil || run.Manifest.Status != runstate.Incomplete || len(run.Manifest.Evidence) == 0 {
				t.Fatal("missing evidence", e)
			}
			var states map[string]string
			for _, file := range run.Manifest.Evidence {
				if strings.HasSuffix(file.Path, "-readback.json") {
					raw, err := os.ReadFile(filepath.Join(run.Dir(), "evidence", file.Path))
					if err != nil {
						t.Fatal(err)
					}
					var observed struct{ Paths map[string]string }
					if err = json.Unmarshal(raw, &observed); err != nil {
						t.Fatal(err)
					}
					states = observed.Paths
				}
			}
			want := map[string][2]string{"partial": {"confirmed", "preimage"}, "lost-read": {"unobserved", "unobserved"}, "no-write": {"preimage", "preimage"}, "third": {"conflict", "conflict"}}[failure]
			if states["templates/a.json"] != want[0] || states["templates/index.json"] != want[1] {
				t.Fatalf("per-path observation: %v", states)
			}
			if failure == "lost-read" {
				if err = os.Remove(filepath.Join(f.remote, "fail-pull")); err != nil {
					t.Fatal(err)
				}
			}
			if _, _, err = ObserveRun(t.Context(), f.p, f.client, run.Manifest); err != nil {
				t.Fatal(err)
			}
			pushes := strings.Count(contents(filepath.Join(f.remote, "log")), "push\n")
			// Recovery and a new session observe the ambiguous send. A fresh readback
			// may settle the entire upload even though its first observation failed.
			ctx2, end := context.WithTimeout(t.Context(), 2*time.Second)
			defer end()
			f.o.OnReady = func(Result) { end() }
			_, _ = Run(ctx2, f.p, f.client, f.o)
			if got := strings.Count(contents(filepath.Join(f.remote, "log")), "push\n"); got != pushes || pushes != 2 {
				t.Fatalf("uploads %d -> %d", pushes, got)
			}
			if contents(filepath.Join(f.p.Root, "stores/alpha/templates/index.json")) != `{"sections":{},"order":[],"value":2}` {
				t.Fatal("local edit lost")
			}
		})
	}
}

func TestRemoteSelectsChangedSourceWhenRuntimeAlreadyMatches(t *testing.T) {
	f := setup(t)
	f.o.Preview, f.o.Port = "", 0
	f.o.Interval = 500 * time.Millisecond
	r, stop := f.start(t)
	defer stop()
	const name = "assets/base.css"
	// The official native writer observes final-path runtime changes even when
	// the source publisher has no additional local bytes to write.
	write(t, filepath.Join(r.Runtime, name), "aligned")
	write(t, filepath.Join(f.p.Root, "theme", name), "aligned")
	waitFor(t, func() bool { return contents(filepath.Join(f.remote, "tree", name)) == "aligned" })
	s, err := selectScope(f.p, f.client, f.o)
	if err != nil {
		t.Fatal(err)
	}
	waitFor(t, func() bool {
		b, err := s.binding()
		return err == nil && len(b.Sent) == 0
	})
	if got := strings.Count(contents(filepath.Join(f.remote, "log")), "push\n"); got != 1 {
		t.Fatalf("uploads=%d", got)
	}
}

func TestUnknownTemplateUploadPreservesLaterLocalSave(t *testing.T) {
	f := setup(t)
	f.o.Preview, f.o.Port, f.o.Backflow = "remote", 0, "apply"
	_, stop := f.start(t)
	stop()
	const name = "templates/index.json"
	const a, b, c = `{"sections":{},"order":[],"value":1}`, `{"sections":{},"order":[],"value":2}`, `{"sections":{},"order":[],"value":3}`
	src, remote := filepath.Join(f.p.Root, "stores/alpha", name), filepath.Join(f.remote, "tree", name)
	write(t, src, b)
	write(t, filepath.Join(f.remote, "no-write"), "1")
	write(t, filepath.Join(f.remote, "lost-reply"), "1")
	try := func() (Result, error) {
		ctx, cancel := context.WithTimeout(t.Context(), 4*time.Second)
		defer cancel()
		o := f.o
		o.OnReady = func(Result) { cancel() }
		return Run(ctx, f.p, f.client, o)
	}
	r, e := try()
	if r.Ready || !errors.Is(e, errRuntimeUnsettled) {
		t.Fatal("first write not pending", e)
	}
	original, e := runstate.Load(f.p, "alpha", r.RunID)
	if e != nil {
		t.Fatal(e)
	}
	for _, marker := range []string{"no-write", "lost-reply"} {
		if e = os.Remove(filepath.Join(f.remote, marker)); e != nil {
			t.Fatal(e)
		}
	}
	write(t, src, c)
	for _, seen := range []string{a, c} {
		write(t, remote, seen)
		report, _, e := ObserveRun(t.Context(), f.p, f.client, original.Manifest)
		if e != nil || !slices.Equal(report.PendingPaths, []string{name}) {
			t.Fatalf("observed %s pending=%v err=%v", seen, report.PendingPaths, e)
		}
		snapshot, e := Snapshot(t.Context(), f.p, f.client, f.o)
		if e != nil {
			t.Fatal(e)
		}
		if _, e = ApplySnapshot(t.Context(), f.p, f.client, f.o, snapshot.Plan); !errors.Is(e, errRuntimeUnsettled) {
			t.Fatalf("stopped backfill crossed unknown write: %v", e)
		}
		r, e := try()
		if r.Ready || !errors.Is(e, errRuntimeUnsettled) || contents(src) != c || strings.Count(contents(filepath.Join(f.remote, "log")), "push\n") != 2 {
			t.Fatalf("restarted over unknown B with remote=%s, ready=%t, err=%v", seen, r.Ready, e)
		}
	}
	// The old write arrives only now. Confirm it before the new C operation.
	write(t, remote, b)
	report, _, e := ObserveRun(t.Context(), f.p, f.client, original.Manifest)
	if e != nil || len(report.PendingPaths) != 0 || contents(src) != c {
		t.Fatalf("late B readback: %v, %v", report.PendingPaths, e)
	}
	r, e = try()
	if !r.Ready || !errors.Is(e, context.Canceled) || contents(src) != c || contents(remote) != c || strings.Count(contents(filepath.Join(f.remote, "log")), "push\n") != 3 {
		t.Fatal("new C not independently confirmed", e)
	}
}

func TestStoppedSnapshotRetainsOutOfOrderExplicitQueue(t *testing.T) {
	f := setup(t)
	r, stop := f.start(t)
	stop()
	const name = "templates/index.json"
	witness := func(v string) string { return contentID(theme.Tree{name: {Bytes: []byte(v)}}, name) }
	const a, b, c = `{"sections":{},"order":[],"value":1}`, `{"sections":{},"order":[],"value":2}`, `{"sections":{},"order":[],"value":3}`
	one := sentVersion{Run: r.RunID, Before: witness(a), Content: witness(b)}
	two := sentVersion{Run: r.RunID, Before: witness(a), Content: witness(c)}
	s, e := selectScope(f.p, f.client, f.o)
	if e != nil {
		t.Fatal(e)
	}
	binding, e := s.binding()
	if e != nil {
		t.Fatal(e)
	}
	binding.Sent = map[string][]sentVersion{name: {one, two}}
	if e = s.saveBinding(binding); e != nil {
		t.Fatal(e)
	}
	write(t, filepath.Join(f.p.Root, "stores/alpha", name), c)
	for _, tc := range []struct {
		value     string
		remaining []sentVersion
	}{{c, []sentVersion{one, two}}, {b, []sentVersion{two}}, {c, nil}} {
		write(t, filepath.Join(f.remote, "tree", name), tc.value)
		if _, e = s.sample(t.Context(), backfill.DevSnapshot); e != nil {
			t.Fatal(e)
		}
		state, e := s.binding()
		if e != nil || !slices.Equal(state.Sent[name], tc.remaining) {
			t.Fatalf("after %s: %v, %v", tc.value, state.Sent[name], e)
		}
	}
}

func TestRemoteRejectsChangesAfterReconciliation(t *testing.T) {
	for _, origin := range []string{"source", "remote"} {
		t.Run(origin, func(t *testing.T) {
			f := setup(t)
			f.o.Preview, f.o.Port = "", 0
			_, stop := f.start(t)
			stop()
			const name = "templates/offline.json"
			src, remote := filepath.Join(f.p.Root, "stores/alpha", name), filepath.Join(f.remote, "tree", name)
			write(t, src, `{"sections":{},"order":[],"value":"selected"}`)
			write(t, filepath.Join(f.remote, "tree/templates/index.json"), `{"sections":{},"order":[],"value":2}`)
			f.o.OnReview = func(Result) {
				if origin == "source" {
					write(t, src, `{"sections":{},"order":[],"value":"later"}`)
				} else {
					write(t, remote, `{"sections":{},"order":[],"value":"external"}`)
				}
			}
			ctx, cancel := context.WithTimeout(t.Context(), 4*time.Second)
			defer cancel()
			if r, e := Run(ctx, f.p, f.client, f.o); e == nil || r.Ready {
				t.Fatal("stale write", e)
			}
			if strings.Count(contents(filepath.Join(f.remote, "log")), "push\n") != 1 || origin == "source" && contents(src) != `{"sections":{},"order":[],"value":"later"}` || origin == "remote" && contents(remote) != `{"sections":{},"order":[],"value":"external"}` {
				t.Fatal("overwrote a changed preimage")
			}
		})
	}
}

func TestRemoteWriterNotStarted(t *testing.T) {
	for _, fault := range []string{"info", "session wait"} {
		t.Run(fault, func(t *testing.T) {
			f := setup(t)
			f.o.Preview, f.o.Port = "remote", 0
			_, stop := f.start(t)
			stop()
			const name = "templates/index.json"
			src := filepath.Join(f.p.Root, "stores", "alpha", name)
			remote := filepath.Join(f.remote, "tree", name)
			write(t, src, `{"sections":{},"order":[],"value":2}`)
			t.Setenv("COMPOSER_TEST_INTENTS", filepath.Join(f.p.Root, project.StateDir))
			write(t, filepath.Join(f.remote, "before-writer"), fault)
			ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
			defer cancel()
			type result struct {
				run Result
				err error
			}
			done := make(chan result, 1)
			go func() { r, err := Run(ctx, f.p, f.client, f.o); done <- result{r, err} }()
			if fault == "session wait" {
				waitFor(t, func() bool {
					pid, e := strconv.Atoi(strings.TrimSpace(contents(filepath.Join(f.remote, "last-info"))))
					return e == nil && errors.Is(syscall.Kill(pid, 0), syscall.ESRCH)
				})
				// The writer is queued behind the inherited session lock.
				cancel()
			}
			failed := <-done
			if fault == "session wait" {
				if err := os.Remove(filepath.Join(f.remote, "hold-session")); err != nil {
					t.Fatal(err)
				}
				if !errors.Is(failed.err, context.Canceled) {
					t.Fatalf("cancellation: %v", failed.err)
				}
			}
			pushes := func() int { return strings.Count(contents(filepath.Join(f.remote, "log")), "push\n") }
			if failed.run.Ready || failed.err == nil || pushes() != 1 || contents(remote) != `{"sections":{},"order":[],"value":1}` {
				t.Fatalf("unexpected send or outcome: %v, pushes=%d", failed.err, pushes())
			}
			run, err := runstate.Load(f.p, "alpha", failed.run.RunID)
			if err != nil {
				t.Fatal(err)
			}
			var verified bool
			for _, ev := range run.Manifest.Evidence {
				if id, ok := strings.CutSuffix(filepath.Base(ev.Path), "-not-sent.json"); ok {
					var receipt struct {
						Intent   string `json:"intent_sha256"`
						Response string `json:"upload_response"`
					}
					raw, err := run.ReadEvidence(ev.Path)
					if err != nil || json.Unmarshal(raw, &receipt) != nil || receipt.Intent != id || receipt.Response != "not_sent" {
						t.Fatal("invalid unsent receipt", err)
					}
					verified = true
				}
			}
			if !verified {
				t.Fatal("missing unsent receipt")
			}
			write(t, src, `{"sections":{},"order":[],"value":3}`)
			seen, _, err := ObserveRun(t.Context(), f.p, f.client, run.Manifest)
			if err != nil || len(seen.PendingPaths) != 0 || pushes() != 1 {
				t.Fatalf("unsent B after independent observation: pending=%v pushes=%d err=%v", seen.PendingPaths, pushes()-1, err)
			}
			_, stop = f.start(t)
			stop()
			if contents(remote) != `{"sections":{},"order":[],"value":3}` || contents(src) != contents(remote) || pushes() != 2 {
				t.Fatal("fresh C not sent independently")
			}
		})
	}
}

func TestObservedAcknowledgedTemplateNormalization(t *testing.T) {
	const name = "templates/index.json"
	const liquid = "sections/card.liquid"
	const schema = `{% schema %}{"name":"Card","settings":[{"type":"text","id":"title","label":"Title"}]}{% endschema %}`
	const upload = `{"sections":{"main":{"type":"card","settings":{"title":"sent","obsolete":"left"}}},"order":["main"]}`
	const normalized = `/*
 * ------------------------------------------------------------
 * IMPORTANT: The contents of this file are auto-generated.
 * ------------------------------------------------------------
 */
{"order":["main"],"sections":{"main":{"type":"card","settings":{"title":"sent"}}}}`
	for _, mode := range []string{"ack", "old witness", "no acknowledgement", "schema drift", "declared change", "third value", "omitted settings", "empty settings", "null settings", "wrong settings type", "invalid setting", "duplicate settings key"} {
		t.Run(mode, func(t *testing.T) {
			f := setup(t)
			f.o.Preview, f.o.Port = "remote", 0
			declaration := schema
			if fragment, ok := map[string]string{
				"omitted settings": "", "empty settings": `,"settings":[]`, "null settings": `,"settings":null`,
				"wrong settings type": `,"settings":{}`, "invalid setting": `,"settings":[{"type":"text"}]`,
				"duplicate settings key": `,"settings":[],"settings":[]`,
			}[mode]; ok {
				declaration = `{% schema %}{"name":"Card","blocks":[{"type":"row","settings":[{"type":"text","id":"title"}]}]` + fragment + `}{% endschema %}`
			}
			write(t, filepath.Join(f.p.Root, "theme", liquid), declaration)
			_, stop := f.start(t)
			stop()
			local := filepath.Join(f.p.Root, "stores", "alpha", name)
			write(t, local, upload)
			write(t, filepath.Join(f.remote, "lost-read"), "1")
			if mode == "no acknowledgement" {
				write(t, filepath.Join(f.remote, "lost-reply"), "1")
			}
			r, err := Run(t.Context(), f.p, f.client, f.o)
			if !errors.Is(err, errRuntimeUnsettled) {
				t.Fatal(err)
			}
			if !slices.Equal(r.PendingPaths, []string{name}) {
				t.Errorf("failure paths = %v", r.PendingPaths)
			}
			original, err := runstate.Load(f.p, "alpha", r.RunID)
			if err != nil {
				t.Fatal(err)
			}
			if err = os.Remove(filepath.Join(f.remote, "fail-pull")); err != nil {
				t.Fatal(err)
			}
			if mode == "old witness" {
				s, err := selectScope(f.p, f.client, f.o)
				if err != nil {
					t.Fatal(err)
				}
				b, err := s.binding()
				if err != nil {
					t.Fatal(err)
				}
				b.Sent[name][0].Intent = ""
				if err := s.saveBinding(b); err != nil {
					t.Fatal(err)
				}
			}
			remote := normalized
			switch mode {
			case "schema drift":
				write(t, filepath.Join(f.remote, "tree", liquid), schema+"\n")
			case "declared change":
				remote = strings.Replace(normalized, "sent", "edited", 1)
			case "third value":
				remote = `{"sections":{},"order":[]}`
			}
			write(t, filepath.Join(f.remote, "tree", name), remote)
			later := strings.Replace(upload, "sent", "later save", 1)
			write(t, local, later)
			seen, _, err := ObserveRun(t.Context(), f.p, f.client, original.Manifest)
			if err != nil {
				t.Fatal(err)
			}
			if mode == "ack" || mode == "old witness" || mode == "omitted settings" || mode == "empty settings" {
				if len(seen.PendingPaths) != 0 {
					t.Fatalf("verified normalized upload stayed pending: %v", seen.PendingPaths)
				}
				base, err := backfill.LoadSnapshot(t.Context(), f.p, "alpha", seen.Plan.Origin.BaseRef)
				if err != nil || string(base[name].Bytes) != upload {
					t.Fatal("backfill preimage lost", err)
				}
			} else if !slices.Equal(seen.PendingPaths, []string{name}) {
				t.Fatal("unproven normalization cleared", seen.PendingPaths)
			}
			if contents(local) != later || strings.Count(contents(filepath.Join(f.remote, "log")), "push\n") != 2 {
				t.Fatal("observation changed source or sent again")
			}
		})
	}
}

func TestLegacyWitnessRequiresUnambiguousIntent(t *testing.T) {
	f := setup(t)
	target := runstate.Target{Store: "alpha", Domain: "example.myshopify.com", Context: "alpha", Role: "development", ID: "42"}
	run, err := runstate.Create(f.p, runstate.Options{Store: "alpha", Context: "alpha", Command: "dev", Target: &target})
	if err != nil {
		t.Fatal(err)
	}
	if err = run.Start(); err != nil {
		t.Fatal(err)
	}
	const name = "templates/index.json"
	ids := []string{}
	for attempt := 1; attempt <= 2; attempt++ {
		intent := remoteIntent{Attempt: attempt, Version: 1, Run: run.Manifest.ID, Target: target, Selected: []string{name}}
		body, err := json.Marshal(intent)
		if err != nil {
			t.Fatal(err)
		}
		id := fsutil.Hash(body)
		if err = run.AddEvidence("uploads/"+id+"-intent.json", body); err != nil {
			t.Fatal(err)
		}
		ids = append(ids, id)
	}
	if id, _, err := matchingIntent(run, name, ""); err != nil || id != "" {
		t.Fatal("ambiguous legacy match", id, err)
	}
	if id, _, err := matchingIntent(run, name, ids[1]); err != nil || id != ids[1] {
		t.Fatal("exact witness lost", id, err)
	}
	if id, _, err := matchingIntent(run, "templates/other.json", ids[1]); err != nil || id != "" {
		t.Fatal("intent matched unrelated path", id, err)
	}
	file := filepath.Join(run.Dir(), "evidence/uploads", ids[1]+"-intent.json")
	write(t, file, contents(file)+" ")
	if _, _, err := matchingIntent(run, name, ids[1]); err == nil {
		t.Fatal("accepted changed intent evidence")
	}
}
