//go:build darwin || linux

package dev

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path"
	"path/filepath"
	"testing"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func TestStagedManagedVersionConfirmedIndependently(t *testing.T) {
	for _, tc := range []struct{ action, remote, want string }{{"continuous", "B", "C"}, {"restart", "B", "C"}, {"editor", "external", "external"}} {
		t.Run(tc.action, func(t *testing.T) {
			f := setup(t)
			f.o.Interval = time.Minute
			r, stop := f.start(t)
			stop()
			s, err := selectScope(f.p, f.client, f.o)
			if err != nil {
				t.Fatal(err)
			}
			ctx := context.Background()
			rt, err := theme.Read(r.Runtime)
			if err != nil {
				t.Fatal(err)
			}
			w := watcher{s: s, o: f.o, runID: r.RunID, dir: r.Runtime, staged: rt}
			local := filepath.Join(f.p.Root, "theme/assets/base.css")
			file := filepath.Join(r.Runtime, "assets/base.css")
			write(t, local, "B")
			if _, err = w.tick(ctx); err != nil || contents(file) != "B" {
				t.Fatal("first save", err)
			}
			write(t, filepath.Join(f.remote, "tree/assets/base.css"), tc.remote)
			write(t, local, "C")
			if tc.action == "restart" {
				r, stop = f.start(t)
				defer stop()
				file = filepath.Join(r.Runtime, "assets/base.css")
				rt, err = theme.Read(r.Runtime)
				if err != nil {
					t.Fatal(err)
				}
				w = watcher{s: s, o: f.o, runID: r.RunID, dir: r.Runtime, staged: rt}
			}
			res, err := w.tick(ctx)
			if err != nil || contents(file) != tc.want {
				t.Fatalf("second save: got %q want %q, err %v", contents(file), tc.want, err)
			}
			if tc.action == "editor" {
				for _, en := range res.Plan.Entries {
					if en.Path == "assets/base.css" && en.Status != "rejected" {
						t.Fatal("external code escaped review")
					}
				}
			}
		})
	}
}

func TestShutdownRequiresSettledCancellation(t *testing.T) {
	for _, tc := range []struct {
		name    string
		err     error
		ready   bool
		pending bool
		want    runstate.Status
	}{
		{"read-only", context.Canceled, true, false, runstate.Succeeded},
		{"confirmed rollback", errors.Join(context.Canceled, nil), true, false, runstate.Succeeded},
		{"rollback failed", errors.Join(context.Canceled, errors.New("rollback failed")), true, false, runstate.Incomplete},
		{"unacknowledged stage", context.Canceled, true, true, runstate.Incomplete},
		{"startup canceled", context.Canceled, false, false, runstate.Incomplete},
	} {
		t.Run(tc.name, func(t *testing.T) {
			status, _, _ := termination(tc.err, context.Canceled, tc.ready, tc.pending)
			if status != tc.want {
				t.Fatalf("got %s want %s", status, tc.want)
			}
		})
	}
}

func TestActualStopBetweenTwoManagedSaves(t *testing.T) {
	f := setup(t)
	r, stop := f.start(t)
	local := filepath.Join(f.p.Root, "theme/assets/base.css")
	write(t, local, "B")
	waitFor(t, func() bool { return contents(filepath.Join(r.Runtime, "assets/base.css")) == "B" })
	stop()
	write(t, filepath.Join(f.remote, "tree/assets/base.css"), "B")
	write(t, local, "C")
	r, stop = f.start(t)
	defer stop()
	waitFor(t, func() bool { return contents(filepath.Join(r.Runtime, "assets/base.css")) == "C" })
}

func TestSameObservedContentIgnoresNonExecutableModeDifferences(t *testing.T) {
	f := setup(t)
	r, stop := f.start(t)
	stop()
	s, e := selectScope(f.p, f.client, f.o)
	if e != nil {
		t.Fatal(e)
	}
	b, e := s.binding()
	if e != nil {
		t.Fatal(e)
	}
	old, e := theme.Read(r.Runtime)
	if e != nil {
		t.Fatal(e)
	}
	for k, v := range old {
		v.Mode = 0600
		old[k] = v
	}
	b.Base = theme.RawDigest(old)
	b.Sent = nil
	if e = s.saveTree(t.Context(), s.ref(b.Target.ID, "base", b.Base), old); e != nil {
		t.Fatal(e)
	}
	b.Seal = b.checksum()
	raw, e := json.Marshal(b)
	if e != nil {
		t.Fatal(e)
	}
	if e = fsutil.AtomicWrite(s.p.Root, path.Join(s.dir, "binding.json"), raw, 0600); e != nil {
		t.Fatal(e)
	}
	snap, e := Snapshot(t.Context(), f.p, f.client, f.o)
	if e != nil {
		t.Fatal(e)
	}
	if snap.Plan.Base != b.Base || snap.Plan.Base != snap.Plan.Candidate {
		t.Fatal("non-executable mode changed observation identity")
	}
	for _, entry := range snap.Plan.Entries {
		if entry.Status != "unchanged" {
			t.Fatal(entry)
		}
	}
}
func TestManagedOutstandingVersionsAndExternalInvalidation(t *testing.T) {
	for _, test := range []struct {
		name   string
		remote []string
		want   string
	}{{"ordered", []string{"B", "C"}, "C"}, {"foreign invalidates stale C", []string{"foreign", "C"}, "A"}} {
		t.Run(test.name, func(t *testing.T) {
			tree := func(v string) theme.Tree { return theme.Tree{"assets/a.css": {Mode: 0644, Bytes: []byte(v)}} }
			base := tree("A")
			b := binding{Sent: map[string][]sentVersion{"assets/a.css": {{Run: "alpha", Content: contentID(tree("B"), "assets/a.css")}, {Run: "beta", Content: contentID(tree("C"), "assets/a.css")}}}}
			for _, r := range test.remote {
				acknowledge(&b, base, tree(r))
			}
			if len(b.Sent) != 0 || string(base["assets/a.css"].Bytes) != test.want {
				t.Fatalf("remaining %v, confirmed %q", b.Sent, base["assets/a.css"].Bytes)
			}
		})
	}
}

func TestRepeatedStagingReceiptsAcrossSamplesAndRestart(t *testing.T) {
	const name = "assets/base.css"
	for _, scenario := range []string{"running", "restart", "external"} {
		t.Run(scenario, func(t *testing.T) {
			f := setup(t)
			write(t, filepath.Join(f.remote, "no-native-upload"), "1")
			// Drive the normal watcher ticks synchronously, with a real server/target
			// lease. The long background interval keeps the readback sequence deterministic.
			f.o.Interval = time.Minute
			s, err := selectScope(f.p, f.client, f.o)
			if err != nil {
				t.Fatal(err)
			}
			var result Result
			var stop func()
			var w watcher
			start := func() {
				result, stop = f.start(t)
				rt, e := theme.Read(result.Runtime)
				if e != nil {
					t.Fatal(e)
				}
				w = watcher{s: s, o: f.o, runID: result.RunID, dir: result.Runtime, staged: rt}
			}
			finish := func() {
				if stop != nil {
					fn := stop
					stop = nil
					fn()
				}
			}
			defer finish()
			start()
			local := filepath.Join(f.p.Root, "theme", name)
			remote := filepath.Join(f.remote, "tree", name)
			stage := func(value string) *Result {
				t.Helper()
				write(t, local, value)
				r, e := w.tick(t.Context())
				if e != nil || r == nil {
					t.Fatalf("stage %q: result present %v, error %v", value, r != nil, e)
				}
				return r
			}
			readback := func(value string) {
				t.Helper()
				write(t, remote, value)
				if _, err := s.sample(t.Context(), "dev"); err != nil {
					t.Fatal(err)
				}
			}
			pending := func(want ...string) {
				t.Helper()
				b, e := s.binding()
				if e != nil {
					t.Fatal(e)
				}
				versions := b.Sent[name]
				if len(versions) != len(want) {
					t.Fatalf("pending receipts: got %d, want %v", len(versions), want)
				}
				for i, value := range want {
					if versions[i].Content != theme.FileDigest([]byte(value)) {
						t.Fatalf("receipt %d differs from %q", i, value)
					}
				}
			}
			for _, value := range []string{"B", "C", "B"} {
				stage(value)
			}
			pending("B", "C", "B")
			readback("B")
			pending("C", "B")
			readback("B")
			pending("C", "B")
			if scenario == "restart" {
				// Only an unobserved stop remains ambiguous after both writers join.
				write(t, filepath.Join(f.remote, "fail-pull"), "1")
				finish()
				run, e := runstate.Load(f.p, "alpha", result.RunID)
				if e != nil || run.Manifest.Status != runstate.Incomplete {
					t.Fatalf("ambiguous stop: %v %v", run, e)
				}
				if e = os.Remove(filepath.Join(f.remote, "fail-pull")); e != nil {
					t.Fatal(e)
				}
				rejected, err := Run(t.Context(), f.p, f.client, f.o)
				if rejected.Ready || !errors.Is(err, errRuntimeUnsettled) {
					t.Fatal("a new writer crossed an unresolved native queue", rejected.Ready, err)
				}
				pending("C", "B")
				if _, err := Snapshot(t.Context(), f.p, f.client, f.o); err != nil {
					t.Fatal(err)
				}
				start()
				pending()
				return
			}
			if scenario == "external" {
				write(t, remote, "editor")
				review := stage("D")
				pending()
				if contents(filepath.Join(result.Runtime, name)) != "editor" || contents(local) != "D" {
					t.Fatal("external edit or local source lost")
				}
				for _, en := range review.Plan.Entries {
					if en.Path == name && en.Status == "rejected" {
						return
					}
				}
				t.Fatal("missing external edit review")
			}
			write(t, remote, "C")
			report := stage("D")
			if contents(filepath.Join(result.Runtime, name)) != "D" {
				t.Fatal("runtime did not receive the next local save")
			}
			for _, en := range report.Plan.Entries {
				if en.Path == name && en.Status != "unchanged" {
					t.Fatalf("delayed C classified %s", en.Status)
				}
			}
			pending("B", "D")
			readback("C")
			pending("B", "D")
			readback("B")
			pending("D")
			readback("D")
			pending()
		})
	}
}

func TestUnchangedRemoteCannotAcknowledgeLaterReturnToBase(t *testing.T) {
	const name = "assets/base.css"
	tree := func(v string) theme.Tree { return theme.Tree{name: {Mode: 0644, Bytes: []byte(v)}} }
	base := tree("B")
	b := binding{Sent: map[string][]sentVersion{name: {{Run: "alpha", Content: contentID(tree("C"), name)}, {Run: "alpha", Content: contentID(tree("B"), name)}}}}
	for range 3 {
		if acknowledge(&b, base, tree("B")) || len(b.Sent[name]) != 2 {
			t.Fatal("unchanged B consumed an unobserved transition through C")
		}
	}
}

func TestRuntimeAlignmentOnlyTracksAnActualPendingRoundTrip(t *testing.T) {
	f := setup(t)
	write(t, filepath.Join(f.remote, "no-native-upload"), "1")
	f.o.Interval = time.Minute
	r, stop := f.start(t)
	defer stop()
	s, err := selectScope(f.p, f.client, f.o)
	if err != nil {
		t.Fatal(err)
	}
	rt, err := theme.Read(r.Runtime)
	if err != nil {
		t.Fatal(err)
	}
	w := watcher{s: s, o: f.o, runID: r.RunID, dir: r.Runtime, staged: rt}
	const name = "assets/base.css"
	remote := filepath.Join(f.remote, "tree", name)
	local := filepath.Join(f.p.Root, "theme", name)
	tick := func(p, v string) {
		t.Helper()
		write(t, p, v)
		if _, err := w.tick(t.Context()); err != nil {
			t.Fatal(err)
		}
	}
	count := func(want int) {
		t.Helper()
		b, err := s.binding()
		if err != nil {
			t.Fatal(err)
		}
		if got := len(b.Sent[name]); got != want {
			t.Fatalf("pending %d; want %d", got, want)
		}
	}
	// Both remote changes are independently observed. Restoring the runtime to
	// the original content does not create a new unconfirmed local save.
	tick(remote, "editor")
	tick(remote, "alpha")
	count(0)
	// With a real intervening local change in flight the return to the currently
	// observed value does need a witness.
	tick(local, "C")
	tick(local, "alpha")
	count(2)
	tick(remote, "alpha")
	count(2)
	tick(remote, "C")
	count(1)
	tick(remote, "alpha")
	count(0)
}

func TestAdjacentHistoricalStagesRequireObservationBeforeRestart(t *testing.T) {
	const name = "assets/base.css"
	f := setup(t)
	write(t, filepath.Join(f.remote, "no-native-upload"), "1")
	f.o.Interval = time.Minute
	s, err := selectScope(f.p, f.client, f.o)
	if err != nil {
		t.Fatal(err)
	}
	r, stop := f.start(t)
	rt, err := theme.Read(r.Runtime)
	if err != nil {
		t.Fatal(err)
	}
	w := watcher{s: s, o: f.o, runID: r.RunID, dir: r.Runtime, staged: rt}
	write(t, filepath.Join(f.p.Root, "theme", name), "B")
	if _, err = w.tick(t.Context()); err != nil {
		t.Fatal(err)
	}
	stop()
	rejected, err := Run(t.Context(), f.p, f.client, f.o)
	if rejected.Ready || !errors.Is(err, errRuntimeUnsettled) {
		t.Fatal("a new writer replayed the outstanding value", rejected.Ready, err)
	}
	b, err := s.binding()
	if err != nil {
		t.Fatal(err)
	}
	// Adjacent equal-valued witnesses can exist in historical records. Retain
	// their original run identities and settle them only from actual readback.
	b.Sent[name] = append(b.Sent[name], sentVersion{Run: rejected.RunID, Content: theme.FileDigest([]byte("B"))})
	if err = s.saveBinding(b); err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(f.remote, "tree", name), "B")
	for range 2 {
		if _, err = s.sample(t.Context(), "dev"); err != nil {
			t.Fatal(err)
		}
		observed, err := s.binding()
		if err != nil || len(observed.Sent[name]) != 0 {
			t.Fatal("adjacent historical witnesses did not settle", observed.Sent, err)
		}
	}
	_, stop = f.start(t)
	stop()
	old, err := runstate.Load(f.p, f.o.Store, r.RunID)
	if err != nil || old.Manifest.Status != runstate.Incomplete {
		t.Fatal("recovery rewrote historical outcome", err)
	}
}

func TestRecoverAlreadyObservedAdjacentStages(t *testing.T) {
	const name = "assets/base.css"
	f := setup(t)
	_, stop := f.start(t)
	stop()
	s, err := selectScope(f.p, f.client, f.o)
	if err != nil {
		t.Fatal(err)
	}
	b, err := s.binding()
	if err != nil {
		t.Fatal(err)
	}
	// A previous reader may have advanced the baseline and removed only the
	// first witness in a group of equal values from different runs.
	old := sentVersion{Run: "alpha", Content: theme.FileDigest([]byte(contents(filepath.Join(f.remote, "tree", name))))}
	duplicate := sentVersion{Run: "beta", Content: old.Content}
	different := sentVersion{Run: "beta", Content: theme.FileDigest([]byte("C"))}
	b.Sent = map[string][]sentVersion{name: {old, duplicate, different, duplicate}}
	if err = s.saveBinding(b); err != nil {
		t.Fatal(err)
	}
	for range 2 {
		if _, err = Snapshot(t.Context(), f.p, f.client, f.o); err != nil {
			t.Fatal(err)
		}
		got, err := s.binding()
		if err != nil {
			t.Fatal(err)
		}
		pending := got.Sent[name]
		if got.Base != b.Base || len(pending) != 2 || pending[0] != different || pending[1] != duplicate {
			t.Fatalf("legacy recovery left %v, want [%v %v] with original baseline", pending, different, duplicate)
		}
	}
}
