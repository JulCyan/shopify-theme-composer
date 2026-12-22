// Package themecontext binds a local theme to its containing project.
package themecontext

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
)

const (
	DefaultSource = "theme"
	LegacySource  = "src"
)

// A source is one directory inside the selected theme. Workspace nesting
// belongs to theme.root, never to an output or a different data layer.
func ValidSource(name string) bool {
	if !safepath.IsSafeSegment(name) || safepath.TemplateRoot(name) {
		return false
	}
	switch safepath.PathKey(name) {
	case "dist", "snapshots", "stores", "overlays", "node_modules":
		return false
	}
	return true
}

type Context struct {
	SourceDir     string
	RepoRoot      string
	ThemeRoot     string
	ThemeKey      string
	repoIdentity  os.FileInfo
	themeIdentity os.FileInfo
}

// New does not require Git. History consumers separately verify RepoRoot is
// the selected Git root before resolving immutable objects.
func New(repoRoot, themeRoot, themeKey string) (Context, error) {
	return NewWithSource(repoRoot, themeRoot, themeKey, DefaultSource)
}

func NewWithSource(repoRoot, themeRoot, themeKey, source string) (Context, error) {
	if themeKey == "" {
		themeKey = "default"
	}
	repo, err := filepath.Abs(repoRoot)
	if err != nil {
		return Context{}, err
	}
	info, err := os.Lstat(repo)
	if err != nil {
		return Context{}, fmt.Errorf("inspect repository root: %w", err)
	}
	if !info.IsDir() || info.Mode()&os.ModeSymlink != 0 {
		return Context{}, fmt.Errorf("repository root must be a non-symlink directory")
	}
	// Preserve the caller's absolute root spelling (for example macOS /var).
	// Filesystem identity, rather than alternate ancestor spellings, binds it.
	canonicalRepo := repo
	if themeRoot == "" {
		themeRoot = "."
	}
	if !filepath.IsAbs(themeRoot) {
		themeRoot = filepath.Join(canonicalRepo, themeRoot)
	} else {
		relative, err := filepath.Rel(repo, themeRoot)
		if err != nil {
			return Context{}, err
		}
		themeRoot = filepath.Join(canonicalRepo, relative)
	}
	c := Context{SourceDir: source, RepoRoot: canonicalRepo, ThemeRoot: filepath.Clean(themeRoot), ThemeKey: themeKey}
	if err := c.Validate(); err != nil {
		return Context{}, err
	}
	c.repoIdentity, err = os.Lstat(c.RepoRoot)
	if err != nil {
		return Context{}, err
	}
	c.themeIdentity, err = os.Lstat(c.ThemeRoot)
	if err != nil {
		return Context{}, err
	}
	return c, nil
}

func (c Context) Validate() error {
	if !ValidSource(c.SourceDir) {
		return fmt.Errorf("source must name a single non-reserved theme directory")
	}
	if !safepath.IsSafeSegment(c.ThemeKey) {
		return fmt.Errorf("theme key must be a safe non-empty segment")
	}
	if !filepath.IsAbs(c.RepoRoot) || !filepath.IsAbs(c.ThemeRoot) {
		return fmt.Errorf("context roots must be absolute")
	}
	if filepath.Clean(c.RepoRoot) != c.RepoRoot || filepath.Clean(c.ThemeRoot) != c.ThemeRoot {
		return fmt.Errorf("context roots must be canonical")
	}
	if !safepath.IsSubpath(c.RepoRoot, c.ThemeRoot) {
		return fmt.Errorf("theme root must remain inside repository root")
	}
	if c.RepoRoot != c.ThemeRoot {
		if err := safepath.RejectSymlinksBelow(c.RepoRoot, c.ThemeRoot, "theme root"); err != nil {
			return err
		}
	}
	for _, root := range []struct {
		path     string
		identity os.FileInfo
	}{{c.RepoRoot, c.repoIdentity}, {c.ThemeRoot, c.themeIdentity}} {
		info, err := os.Lstat(root.path)
		if err != nil {
			return fmt.Errorf("inspect context root: %w", err)
		}
		if !info.IsDir() || info.Mode()&os.ModeSymlink != 0 {
			return fmt.Errorf("context root must be a non-symlink directory")
		}
		if root.identity != nil && !os.SameFile(root.identity, info) {
			return fmt.Errorf("context root identity changed")
		}
	}
	return nil
}

func (c Context) SourceRoot() string  { return filepath.Join(c.ThemeRoot, c.SourceDir) }
func (c Context) OverlayRoot() string { return filepath.Join(c.ThemeRoot, "overlays") }
func (c Context) StoreRoot(store string) (string, error) {
	if err := c.Validate(); err != nil {
		return "", err
	}
	if !safepath.IsSafeSegment(store) {
		return "", fmt.Errorf("store must be a safe non-empty segment")
	}
	root := filepath.Join(c.ThemeRoot, "stores", store)
	if err := safepath.RejectSymlinksBelow(c.ThemeRoot, root, "store root"); err != nil {
		return "", err
	}
	return root, nil
}

func (c Context) RepoPath(themeRelative string) (string, error) {
	if err := c.Validate(); err != nil {
		return "", err
	}
	if err := validateRelative(themeRelative); err != nil {
		return "", err
	}
	relative, err := filepath.Rel(c.RepoRoot, filepath.Join(c.ThemeRoot, filepath.FromSlash(themeRelative)))
	if err != nil {
		return "", err
	}
	return filepath.ToSlash(relative), nil
}

func (c Context) ThemePath(repoRelative string) (string, error) {
	if err := c.Validate(); err != nil {
		return "", err
	}
	if err := validateRelative(repoRelative); err != nil {
		return "", err
	}
	full := filepath.Join(c.RepoRoot, filepath.FromSlash(repoRelative))
	if !safepath.IsSubpath(c.ThemeRoot, full) || full == c.ThemeRoot {
		return "", fmt.Errorf("source path belongs to another theme")
	}
	relative, err := filepath.Rel(c.ThemeRoot, full)
	if err != nil {
		return "", err
	}
	return filepath.ToSlash(relative), nil
}

// RelativeRoot is safe to record in portable artifacts; Identity is local-only.
func (c Context) RelativeRoot() string {
	relative, err := filepath.Rel(c.RepoRoot, c.ThemeRoot)
	if err != nil {
		return ""
	}
	return filepath.ToSlash(relative)
}

func (c Context) Identity() string {
	canonical, err := safepath.CanonicalAbs(c.RepoRoot)
	if err != nil {
		canonical = c.RepoRoot
	}
	identity := canonical + "\x00" + c.RelativeRoot() + "\x00" + c.ThemeKey
	// Preserve bindings from v2 projects that still use the original layout.
	if c.SourceDir != LegacySource {
		identity += "\x00" + c.SourceDir
	}
	digest := sha256.Sum256([]byte(identity))
	return hex.EncodeToString(digest[:])
}

func validateRelative(value string) error {
	if value == "" || strings.Contains(value, "\\") || strings.ContainsAny(value, "\x00\r\n") || filepath.IsAbs(value) {
		return fmt.Errorf("path must be a canonical relative path")
	}
	for _, segment := range strings.Split(value, "/") {
		if segment == "" || segment == "." || segment == ".." || strings.TrimSpace(segment) != segment {
			return fmt.Errorf("path must contain canonical relative segments")
		}
	}
	return nil
}
