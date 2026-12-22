package backfill

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
)

// Each entry gets a private witness in this particular attempt. An update and
// its witness share an inode. For a deletion, the rename itself leaves the witness.
type operation struct {
	Entry
	witness  string
	captured bool
}

func (tx transaction) operation(index int, e Entry) operation {
	return operation{Entry: e, captured: tx.capture, witness: path.Join(tx.attemptDir(), fmt.Sprintf("%d.file", index))}
}

func (op operation) prepare(p project.Project) error {
	if !op.Delete {
		if err := fsutil.AtomicCreate(p.Root, op.witness, op.Content, op.Mode); err != nil {
			return err
		}
	}
	// Record preparation before publication. Recovery also checks the independent
	// progress record, inode witness and actual target if this marker is lost.
	return fsutil.AtomicCreate(p.Root, op.witness+".started", nil, 0600)
}

// A failed exclusive link/rename never published the prepared files. Remove
// that evidence before retracting the frontier, so a later recovery can still
// distinguish this definitive no-write from a damaged started marker.
func (op operation) discardPreparation(p project.Project) error {
	root, err := os.OpenRoot(p.Root)
	if err != nil {
		return err
	}
	defer root.Close()
	if _, err := op.inspectWitnesses(p, root); err != nil {
		return err
	}
	for _, name := range []string{op.witness + ".move", op.witness, op.witness + ".started"} {
		if err := remove(p, name); err != nil && !errors.Is(err, fs.ErrNotExist) {
			return err
		}
	}
	return nil
}

// noWrite means the single link/rename which publishes the entry did not succeed.
type noWrite struct{ error }

func (e noWrite) Unwrap() error { return e.error }

func writeEntry(p project.Project, op operation) error {
	if err := verifyFile(p, op.Destination, op.Before); err != nil {
		return noWrite{err}
	}
	if err := fsutil.MkdirAll(p.Root, path.Dir(op.Destination), 0755); err != nil {
		return noWrite{err}
	}
	if _, err := fsutil.Resolve(p.Root, op.witness); err != nil {
		return noWrite{err}
	}
	root, err := os.OpenRoot(p.Root)
	if err != nil {
		return noWrite{err}
	}
	defer root.Close()
	return op.publish(p, root)
}

func (op operation) publish(p project.Project, root *os.Root) error {
	var err error
	switch {
	case op.Delete:
		err = root.Rename(op.Destination, op.witness)
	case op.Before == nil:
		err = root.Link(op.witness, op.Destination)
	default:
		// Retain the original witness through rollback or commit.
		moving := op.witness + ".move"
		if err := root.Link(op.witness, moving); err != nil {
			return noWrite{err}
		}
		err = fsutil.Exchange(root, moving, op.Destination)
	}
	if err != nil {
		return noWrite{err}
	}
	if op.Before != nil {
		// The mutation succeeded. A mismatch is never a noWrite error.
		return verifyFile(p, op.original(), op.Before)
	}
	return nil
}

func (op operation) original() string {
	if op.Delete {
		return op.witness
	}
	return op.witness + ".move"
}

// A pre-exchange link shares the candidate inode. After exchange it holds the
// inode actually replaced, even when an editor saved after the last preflight.
func (op operation) inspectWitnesses(p project.Project, root *os.Root) (foreign string, err error) {
	// A rollback rename is the latest displaced name. Reattach it first when
	// the destination is vacant, even if an older exchanged witness also differs.
	for _, suffix := range []string{".undo", ".move", ""} {
		name := op.witness + suffix
		payload, e := readPayload(p, name)
		if e != nil {
			return "", e
		}
		if payload == nil {
			continue
		}
		if name == op.original() && (op.Delete || !sameRegular(root, op.witness, name)) {
			if !equalPayload(payload, op.Before) {
				return name, op.unknown()
			}
		} else if suffix == "" && sameRegular(root, name, op.Destination) && equalPayload(payload, op.Before) {
			// An in-place manual restoration retains the same inode at the destination.
			continue
		} else if !equalPayload(payload, after(op.Entry)) || (suffix != "" && !sameRegular(root, op.witness, name)) {
			if suffix == ".undo" {
				return name, op.unknown()
			}
			return "", op.unknown()
		}
	}
	return "", nil
}

func (op operation) rollback(p project.Project, outsideFrontier bool) error {
	_, err := fsutil.ReadFile(p.Root, op.witness+".started")
	if errors.Is(err, fs.ErrNotExist) {
		if outsideFrontier {
			// An untouched slot has neither a marker nor any prepared, published or
			// rollback witness. A stale frontier must not hide a surviving inode.
			seen, err := op.hasWitness(p)
			if err != nil {
				return err
			}
			if !seen {
				return nil
			}
		}
		// This entry may have been published. Use its before-image and inode
		// witness below, exactly as for a surviving per-entry marker.
	} else if err != nil {
		return err
	}
	actual, err := readPayload(p, op.Destination)
	if err != nil {
		return err
	}
	root, err := os.OpenRoot(p.Root)
	if err != nil {
		return err
	}
	defer root.Close()

	claimed := op.witness + ".undo"
	if _, err := fsutil.Resolve(p.Root, claimed); err != nil {
		return err
	}
	foreign, checkErr := op.inspectWitnesses(p, root)
	if checkErr != nil {
		if foreign != "" {
			checkErr = fmt.Errorf("%w; inspect retained file at %s", checkErr, foreign)
			// Recover the editor's name when still vacant or occupied by our
			// staged candidate. A racing replacement is retained in .undo.
			_, undoErr := root.Lstat(claimed)
			if !op.Delete && errors.Is(undoErr, fs.ErrNotExist) && sameRegular(root, op.witness, op.Destination) {
				if e := root.Rename(op.Destination, claimed); e != nil {
					return errors.Join(checkErr, e)
				}
				if !sameRegular(root, op.witness, claimed) {
					foreign = claimed
				}
			}
			if _, e := root.Lstat(op.Destination); errors.Is(e, fs.ErrNotExist) {
				if e = root.Link(foreign, op.Destination); e != nil {
					return errors.Join(checkErr, e)
				}
			}
		}
		return checkErr
	}
	// New updates retain their exchanged original. An absent original on a
	// published update is inconsistent. Legacy journals had no such witness.
	if op.captured && op.Before != nil && !op.Delete && !equalPayload(actual, op.Before) {
		if err := verifyFile(p, op.original(), op.Before); err != nil {
			return op.unknown()
		}
	}
	_, err = root.Lstat(claimed)
	if err == nil {
		return op.finishUndo(p, root, claimed, actual)
	}
	if !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	if equalPayload(actual, op.Before) {
		return nil
	}
	if !equalPayload(actual, after(op.Entry)) {
		return op.unknown()
	}
	if _, err := fsutil.Resolve(p.Root, op.witness); err != nil {
		return err
	}
	if op.Delete {
		if err := verifyFile(p, op.witness, op.Before); err != nil {
			return op.unknown()
		}
		return root.Link(op.witness, op.Destination)
	}
	if !sameRegular(root, op.witness, op.Destination) {
		return op.unknown()
	}
	// Pin the actual name atomically before deciding what to discard. A writer
	// racing the identity check cannot make us unlink its replacement.
	if err := root.Rename(op.Destination, claimed); err != nil {
		return err
	}
	actual, err = readPayload(p, op.Destination)
	if err != nil {
		return err
	}
	return op.finishUndo(p, root, claimed, actual)
}

func (op operation) hasWitness(p project.Project) (bool, error) {
	for _, name := range []string{op.witness, op.witness + ".move", op.witness + ".undo"} {
		file, err := fsutil.Resolve(p.Root, name)
		if err != nil {
			return false, err
		}
		if _, err := os.Lstat(file); err == nil {
			return true, nil
		} else if !errors.Is(err, fs.ErrNotExist) {
			return false, err
		}
	}
	return false, nil
}

func sameRegular(root *os.Root, left, right string) bool {
	a, err := root.Lstat(left)
	if err != nil || !a.Mode().IsRegular() {
		return false
	}
	b, err := root.Lstat(right)
	return err == nil && b.Mode().IsRegular() && os.SameFile(a, b)
}

func (op operation) finishUndo(p project.Project, root *os.Root, claimed string, actual *Payload) error {
	if !sameRegular(root, op.witness, claimed) || verifyFile(p, claimed, after(op.Entry)) != nil {
		// Preserve any foreign inode displaced in the race. If another new file
		// now occupies the destination, retain both paths for inspection.
		if actual == nil {
			if err := root.Link(claimed, op.Destination); err != nil {
				return errors.Join(op.unknown(), fmt.Errorf("preserved %s: %w", claimed, err))
			}
		}
		return errors.Join(op.unknown(), fmt.Errorf("inspect retained file at %s", claimed))
	}
	if equalPayload(actual, op.Before) {
		return nil
	}
	if actual != nil || op.Before == nil {
		return op.unknown()
	}
	if op.captured {
		return root.Link(op.original(), op.Destination)
	}
	return fsutil.AtomicCreate(p.Root, op.Destination, op.Before.Content, op.Before.Mode)
}

func (op operation) unknown() error {
	return fmt.Errorf("preserved destination %s: ownership or content changed; inspect before recovery", op.Destination)
}
