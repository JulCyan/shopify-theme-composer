package safepath

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"unicode/utf8"

	"golang.org/x/text/unicode/norm"
)

const SnapshotRoot = "snapshots"

// StoreSnapshot accepts only a single named observation under the selected store.
// Paths are relative to the current theme, with forward slashes.
func StoreSnapshot(relative, store string) bool {
	parts := strings.Split(relative, "/")
	return len(parts) == 4 && parts[0] == SnapshotRoot && parts[1] == store &&
		IsSafeSegment(store) && IsSafeSegment(parts[2]) && parts[3] == "theme"
}

func StoreOutput(relative, store string) bool {
	return relative == "dist/"+store && IsSafeSegment(store) || StoreSnapshot(relative, store)
}

// PathKey is the portable identity shared by protection rules and tree paths.
// Preserve the original path for I/O; this key only detects equivalent names.
func PathKey(value string) string { return strings.ToLower(norm.NFC.String(value)) }

// IsPathSegment validates a filesystem path component, not an identifier.
// Unlike IsSafeSegment it permits spaces and Unicode inside a component.
func IsPathSegment(value string) bool {
	return value != "" && value != "." && value != ".." && utf8.ValidString(value) &&
		strings.TrimSpace(value) == value && !strings.ContainsAny(value, "/\\\x00\r\n")
}

func IsSafeSegment(value string) bool {
	if value == "" || strings.ContainsRune(value, 0) || value == "." || value == ".." {
		return false
	}
	if strings.TrimSpace(value) != value || strings.ContainsAny(value, `/\`) {
		return false
	}
	for _, char := range value {
		if char >= 'a' && char <= 'z' {
			continue
		}
		if char >= 'A' && char <= 'Z' {
			continue
		}
		if char >= '0' && char <= '9' {
			continue
		}
		if char == '-' || char == '_' {
			continue
		}
		return false
	}
	return true
}

func CanonicalAbs(path string) (string, error) {
	abs, err := filepath.Abs(path)
	if err != nil {
		return "", err
	}
	if real, err := filepath.EvalSymlinks(abs); err == nil {
		return real, nil
	}

	missing := []string{}
	current := abs
	for {
		real, err := filepath.EvalSymlinks(current)
		if err == nil {
			for i := len(missing) - 1; i >= 0; i-- {
				real = filepath.Join(real, missing[i])
			}
			return real, nil
		}
		parent := filepath.Dir(current)
		if parent == current {
			return abs, nil
		}
		missing = append(missing, filepath.Base(current))
		current = parent
	}
}

func IsSubpath(parent string, child string) bool {
	rel, err := filepath.Rel(parent, child)
	if err != nil {
		return false
	}
	return rel == "." ||
		(rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator)) && !filepath.IsAbs(rel))
}

func RejectSymlinkAncestors(target string, label string) error {
	abs, err := filepath.Abs(target)
	if err != nil {
		return err
	}
	volume := filepath.VolumeName(abs)
	rest := strings.TrimPrefix(abs, volume)
	rest = strings.TrimPrefix(rest, string(filepath.Separator))
	current := volume
	if strings.HasPrefix(abs, string(filepath.Separator)) {
		current = string(filepath.Separator)
	}
	if current == "" {
		current = "."
	}
	for _, part := range strings.Split(rest, string(filepath.Separator)) {
		if part == "" || part == "." {
			continue
		}
		current = filepath.Join(current, part)
		info, err := os.Lstat(current)
		if os.IsNotExist(err) {
			return nil
		}
		if err != nil {
			return err
		}
		if info.Mode()&os.ModeSymlink != 0 {
			return fmt.Errorf("%s contains symlink: %s", label, filepath.ToSlash(current))
		}
	}
	return nil
}

func RejectSymlinksBelow(baseAbs string, targetAbs string, label string) error {
	base, err := filepath.Abs(baseAbs)
	if err != nil {
		return err
	}
	target, err := filepath.Abs(targetAbs)
	if err != nil {
		return err
	}
	rel, err := filepath.Rel(base, target)
	if err != nil {
		return err
	}
	if rel == "." {
		return RejectSymlinkAncestors(target, label)
	}
	if rel == ".." || strings.HasPrefix(rel, ".."+string(filepath.Separator)) || filepath.IsAbs(rel) {
		return fmt.Errorf("%s must stay inside root", label)
	}
	current := base
	for _, part := range strings.Split(rel, string(filepath.Separator)) {
		if part == "" || part == "." {
			continue
		}
		current = filepath.Join(current, part)
		info, err := os.Lstat(current)
		if os.IsNotExist(err) {
			return nil
		}
		if err != nil {
			return err
		}
		if info.Mode()&os.ModeSymlink != 0 {
			return fmt.Errorf("%s contains symlink: %s", label, filepath.ToSlash(current))
		}
	}
	return nil
}

func AtomicWriteFile(path string, data []byte, perm os.FileMode) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	tmp, err := os.CreateTemp(filepath.Dir(path), "."+filepath.Base(path)+".tmp-*")
	if err != nil {
		return err
	}
	tmpName := tmp.Name()
	cleanup := true
	defer func() {
		if cleanup {
			_ = os.Remove(tmpName)
		}
	}()
	if _, err := tmp.Write(data); err != nil {
		_ = tmp.Close()
		return err
	}
	if err := tmp.Chmod(perm); err != nil {
		_ = tmp.Close()
		return err
	}
	if err := tmp.Sync(); err != nil {
		_ = tmp.Close()
		return err
	}
	if err := tmp.Close(); err != nil {
		return err
	}
	if err := os.Rename(tmpName, path); err != nil {
		return err
	}
	cleanup = false
	return nil
}

func AtomicCreateFile(path string, data []byte, perm os.FileMode) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	tmp, err := os.CreateTemp(filepath.Dir(path), "."+filepath.Base(path)+".tmp-*")
	if err != nil {
		return err
	}
	tmpName := tmp.Name()
	defer os.Remove(tmpName)
	if _, err := tmp.Write(data); err != nil {
		_ = tmp.Close()
		return err
	}
	if err := tmp.Chmod(perm); err != nil {
		_ = tmp.Close()
		return err
	}
	if err := tmp.Sync(); err != nil {
		_ = tmp.Close()
		return err
	}
	if err := tmp.Close(); err != nil {
		return err
	}
	return os.Link(tmpName, path)
}

// TemplateRoots are reserved for the tool, collaboration and project metadata.
// Return a new list so callers cannot change the policy across operations.
func TemplateRoots() []string {
	return []string{"composer", ".agents", ".specify", ".github", ".codex", "specs", "docs", "integrations", "reviews", "scripts", "tests", "Makefile", "AGENTS.md", "README.md", "CONTRIBUTING.md", "SECURITY.md", "LICENSE", "THIRD_PARTY_NOTICES.md", "licenses"}
}

func TemplateRoot(segment string) bool {
	key := PathKey(segment)
	for _, name := range TemplateRoots() {
		if key == PathKey(name) {
			return true
		}
	}
	return false
}
