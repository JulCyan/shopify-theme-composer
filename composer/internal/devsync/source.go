package devsync

import (
	"crypto/rand"
	"errors"
	"io/fs"
	"os"
	"path"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
)

const sourceChanged = "source_changed_since_materialization"

// RetainedEdit preserves displaced content when interrupted or when a second
// save prevented rollback. Never choose between these versions automatically.
type RetainedEdit struct{ Directory string }

func (e *RetainedEdit) Error() string {
	return "inspect retained Editor change in " + e.Directory
}

// CheckRetained is called under the theme transaction lock before reading
// sources or writing another Editor change. A status query can race a writer.
func CheckRetained(base string) error {
	state, err := fsutil.Resolve(base, ".composer")
	if err != nil {
		return err
	}
	entries, err := os.ReadDir(state)
	if errors.Is(err, fs.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	for _, entry := range entries {
		if !strings.HasPrefix(entry.Name(), "devsync-") {
			continue
		}
		dir := path.Join(".composer", entry.Name())
		if !entry.IsDir() {
			return &RetainedEdit{dir}
		}
		for _, name := range []string{"original", "original.undo"} {
			if _, err := os.Lstat(path.Join(state, entry.Name(), name)); !errors.Is(err, fs.ErrNotExist) {
				return &RetainedEdit{dir}
			}
		}
	}
	return nil
}

// Missing before means create-only. Missing after means delete. For a
// replacement we compare the file actually displaced, not just its old name.
type sourceWrite struct {
	theme     themecontext.Context
	path      string
	before    fs.FileInfo
	beforeSHA string
	after     []byte
}

func (w sourceWrite) publish() string {
	dest, err := w.theme.ThemePath(w.path)
	if err != nil {
		return "owner_source_path_unsafe"
	}
	base := w.theme.ThemeRoot
	if _, err := fsutil.Resolve(base, dest); err != nil {
		return "owner_source_path_unsafe"
	}
	if w.before == nil {
		if err := fsutil.MkdirAll(base, path.Dir(dest), 0o755); err != nil {
			return "source_write_failed"
		}
		if err := fsutil.AtomicCreate(base, dest, w.after, 0o644); err != nil {
			if errors.Is(err, fs.ErrExist) {
				return sourceChanged
			}
			return "source_write_failed"
		}
		return ""
	}

	failed := "source_write_failed"
	if w.after == nil {
		failed = "source_delete_failed"
	}
	if err := fsutil.MkdirAll(base, ".composer", 0o700); err != nil {
		return failed
	}
	root, err := os.OpenRoot(base)
	if err != nil {
		return failed
	}
	defer root.Close()
	dir := ".composer/devsync-" + rand.Text()
	if err := root.Mkdir(dir, 0o700); err != nil {
		return failed
	}
	defer root.Remove(dir) // Only an empty directory. Never discard a displaced edit.

	moved := dir + "/original"
	// Keep the exact owner path beside any displaced version. A crash may
	// leave either the staged candidate or the displaced source in this slot.
	if err := fsutil.AtomicCreate(base, dir+"/owner", []byte(dest), 0o600); err != nil {
		return failed
	}
	defer func() {
		_, first := root.Lstat(moved)
		_, second := root.Lstat(moved + ".undo")
		if errors.Is(first, fs.ErrNotExist) && errors.Is(second, fs.ErrNotExist) {
			_ = root.Remove(dir + "/owner")
		}
	}()
	var candidate fs.FileInfo
	staged := w.after != nil
	if w.after != nil {
		if err := fsutil.AtomicCreate(base, moved, w.after, w.before.Mode().Perm()); err != nil {
			return failed
		}
		candidate, err = root.Lstat(moved)
		if err != nil || !candidate.Mode().IsRegular() {
			return failed
		}
		defer func() {
			if staged && matchesSource(root, moved, candidate, hashBytes(w.after)) {
				_ = root.Remove(moved)
			}
		}()
	}

	// Recheck after syncing the candidate. A save after this check is
	// detected below by examining the inode captured by rename/exchange.
	if _, err := fsutil.Resolve(base, dest); err != nil {
		return "owner_source_path_unsafe"
	}
	if !matchesSource(root, dest, w.before, w.beforeSHA) {
		return sourceChanged
	}
	if candidate == nil {
		err = root.Rename(dest, moved)
	} else {
		err = fsutil.Exchange(root, moved, dest)
	}
	if err != nil {
		if errors.Is(err, fs.ErrNotExist) {
			return sourceChanged
		}
		return failed
	}
	staged = false

	if !matchesSource(root, moved, w.before, w.beforeSHA) {
		return restoreDisplaced(root, dest, moved, candidate, hashBytes(w.after))
	}
	if err := root.Remove(moved); err != nil {
		return failed
	}
	if !matchesSource(root, dest, candidate, hashBytes(w.after)) {
		return sourceChanged
	}
	return ""
}

func matchesSource(root *os.Root, name string, want fs.FileInfo, sha string) bool {
	info, err := root.Lstat(name)
	if want == nil {
		return errors.Is(err, fs.ErrNotExist)
	}
	if err != nil || !info.Mode().IsRegular() || !os.SameFile(info, want) || info.Mode() != want.Mode() {
		return false
	}
	data, err := root.ReadFile(name)
	return err == nil && hashBytes(data) == sha
}

// Restore only into an empty slot. If another save also raced rollback,
// preserve it at the owner path and retain the first edit for inspection.
func restoreDisplaced(root *os.Root, dest, moved string, candidate fs.FileInfo, sha string) string {
	retained := sourceChanged + " (retained " + path.Dir(moved) + ")"
	if candidate != nil {
		claimed := moved + ".undo"
		if !matchesSource(root, dest, candidate, sha) || root.Rename(dest, claimed) != nil {
			return retained
		}
		if !matchesSource(root, claimed, candidate, sha) {
			_ = root.Link(claimed, dest)
			return retained
		}
		_ = root.Remove(claimed)
	}
	if root.Link(moved, dest) != nil || root.Remove(moved) != nil {
		return retained
	}
	return sourceChanged
}
