package overlay

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io"
	"io/fs"
	"os"
	pathpkg "path"
	"path/filepath"
	"sort"
	"strings"
	"unicode/utf8"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themefs"
)

const ThemeTreeHashAlgorithm = "theme-tree-sha256-v2"

const (
	GitFileModeRegular    = "100644"
	GitFileModeExecutable = "100755"
)

var themeTreeHeader = []byte(ThemeTreeHashAlgorithm + "\n")

// FrozenFile is one immutable Shopify-relative file used to construct or hash
// a theme artifact. Bytes are always treated as opaque data.
type FrozenFile struct {
	Path  string
	Bytes []byte
	Mode  string
}

// GitFileModeFromFileMode normalizes a regular filesystem mode to the only two
// blob modes Git records for ordinary files. Git uses the owner execute bit;
// group/other permission differences are not part of artifact identity.
func GitFileModeFromFileMode(mode fs.FileMode) string {
	if mode.Perm()&0o100 != 0 {
		return GitFileModeExecutable
	}
	return GitFileModeRegular
}

// GitFileModePermissions converts a frozen Git blob mode to filesystem
// permissions. An empty mode is accepted as the historical regular-file
// default for callers that construct virtual FrozenFile values directly.
func GitFileModePermissions(mode string) (fs.FileMode, error) {
	switch mode {
	case "", GitFileModeRegular:
		return 0o644, nil
	case GitFileModeExecutable:
		return 0o755, nil
	default:
		return 0, fmt.Errorf("unsupported Git file mode %q", mode)
	}
}

func normalizedGitFileMode(mode string) (string, error) {
	permissions, err := GitFileModePermissions(mode)
	if err != nil {
		return "", err
	}
	return GitFileModeFromFileMode(permissions), nil
}

// ThemeTreeInspection freezes every regular file and the v2 root digest for a
// filesystem theme tree.
type ThemeTreeInspection struct {
	Files            []FrozenFile
	SHA256           string
	ControlFileLeaks []string
}

type themeTreeTestHooks struct {
	beforeFileRead            func(string)
	afterFileVerificationRead func(string)
	beforeDirectoryOpen       func(string)
	beforeFinalRootCheck      func()
}

// ThemeTreeSHA256 computes the content identity of an existing theme root.
func ThemeTreeSHA256(root string) (string, error) {
	inspection, err := InspectThemeTree(root)
	if err != nil {
		return "", err
	}
	return inspection.SHA256, nil
}

// InspectThemeTree safely freezes and hashes an existing Shopify theme root.
func InspectThemeTree(root string) (ThemeTreeInspection, error) {
	return inspectThemeTree(root, false)
}

// InspectThemeTreeContained binds every path component from projectRoot before
// scanning, so a symlinked or concurrently replaced artifact ancestor cannot
// redirect deploy validation outside the project.
func InspectThemeTreeContained(projectRoot, themeRoot string) (ThemeTreeInspection, error) {
	return inspectThemeTreeContained(context.Background(), projectRoot, themeRoot, treeScanOptions{})
}

type treeScanOptions struct {
	allowEmpty           bool
	allowMissing         bool
	allowOverlayControls bool
	hooks                *themeTreeTestHooks
}

type containedDirectoryBinding struct {
	parent   *os.Root
	name     string
	child    *os.Root
	identity os.FileInfo
}

func inspectThemeTreeContained(ctx context.Context, projectRoot, themeRoot string, options treeScanOptions) (ThemeTreeInspection, error) {
	if err := ctx.Err(); err != nil {
		return ThemeTreeInspection{}, err
	}
	projectAbs, err := filepath.Abs(projectRoot)
	if err != nil {
		return ThemeTreeInspection{}, err
	}
	themeAbs := themeRoot
	if !filepath.IsAbs(themeAbs) {
		themeAbs = filepath.Join(projectAbs, themeAbs)
	}
	themeAbs, err = filepath.Abs(themeAbs)
	if err != nil {
		return ThemeTreeInspection{}, err
	}
	if !safepath.IsSubpath(projectAbs, themeAbs) || themeAbs == projectAbs {
		return ThemeTreeInspection{}, fmt.Errorf("theme root must stay below project root")
	}
	projectInfo, err := os.Lstat(projectAbs)
	if err != nil || projectInfo.Mode()&os.ModeSymlink != 0 || !projectInfo.IsDir() {
		return ThemeTreeInspection{}, fmt.Errorf("project root must be a real directory")
	}
	root, err := os.OpenRoot(projectAbs)
	if err != nil {
		return ThemeTreeInspection{}, err
	}
	defer root.Close()
	current := root
	currentInfo, err := root.Stat(".")
	if err != nil || !sameFileSnapshot(projectInfo, currentInfo) {
		return ThemeTreeInspection{}, fmt.Errorf("project root changed during open")
	}
	bindings := []containedDirectoryBinding{}
	defer func() {
		for i := len(bindings) - 1; i >= 0; i-- {
			_ = bindings[i].child.Close()
		}
	}()
	relative, err := filepath.Rel(projectAbs, themeAbs)
	if err != nil {
		return ThemeTreeInspection{}, err
	}
	segments := strings.Split(filepath.ToSlash(relative), "/")
	for _, segment := range segments {
		if !safepath.IsPathSegment(segment) {
			return ThemeTreeInspection{}, fmt.Errorf("theme root contains unsafe segment %q", segment)
		}
	}
	missingSegment := ""
	for _, segment := range segments {
		if err := ctx.Err(); err != nil {
			return ThemeTreeInspection{}, err
		}
		entry, err := current.Lstat(segment)
		if os.IsNotExist(err) && options.allowEmpty && options.allowMissing {
			missingSegment = segment
			break
		}
		if err != nil || entry.Mode()&os.ModeSymlink != 0 || !entry.IsDir() {
			return ThemeTreeInspection{}, fmt.Errorf("theme root segment %q must be a real non-symlink directory", segment)
		}
		next, err := current.OpenRoot(segment)
		if err != nil {
			return ThemeTreeInspection{}, err
		}
		opened, statErr := next.Stat(".")
		post, postErr := current.Lstat(segment)
		if statErr != nil || postErr != nil || post.Mode()&os.ModeSymlink != 0 || !sameFileSnapshot(entry, opened) || !sameFileSnapshot(entry, post) {
			_ = next.Close()
			return ThemeTreeInspection{}, fmt.Errorf("theme root segment %q changed during open", segment)
		}
		bindings = append(bindings, containedDirectoryBinding{parent: current, name: segment, child: next, identity: opened})
		current = next
		currentInfo = opened
	}
	var inspection ThemeTreeInspection
	var scanErr error
	if missingSegment == "" {
		inspection, scanErr = inspectThemeTreeCapabilityOptions(ctx, current, currentInfo, options)
	} else {
		inspection.Files = []FrozenFile{}
		inspection.SHA256, scanErr = HashThemeFiles(nil)
	}
	if scanErr != nil {
		return inspection, scanErr
	}
	if options.hooks != nil && options.hooks.beforeFinalRootCheck != nil {
		options.hooks.beforeFinalRootCheck()
	}
	if err := ctx.Err(); err != nil {
		return ThemeTreeInspection{}, err
	}
	publicRoot, publicErr := os.Lstat(projectAbs)
	openedRoot, openedErr := root.Stat(".")
	if publicErr != nil || openedErr != nil || !sameFileSnapshot(projectInfo, publicRoot) || !sameFileSnapshot(projectInfo, openedRoot) {
		return ThemeTreeInspection{}, fmt.Errorf("project root identity changed during scan")
	}
	for _, binding := range bindings {
		public, publicErr := binding.parent.Lstat(binding.name)
		opened, openedErr := binding.child.Stat(".")
		if publicErr != nil || openedErr != nil || public.Mode()&os.ModeSymlink != 0 || !sameFileSnapshot(binding.identity, public) || !sameFileSnapshot(binding.identity, opened) {
			return ThemeTreeInspection{}, fmt.Errorf("theme root ancestor %q identity changed during scan", binding.name)
		}
	}
	if missingSegment != "" {
		if _, err := current.Lstat(missingSegment); !os.IsNotExist(err) {
			return ThemeTreeInspection{}, fmt.Errorf("missing theme layer appeared during scan")
		}
	}
	return inspection, nil
}

func inspectThemeTree(root string, allowEmpty bool) (ThemeTreeInspection, error) {
	return inspectThemeTreeWithHooks(context.Background(), root, allowEmpty, nil)
}

func inspectThemeTreeWithHooks(ctx context.Context, root string, allowEmpty bool, hooks *themeTreeTestHooks) (ThemeTreeInspection, error) {
	if err := ctx.Err(); err != nil {
		return ThemeTreeInspection{}, err
	}
	rootInfo, err := os.Lstat(root)
	if err != nil {
		return ThemeTreeInspection{}, fmt.Errorf("inspect theme root: %w", err)
	}
	if rootInfo.Mode()&os.ModeSymlink != 0 {
		return ThemeTreeInspection{}, fmt.Errorf("theme root must not be a symlink")
	}
	if !rootInfo.IsDir() {
		return ThemeTreeInspection{}, fmt.Errorf("theme root must be a directory")
	}

	capability, err := os.OpenRoot(root)
	if err != nil {
		return ThemeTreeInspection{}, fmt.Errorf("open theme root: %w", err)
	}
	defer capability.Close()
	openedRoot, err := capability.Stat(".")
	if err != nil {
		return ThemeTreeInspection{}, fmt.Errorf("inspect opened theme root: %w", err)
	}
	if !os.SameFile(rootInfo, openedRoot) {
		return ThemeTreeInspection{}, fmt.Errorf("theme root changed during open")
	}

	inspection, err := inspectThemeTreeCapability(ctx, capability, openedRoot, allowEmpty, hooks)
	if err != nil {
		return inspection, err
	}

	if hooks != nil && hooks.beforeFinalRootCheck != nil {
		hooks.beforeFinalRootCheck()
	}
	currentRoot, err := os.Lstat(root)
	if err != nil || !sameFileSnapshot(rootInfo, currentRoot) {
		return ThemeTreeInspection{}, fmt.Errorf("theme root identity changed during scan")
	}
	openedRoot, err = capability.Stat(".")
	if err != nil || !sameFileSnapshot(rootInfo, openedRoot) {
		return ThemeTreeInspection{}, fmt.Errorf("opened theme root identity changed during scan")
	}
	return inspection, nil
}

func inspectThemeTreeCapability(ctx context.Context, capability *os.Root, rootInfo os.FileInfo, allowEmpty bool, hooks *themeTreeTestHooks) (ThemeTreeInspection, error) {
	return inspectThemeTreeCapabilityOptions(ctx, capability, rootInfo, treeScanOptions{allowEmpty: allowEmpty, hooks: hooks})
}

func inspectThemeTreeCapabilityOptions(ctx context.Context, capability *os.Root, rootInfo os.FileInfo, options treeScanOptions) (ThemeTreeInspection, error) {
	files := []FrozenFile{}
	controlLeaks := []string{}
	if err := scanThemeDirectory(ctx, capability, rootInfo, "", true, &files, &controlLeaks, options); err != nil {
		return ThemeTreeInspection{Files: cloneFrozenFiles(files), ControlFileLeaks: append([]string{}, controlLeaks...)}, fmt.Errorf("scan theme root: %w", err)
	}
	sort.Strings(controlLeaks)
	inspection := ThemeTreeInspection{Files: cloneFrozenFiles(files), ControlFileLeaks: append([]string{}, controlLeaks...)}
	if len(controlLeaks) > 0 {
		return inspection, fmt.Errorf("theme artifact contains control files: %s", strings.Join(controlLeaks, ", "))
	}
	if len(files) == 0 && !options.allowEmpty {
		return inspection, fmt.Errorf("theme artifact is empty")
	}
	if err := ctx.Err(); err != nil {
		return inspection, err
	}
	digest, err := HashThemeFiles(files)
	if err != nil {
		return inspection, err
	}
	if err := ctx.Err(); err != nil {
		return inspection, err
	}
	inspection.SHA256 = digest
	return inspection, nil
}

func scanThemeDirectory(ctx context.Context, directory *os.Root, directoryInfo os.FileInfo, prefix string, top bool, files *[]FrozenFile, controlLeaks *[]string, options treeScanOptions) error {
	hooks := options.hooks
	if err := ctx.Err(); err != nil {
		return err
	}
	opened, err := directory.Stat(".")
	if err != nil || !sameFileSnapshot(directoryInfo, opened) {
		return fmt.Errorf("theme artifact directory %q changed during open", displayDirectory(prefix))
	}
	entries, err := fs.ReadDir(directory.FS(), ".")
	if err != nil {
		return err
	}
	sort.Slice(entries, func(left, right int) bool { return entries[left].Name() < entries[right].Name() })
	if top && !options.allowOverlayControls {
		for _, entry := range entries {
			if entry.Name() == "manifest.json" || entry.Name() == "patches.json" {
				*controlLeaks = append(*controlLeaks, entry.Name())
			}
		}
	}
	for _, entry := range entries {
		if err := ctx.Err(); err != nil {
			return err
		}
		name := entry.Name()
		relativePath := name
		if prefix != "" {
			relativePath = prefix + "/" + name
		}
		if top && (name == "manifest.json" || name == "patches.json") {
			if options.allowOverlayControls {
				control, err := directory.Lstat(name)
				if err != nil || !control.Mode().IsRegular() {
					return fmt.Errorf("overlay control %q must remain a regular file", name)
				}
			}
			continue
		}
		pre, err := directory.Lstat(name)
		if err != nil {
			return err
		}
		if pre.Mode()&os.ModeSymlink != 0 {
			return fmt.Errorf("theme artifact path %q must not be a symlink", relativePath)
		}
		if pre.IsDir() {
			if top {
				if !themefs.IsAllowedRootDir(name) {
					return fmt.Errorf("unsupported theme artifact root %q", name)
				}
			} else if err := validateThemeDirectoryPath(relativePath); err != nil {
				return err
			}
			if hooks != nil && hooks.beforeDirectoryOpen != nil {
				hooks.beforeDirectoryOpen(relativePath)
			}
			child, err := directory.OpenRoot(name)
			if err != nil {
				return err
			}
			childOpened, err := child.Stat(".")
			if err != nil || !sameFileSnapshot(pre, childOpened) {
				_ = child.Close()
				return fmt.Errorf("theme artifact directory %q changed during open", relativePath)
			}
			if err := scanThemeDirectory(ctx, child, childOpened, relativePath, false, files, controlLeaks, options); err != nil {
				_ = child.Close()
				return err
			}
			childAfter, statErr := child.Stat(".")
			closeErr := child.Close()
			post, lstatErr := directory.Lstat(name)
			if statErr != nil || closeErr != nil || lstatErr != nil || post.Mode()&os.ModeSymlink != 0 ||
				!sameFileSnapshot(pre, childAfter) || !sameFileSnapshot(pre, post) {
				return fmt.Errorf("theme artifact directory %q changed during scan", relativePath)
			}
			continue
		}
		if top {
			return fmt.Errorf("unsupported theme artifact root %q", name)
		}
		if err := validateThemeFilePath(relativePath); err != nil {
			return err
		}
		body, err := readRootRegularFile(ctx, directory, name, relativePath, hooks)
		if err != nil {
			return err
		}
		*files = append(*files, FrozenFile{Path: relativePath, Bytes: body, Mode: GitFileModeFromFileMode(pre.Mode())})
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	final, err := directory.Stat(".")
	if err != nil || !sameFileSnapshot(directoryInfo, final) {
		return fmt.Errorf("theme artifact directory %q changed during scan", displayDirectory(prefix))
	}
	return nil
}

func displayDirectory(prefix string) string {
	if prefix == "" {
		return "."
	}
	return prefix
}

// HashThemeFiles hashes a frozen virtual tree using theme-tree-sha256-v2.
// Empty observations use the same header-only encoding; artifact inspection
// and materialization independently require a nonempty deliverable theme.
func HashThemeFiles(files []FrozenFile) (string, error) {
	normalized := cloneFrozenFiles(files)
	sort.Slice(normalized, func(left, right int) bool {
		return normalized[left].Path < normalized[right].Path
	})
	hasher := sha256.New()
	_, _ = hasher.Write(themeTreeHeader)
	portablePaths := map[string]portableThemePath{}
	for _, file := range normalized {
		if err := validateThemeFilePath(file.Path); err != nil {
			return "", err
		}
		if err := registerPortableThemePath(portablePaths, file.Path); err != nil {
			return "", err
		}
		mode, err := normalizedGitFileMode(file.Mode)
		if err != nil {
			return "", fmt.Errorf("theme artifact path %q: %w", file.Path, err)
		}
		fileDigest := sha256.Sum256(file.Bytes)
		_, _ = io.WriteString(hasher, file.Path)
		_, _ = hasher.Write([]byte{0})
		_, _ = io.WriteString(hasher, mode)
		_, _ = hasher.Write([]byte{0})
		_, _ = io.WriteString(hasher, hex.EncodeToString(fileDigest[:]))
		_, _ = hasher.Write([]byte{'\n'})
	}
	return hex.EncodeToString(hasher.Sum(nil)), nil
}

func validateThemeFilePath(relativePath string) error {
	if relativePath == "manifest.json" || relativePath == "patches.json" {
		return fmt.Errorf("theme artifact contains control file %q", relativePath)
	}
	if err := validateThemePath(relativePath); err != nil {
		return err
	}
	parts := strings.Split(relativePath, "/")
	if len(parts) < 2 || !themefs.IsAllowedRootDir(parts[0]) {
		return fmt.Errorf("unsupported theme artifact path %q", relativePath)
	}
	return nil
}

func validateThemeDirectoryPath(relativePath string) error {
	if err := validateThemePath(relativePath); err != nil {
		return err
	}
	parts := strings.Split(relativePath, "/")
	if len(parts) == 0 || !themefs.IsAllowedRootDir(parts[0]) {
		return fmt.Errorf("unsupported theme artifact directory %q", relativePath)
	}
	return nil
}

func validateThemePath(relativePath string) error {
	if relativePath == "" || !utf8.ValidString(relativePath) || strings.ContainsAny(relativePath, "\x00\n\\") ||
		strings.HasPrefix(relativePath, "/") || pathpkg.Clean(relativePath) != relativePath {
		return fmt.Errorf("theme artifact path %q is not canonical UTF-8", relativePath)
	}
	for _, segment := range strings.Split(relativePath, "/") {
		if !safepath.IsPathSegment(segment) || strings.HasPrefix(segment, ".") {
			return fmt.Errorf("theme artifact path %q is not canonical", relativePath)
		}
		lower := strings.ToLower(segment)
		if lower == "node_modules" || lower == "cache" || lower == "tmp" || lower == "logs" || lower == "log" {
			return fmt.Errorf("theme artifact path %q is unsafe", relativePath)
		}
	}
	return nil
}

func readRootRegularFile(ctx context.Context, root *os.Root, name, displayPath string, hooks *themeTreeTestHooks) ([]byte, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	expected, err := root.Lstat(name)
	if err != nil {
		return nil, fmt.Errorf("inspect theme artifact file %q: %w", displayPath, err)
	}
	if expected.Mode()&os.ModeSymlink != 0 {
		return nil, fmt.Errorf("theme artifact file %q must not be a symlink", displayPath)
	}
	if !expected.Mode().IsRegular() {
		return nil, fmt.Errorf("theme artifact file %q must be regular", displayPath)
	}
	file, err := root.Open(name)
	if err != nil {
		return nil, fmt.Errorf("open theme artifact file %q: %w", displayPath, err)
	}
	defer file.Close()
	opened, err := file.Stat()
	if err != nil {
		return nil, fmt.Errorf("inspect opened theme artifact file %q: %w", displayPath, err)
	}
	if !opened.Mode().IsRegular() || !sameFileSnapshot(expected, opened) {
		return nil, fmt.Errorf("theme artifact file %q changed during open", displayPath)
	}
	if hooks != nil && hooks.beforeFileRead != nil {
		hooks.beforeFileRead(displayPath)
	}
	body, err := io.ReadAll(file)
	if err != nil {
		return nil, fmt.Errorf("read theme artifact file %q: %w", displayPath, err)
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	openedAfter, statErr := file.Stat()
	current, err := root.Lstat(name)
	if statErr != nil || err != nil || !sameFileSnapshot(opened, openedAfter) || !sameFileSnapshot(opened, current) {
		return nil, fmt.Errorf("theme artifact file %q changed during read", displayPath)
	}
	if _, err := file.Seek(0, io.SeekStart); err != nil {
		return nil, fmt.Errorf("rewind theme artifact file %q: %w", displayPath, err)
	}
	verification, err := io.ReadAll(file)
	if err != nil || !bytes.Equal(body, verification) {
		return nil, fmt.Errorf("theme artifact file %q changed during verification read", displayPath)
	}
	if hooks != nil && hooks.afterFileVerificationRead != nil {
		hooks.afterFileVerificationRead(displayPath)
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	verified, statErr := file.Stat()
	current, err = root.Lstat(name)
	if statErr != nil || err != nil || !sameFileSnapshot(opened, verified) || !sameFileSnapshot(opened, current) {
		return nil, fmt.Errorf("theme artifact file %q changed during verification read", displayPath)
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	return append([]byte(nil), body...), nil
}

func sameFileSnapshot(left, right os.FileInfo) bool {
	if left == nil || right == nil || !os.SameFile(left, right) {
		return false
	}
	return left.Mode() == right.Mode() && left.Size() == right.Size() && left.ModTime().Equal(right.ModTime())
}

func cloneFrozenFiles(files []FrozenFile) []FrozenFile {
	clone := make([]FrozenFile, len(files))
	for index, file := range files {
		clone[index] = FrozenFile{Path: file.Path, Bytes: append([]byte(nil), file.Bytes...), Mode: file.Mode}
	}
	return clone
}

type portableThemePath struct {
	path      string
	directory bool
}

func registerPortableThemePath(paths map[string]portableThemePath, filePath string) error {
	segments := strings.Split(filePath, "/")
	for index := range segments {
		current := strings.Join(segments[:index+1], "/")
		key := safepath.PathKey(current)
		directory := index < len(segments)-1
		if previous, exists := paths[key]; exists {
			if previous.path != current {
				return fmt.Errorf("case-ambiguous theme artifact paths %q and %q", previous.path, current)
			}
			if previous.directory != directory {
				return fmt.Errorf("theme artifact path %q conflicts with file or directory %q", filePath, current)
			}
			if !directory {
				return fmt.Errorf("duplicate theme artifact path %q", filePath)
			}
			continue
		}
		paths[key] = portableThemePath{path: current, directory: directory}
	}
	return nil
}
