package themefs

import (
	"context"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
)

// ErrObservedFileChanged means an ordinary file moved or changed mid-scan.
// Callers may discard that entire observation and start a new one.
var ErrObservedFileChanged = errors.New("theme file changed during observation")

// WalkTheme reads allowed Shopify roots and rejects extra entries in strict mode.
// Bind each directory for the duration of its visit. A name may be moved
// during traversal; only bytes from the checked file handle may reach visit.
func WalkTheme(ctx context.Context, root string, strict bool, visit func(string, fs.FileMode, []byte) error) error {
	return WalkThemeSelected(ctx, root, strict, nil, visit)
}

// WalkThemeSelected checks every theme entry but reads contents only when selected.
// visit still receives excluded entries, with nil contents, for whole-tree checks.
// A nil selection reads all contents, as WalkTheme does.
func WalkThemeSelected(ctx context.Context, root string, strict bool, selected func(string) bool, visit func(string, fs.FileMode, []byte) error) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	root, err := fsutil.Absolute(root)
	if err != nil {
		return err
	}
	// An ancestor can be exchanged while preserving the leaf directory.
	// Bind the named chain once, then verify it before accepting the scan.
	var ancestors []os.FileInfo
	for name := root; ; name = filepath.Dir(name) {
		info, err := os.Lstat(name)
		if err != nil {
			return err
		}
		// Resolve deferred Windows file IDs while collecting the chain.
		if !info.IsDir() || !os.SameFile(info, info) {
			return fmt.Errorf("theme ancestor must be a real directory: %s", name)
		}
		ancestors = append(ancestors, info)
		if filepath.Dir(name) == name {
			break
		}
	}
	dir, err := openWalkDir(nil, root)
	if err != nil {
		return err
	}
	defer dir.close()
	actual, err := dir.file.Stat()
	if err != nil || !os.SameFile(ancestors[0], actual) {
		return fmt.Errorf("theme root changed during open: %s", root)
	}
	if err := verifyWalkAncestors(root, ancestors); err != nil {
		return err
	}
	var strictRoots map[string]os.FileInfo
	if strict {
		entries, err := walkEntries(ctx, dir)
		if err != nil {
			return err
		}
		strictRoots = make(map[string]os.FileInfo, len(entries))
		for _, entry := range entries {
			if !IsAllowedRootDir(entry.Name()) || !entry.IsDir() {
				return fmt.Errorf("unexpected theme output entry %q", entry.Name())
			}
			strictRoots[entry.Name()] = entry
		}
	}
	for _, top := range AllowedRootDirs() {
		if err := ctx.Err(); err != nil {
			return err
		}
		info := strictRoots[top]
		if strict {
			if info == nil {
				continue
			}
		} else {
			info, err = dir.lstat(top)
			if errors.Is(err, fs.ErrNotExist) {
				continue
			}
			if err != nil {
				return err
			}
		}
		if !info.IsDir() {
			return fmt.Errorf("theme root %q must be a real directory", top)
		}
		if err := walkDirectory(ctx, dir, top, info, top, strict, selected, visit); err != nil {
			return err
		}
	}
	if err := verifyWalkAncestors(root, ancestors); err != nil {
		return err
	}
	return ctx.Err()
}

func verifyWalkAncestors(root string, ancestors []os.FileInfo) error {
	name := root
	for _, original := range ancestors {
		now, err := os.Lstat(name)
		if err != nil || !os.SameFile(original, now) || !now.IsDir() {
			return fmt.Errorf("theme ancestor identity changed: %s", name)
		}
		name = filepath.Dir(name)
	}
	return nil
}

// Readdir with FileInfo can silently drop a name that disappeared during
// stat. Keep the full list, then bind every entry before visiting the first.
func walkEntries(ctx context.Context, dir *walkDir) ([]os.FileInfo, error) {
	names, err := dir.file.Readdirnames(-1)
	if err != nil {
		return nil, err
	}
	return bindWalkEntries(ctx, dir, names)
}

func bindWalkEntries(ctx context.Context, dir *walkDir, names []string) ([]os.FileInfo, error) {
	slices.Sort(names)
	entries := make([]os.FileInfo, 0, len(names))
	for _, name := range names {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		info, err := dir.lstat(name)
		if errors.Is(err, fs.ErrNotExist) {
			return nil, fmt.Errorf("%w: %w", ErrObservedFileChanged, err)
		}
		if err != nil {
			return nil, err
		}
		if runtime.GOOS == "windows" && !os.SameFile(info, info) {
			return nil, fmt.Errorf("cannot identify theme entry %q", name)
		}
		entries = append(entries, info)
	}
	return entries, nil
}

func walkDirectory(ctx context.Context, parent *walkDir, name string, expected os.FileInfo, prefix string, strict bool, selected func(string) bool, visit func(string, fs.FileMode, []byte) error) error {
	dir, err := openWalkDir(parent, name)
	if err != nil {
		return err
	}
	defer dir.close()
	actual, err := dir.file.Stat()
	if err != nil || !actual.IsDir() || !os.SameFile(expected, actual) {
		return fmt.Errorf("theme directory identity changed: %s", dir.file.Name())
	}
	if err := parent.verify(name, expected); err != nil {
		return err
	}
	entries, err := walkEntries(ctx, dir)
	if err != nil {
		return err
	}
	for _, info := range entries {
		if err := ctx.Err(); err != nil {
			return err
		}
		name := info.Name()
		relative := prefix + "/" + name
		if info.Mode()&os.ModeSymlink != 0 {
			return fmt.Errorf("theme path %q is a symbolic link", relative)
		}
		if !ThemePath(relative) {
			if strict {
				return fmt.Errorf("invalid theme output path %q", relative)
			}
			continue
		}
		if info.IsDir() {
			if err := walkDirectory(ctx, dir, name, info, relative, strict, selected, visit); err != nil {
				return err
			}
			continue
		}
		if !info.Mode().IsRegular() {
			return fmt.Errorf("theme path %q is not a regular file", relative)
		}
		var data []byte
		if selected == nil || selected(relative) {
			data, err = readWalkFile(ctx, dir, info)
		} else {
			err = verifyWalkFile(dir, info)
		}
		if err != nil {
			return err
		}
		if err := visit(relative, info.Mode().Perm(), data); err != nil {
			return err
		}
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	return parent.verify(name, expected)
}

func readWalkFile(ctx context.Context, dir *walkDir, expected os.FileInfo) ([]byte, error) {
	name := expected.Name()
	file, err := dir.openFile(name)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, fmt.Errorf("%w: %w", ErrObservedFileChanged, err)
	}
	if err != nil {
		return nil, err
	}
	defer file.Close()
	now, err := file.Stat()
	if err != nil || !matchesWalkEntry(expected, now) {
		return nil, fmt.Errorf("%w: %q during open", ErrObservedFileChanged, name)
	}
	body, err := io.ReadAll(file)
	if err != nil {
		return nil, err
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	now, err = file.Stat()
	if err != nil || !matchesWalkEntry(expected, now) || int64(len(body)) != expected.Size() {
		return nil, fmt.Errorf("%w: %q during read", ErrObservedFileChanged, name)
	}
	if err := verifyWalkFile(dir, expected); err != nil {
		return nil, err
	}
	return body, nil
}

func verifyWalkFile(dir *walkDir, expected os.FileInfo) error {
	name := expected.Name()
	current, err := dir.lstat(name)
	if errors.Is(err, fs.ErrNotExist) || err == nil && current.Mode().IsRegular() && !matchesWalkEntry(expected, current) {
		return fmt.Errorf("%w: %q during observation", ErrObservedFileChanged, name)
	}
	if err != nil {
		return err
	}
	if !current.Mode().IsRegular() {
		return fmt.Errorf("theme path %q is not a regular file", name)
	}
	return nil
}

func matchesWalkEntry(expected, actual os.FileInfo) bool {
	return actual != nil && actual.Mode() == expected.Mode() && os.SameFile(expected, actual) &&
		(expected.IsDir() || actual.Size() == expected.Size() && actual.ModTime().Equal(expected.ModTime()))
}

func (dir *walkDir) verify(name string, expected os.FileInfo) error {
	current, err := dir.lstat(name)
	if err != nil || !matchesWalkEntry(expected, current) {
		return fmt.Errorf("theme entry %q changed during observation", name)
	}
	return nil
}

func ThemePath(name string) bool {
	if !fsutil.Relative(name) {
		return false
	}
	for _, part := range strings.Split(name, "/") {
		if strings.HasPrefix(part, ".") {
			return false
		}
	}
	root, _, nested := strings.Cut(name, "/")
	return nested && IsAllowedRootDir(root)
}
