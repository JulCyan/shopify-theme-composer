package backfill

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
)

// PendingJournal identifies the local transaction to review. Only a verified
// journal can supply a plan digest. Recovery still verifies the actual files.
type PendingJournal struct {
	Store string `json:"store"`
	Plan  string `json:"plan"`
}

type PendingJournalError struct {
	PendingJournal
	Err error
}

func (e *PendingJournalError) Error() string {
	if e.Plan == "" {
		return fmt.Sprintf("inspect unverifiable backfill journal for store %q", e.Store)
	}
	return fmt.Sprintf("recover pending backfill for store %q (plan %s)", e.Store, e.Plan)
}

func (e *PendingJournalError) Unwrap() error { return e.Err }

// Scan state rather than configured stores. A removed store may still have
// unpublished writes to shared inputs. Status must not create state directories.
func backfillStores(p project.Project) ([]string, error) {
	root, err := fsutil.Resolve(p.Root, path.Join(project.StateDir, "backfill"))
	if err != nil {
		return nil, err
	}
	entries, err := os.ReadDir(root)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var stores []string
	for _, entry := range entries {
		if entry.Type()&fs.ModeSymlink != 0 || entry.IsDir() && !fsutil.Segment(entry.Name()) {
			return nil, errors.New("unsafe store directory in backfill state")
		}
		if entry.IsDir() {
			stores = append(stores, entry.Name())
		}
	}
	return stores, nil
}

// CheckIdleTheme observes the same retained edits, journals and attempts as
// LockIdleTheme without creating state. A writer must recheck under lock.
func CheckIdleTheme(p project.Project) error {
	return checkIdleTheme(p)
}

// UnlinkedAttemptsByStore also covers stores removed from the configuration.
// The presence of an attempt alone never authorizes cleanup or recovery.
func UnlinkedAttemptsByStore(p project.Project) (map[string][]string, error) {
	stores, err := backfillStores(p)
	if err != nil {
		return nil, err
	}
	out := make(map[string][]string)
	for _, store := range stores {
		ids, err := unlinkedAttempts(p, store)
		if err != nil {
			return nil, err
		}
		if len(ids) != 0 {
			out[store] = ids
		}
	}
	return out, nil
}

func verifiedPending(p project.Project, store string) (*pendingAttempt, error) {
	tx := transaction{p: p, dir: stateDir(store)}
	attempt, err := tx.inspectPending(store, p.Config.Stores[store])
	if err != nil {
		return nil, &PendingJournalError{PendingJournal: PendingJournal{Store: store}, Err: err}
	}
	return attempt, nil
}

func pendingJournal(p project.Project, store string) (*PendingJournal, error) {
	attempt, err := verifiedPending(p, store)
	if err != nil || attempt == nil {
		return nil, err
	}
	return &PendingJournal{Store: store, Plan: attempt.plan}, nil
}

// PendingReview returns the exact embedded plan validated by inspectPending.
// It is only for display when a dev plan has no ordinary saved plan file.
func PendingReview(p project.Project, store, digest string) (BackfillPlan, error) {
	if !fsutil.SHA256(digest) {
		return BackfillPlan{}, ErrDrift
	}
	current, alias, _, err := selectProject(p, store)
	if err != nil {
		return BackfillPlan{}, err
	}
	stores, err := backfillStores(current)
	if err != nil {
		return BackfillPlan{}, err
	}
	var match *BackfillPlan
	for _, name := range stores {
		attempt, err := verifiedPending(current, name)
		if err != nil {
			return BackfillPlan{}, err
		}
		if attempt == nil || attempt.plan != digest {
			continue
		}
		if name != alias || match != nil {
			return BackfillPlan{}, ErrDrift
		}
		match = attempt.review
	}
	if match == nil {
		return BackfillPlan{}, fs.ErrNotExist
	}
	return *match, nil
}

// PendingJournals is a read-only observation, ordered by store. A live writer
// may still own the journal. Never infer an abandoned attempt from this alone.
func PendingJournals(p project.Project) ([]PendingJournal, error) {
	stores, err := backfillStores(p)
	if err != nil {
		return nil, err
	}
	var pending []PendingJournal
	for _, store := range stores {
		j, err := pendingJournal(p, store)
		if err != nil {
			return nil, err
		}
		if j != nil {
			pending = append(pending, *j)
		}
	}
	return pending, nil
}

// AcquireSourceRead excludes transaction publication and rollback while dev
// freezes local inputs. Release before remote I/O and before Apply. Concurrent
// stores can inspect the same settled source.
func AcquireSourceRead(ctx context.Context, p project.Project) (func(), error) {
	return acquireSource(ctx, p, true)
}

// AcquireSourceWrite keeps a single Editor change, including any rollback,
// invisible to concurrent source inspections and other managed writers.
func AcquireSourceWrite(ctx context.Context, p project.Project) (func(), error) {
	return acquireSource(ctx, p, false)
}

func acquireSource(ctx context.Context, p project.Project, shared bool) (func(), error) {
	dir := path.Join(project.StateDir, "backfill")
	if err := fsutil.MkdirAll(p.Root, dir, 0700); err != nil {
		return nil, err
	}
	for {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		unlock, err := lockStore(p.Root, dir, shared)
		if errors.Is(err, runstate.ErrLocked) && ctx.Done() != nil {
			// A live transaction should not terminate a healthy watcher.
			select {
			case <-ctx.Done():
				return nil, ctx.Err()
			case <-time.After(25 * time.Millisecond):
				continue
			}
		}
		if err != nil {
			return nil, err
		}
		if err := checkOtherStoreTransactions(p, ""); err != nil {
			_ = unlock()
			return nil, err
		}
		return func() { _ = unlock() }, nil
	}
}
