package overlay

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"sort"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlaymanifest"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themefs"
)

type BuildOptions struct {
	SourceRoot      string
	StoreRoot       string
	OutRoot         string
	StoreID         string
	OverlayRoot     string
	OverlayManifest *overlaymanifest.Manifest
	publishHooks    *publishTestHooks
}

type publishTestHooks struct {
	beforeOutputTransaction   func() error
	beforePriorBackup         func() error
	beforeStagePublish        func() error
	afterStagePublish         func() error
	afterPriorBackup          func()
	duringPublishedValidation func()
	beforeRestore             func() error
	beforeBackupCleanup       func() error
	beforeStageFileSync       func(string)
}

func buildTransactional(options BuildOptions) (resultErr error) {
	if err := prepareBuild(options); err != nil {
		return err
	}

	overlayFiles, err := collectOverlayFiles(options)
	if err != nil {
		return err
	}

	tx, err := beginOutputTransaction(options.OutRoot)
	if err != nil {
		return err
	}
	defer func() { resultErr = errors.Join(resultErr, tx.Close()) }()

	stagedOptions := options
	stagedOptions.OutRoot = tx.StagePath()
	if err := buildInto(stagedOptions, overlayFiles); err != nil {
		return err
	}
	rootHash, err := tx.SealStage(context.Background())
	if err != nil {
		return fmt.Errorf("validate staged theme artifact: %w", err)
	}
	if err := tx.Publish(context.Background(), rootHash, options.publishHooks); err != nil {
		return err
	}
	return nil
}

func prepareBuild(options BuildOptions) error {
	if err := requireDir(options.SourceRoot, "source root"); err != nil {
		return err
	}
	if err := requireDir(options.StoreRoot, "store overlay"); err != nil {
		return err
	}
	if err := safeOutputPath(options.OutRoot); err != nil {
		return err
	}
	projectRoot, err := projectRootForBuild(options)
	if err != nil {
		return err
	}
	outAbs, err := filepath.Abs(options.OutRoot)
	if err != nil {
		return err
	}
	if safepath.IsSubpath(projectRoot, outAbs) {
		if err := safepath.RejectSymlinksBelow(projectRoot, outAbs, "output root"); err != nil {
			return err
		}
	}
	if err := rejectOverlappingOutput(options.OutRoot, "source root", options.SourceRoot); err != nil {
		return err
	}
	if err := rejectOverlappingOutput(options.OutRoot, "store overlay", options.StoreRoot); err != nil {
		return err
	}
	if options.OverlayRoot != "" {
		if err := rejectOverlappingOutput(options.OutRoot, "overlays root", options.OverlayRoot); err != nil {
			return err
		}
	}
	return nil
}

func buildInto(options BuildOptions, overlayFiles []overlayFile) error {
	if err := copyTree(options.SourceRoot, options.OutRoot); err != nil {
		return fmt.Errorf("copy source: %w", err)
	}
	for _, file := range overlayFiles {
		if err := copyFile(file.path, filepath.Join(options.OutRoot, file.relativePath)); err != nil {
			return fmt.Errorf("copy overlays layer %s: %w", filepath.ToSlash(file.relativePath), err)
		}
	}
	if err := copyTree(options.StoreRoot, options.OutRoot); err != nil {
		return fmt.Errorf("copy store overlay: %w", err)
	}
	if err := themefs.ValidateThemeRoot(options.OutRoot); err != nil {
		return fmt.Errorf("validate output theme root: %w", err)
	}

	return nil
}

type overlayFile struct {
	path         string
	relativePath string
}

func CountOverlayFiles(options BuildOptions) (int, error) {
	files, err := collectOverlayFiles(options)
	if err != nil {
		return 0, err
	}
	return len(files), nil
}

func ListOverlayFiles(options BuildOptions) ([]string, error) {
	files, err := collectOverlayFiles(options)
	if err != nil {
		return nil, err
	}
	paths := make([]string, 0, len(files))
	for _, file := range files {
		paths = append(paths, filepath.ToSlash(file.relativePath))
	}
	return paths, nil
}

func collectOverlayFiles(options BuildOptions) ([]overlayFile, error) {
	if options.OverlayManifest == nil {
		return nil, nil
	}
	if err := requireDir(options.OverlayRoot, "overlays root"); err != nil {
		return nil, err
	}
	selection, err := options.OverlayManifest.Select(options.OverlayRoot, options.StoreID)
	if err != nil {
		return nil, fmt.Errorf("select overlays layer: %w", err)
	}

	inScopePaths := append(append([]string{}, selection.Selected...), selection.Excluded...)
	sort.Strings(inScopePaths)
	for _, relativePath := range inScopePaths {
		path := filepath.Join(options.OverlayRoot, filepath.FromSlash(relativePath))
		if err := validateOverlayPath(relativePath); err != nil {
			return nil, err
		}
		if strings.HasSuffix(relativePath, ".json") {
			if err := validateOverlayJSON(path, relativePath); err != nil {
				return nil, err
			}
		}
		if err := checkStoreConflict(options, filepath.FromSlash(relativePath)); err != nil {
			return nil, err
		}
	}

	files := make([]overlayFile, 0, len(selection.Selected))
	for _, relativePath := range selection.Selected {
		path := filepath.Join(options.OverlayRoot, filepath.FromSlash(relativePath))
		files = append(files, overlayFile{path: path, relativePath: filepath.FromSlash(relativePath)})
	}
	return files, nil
}

func validateOverlayPath(relativePath string) error {
	for _, segment := range strings.Split(relativePath, "/") {
		if segment == "" {
			return fmt.Errorf("forbidden overlay path %q", relativePath)
		}
		lower := strings.ToLower(segment)
		if strings.HasPrefix(segment, ".") {
			return fmt.Errorf("forbidden overlay path %q: hidden files are not allowed", relativePath)
		}
		switch lower {
		case "node_modules", ".cache", "cache", "tmp", "logs", "log":
			return fmt.Errorf("forbidden overlay path %q: generated or dependency directory is not allowed", relativePath)
		}
		if strings.Contains(lower, "token") ||
			strings.Contains(lower, "cookie") ||
			strings.Contains(lower, "secret") ||
			lower == "credentials" ||
			lower == "credential" {
			return fmt.Errorf("forbidden overlay path %q: credential-like name is not allowed", relativePath)
		}
	}
	return nil
}

func validateOverlayJSON(path string, relativePath string) error {
	body, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	var decoded any
	if err := json.Unmarshal(body, &decoded); err != nil {
		return fmt.Errorf("parse overlay json %s: %w", relativePath, err)
	}
	return nil
}

func checkStoreConflict(options BuildOptions, relativePath string) error {
	storePath := filepath.Join(options.StoreRoot, relativePath)
	if exists, err := pathExists(storePath); err != nil {
		return err
	} else if exists {
		canonical := filepath.ToSlash(relativePath)
		if !isAllowedStoreDataPath(canonical) {
			return fmt.Errorf("store conflict for overlay file %s", canonical)
		}
		if err := validateOverlayJSON(storePath, canonical); err != nil {
			return fmt.Errorf("store data conflict for overlay file %s: %w", canonical, err)
		}
	}

	return nil
}

func isAllowedStoreDataPath(relativePath string) bool {
	if relativePath == "config/settings_data.json" {
		return true
	}
	if strings.HasPrefix(relativePath, "sections/") {
		name := strings.TrimPrefix(relativePath, "sections/")
		return !strings.Contains(name, "/") && strings.HasSuffix(name, ".json")
	}
	if strings.HasPrefix(relativePath, "locales/") {
		name := strings.TrimPrefix(relativePath, "locales/")
		return !strings.Contains(name, "/") && strings.HasSuffix(name, ".json")
	}
	return strings.HasPrefix(relativePath, "templates/") && strings.HasSuffix(relativePath, ".json")
}

func pathExists(path string) (bool, error) {
	_, err := os.Lstat(path)
	if err == nil {
		return true, nil
	}
	if os.IsNotExist(err) {
		return false, nil
	}
	return false, err
}

func requireDir(path string, label string) error {
	info, err := os.Stat(path)
	if err != nil {
		return fmt.Errorf("%s: %w", label, err)
	}
	if !info.IsDir() {
		return fmt.Errorf("%s %q is not a directory", label, path)
	}
	return nil
}

func safeOutputPath(path string) error {
	if path == "" {
		return fmt.Errorf("output root is required")
	}
	clean := filepath.Clean(path)
	if clean == "." || clean == string(filepath.Separator) {
		return fmt.Errorf("refusing unsafe output root %q", path)
	}
	return nil
}

func projectRootForBuild(options BuildOptions) (string, error) {
	roots := []string{options.SourceRoot, options.StoreRoot}
	if options.OverlayRoot != "" {
		roots = append(roots, options.OverlayRoot)
	}

	absRoots := make([]string, 0, len(roots))
	for _, root := range roots {
		absRoot, err := filepath.Abs(root)
		if err != nil {
			return "", err
		}
		absRoots = append(absRoots, absRoot)
	}

	common := commonAncestor(absRoots)
	if common == "" || filepath.Dir(common) == common {
		return "", fmt.Errorf("cannot determine build project root from input roots")
	}
	return common, nil
}

func commonAncestor(paths []string) string {
	if len(paths) == 0 {
		return ""
	}
	ancestor := filepath.Clean(paths[0])
	for _, path := range paths[1:] {
		cleanPath := filepath.Clean(path)
		for !safepath.IsSubpath(ancestor, cleanPath) {
			parent := filepath.Dir(ancestor)
			if parent == ancestor {
				return parent
			}
			ancestor = parent
		}
	}
	return ancestor
}

func rejectOverlappingOutput(outRoot string, label string, inputRoot string) error {
	absOut, err := safepath.CanonicalAbs(outRoot)
	if err != nil {
		return err
	}
	absInput, err := safepath.CanonicalAbs(inputRoot)
	if err != nil {
		return err
	}
	outputKey, inputKey := safepath.PathKey(absOut), safepath.PathKey(absInput)
	if safepath.IsSubpath(outputKey, inputKey) || safepath.IsSubpath(inputKey, outputKey) {
		return fmt.Errorf("refusing unsafe output root %q: overlaps %s %q", outRoot, label, inputRoot)
	}
	return nil
}

func copyTree(from string, to string) error {
	return filepath.WalkDir(from, func(path string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}

		rel, err := filepath.Rel(from, path)
		if err != nil {
			return err
		}
		if rel == "." {
			return nil
		}

		target := filepath.Join(to, rel)
		if entry.IsDir() {
			return os.MkdirAll(target, 0o755)
		}
		if entry.Type()&os.ModeSymlink != 0 {
			return fmt.Errorf("refusing symlink %q", path)
		}
		info, err := entry.Info()
		if err != nil {
			return fmt.Errorf("inspect source file %q: %w", path, err)
		}
		if !info.Mode().IsRegular() {
			return fmt.Errorf("refusing non-regular file %q", path)
		}

		return copyFile(path, target)
	})
}

func copyFile(from string, to string) error {
	expected, err := os.Lstat(from)
	if err != nil {
		return err
	}
	if expected.Mode()&os.ModeSymlink != 0 {
		return fmt.Errorf("refusing symlink %q", from)
	}
	if !expected.Mode().IsRegular() {
		return fmt.Errorf("refusing non-regular file %q", from)
	}
	if err := os.MkdirAll(filepath.Dir(to), 0o755); err != nil {
		return err
	}

	source, err := os.Open(from)
	if err != nil {
		return err
	}
	defer source.Close()
	opened, err := source.Stat()
	if err != nil {
		return err
	}
	if !opened.Mode().IsRegular() || !os.SameFile(expected, opened) {
		return fmt.Errorf("source file %q changed during open", from)
	}

	target, err := os.OpenFile(to, os.O_CREATE|os.O_TRUNC|os.O_WRONLY, 0o644)
	if err != nil {
		return err
	}
	defer target.Close()

	if _, err := io.Copy(target, source); err != nil {
		return err
	}
	current, err := os.Lstat(from)
	if err != nil || !os.SameFile(opened, current) {
		return fmt.Errorf("source file %q changed during read", from)
	}
	return target.Sync()
}
