// Package fsutil provides containment checks and staged local file operations.
package fsutil

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
)

var segmentPattern = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$`)

func Segment(value string) bool {
	return segmentPattern.MatchString(value)
}

// Relative accepts canonical slash-delimited paths portable across supported hosts.
func Relative(value string) bool {
	if !fs.ValidPath(value) || value == "." || strings.ContainsAny(value, "\\\x00:") {
		return false
	}
	for _, part := range strings.Split(value, "/") {
		if part == ".." || strings.ContainsAny(part, "\r\n\t") {
			return false
		}
	}
	return true
}

// Absolute returns a clean absolute path and refuses existing symbolic links in it.
func Absolute(name string) (string, error) {
	if name == "" {
		return "", errors.New("path is empty")
	}
	absolute, err := filepath.Abs(name)
	if err != nil {
		return "", err
	}
	// macOS provides /tmp and /var as built-in aliases used by os.TempDir.
	if runtime.GOOS == "darwin" {
		for _, prefix := range []string{"/tmp", "/var"} {
			if absolute == prefix || strings.HasPrefix(absolute, prefix+"/") {
				absolute = "/private" + absolute
				break
			}
		}
	}
	var components []string
	for current := absolute; ; current = filepath.Dir(current) {
		if current == filepath.Dir(current) {
			break
		}
		components = append(components, current)
	}
	for index := len(components) - 1; index >= 0; index-- {
		info, err := os.Lstat(components[index])
		if errors.Is(err, fs.ErrNotExist) {
			break
		}
		if err != nil {
			return "", err
		}
		if info.Mode()&os.ModeSymlink != 0 {
			return "", fmt.Errorf("symbolic link is not allowed: %s", components[index])
		}
		if index > 0 && !info.IsDir() {
			return "", fmt.Errorf("path parent is not a directory: %s", components[index])
		}
	}
	return absolute, nil
}

func Resolve(root, relative string) (string, error) {
	if !Relative(relative) {
		return "", fmt.Errorf("invalid relative path %q", relative)
	}
	root, err := Absolute(root)
	if err != nil {
		return "", err
	}
	return Absolute(filepath.Join(root, filepath.FromSlash(relative)))
}

func RelativeTo(root, absolute string) (string, error) {
	absolute, err := Absolute(absolute)
	if err != nil {
		return "", err
	}
	root, err = Absolute(root)
	if err != nil {
		return "", err
	}
	relative, err := filepath.Rel(root, absolute)
	if err != nil {
		return "", err
	}
	if !Relative(filepath.ToSlash(relative)) {
		return "", fmt.Errorf("path must be inside the project: %s", absolute)
	}
	return filepath.ToSlash(relative), nil
}

// Within includes equality and compares slash-delimited paths case-insensitively.
func Within(parent, child string) bool {
	prefix := PathKey(parent)
	value := PathKey(child)
	return prefix == "" || value == prefix || strings.HasPrefix(value, prefix+"/")
}

func Overlap(first, second string) bool {
	return Within(first, second) || Within(second, first)
}

// PathKey gives canonical keys for potential disk aliases, including names which
// have not been created yet. Existing paths also require device/inode checks.
func PathKey(value string) string {
	return safepath.PathKey(value)
}

// PathSet compares declared theme paths using the same portable identity as
// filesystem collision checks. Actual tree names retain their original spelling.
type PathSet map[string]bool

func NewPathSet(names []string) PathSet {
	paths := make(PathSet, len(names))
	for _, name := range names {
		paths[PathKey(name)] = true
	}
	return paths
}
func (paths PathSet) Contains(name string) bool {
	return len(paths) > 0 && paths[PathKey(name)]
}

func PathWithin(parent, child string) (bool, error) {
	return comparePaths(parent, child, false)
}

func PathsOverlap(first, second string) (bool, error) {
	return comparePaths(first, second, true)
}

func comparePaths(first, second string, either bool) (bool, error) {
	first, err := Absolute(first)
	if err != nil {
		return false, err
	}
	second, err = Absolute(second)
	if err != nil {
		return false, err
	}
	matches := func(a, b string) bool {
		return Within(a, b) || (either && Within(b, a))
	}
	if matches(filepath.ToSlash(first), filepath.ToSlash(second)) {
		return true, nil
	}
	baseA, err := existingAnchors(first)
	if err != nil {
		return false, err
	}
	baseB, err := existingAnchors(second)
	if err != nil {
		return false, err
	}
	for _, a := range baseA {
		for _, b := range baseB {
			if os.SameFile(a.info, b.info) && matches(a.suffix, b.suffix) {
				return true, nil
			}
		}
	}
	return false, nil
}

type anchor struct {
	info   fs.FileInfo
	suffix string
}

func existingAnchors(name string) ([]anchor, error) {
	var anchors []anchor
	suffix := ""
	for {
		info, err := os.Lstat(name)
		if err == nil {
			if info.Mode()&os.ModeSymlink != 0 {
				return nil, fmt.Errorf("symbolic link is not allowed: %s", name)
			}
			anchors = append(anchors, anchor{info: info, suffix: filepath.ToSlash(suffix)})
		} else if !errors.Is(err, fs.ErrNotExist) {
			return nil, err
		}
		parent := filepath.Dir(name)
		if parent == name {
			return anchors, nil
		}
		suffix = filepath.Join(filepath.Base(name), suffix)
		name = parent
	}
}

var hashPattern = regexp.MustCompile(`^[a-f0-9]{64}$`)

func SHA256(value string) bool {
	return hashPattern.MatchString(value)
}
