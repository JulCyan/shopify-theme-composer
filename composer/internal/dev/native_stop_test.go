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
	"testing/synctest"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func TestNativeStopObservationAllowsCompleteReadback(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		parent, cancel := context.WithCancelCause(t.Context())
		cancel(errors.New("interrupt signal received"))
		started := time.Now()
		calls := 0
		err := observeNativeStop(parent, func(ctx context.Context) error {
			calls++
			for _, step := range []time.Duration{4, 3, 3, 19, 3, 3} {
				timer := time.NewTimer(step * time.Second)
				select {
				case <-ctx.Done():
					timer.Stop()
					return ctx.Err()
				case <-timer.C:
				}
			}
			return nil
		})
		if err != nil || calls != 1 || time.Since(started) != 35*time.Second {
			t.Fatalf("complete readback was cut off or retried: elapsed=%s calls=%d err=%v", time.Since(started), calls, err)
		}
	})
}

func TestNativeStopObservationDeadlineRetainsCause(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		parent, cancel := context.WithCancel(t.Context())
		cancel()
		started := time.Now()
		calls := 0
		err := observeNativeStop(parent, func(ctx context.Context) error {
			calls++
			<-ctx.Done()
			return errors.Join(ctx.Err(), errors.New("private-cli-output"))
		})
		if !errors.Is(err, context.DeadlineExceeded) || calls != 1 || time.Since(started) != 90*time.Second {
			t.Fatalf("stop readback lost its deadline or cause: elapsed=%s calls=%d err=%v", time.Since(started), calls, err)
		}
		status, reason, next := termination(errors.Join(context.Canceled, errRuntimeUnsettled, err), context.Canceled, true, true)
		if status != runstate.Incomplete || !strings.Contains(reason, "timed out") || !strings.Contains(reason, "pending") || !strings.Contains(next, "run resume") {
			t.Fatalf("deadline was hidden by generic interruption: %s %q %q", status, reason, next)
		}
		if strings.Contains(reason+next+err.Error(), "private-cli-output") {
			t.Fatal("stop diagnostic exposed external output")
		}
	})
}

func TestNativeStopObservationFailureRetainsCause(t *testing.T) {
	for _, cause := range []error{shopify.ErrNetwork, shopify.ErrAuthentication, ErrTargetChanged} {
		t.Run(cause.Error(), func(t *testing.T) {
			err := observeNativeStop(t.Context(), func(context.Context) error {
				return errors.Join(cause, errors.New("private-cli-output"))
			})
			if !errors.Is(err, cause) {
				t.Fatal("stop observation lost its original cause", err)
			}
			status, reason, next := termination(errors.Join(context.Canceled, errRuntimeUnsettled, err), context.Canceled, true, true)
			if status != runstate.Incomplete || !strings.Contains(reason, "observation failed") || !strings.Contains(reason, "pending") || !strings.Contains(next, "run resume") {
				t.Fatalf("stop failure was hidden: %s %q %q", status, reason, next)
			}
			if strings.Contains(reason+next+err.Error(), "private-cli-output") {
				t.Fatal("stop diagnostic exposed external output")
			}
			if reasonForCause, _ := shopify.Diagnostic(cause); reasonForCause != "" && !strings.Contains(reason, reasonForCause) {
				t.Fatal("stop diagnostic dropped the classified failure", reason)
			}
		})
	}
}

func TestNativeStoppedConfirmationPreservesUnresolvedProducers(t *testing.T) {
	const name = "assets/base.css"
	for _, scenario := range []string{
		"joined current run", "no joined proof", "new source", "different remote", "explicit upload",
		"other running producer", "other terminal producer", "other target", "other command", "different observation target", "canceled observation",
	} {
		t.Run(scenario, func(t *testing.T) {
			f, w := nativeFixture(t)
			target := *w.run.Manifest.Target
			w.nativeTarget = target
			base := maps.Clone(w.remote)
			original := string(base[name].Bytes)
			for _, value := range []string{"B", "C", original, "D", original} {
				files := maps.Clone(base)
				files[name] = theme.File{Bytes: []byte(value), Mode: 0644}
				if err := w.s.recordSent(target, w.runID, name, files, base); err != nil {
					t.Fatal(err)
				}
			}
			b, err := w.s.binding()
			if err != nil {
				t.Fatal(err)
			}
			remote := maps.Clone(base)
			wantSource := original
			ctx := t.Context()
			switch scenario {
			case "new source":
				wantSource = "later source C"
				write(t, filepath.Join(f.p.Root, "theme", name), wantSource)
			case "different remote":
				remote[name] = theme.File{Bytes: []byte("late remote write"), Mode: 0644}
			case "explicit upload":
				b.Sent[name][0].Before = contentID(base, name)
				b.Sent[name][0].Intent = strings.Repeat("a", 64)
			case "other running producer", "other terminal producer", "other target", "other command":
				otherTarget, command := target, "dev"
				if scenario == "other target" {
					otherTarget.ID = "43"
				}
				if scenario == "other command" {
					command = "build"
				}
				other, err := runstate.Create(f.p, runstate.Options{Store: w.s.store, Context: w.s.context, Command: command, Target: &otherTarget})
				if err != nil {
					t.Fatal(err)
				}
				if err = other.Start(); err != nil {
					t.Fatal(err)
				}
				if scenario != "other running producer" {
					if err = other.Finish(runstate.Incomplete, "synthetic stopped producer", "observe"); err != nil {
						t.Fatal(err)
					}
				}
				b.Sent[name][0].Run = other.Manifest.ID
			case "canceled observation":
				canceled, cancel := context.WithCancel(ctx)
				cancel()
				ctx = canceled
			}
			if err = w.s.saveBinding(b); err != nil {
				t.Fatal(err)
			}
			before, err := os.ReadFile(filepath.Join(f.p.Root, w.s.dir, "binding.json"))
			if err != nil {
				t.Fatal(err)
			}
			if scenario == "no joined proof" {
				retired, err := w.s.settleStopped(ctx, &b, maps.Clone(base), remote, "")
				if err != nil || retired {
					t.Fatal("ordinary stopped observation accepted a running producer", retired, err)
				}
			} else {
				seen := backfill.Inputs{Origin: backfill.Origin{Kind: backfill.ActiveDev, Target: &target}, Base: base, Candidate: remote}
				if scenario == "different observation target" {
					other := target
					other.ID = "43"
					seen.Origin.Target = &other
				}
				err = w.confirmNativeStop(ctx, &seen)
				if scenario == "different observation target" {
					if !errors.Is(err, ErrTargetChanged) {
						t.Fatal(err)
					}
				} else if scenario == "canceled observation" {
					if !errors.Is(err, context.Canceled) {
						t.Fatal(err)
					}
				} else if err != nil {
					t.Fatal(err)
				}
			}
			confirmed := scenario == "joined current run" || scenario == "other terminal producer"
			after, err := w.s.binding()
			if err != nil || (len(after.Sent[name]) == 0) != confirmed {
				t.Fatal("wrong native queue retirement", after.Sent, err)
			}
			if after.Base != b.Base || contents(filepath.Join(f.p.Root, "theme", name)) != wantSource {
				t.Fatal("stop confirmation changed the agreed base or later source")
			}
			if !confirmed && contents(filepath.Join(f.p.Root, w.s.dir, "binding.json")) != string(before) {
				t.Fatal("unresolved stop changed its durable queue")
			}
			current, err := runstate.Load(f.p, w.s.store, w.runID)
			if err != nil || current.Manifest.Status != runstate.Running {
				t.Fatal("stop confirmation prematurely finished the supervisor", err)
			}
			records, err := filepath.Glob(filepath.Join(f.p.Root, w.s.dir, "stopped/*.json"))
			if err != nil || (len(records) == 1) != confirmed {
				t.Fatal("wrong stopped evidence", records, err)
			}
			if confirmed {
				var record struct {
					Joined string                   `json:"joined_native_run"`
					Final  map[string][]sentVersion `json:"retired_staging_witnesses"`
				}
				if err = json.Unmarshal([]byte(contents(records[0])), &record); err != nil || record.Joined != w.runID || len(record.Final[name]) != 5 {
					t.Fatal("retirement lost its producer or ordered witnesses", record, err)
				}
			}
			if _, err := os.Stat(filepath.Join(f.remote, "log")); !errors.Is(err, os.ErrNotExist) {
				t.Fatal("local stop confirmation invoked the fake CLI", err)
			}
		})
	}
}

func TestNativeStopAndOwnerConfirmationShareObservedBase(t *testing.T) {
	const name = "templates/index.json"
	f, w := nativeFixture(t)
	target := *w.run.Manifest.Target
	w.nativeTarget = target
	base := maps.Clone(w.remote)
	for _, value := range []string{`{"sections":{},"order":[],"value":2}`, `{"sections":{},"order":[],"value":3}`, `{"sections":{},"order":[],"value":1}`, `{"sections":{},"order":[],"value":4}`, `{"sections":{},"order":[],"value":1}`} {
		files := maps.Clone(base)
		files[name] = theme.File{Bytes: []byte(value), Mode: 0644}
		if err := w.s.recordSent(target, w.runID, name, files, base); err != nil {
			t.Fatal(err)
		}
	}
	remote := maps.Clone(base)
	const observed = "{\n  \"sections\": {}, \"order\": [], \"value\": 1\n}\n"
	remote[name] = theme.File{Bytes: []byte(observed), Mode: 0644}
	seen := backfill.Inputs{Origin: backfill.Origin{Kind: backfill.ActiveDev, Target: &target}, Base: base, Candidate: remote}
	if err := w.confirmNativeStop(t.Context(), &seen); err != nil {
		t.Fatal(err)
	}
	// The independent stop observation agreed with the final queued value.
	// A later source edit must survive, without reverting the confirmed raw base.
	owner := filepath.Join(f.p.Root, "stores/alpha", name)
	const later = `{"sections":{},"order":[],"value":5}`
	write(t, owner, later)
	if err := w.confirmNativeOwners(t.Context(), seen); err != nil {
		t.Fatal(err)
	}
	b, err := w.s.binding()
	if err != nil {
		t.Fatal(err)
	}
	confirmed, err := backfill.LoadSnapshot(t.Context(), f.p, w.s.store, w.s.ref(target.ID, "base", b.Base))
	if err != nil || string(confirmed[name].Bytes) != observed || len(b.Sent) != 0 || contents(owner) != later {
		t.Fatalf("owner confirmation reverted stop observation or new source: base=%q pending=%v err=%v", confirmed[name].Bytes, b.Sent, err)
	}
}

func TestNativeOwnerConfirmationUsesIndependentObservation(t *testing.T) {
	const name = "templates/index.json"
	for _, tc := range []struct {
		name, owner, remote, wantBase   string
		pending, protected, wrongTarget bool
		deleted                         bool
	}{
		{name: "pure Editor without upload witnesses", owner: `{"sections":{},"order":[],"value":2}`, remote: `{"sections":{},"order":[],"value":2}`, wantBase: `{"sections":{},"order":[],"value":2}`},
		{name: "later local edit", owner: `{"sections":{},"order":[],"value":3}`, remote: `{"sections":{},"order":[],"value":2}`, wantBase: `{"sections":{},"order":[],"value":1}`},
		{name: "later remote edit", owner: `{"sections":{},"order":[],"value":2}`, remote: `{"sections":{},"order":[],"value":3}`, wantBase: `{"sections":{},"order":[],"value":1}`},
		{name: "outstanding upload", owner: `{"sections":{},"order":[],"value":2}`, remote: `{"sections":{},"order":[],"value":2}`, wantBase: `{"sections":{},"order":[],"value":1}`, pending: true},
		{name: "remote owned", owner: `{"sections":{},"order":[],"value":2}`, remote: `{"sections":{},"order":[],"value":2}`, wantBase: `{"sections":{},"order":[],"value":1}`, protected: true},
		{name: "different target", owner: `{"sections":{},"order":[],"value":2}`, remote: `{"sections":{},"order":[],"value":2}`, wantBase: `{"sections":{},"order":[],"value":1}`, wrongTarget: true},
		{name: "confirmed store-only deletion", deleted: true},
		{name: "pending store-only deletion", deleted: true, pending: true, wantBase: `{"sections":{},"order":[],"value":1}`},
		{name: "protected store-only deletion", deleted: true, protected: true, wantBase: `{"sections":{},"order":[],"value":1}`},
	} {
		t.Run(tc.name, func(t *testing.T) {
			f := setup(t)
			if tc.deleted {
				if err := os.Remove(filepath.Join(f.p.Root, "theme", name)); err != nil {
					t.Fatal(err)
				}
			}
			if tc.protected {
				f.p = f.changeConfig(t, func(c *project.Config) { c.RemoteOwnedPatterns = []string{name} })
			}
			s, err := selectScope(f.p, f.client, f.o)
			if err != nil {
				t.Fatal(err)
			}
			build, err := theme.ComposeContext(t.Context(), f.p, s.store)
			if err != nil {
				t.Fatal(err)
			}
			base := maps.Clone(build.Tree)
			base[name] = theme.File{Bytes: []byte(`{"sections":{},"order":[],"value":1}`), Mode: 0644}
			target := runstate.Target{Store: s.store, Domain: s.sel.Domain, ID: "42", Role: "development", Context: s.context}
			if err := os.MkdirAll(filepath.Join(f.p.Root, s.dir), 0700); err != nil {
				t.Fatal(err)
			}
			if err := s.bind(t.Context(), target, base); err != nil {
				t.Fatal(err)
			}
			observed := maps.Clone(base)
			observed[name] = theme.File{Bytes: []byte(tc.remote), Mode: 0644}
			owner := filepath.Join(f.p.Root, "stores/alpha", name)
			write(t, owner, tc.owner)
			if tc.deleted {
				if err := os.Remove(owner); err != nil {
					t.Fatal(err)
				}
				delete(observed, name)
			}
			if tc.pending {
				if err := s.recordSent(target, "native-owner-review", name, observed, base); err != nil {
					t.Fatal(err)
				}
			}
			seen := backfill.Inputs{Origin: backfill.Origin{Kind: backfill.ActiveDev, Target: &target}, Base: base, Candidate: observed}
			if tc.wrongTarget {
				other := target
				other.ID = "43"
				seen.Origin.Target = &other
			}
			w := watcher{s: s}
			err = w.confirmNativeOwners(t.Context(), seen)
			if tc.wrongTarget {
				if !errors.Is(err, ErrTargetChanged) {
					t.Fatal("different target advanced the owner anchor", err)
				}
			} else if err != nil {
				t.Fatal(err)
			}
			binding, err := s.binding()
			if err != nil {
				t.Fatal(err)
			}
			ref := s.ref(target.ID, "base", binding.Base)
			confirmed, err := backfill.LoadSnapshot(t.Context(), f.p, s.store, ref)
			if err != nil {
				t.Fatal(err)
			}
			want := theme.Tree{name: {Bytes: []byte(tc.wantBase), Mode: 0644}}
			if tc.deleted && tc.wantBase == "" {
				if _, present := confirmed[name]; present {
					t.Fatal("independently confirmed store-only deletion retained its old baseline")
				}
			} else if !equal(confirmed, want, name) {
				t.Fatalf("wrong restart anchor: got %s, want %s", confirmed[name].Bytes, tc.wantBase)
			}
			if tc.deleted {
				for _, file := range []string{owner, filepath.Join(f.p.Root, "theme", name)} {
					if _, err := os.Stat(file); !errors.Is(err, os.ErrNotExist) {
						t.Fatal("confirmation recreated a deleted local path", file, err)
					}
				}
			} else if contents(owner) != tc.owner || contents(filepath.Join(f.p.Root, "theme", name)) != `{"sections":{},"order":[],"value":1}` {
				t.Fatal("stop confirmation changed local content")
			}
			if (len(binding.Sent[name]) > 0) != tc.pending {
				t.Fatal("owner confirmation retired an upload witness")
			}
			if _, err := os.Stat(filepath.Join(f.remote, "log")); !errors.Is(err, os.ErrNotExist) {
				t.Fatal("pure anchor confirmation invoked the fake CLI", err)
			}
			if tc.wantBase == tc.owner && !tc.protected && !tc.wrongTarget && !tc.deleted {
				// The next independent Editor observation must remain a one-sided
				// change after restarting from the newly agreed baseline.
				next := maps.Clone(observed)
				next[name] = theme.File{Bytes: []byte(`{"sections":{},"order":[],"value":4}`), Mode: 0644}
				cursor := s.ref(target.ID, "candidate", theme.RawDigest(next))
				plan, err := backfill.Plan(t.Context(), f.p, s.store, backfill.Inputs{
					Origin: backfill.Origin{Kind: backfill.ActiveDev, Target: &target, BaseRef: ref, Cursor: cursor},
					Base:   confirmed, Candidate: next,
				})
				if err != nil {
					t.Fatal(err)
				}
				found := false
				for _, entry := range plan.Entries {
					if entry.Path == name {
						found = entry.Status == "accepted"
					}
				}
				if !found {
					t.Fatal("next Editor change conflicted with the completed backflow", plan.Entries)
				}
			}
		})
	}
}
