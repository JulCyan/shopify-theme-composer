package backfill

import (
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/devsync"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

type transaction struct {
	p                  project.Project
	dir, plan, attempt string
	capture            bool
}

type journal struct {
	Version     int           `json:"version"`
	Capture     bool          `json:"captured_original,omitempty"`
	Plan        string        `json:"plan"`
	Attempt     string        `json:"attempt,omitempty"`
	Pending     *BackfillPlan `json:"pending,omitempty"`
	SourceAfter string        `json:"source_after,omitempty"`
}

func (tx transaction) active() string  { return path.Join(tx.dir, "pending.json") }
func (tx transaction) receipt() string { return path.Join(tx.dir, "receipts", tx.plan+".json") }

func (tx *transaction) begin(pl BackfillPlan) error {
	tx.attempt = rand.Text()
	tx.capture = true
	b, err := json.Marshal(journal{Version: 1, Plan: tx.plan, Attempt: tx.attempt, Capture: true, Pending: &pl})
	if err != nil {
		return err
	}
	if err := fsutil.MkdirAll(tx.p.Root, tx.attemptDir(), 0700); err != nil {
		return err
	}
	if err := tx.recordProgress(0); err != nil {
		return err
	}
	return fsutil.AtomicCreate(tx.p.Root, tx.active(), b, 0600)
}

func (tx transaction) attemptDir() string { return path.Join(tx.dir, "attempts", tx.attempt) }

// The frontier is independent of per-file identity witnesses. A loss of both
// a started marker and its inode witness must not turn a published item into
// an untouched one. Only the small progress record changes for each entry.
type progress struct {
	Version int    `json:"version"`
	Attempt string `json:"attempt"`
	Started int    `json:"started"`
}

func (tx transaction) recordProgress(started int) error {
	b, err := json.Marshal(progress{Version: 1, Attempt: tx.attempt, Started: started})
	if err != nil {
		return err
	}
	return fsutil.AtomicWrite(tx.p.Root, path.Join(tx.attemptDir(), "progress.json"), b, 0600)
}

func (tx transaction) frontier() (int, error) {
	b, err := fsutil.ReadFile(tx.p.Root, path.Join(tx.attemptDir(), "progress.json"))
	if errors.Is(err, fs.ErrNotExist) {
		return -1, nil
	} // Older attempts require per-item evidence.
	if err != nil {
		return 0, err
	}
	var value progress
	if err := decode(b, &value); err != nil {
		return 0, err
	}
	if value.Version != 1 || value.Attempt != tx.attempt || value.Started < 0 {
		return 0, errors.New("invalid backfill attempt progress")
	}
	return value.Started, nil
}

func (tx transaction) cleanup() error {
	if _, err := fsutil.Resolve(tx.p.Root, tx.attemptDir()); err != nil {
		return err
	}
	root, err := os.OpenRoot(tx.p.Root)
	if err != nil {
		return err
	}
	defer root.Close()
	if err := root.RemoveAll(tx.attemptDir()); err != nil {
		return err
	}
	return remove(tx.p, tx.active())
}

func (tx transaction) load(name string) (*journal, error) {
	b, err := fsutil.ReadFile(tx.p.Root, name)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var j journal
	if err := decode(b, &j); err != nil {
		return nil, err
	}
	if j.Version != 1 || !fsutil.SHA256(j.Plan) {
		return nil, errors.New("invalid backfill journal")
	}
	return &j, nil
}

func (tx transaction) loadReceipt() (*journal, error) {
	receipt, err := tx.load(tx.receipt())
	if err != nil {
		return nil, err
	}
	if receipt != nil && (receipt.Plan != tx.plan || !fsutil.SHA256(receipt.SourceAfter)) {
		return nil, errors.New("backfill receipt does not match the plan")
	}
	return receipt, nil
}

// A committed journal is left intact until Recover verifies its outputs or
// Apply passes the full preflight for an explicitly requested new attempt.
type pendingAttempt struct {
	transaction
	review    *BackfillPlan
	entries   []Entry
	committed bool
}

func (tx transaction) inspectPending(alias string, sel project.Store) (*pendingAttempt, error) {
	pending, err := tx.load(tx.active())
	if err != nil || pending == nil {
		return nil, err
	}
	if pending.Pending == nil || pending.Pending.Digest != pending.Plan {
		return nil, errors.New("pending backfill payload does not match journal")
	}
	if err := pending.Pending.checkScope(tx.p, alias); err != nil {
		return nil, err
	}
	if !fsutil.Segment(pending.Attempt) {
		return nil, errors.New("pending backfill lacks attempt ownership evidence; inspect before recovery")
	}
	entries, _, err := batch(tx.p, sel, *pending.Pending)
	if err != nil {
		return nil, err
	}
	tx.plan, tx.attempt, tx.capture = pending.Plan, pending.Attempt, pending.Capture
	receipt, err := tx.loadReceipt()
	if err != nil {
		return nil, err
	}
	return &pendingAttempt{transaction: tx, review: pending.Pending, entries: entries, committed: receipt != nil && receipt.Attempt == tx.attempt}, nil
}

// An interrupted cleanup may have removed some witnesses. Inspect everything
// that still exists before deleting any retained inode, including legacy deletes.
func (tx transaction) verifyWitnesses(entries []Entry) error {
	root, err := os.OpenRoot(tx.p.Root)
	if err != nil {
		return err
	}
	defer root.Close()
	for i, e := range entries {
		if _, err := tx.operation(i, e).inspectWitnesses(tx.p, root); err != nil {
			return err
		}
	}
	return nil
}

func (tx transaction) verifyPublication(entries []Entry) error {
	root, err := os.OpenRoot(tx.p.Root)
	if err != nil {
		return err
	}
	defer root.Close()
	for i, e := range entries {
		op := tx.operation(i, e)
		if e.Before != nil {
			if err := verifyFile(tx.p, op.original(), e.Before); err != nil {
				return err
			}
		}
		if !e.Delete && !sameRegular(root, op.witness, op.Destination) {
			return op.unknown()
		}
		if _, err := op.inspectWitnesses(tx.p, root); err != nil {
			return err
		}
	}
	return nil
}

func (pending pendingAttempt) cleanCommitted() error {
	if err := pending.verifyWitnesses(pending.entries); err != nil {
		return err
	}
	return pending.cleanup()
}

func verifyOutputs(p project.Project, entries []Entry) error {
	for _, e := range entries {
		if err := verifyFile(p, e.Destination, after(e)); err != nil {
			return err
		}
	}
	return nil
}

// An interrupted batch may only report rollback when every recovery operation succeeded.
func aborted(cause, rollback error) (WriteOutcome, error) {
	if rollback != nil {
		return Unconfirmed, errors.Join(cause, rollback)
	}
	return RolledBack, cause
}
func (tx transaction) commit(ctx context.Context, pl BackfillPlan, entries []Entry, write func(project.Project, operation) error) (WriteOutcome, error) {
	for i, e := range entries {
		if err := ctx.Err(); err != nil {
			return aborted(err, tx.rollback(entries[:i]))
		}
		if err := verifyFile(tx.p, e.Destination, e.Before); err != nil {
			return aborted(err, tx.rollback(entries[:i]))
		}
		op := tx.operation(i, e)
		if err := op.prepare(tx.p); err != nil {
			return aborted(err, tx.rollback(entries[:i]))
		}
		if err := tx.recordProgress(i + 1); err != nil {
			return aborted(err, tx.rollback(entries[:i]))
		}
		if err := write(tx.p, op); err != nil {
			var untouched noWrite
			if errors.As(err, &untouched) {
				// Persist the definitive failed publication for any later recovery.
				if cleanupErr := op.discardPreparation(tx.p); cleanupErr != nil {
					return Unconfirmed, errors.Join(err, cleanupErr)
				}
				if progressErr := tx.recordProgress(i); progressErr != nil {
					return Unconfirmed, errors.Join(err, progressErr)
				}
				return aborted(err, tx.rollback(entries[:i]))
			}
			return aborted(err, tx.rollback(entries[:i+1]))
		}
	}
	live, _, _, err := selectProject(tx.p, pl.Store)
	if err != nil {
		return aborted(err, tx.rollback(entries))
	}
	if live.Config.Digest() != pl.Config {
		return aborted(errors.New("configuration changed during backfill"), tx.rollback(entries))
	}
	source, err := theme.ComposeContext(ctx, live, pl.Store)
	if err != nil {
		return aborted(err, tx.rollback(entries))
	}
	if err := verifyComposed(pl, source); err != nil {
		return aborted(err, tx.rollback(entries))
	}
	if err := verifyOutputs(tx.p, entries); err != nil {
		return aborted(err, tx.rollback(entries))
	}
	if err := tx.verifyPublication(entries); err != nil {
		return aborted(err, tx.rollback(entries))
	}
	b, err := json.Marshal(journal{Version: 1, Plan: tx.plan, Attempt: tx.attempt, SourceAfter: source.SourceDigest})
	if err == nil {
		err = fsutil.MkdirAll(tx.p.Root, path.Dir(tx.receipt()), 0700)
	}
	if err == nil {
		err = fsutil.AtomicWrite(tx.p.Root, tx.receipt(), b, 0600)
	}
	if err != nil {
		return aborted(err, tx.rollback(entries))
	}
	// A durable receipt is the commit point. A subsequent replay can finish cleanup.
	if err := tx.cleanup(); err != nil {
		return CommittedCleanupPending, err
	}
	return Committed, nil
}

func (tx transaction) rollback(entries []Entry) error {
	frontier, err := tx.frontier()
	if err != nil {
		return err
	}
	for i := len(entries) - 1; i >= 0; i-- {
		untouched := frontier >= 0 && i >= frontier
		err = errors.Join(err, tx.operation(i, entries[i]).rollback(tx.p, untouched))
	}
	if err != nil {
		return fmt.Errorf("recover backfill plan %s after inspecting the destinations: %w", tx.plan, err)
	}
	return tx.cleanup()
}

// Recover reconciles an interrupted store transaction using its persisted before-images.
// Unknown external edits are preserved and reported; a completed receipt is never undone.
func Recover(ctx context.Context, p project.Project, store string) error {
	_, err := recoverPending(ctx, p, store, "", nil)
	return err
}

// RecoverPlan selects one original transaction while holding its store lock.
// A saved plan can also attest the scope when its transaction is already gone.
func RecoverPlan(ctx context.Context, p project.Project, store, digest string, saved *BackfillPlan) (string, error) {
	if !fsutil.SHA256(digest) || saved != nil && saved.Digest != digest {
		return "conflict", ErrDrift
	}
	return recoverPending(ctx, p, store, digest, saved)
}

func recoverPending(ctx context.Context, p project.Project, store, expected string, saved *BackfillPlan) (string, error) {
	if err := ctx.Err(); err != nil {
		return "unconfirmed", err
	}
	p, alias, _, err := selectProject(p, store)
	if err != nil {
		return "unconfirmed", err
	}
	dir := stateDir(alias)
	unlock, err := lockTransaction(p, dir)
	if err != nil {
		return "unconfirmed", err
	}
	defer unlock()
	p, alias, sel, err := selectProject(p, alias)
	if err != nil {
		return "conflict", err
	}
	if saved != nil {
		if err := saved.checkScope(p, alias); err != nil {
			return "conflict", err
		}
	}
	tx := transaction{p: p, dir: dir}
	pending, err := tx.inspectPending(alias, sel)
	if err != nil {
		return "conflict", err
	}
	if pending == nil {
		if expected != "" && saved == nil {
			return "conflict", fmt.Errorf("%w: no matching local plan or transaction", ErrDrift)
		}
		return "no_pending", nil
	}
	if expected != "" && expected != pending.plan {
		return "conflict", fmt.Errorf("%w: pending transaction belongs to another plan", ErrDrift)
	}
	if pending.committed {
		if err := verifyOutputs(p, pending.entries); err != nil {
			return "conflict", err
		}
		if err := pending.cleanCommitted(); err != nil {
			return "conflict", err
		}
		return "committed_cleanup", nil
	}
	if err := pending.rollback(pending.entries); err != nil {
		return "conflict", err
	}
	return string(RolledBack), nil
}

// UnlinkedAttempts lists attempt directories without a matching observed journal.
// A running writer can be between mkdir and publication. This read-only diagnostic
// never removes an attempt or interprets its presence as a committed mutation.
func UnlinkedAttempts(p project.Project, alias string) ([]string, error) {
	alias, _, err := p.SelectStore(alias)
	if err != nil {
		return nil, err
	}
	return unlinkedAttempts(p, alias)
}

func unlinkedAttempts(p project.Project, alias string) ([]string, error) {
	tx := transaction{p: p, dir: stateDir(alias)}
	name, err := fsutil.Resolve(p.Root, path.Join(tx.dir, "attempts"))
	if err != nil {
		return nil, err
	}
	entries, err := os.ReadDir(name)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	j, err := tx.load(tx.active())
	if err != nil {
		return nil, err
	}
	var unlinked []string
	for _, entry := range entries {
		if !entry.IsDir() || !fsutil.Segment(entry.Name()) {
			return nil, errors.New("unexpected backfill attempt entry")
		}
		if j == nil || entry.Name() != j.Attempt {
			unlinked = append(unlinked, entry.Name())
		}
	}
	return unlinked, nil
}

func verifyComposed(pl BackfillPlan, actual theme.Build) error {
	source, err := overlay.HashThemeFiles(actual.FrozenSourceFiles())
	if err != nil {
		return err
	}
	if pl.SourceAfter != source || pl.ArtifactAfter != actual.Digest || pl.Governance != governanceDigest(actual) {
		return fmt.Errorf("%w: composition or governance changed during backfill", ErrDrift)
	}
	owners := buildOwners(actual)
	for _, entry := range pl.Entries {
		if entry.Status != "accepted" {
			continue
		}
		owner, exists := owners[entry.Path]
		if entry.Delete && exists || !entry.Delete && (!exists || owner.SourcePath != entry.Owner.SourcePath ||
			owner.Layer != entry.Owner.Layer) {
			return fmt.Errorf("%w: write did not materialize with the expected owner for %s", ErrDrift, entry.Path)
		}
	}
	return nil
}

// Shared source and overlays may be written by plans for different stores.
// The lock order also preserves the per-store transaction ownership boundary.
func lockTransaction(p project.Project, dir string) (func(), error) {
	if err := fsutil.MkdirAll(p.Root, dir, 0700); err != nil {
		return nil, err
	}
	unlockTheme, err := lockStore(p.Root, path.Dir(dir), false)
	if err != nil {
		return nil, err
	}
	unlockStore, err := lockStore(p.Root, dir, false)
	if err != nil {
		_ = unlockTheme()
		return nil, err
	}
	return func() {
		_ = unlockStore()
		_ = unlockTheme()
	}, nil
}

// A crashed transaction can hold unpublished shared input in its destinations.
// Reconcile it before another store is allowed to compose and write.
func checkOtherStoreTransactions(p project.Project, alias string) error {
	if err := devsync.CheckRetained(p.Root); err != nil {
		return err
	}
	stores, err := backfillStores(p)
	if err != nil {
		return err
	}
	for _, other := range stores {
		if other == alias {
			continue
		}
		if err := checkPendingStore(p, other); err != nil {
			return err
		}
	}
	return nil
}

func checkPendingStore(p project.Project, store string) error {
	j, err := pendingJournal(p, store)
	if err != nil || j == nil {
		return err
	}
	return &PendingJournalError{PendingJournal: *j}
}

// LockIdleTheme excludes backfill publication while a development binding is
// being migrated. Inspect the journal and attempt directories even for a store
// removed from the config, since its interrupted writes may touch shared files.
func LockIdleTheme(p project.Project, alias string) (func(), error) {
	unlock, err := lockTransaction(p, stateDir(alias))
	if err != nil {
		return nil, err
	}
	if err := checkIdleTheme(p); err != nil {
		unlock()
		return nil, err
	}
	return unlock, nil
}

func checkIdleTheme(p project.Project) error {
	if err := devsync.CheckRetained(p.Root); err != nil {
		return err
	}
	stores, err := backfillStores(p)
	if err != nil {
		return err
	}
	for _, store := range stores {
		if err := checkPendingStore(p, store); err != nil {
			return err
		}
		dir, err := fsutil.Resolve(p.Root, path.Join(stateDir(store), "attempts"))
		if err != nil {
			return err
		}
		attempts, err := os.ReadDir(dir)
		if errors.Is(err, fs.ErrNotExist) {
			continue
		}
		if err != nil {
			return err
		}
		if len(attempts) > 0 {
			return fmt.Errorf("inspect unfinished backfill attempts for store %q", store)
		}
	}
	return nil
}
