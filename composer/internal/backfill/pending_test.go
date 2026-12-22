//go:build darwin || linux

package backfill

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"testing"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
)

func TestPendingJournalsOnlyIdentifiesVerifiedStores(t *testing.T) {
	p := fixture(t)
	if journals, err := PendingJournals(p); err != nil || len(journals) != 0 {
		t.Fatalf("clean status: %+v %v", journals, err)
	}
	if _, err := os.Stat(filepath.Join(p.Root, project.StateDir, "backfill")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("status created transaction state: %v", err)
	}
	var want []PendingJournal
	for _, alias := range []string{"alpha", "beta"} {
		write(t, p, "stores/"+alias+"/"+settings, `{"v":1}`)
		in := inputs(tree(settings, `{"v":1}`), tree(settings, `{"v":2}`))
		in.Origin.Target.Store = alias
		plan, err := Plan(t.Context(), p, alias, in)
		if err != nil {
			t.Fatal(err)
		}
		tx := transaction{p: p, plan: plan.Digest, dir: stateDir(alias)}
		if err := tx.begin(plan); err != nil {
			t.Fatal(err)
		}
		want = append(want, PendingJournal{Store: alias, Plan: plan.Digest})
	}
	if got, err := PendingJournals(p); err != nil || !slices.Equal(got, want) {
		t.Fatalf("multiple journals: %+v %v", got, err)
	}
	for _, j := range want {
		if pl, err := PendingReview(p, j.Store, j.Plan); err != nil || pl.Digest != j.Plan || pl.Store != j.Store {
			t.Fatalf("pending review for %s: %s %v", j.Store, pl.Digest, err)
		}
	}
	// A journal copied into another store must not supply an actionable digest.
	write(t, p, stateDir("beta")+"/pending.json", string(content(t, p, stateDir("alpha")+"/pending.json")))
	var invalid *PendingJournalError
	if _, err := PendingJournals(p); !errors.As(err, &invalid) || invalid.Store != "beta" || invalid.Plan != "" || invalid.Err == nil {
		t.Fatalf("foreign journal accepted: %v", err)
	}
	if _, err := PendingReview(p, "alpha", want[0].Plan); err == nil {
		t.Error("duplicate journal made the embedded plan selectable")
	}
}

func TestUnlinkedAttemptsByStoreIsReadOnly(t *testing.T) {
	p, _, pl := ready(t)
	if got, err := UnlinkedAttemptsByStore(p); err != nil || len(got) != 0 {
		t.Fatalf("empty state: %v %v", got, err)
	}
	if _, err := os.Lstat(filepath.Join(p.Root, project.StateDir, "backfill")); !os.IsNotExist(err) {
		t.Fatalf("query created state: %v", err)
	}
	tx := transaction{p: p, dir: stateDir("alpha"), plan: pl.Digest}
	if err := tx.begin(pl); err != nil {
		t.Fatal(err)
	}
	for _, rel := range []string{"alpha/attempts/last", "alpha/attempts/first", "removed/attempts/unlinked"} {
		write(t, p, project.StateDir+"/backfill/"+rel+"/progress.json", "{}")
	}
	want := []string{"first", "last"}
	got, err := UnlinkedAttemptsByStore(p)
	if err != nil || len(got) != 2 || !slices.Equal(got["alpha"], want) || !slices.Equal(got["removed"], []string{"unlinked"}) {
		t.Fatalf("missed unlinked attempts or included active one: %v %v", got, err)
	}
	if ids, err := UnlinkedAttempts(p, "alpha"); err != nil || !slices.Equal(ids, want) {
		t.Fatalf("per-store query changed: %v %v", ids, err)
	}
	if _, err := UnlinkedAttempts(p, "removed"); err == nil {
		t.Error("removed store became selectable")
	}
	if err := os.Symlink(t.TempDir(), filepath.Join(p.Root, stateDir("removed"), "attempts", "link")); err != nil {
		t.Fatal(err)
	}
	if got, err := UnlinkedAttemptsByStore(p); err == nil || len(got) != 0 {
		t.Fatalf("unsafe attempts reported as valid: %v %v", got, err)
	}
}

func TestEditorLeaseExcludesSourceFreezesAndOtherEditors(t *testing.T) {
	p := fixture(t)
	release, err := AcquireSourceWrite(t.Context(), p)
	if err != nil {
		t.Fatal(err)
	}
	defer release()
	// Callers without a cancellation signal cannot safely wait.
	if _, err := AcquireSourceRead(context.Background(), p); !errors.Is(err, runstate.ErrLocked) {
		t.Fatalf("source freeze entered an Editor write: %v", err)
	}
	if _, err := AcquireSourceWrite(context.Background(), p); !errors.Is(err, runstate.ErrLocked) {
		t.Fatalf("another Editor entered the same write: %v", err)
	}
	wait, cancel := context.WithTimeout(t.Context(), 50*time.Millisecond)
	defer cancel()
	if _, err := AcquireSourceWrite(wait, p); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("Editor wait was not cancellable: %v", err)
	}
}

func TestSourceReadLeaseAllowsConcurrentStoresAndCancelsBehindWriter(t *testing.T) {
	p := fixture(t)
	ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
	defer cancel()
	first, err := AcquireSourceRead(ctx, p)
	if err != nil {
		t.Fatal(err)
	}
	second, err := AcquireSourceRead(ctx, p)
	if err != nil {
		first()
		t.Fatal(err)
	}
	first()
	if release, err := lockTransaction(p, stateDir("alpha")); err == nil {
		release()
		t.Fatal("writer entered a frozen source read")
	} else if !errors.Is(err, runstate.ErrLocked) {
		t.Fatal(err)
	}
	second()
	writer, err := lockTransaction(p, stateDir("beta"))
	if err != nil {
		t.Fatal(err)
	}
	defer writer()
	wait, stop := context.WithTimeout(ctx, 50*time.Millisecond)
	defer stop()
	if release, err := AcquireSourceRead(wait, p); err == nil {
		release()
		t.Fatal("reader saw an in-flight write")
	} else if !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("reader failed instead of waiting for a live transaction: %v", err)
	}
}
