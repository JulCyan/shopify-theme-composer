package dev

import (
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestStoppedSnapshotSettlesCoalescedFinalContent(t *testing.T) {
	const name = "assets/base.css"
	f := setup(t)
	write(t, filepath.Join(f.remote, "no-native-upload"), "1")
	f.o.Interval = time.Minute
	s, e := selectScope(f.p, f.client, f.o)
	if e != nil {
		t.Fatal(e)
	}
	r, stop := f.start(t)
	func() {
		defer stop()
		rt, e := theme.Read(r.Runtime)
		if e != nil {
			t.Fatal(e)
		}
		w := watcher{s: s, o: f.o, runID: r.RunID, dir: r.Runtime, staged: rt}
		for _, v := range []string{"B", "C", "B"} {
			write(t, filepath.Join(f.p.Root, "theme", name), v)
			if _, e = w.tick(t.Context()); e != nil {
				t.Fatal(e)
			}
		}
		write(t, filepath.Join(f.remote, "tree", name), "B")
		if _, e = s.sample(t.Context(), "dev"); e != nil {
			t.Fatal(e)
		}
		// A failed closing observation must leave the queue for a later snapshot,
		// even though the native writer and watcher have both stopped.
		write(t, filepath.Join(f.remote, "fail-pull"), "1")
	}()
	old, e := runstate.Load(f.p, "alpha", r.RunID)
	if e != nil || old.Manifest.Status != runstate.Incomplete {
		t.Fatal(e, old)
	}
	if e = os.Remove(filepath.Join(f.remote, "fail-pull")); e != nil {
		t.Fatal(e)
	}
	if _, e = Snapshot(t.Context(), f.p, f.client, f.o); e != nil {
		t.Fatal(e)
	}
	b, e := s.binding()
	if e != nil || len(b.Sent[name]) != 0 {
		t.Fatalf("停止后回读与最终暂存内容一致，仍保留队列 %v (%v)", b.Sent[name], e)
	}
	old, e = runstate.Load(f.p, "alpha", r.RunID)
	if e != nil || old.Manifest.Status != runstate.Incomplete {
		t.Fatal(e, old)
	}
}
