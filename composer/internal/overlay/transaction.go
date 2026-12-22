package overlay

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"sort"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
)

var ErrSnapshotExists = errors.New("快照已存在，请换用新的快照标识")

// PublishedCleanupError means the new artifact was completely published and
// verified, but a post-commit cleanup step failed. Callers must not interpret
// this error as "nothing was published".
type PublishedCleanupError struct {
	Cause         error
	RecoveryPaths []string
}

func (err *PublishedCleanupError) Error() string {
	if len(err.RecoveryPaths) == 0 {
		return fmt.Sprintf("artifact published but cleanup failed: %v", err.Cause)
	}
	return fmt.Sprintf("artifact published but cleanup failed; retained %s: %v", strings.Join(err.RecoveryPaths, ", "), err.Cause)
}

func (err *PublishedCleanupError) Unwrap() error { return err.Cause }

// RollbackFailedError means publication mutated the target but could not prove
// a complete rollback. Automatic retries are forbidden until a human resolves
// every reported recovery path.
type RollbackFailedError struct {
	Cause         error
	RecoveryPaths []string
}

func (err *RollbackFailedError) Error() string {
	return fmt.Sprintf("rollback-failed; recovery paths %s: %v", strings.Join(err.RecoveryPaths, ", "), err.Cause)
}

func (err *RollbackFailedError) Unwrap() error { return err.Cause }

type outputTransaction struct {
	anchorPath string
	parentPath string
	base       string
	parentInfo os.FileInfo
	parentRoot *os.Root

	lockName string
	lockFile *os.File
	lockInfo os.FileInfo

	stageName string
	stageRoot *os.Root
	stageInfo os.FileInfo

	recoveryName string
	recoveryRoot *os.Root
	recoveryInfo os.FileInfo

	createOnly     bool // Named local snapshots can contain edits after collection.
	committed      bool
	retainStage    bool
	retainRecovery bool
}

type stagePublishPreparation func(context.Context, *os.Root) (string, error)

func beginOutputTransaction(outRoot string) (*outputTransaction, error) {
	parent := filepath.Dir(filepath.Clean(outRoot))
	base := filepath.Base(filepath.Clean(outRoot))
	if base == "" || base == "." || base == ".." || strings.ContainsAny(base, `/\`) {
		return nil, fmt.Errorf("invalid output base %q", base)
	}
	if err := os.MkdirAll(parent, 0o755); err != nil {
		return nil, fmt.Errorf("create output parent: %w", err)
	}
	parentInfo, err := os.Lstat(parent)
	if err != nil || parentInfo.Mode()&os.ModeSymlink != 0 || !parentInfo.IsDir() {
		return nil, fmt.Errorf("output parent must be a real directory")
	}
	parentRoot, err := os.OpenRoot(parent)
	if err != nil {
		return nil, fmt.Errorf("open output parent: %w", err)
	}
	openedParent, err := parentRoot.Stat(".")
	if err != nil || !os.SameFile(parentInfo, openedParent) {
		_ = parentRoot.Close()
		return nil, fmt.Errorf("output parent changed during open")
	}
	tx := &outputTransaction{parentPath: parent, base: base, parentInfo: openedParent, parentRoot: parentRoot}
	if err := tx.acquireLock(); err != nil {
		_ = parentRoot.Close()
		return nil, err
	}
	if err := tx.createStage(); err != nil {
		closeErr := tx.Close()
		return nil, errors.Join(err, closeErr)
	}
	return tx, nil
}

// beginContainedOutputTransaction resolves and creates the output parent from
// a project-root capability. No pathname lookup used for mutation can escape
// that bound root, even if an output ancestor is replaced concurrently.
func beginContainedOutputTransaction(projectRoot, relativeOut string) (*outputTransaction, error) {
	relativeOut = filepath.Clean(relativeOut)
	if relativeOut == "." || filepath.IsAbs(relativeOut) || strings.HasPrefix(relativeOut, ".."+string(filepath.Separator)) ||
		strings.ContainsAny(relativeOut, "\x00") {
		return nil, fmt.Errorf("invalid contained output path %q", relativeOut)
	}
	base := filepath.Base(relativeOut)
	if base == "" || base == "." || base == ".." || strings.ContainsAny(base, `/\`) {
		return nil, fmt.Errorf("invalid output base %q", base)
	}
	parentRelative := filepath.Dir(relativeOut)
	parentRoot, parentInfo, parentPath, err := openContainedOutputParent(projectRoot, parentRelative)
	if err != nil {
		return nil, err
	}
	tx := &outputTransaction{
		anchorPath: filepath.Clean(projectRoot), parentPath: parentPath, base: base,
		parentInfo: parentInfo, parentRoot: parentRoot,
	}
	if err := tx.acquireLock(); err != nil {
		_ = parentRoot.Close()
		return nil, err
	}
	if err := tx.createStage(); err != nil {
		closeErr := tx.Close()
		return nil, errors.Join(err, closeErr)
	}
	return tx, nil
}

func openContainedOutputParent(projectRoot, relativeParent string) (*os.Root, os.FileInfo, string, error) {
	projectRoot = filepath.Clean(projectRoot)
	rootInfo, err := os.Lstat(projectRoot)
	if err != nil || rootInfo.Mode()&os.ModeSymlink != 0 || !rootInfo.IsDir() {
		return nil, nil, "", fmt.Errorf("project root must be a real directory")
	}
	projectCapability, err := os.OpenRoot(projectRoot)
	if err != nil {
		return nil, nil, "", fmt.Errorf("open project root capability: %w", err)
	}
	defer projectCapability.Close()
	projectOpened, err := projectCapability.Stat(".")
	if err != nil || !sameDirectorySnapshot(rootInfo, projectOpened) {
		return nil, nil, "", fmt.Errorf("project root changed during capability open")
	}
	current, err := os.OpenRoot(projectRoot)
	if err != nil {
		return nil, nil, "", fmt.Errorf("open project root: %w", err)
	}
	fail := func(cause error) (*os.Root, os.FileInfo, string, error) {
		_ = current.Close()
		return nil, nil, "", cause
	}
	currentInfo, err := current.Stat(".")
	if err != nil || !sameFileSnapshot(rootInfo, currentInfo) {
		return fail(fmt.Errorf("project root changed during open"))
	}
	currentPath := projectRoot
	if relativeParent != "." {
		cleanParent := filepath.Clean(relativeParent)
		if cleanParent == ".." || filepath.IsAbs(cleanParent) || strings.HasPrefix(cleanParent, ".."+string(filepath.Separator)) {
			return fail(fmt.Errorf("invalid contained output parent %q", relativeParent))
		}
		currentRelative := ""
		for _, segment := range strings.Split(filepath.ToSlash(cleanParent), "/") {
			if !safepath.IsPathSegment(segment) {
				return fail(fmt.Errorf("invalid output parent segment %q", segment))
			}
			currentRelative = filepath.Join(currentRelative, segment)
			entryInfo, lstatErr := current.Lstat(segment)
			if os.IsNotExist(lstatErr) {
				publicRoot, publicErr := os.Lstat(projectRoot)
				openedRoot, openedErr := projectCapability.Stat(".")
				if publicErr != nil || openedErr != nil || publicRoot.Mode()&os.ModeSymlink != 0 ||
					!sameDirectorySnapshot(rootInfo, publicRoot) || !sameDirectorySnapshot(rootInfo, openedRoot) {
					return fail(fmt.Errorf("project root changed before output parent creation"))
				}
				if mkdirErr := projectCapability.Mkdir(currentRelative, 0o755); mkdirErr != nil && !os.IsExist(mkdirErr) {
					return fail(fmt.Errorf("create output parent segment %q: %w", segment, mkdirErr))
				}
				entryInfo, lstatErr = current.Lstat(segment)
			}
			if lstatErr != nil || entryInfo.Mode()&os.ModeSymlink != 0 || !entryInfo.IsDir() {
				return fail(fmt.Errorf("output parent segment %q must be a real directory", segment))
			}
			next, openErr := current.OpenRoot(segment)
			if openErr != nil {
				return fail(fmt.Errorf("open output parent segment %q: %w", segment, openErr))
			}
			openedInfo, statErr := next.Stat(".")
			postInfo, postErr := current.Lstat(segment)
			if statErr != nil || postErr != nil || postInfo.Mode()&os.ModeSymlink != 0 ||
				!sameFileSnapshot(entryInfo, openedInfo) || !sameFileSnapshot(entryInfo, postInfo) {
				_ = next.Close()
				return fail(fmt.Errorf("output parent segment %q changed during open", segment))
			}
			if closeErr := current.Close(); closeErr != nil {
				_ = next.Close()
				return nil, nil, "", closeErr
			}
			current = next
			currentInfo = openedInfo
			currentPath = filepath.Join(currentPath, segment)
		}
	}
	if currentPath != projectRoot {
		if err := safepath.RejectSymlinksBelow(projectRoot, currentPath, "output parent"); err != nil {
			return fail(err)
		}
	}
	pathInfo, err := os.Lstat(currentPath)
	if err != nil || pathInfo.Mode()&os.ModeSymlink != 0 || !os.SameFile(currentInfo, pathInfo) {
		return fail(fmt.Errorf("output parent identity changed during capability traversal"))
	}
	openedInfo, err := current.Stat(".")
	if err != nil || !os.SameFile(currentInfo, openedInfo) {
		return fail(fmt.Errorf("opened output parent identity changed during capability traversal"))
	}
	return current, openedInfo, currentPath, nil
}

func sameDirectorySnapshot(left, right os.FileInfo) bool {
	return left != nil && right != nil && left.IsDir() && right.IsDir() &&
		left.Mode()&os.ModeSymlink == 0 && right.Mode()&os.ModeSymlink == 0 && os.SameFile(left, right)
}

func (tx *outputTransaction) acquireLock() error {
	tx.lockName = "." + tx.base + ".materialize.lock"
	file, err := tx.parentRoot.OpenFile(tx.lockName, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
	if err != nil {
		if os.IsExist(err) {
			return fmt.Errorf("materialization already in progress for %q; verify no active writer before removing %s", tx.base, filepath.Join(tx.parentPath, tx.lockName))
		}
		return fmt.Errorf("acquire materialization lock: %w", err)
	}
	if _, err := fmt.Fprintf(file, "pid=%d\n", os.Getpid()); err != nil {
		_ = file.Close()
		_ = tx.parentRoot.Remove(tx.lockName)
		return fmt.Errorf("write materialization lock: %w", err)
	}
	if err := file.Sync(); err != nil {
		_ = file.Close()
		_ = tx.parentRoot.Remove(tx.lockName)
		return fmt.Errorf("sync materialization lock: %w", err)
	}
	opened, err := file.Stat()
	if err != nil {
		_ = file.Close()
		_ = tx.parentRoot.Remove(tx.lockName)
		return err
	}
	current, err := tx.parentRoot.Lstat(tx.lockName)
	if err != nil || !sameFileSnapshot(opened, current) {
		_ = file.Close()
		return fmt.Errorf("materialization lock changed during creation")
	}
	tx.lockFile = file
	tx.lockInfo = opened
	return nil
}

func (tx *outputTransaction) createStage() error {
	for attempts := 0; attempts < 32; attempts++ {
		name, err := randomTransactionName("." + tx.base + ".stage-")
		if err != nil {
			return err
		}
		if err := tx.parentRoot.Mkdir(name, 0o700); err != nil {
			if os.IsExist(err) {
				continue
			}
			return fmt.Errorf("create output stage: %w", err)
		}
		tx.stageName = name
		info, err := tx.parentRoot.Lstat(name)
		if err != nil || info.Mode()&os.ModeSymlink != 0 || !info.IsDir() {
			return fmt.Errorf("created output stage is unsafe")
		}
		tx.stageInfo = info
		root, err := tx.parentRoot.OpenRoot(name)
		if err != nil {
			return fmt.Errorf("open output stage: %w", err)
		}
		opened, err := root.Stat(".")
		if err != nil || !sameFileSnapshot(info, opened) {
			_ = root.Close()
			return fmt.Errorf("output stage changed during open")
		}
		tx.stageRoot = root
		tx.stageInfo = opened
		return nil
	}
	return fmt.Errorf("could not allocate unique output stage")
}

func randomTransactionName(prefix string) (string, error) {
	var random [16]byte
	if _, err := rand.Read(random[:]); err != nil {
		return "", fmt.Errorf("generate transaction name: %w", err)
	}
	return prefix + hex.EncodeToString(random[:]), nil
}

func (tx *outputTransaction) StagePath() string {
	return filepath.Join(tx.parentPath, tx.stageName)
}

func (tx *outputTransaction) StageRoot() *os.Root { return tx.stageRoot }

func (tx *outputTransaction) SealStage(ctx context.Context) (string, error) {
	if err := ctx.Err(); err != nil {
		return "", err
	}
	if err := tx.verifyParent(); err != nil {
		return "", err
	}
	opened, err := tx.stageRoot.Stat(".")
	if err != nil {
		return "", err
	}
	current, err := tx.parentRoot.Lstat(tx.stageName)
	if err != nil || current.Mode()&os.ModeSymlink != 0 || !os.SameFile(opened, current) {
		return "", fmt.Errorf("output stage identity changed before seal")
	}
	tx.stageInfo = opened
	inspection, err := inspectThemeTreeCapability(ctx, tx.stageRoot, opened, false, nil)
	if err != nil {
		return "", err
	}
	post, err := tx.parentRoot.Lstat(tx.stageName)
	if err != nil || !sameFileSnapshot(tx.stageInfo, post) {
		return "", fmt.Errorf("output stage changed during seal")
	}
	return inspection.SHA256, nil
}

func (tx *outputTransaction) preserveStablePrior(
	ctx context.Context,
	prior map[string]FrozenFile,
	changedPaths []string,
) error {
	files := make([]FrozenFile, 0, len(changedPaths))
	for _, path := range changedPaths {
		if file, existed := prior[path]; existed {
			files = append(files, file)
		}
	}
	if len(files) == 0 {
		return nil
	}

	suffix := strings.TrimPrefix(tx.stageName, "."+tx.base+".stage-")
	tx.recoveryName = "." + tx.base + ".recovery-" + suffix
	if err := tx.parentRoot.Mkdir(tx.recoveryName, 0o700); err != nil {
		return fmt.Errorf("create stable rollback recovery: %w", err)
	}
	info, err := tx.parentRoot.Lstat(tx.recoveryName)
	if err != nil || info.Mode()&os.ModeSymlink != 0 || !info.IsDir() {
		return fmt.Errorf("created stable rollback recovery is unsafe")
	}
	tx.recoveryInfo = info
	root, err := tx.parentRoot.OpenRoot(tx.recoveryName)
	if err != nil {
		return fmt.Errorf("open stable rollback recovery: %w", err)
	}
	opened, err := root.Stat(".")
	if err != nil || !sameFileSnapshot(info, opened) {
		_ = root.Close()
		return fmt.Errorf("stable rollback recovery changed during open")
	}
	tx.recoveryRoot = root
	tx.recoveryInfo = opened

	if err := writeFrozenTheme(ctx, tx.recoveryRoot, files, false, nil); err != nil {
		return fmt.Errorf("write stable rollback recovery: %w", err)
	}
	for _, file := range files {
		body, err := readRootRegularFile(ctx, tx.recoveryRoot, file.Path, file.Path, nil)
		if err != nil {
			return fmt.Errorf("verify stable rollback recovery file %q: %w", file.Path, err)
		}
		if !bytes.Equal(body, file.Bytes) {
			return fmt.Errorf("stable rollback recovery file %q changed after write", file.Path)
		}
	}
	return nil
}

func (tx *outputTransaction) Publish(ctx context.Context, expectedHash string, hooks *publishTestHooks) error {
	return tx.publish(ctx, &expectedHash, hooks, nil)
}

func (tx *outputTransaction) PublishPrepared(ctx context.Context, expectedHash *string, hooks *publishTestHooks, prepare stagePublishPreparation) error {
	if expectedHash == nil {
		return fmt.Errorf("expected publish hash is required")
	}
	return tx.publish(ctx, expectedHash, hooks, prepare)
}

// PublishStablePreserving keeps an existing Development runtime and its
// directories openable through the same filesystem identities. The complete
// managed stage remains the source of truth; safe existing paths that are not
// managed by the current inspection are copied into the stage before only
// added or byte-changed files are atomically published.
//
// A missing runtime still uses the root-level transaction. Preserving mode
// never guesses that a path absent from the current managed snapshot is stale:
// without prior-owner evidence it may be runtime-only remote application or editor data.
func (tx *outputTransaction) PublishStablePreserving(
	ctx context.Context,
	expectedHash *string,
	managedFiles []FrozenFile,
	hooks *publishTestHooks,
	observedJSON map[string]string,
) error {
	if expectedHash == nil {
		return fmt.Errorf("expected publish hash is required")
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := tx.verifyParent(); err != nil {
		return err
	}
	info, err := tx.parentRoot.Lstat(tx.base)
	if os.IsNotExist(err) {
		if len(observedJSON) > 0 {
			return fmt.Errorf("runtime disappeared since watcher observation")
		}
		return tx.Publish(ctx, *expectedHash, hooks)
	}
	if err != nil {
		return fmt.Errorf("inspect prior output: %w", err)
	}
	if info.Mode()&os.ModeSymlink != 0 || !info.IsDir() {
		return fmt.Errorf("existing output root must be a real directory")
	}
	return tx.publishStablePreserving(ctx, expectedHash, managedFiles, hooks, observedJSON)
}

func (tx *outputTransaction) publishStablePreserving(
	ctx context.Context,
	expectedHash *string,
	managedFiles []FrozenFile,
	hooks *publishTestHooks,
	observedJSON map[string]string,
) error {
	if hooks != nil && hooks.beforePriorBackup != nil {
		if hookErr := hooks.beforePriorBackup(); hookErr != nil {
			return fmt.Errorf("before prior output snapshot: %w", hookErr)
		}
	}
	priorRootInfo, err := tx.parentRoot.Lstat(tx.base)
	if err != nil || priorRootInfo.Mode()&os.ModeSymlink != 0 || !priorRootInfo.IsDir() {
		return fmt.Errorf("existing output root must remain a real directory")
	}
	runtimeRoot, err := tx.parentRoot.OpenRoot(tx.base)
	if err != nil {
		return fmt.Errorf("open existing output root: %w", err)
	}
	defer func() { _ = runtimeRoot.Close() }()
	openedRuntime, err := runtimeRoot.Stat(".")
	if err != nil || !sameFileSnapshot(priorRootInfo, openedRuntime) {
		return fmt.Errorf("existing output root changed during open")
	}
	prior, err := inspectThemeTreeCapability(ctx, runtimeRoot, openedRuntime, true, nil)
	if err != nil {
		return fmt.Errorf("inspect latest existing runtime: %w", err)
	}
	if observedJSON != nil {
		priorFiles := frozenFilesByPath(prior.Files)
		for _, file := range managedFiles {
			if !strings.HasSuffix(file.Path, ".json") {
				continue
			}
			oldHash, observed := observedJSON[file.Path]
			actual, present := priorFiles[file.Path]
			if observed != present {
				return fmt.Errorf("runtime JSON changed since watcher observation: %s", file.Path)
			}
			if present {
				sum := sha256.Sum256(actual.Bytes)
				if oldHash != hex.EncodeToString(sum[:]) {
					return fmt.Errorf("runtime JSON changed since watcher observation: %s", file.Path)
				}
			}
		}
	}
	topLevelDirectories, err := snapshotTopLevelDirectories(runtimeRoot)
	if err != nil {
		return fmt.Errorf("snapshot existing runtime directories: %w", err)
	}
	if hooks != nil && hooks.afterPriorBackup != nil {
		hooks.afterPriorBackup()
	}

	managed := frozenFilesByPath(managedFiles)
	unmanaged := make([]FrozenFile, 0, len(prior.Files))
	for _, file := range prior.Files {
		if _, ok := managed[file.Path]; !ok {
			unmanaged = append(unmanaged, file)
		}
	}
	if err := writeFrozenTheme(ctx, tx.StageRoot(), unmanaged, false, hooks); err != nil {
		return fmt.Errorf("merge latest unmanaged runtime: %w", err)
	}
	preparedHash, err := tx.SealStage(ctx)
	if err != nil {
		return err
	}
	*expectedHash = preparedHash
	desired, err := inspectThemeTreeCapability(ctx, tx.stageRoot, tx.stageInfo, false, nil)
	if err != nil {
		return fmt.Errorf("inspect prepared output stage: %w", err)
	}
	if desired.SHA256 != *expectedHash {
		return fmt.Errorf("prepared output stage root hash mismatch")
	}
	if err := verifyStableRuntimeIdentity(tx, runtimeRoot, priorRootInfo, topLevelDirectories); err != nil {
		return err
	}
	stage, err := tx.parentRoot.Lstat(tx.stageName)
	if err != nil || !sameFileSnapshot(tx.stageInfo, stage) {
		return fmt.Errorf("output stage changed before stable publish")
	}
	if hooks != nil && hooks.beforeStagePublish != nil {
		if hookErr := hooks.beforeStagePublish(); hookErr != nil {
			return fmt.Errorf("publish stage: %w", hookErr)
		}
	}
	stage, err = tx.parentRoot.Lstat(tx.stageName)
	if err != nil || !sameFileSnapshot(tx.stageInfo, stage) {
		return fmt.Errorf("output stage changed before stable publish")
	}
	if err := verifyStableRuntimeIdentity(tx, runtimeRoot, priorRootInfo, topLevelDirectories); err != nil {
		return err
	}

	priorByPath := frozenFilesByPath(prior.Files)
	desiredByPath := frozenFilesByPath(desired.Files)
	changedPaths := stableChangedPaths(priorByPath, desiredByPath)
	if err := tx.preserveStablePrior(ctx, priorByPath, changedPaths); err != nil {
		return err
	}
	appliedPaths := make([]string, 0, len(changedPaths))
	rollback := func(cause error) error {
		if len(appliedPaths) == 0 {
			return cause
		}
		rollbackContext := context.WithoutCancel(ctx)
		if hooks != nil && hooks.beforeRestore != nil {
			if hookErr := hooks.beforeRestore(); hookErr != nil {
				return tx.rollbackFailed(errors.Join(cause, hookErr), tx.base, tx.stageName, tx.recoveryName)
			}
		}
		if err := restoreStableRuntime(rollbackContext, tx, runtimeRoot, priorByPath, desiredByPath, appliedPaths); err != nil {
			return tx.rollbackFailed(errors.Join(cause, err), tx.base, tx.stageName, tx.recoveryName)
		}
		if err := verifyStableRuntimeIdentity(tx, runtimeRoot, priorRootInfo, topLevelDirectories); err != nil {
			return tx.rollbackFailed(errors.Join(cause, err), tx.base, tx.stageName, tx.recoveryName)
		}
		if err := verifyStableRuntimeRollback(rollbackContext, runtimeRoot, priorByPath, appliedPaths); err != nil {
			return tx.rollbackFailed(errors.Join(cause, err), tx.base, tx.stageName, tx.recoveryName)
		}
		return cause
	}

	for _, path := range changedPaths {
		if err := ctx.Err(); err != nil {
			return rollback(err)
		}
		priorFile, existed := priorByPath[path]
		if err := verifyRuntimeFileStillMatchesSnapshot(ctx, runtimeRoot, path, priorFile, existed); err != nil {
			return rollback(err)
		}
		if err := publishStageFileAtomic(tx, runtimeRoot, path); err != nil {
			return rollback(fmt.Errorf("publish runtime file %q: %w", path, err))
		}
		appliedPaths = append(appliedPaths, path)
	}
	if hooks != nil && hooks.afterStagePublish != nil {
		if hookErr := hooks.afterStagePublish(); hookErr != nil {
			return rollback(fmt.Errorf("post-publish validation: %w", hookErr))
		}
	}
	if err := ctx.Err(); err != nil {
		return rollback(err)
	}
	if err := verifyStableRuntimeIdentity(tx, runtimeRoot, priorRootInfo, topLevelDirectories); err != nil {
		return rollback(err)
	}
	var validationHooks *themeTreeTestHooks
	if hooks != nil && hooks.duringPublishedValidation != nil {
		validationHooks = &themeTreeTestHooks{beforeFileRead: func(string) { hooks.duringPublishedValidation() }}
	}
	publishedRootInfo, err := runtimeRoot.Stat(".")
	if err != nil {
		return rollback(err)
	}
	published, err := inspectThemeTreeCapability(ctx, runtimeRoot, publishedRootInfo, false, validationHooks)
	if err != nil {
		return rollback(fmt.Errorf("validate published output: %w", err))
	}
	if published.SHA256 != *expectedHash {
		return rollback(fmt.Errorf("published output root hash mismatch: got %s want %s", published.SHA256, *expectedHash))
	}
	if err := verifyStableRuntimeIdentity(tx, runtimeRoot, priorRootInfo, topLevelDirectories); err != nil {
		return rollback(err)
	}
	tx.committed = true
	return nil
}

func stableChangedPaths(prior, desired map[string]FrozenFile) []string {
	paths := make([]string, 0, len(desired))
	for path, desiredFile := range desired {
		priorFile, ok := prior[path]
		priorMode, priorModeErr := normalizedGitFileMode(priorFile.Mode)
		desiredMode, desiredModeErr := normalizedGitFileMode(desiredFile.Mode)
		if !ok || priorModeErr != nil || desiredModeErr != nil || priorMode != desiredMode || !bytes.Equal(priorFile.Bytes, desiredFile.Bytes) {
			paths = append(paths, path)
		}
	}
	sort.Strings(paths)
	return paths
}

func verifyRuntimeFileStillMatchesSnapshot(
	ctx context.Context,
	runtimeRoot *os.Root,
	relativePath string,
	priorFile FrozenFile,
	existed bool,
) error {
	if !existed {
		if _, err := runtimeRoot.Lstat(relativePath); err == nil {
			return fmt.Errorf("runtime file %q changed after snapshot", relativePath)
		} else if !os.IsNotExist(err) {
			return fmt.Errorf("inspect runtime file %q before publish: %w", relativePath, err)
		}
		return nil
	}
	body, err := readRootRegularFile(ctx, runtimeRoot, relativePath, relativePath, nil)
	if err != nil {
		return fmt.Errorf("runtime file %q changed after snapshot: %w", relativePath, err)
	}
	if !bytes.Equal(body, priorFile.Bytes) {
		return fmt.Errorf("runtime file %q changed after snapshot", relativePath)
	}
	info, err := runtimeRoot.Lstat(relativePath)
	if err != nil {
		return fmt.Errorf("inspect runtime file %q mode after snapshot: %w", relativePath, err)
	}
	wantMode, err := normalizedGitFileMode(priorFile.Mode)
	if err != nil || GitFileModeFromFileMode(info.Mode()) != wantMode {
		return fmt.Errorf("runtime file %q mode changed after snapshot", relativePath)
	}
	return nil
}

func publishStageFileAtomic(tx *outputTransaction, runtimeRoot *os.Root, relativePath string) error {
	if err := validateThemeFilePath(relativePath); err != nil {
		return err
	}
	dir := filepath.ToSlash(filepath.Dir(filepath.FromSlash(relativePath)))
	if dir != "." {
		if err := runtimeRoot.MkdirAll(dir, 0o755); err != nil {
			return err
		}
	}
	stagePath := filepath.ToSlash(filepath.Join(tx.stageName, filepath.FromSlash(relativePath)))
	runtimePath := filepath.ToSlash(filepath.Join(tx.base, filepath.FromSlash(relativePath)))
	return tx.parentRoot.Rename(stagePath, runtimePath)
}

func restoreStableRuntime(
	ctx context.Context,
	tx *outputTransaction,
	runtimeRoot *os.Root,
	prior map[string]FrozenFile,
	published map[string]FrozenFile,
	appliedPaths []string,
) error {
	for _, path := range appliedPaths {
		publishedFile, ok := published[path]
		if !ok {
			return fmt.Errorf("published runtime file %q is missing from prepared snapshot", path)
		}
		if err := verifyRuntimeFileStillMatchesSnapshot(ctx, runtimeRoot, path, publishedFile, true); err != nil {
			return fmt.Errorf("refuse to overwrite runtime file %q during rollback: %w", path, err)
		}
	}
	for index := len(appliedPaths) - 1; index >= 0; index-- {
		path := appliedPaths[index]
		if err := ctx.Err(); err != nil {
			return err
		}
		priorFile, existed := prior[path]
		if existed {
			if err := writeFrozenTheme(ctx, tx.StageRoot(), []FrozenFile{priorFile}, false, nil); err != nil {
				return fmt.Errorf("stage prior runtime file %q: %w", path, err)
			}
			if err := publishStageFileAtomic(tx, runtimeRoot, path); err != nil {
				return fmt.Errorf("restore runtime file %q: %w", path, err)
			}
			continue
		}
		if err := runtimeRoot.Remove(path); err != nil && !os.IsNotExist(err) {
			return fmt.Errorf("remove added runtime file %q: %w", path, err)
		}
	}
	return nil
}

func verifyStableRuntimeRollback(
	ctx context.Context,
	runtimeRoot *os.Root,
	prior map[string]FrozenFile,
	appliedPaths []string,
) error {
	for _, path := range appliedPaths {
		priorFile, existed := prior[path]
		if err := verifyRuntimeFileStillMatchesSnapshot(ctx, runtimeRoot, path, priorFile, existed); err != nil {
			return fmt.Errorf("verify restored runtime file %q: %w", path, err)
		}
	}
	return nil
}

func snapshotTopLevelDirectories(root *os.Root) (map[string]os.FileInfo, error) {
	entries, err := fs.ReadDir(root.FS(), ".")
	if err != nil {
		return nil, err
	}
	result := make(map[string]os.FileInfo)
	for _, entry := range entries {
		info, err := root.Lstat(entry.Name())
		if err != nil {
			return nil, err
		}
		if info.Mode()&os.ModeSymlink != 0 {
			return nil, fmt.Errorf("runtime top-level path %q must not be a symlink", entry.Name())
		}
		if info.IsDir() {
			result[entry.Name()] = info
		}
	}
	return result, nil
}

func verifyStableRuntimeIdentity(
	tx *outputTransaction,
	runtimeRoot *os.Root,
	priorRootInfo os.FileInfo,
	topLevelDirectories map[string]os.FileInfo,
) error {
	if err := tx.verifyParent(); err != nil {
		return err
	}
	currentPath, err := tx.parentRoot.Lstat(tx.base)
	if err != nil || !sameDirectorySnapshot(priorRootInfo, currentPath) {
		return fmt.Errorf("existing output root identity changed")
	}
	opened, err := runtimeRoot.Stat(".")
	if err != nil || !sameDirectorySnapshot(priorRootInfo, opened) {
		return fmt.Errorf("opened output root identity changed")
	}
	for name, prior := range topLevelDirectories {
		current, err := runtimeRoot.Lstat(name)
		if err != nil || !sameDirectorySnapshot(prior, current) {
			return fmt.Errorf("existing output directory %q identity changed", name)
		}
	}
	return nil
}

func (tx *outputTransaction) publish(ctx context.Context, expectedHash *string, hooks *publishTestHooks, prepare stagePublishPreparation) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := tx.verifyParent(); err != nil {
		return err
	}
	stage, err := tx.parentRoot.Lstat(tx.stageName)
	if err != nil || !sameFileSnapshot(tx.stageInfo, stage) {
		return fmt.Errorf("output stage changed before publish")
	}
	suffix := strings.TrimPrefix(tx.stageName, "."+tx.base+".stage-")
	backupName := "." + tx.base + ".backup-" + suffix
	quarantineName := "." + tx.base + ".quarantine-" + suffix
	for _, name := range []string{backupName, quarantineName} {
		if _, err := tx.parentRoot.Lstat(name); err == nil || !os.IsNotExist(err) {
			return fmt.Errorf("publish recovery path %q is not available", name)
		}
	}

	var prior os.FileInfo
	hadPrior := false
	if hooks != nil && hooks.beforePriorBackup != nil {
		if hookErr := hooks.beforePriorBackup(); hookErr != nil {
			return fmt.Errorf("before prior output backup: %w", hookErr)
		}
	}
	if info, err := tx.parentRoot.Lstat(tx.base); err == nil {
		if tx.createOnly {
			return ErrSnapshotExists
		}
		if info.Mode()&os.ModeSymlink != 0 || !info.IsDir() {
			return fmt.Errorf("existing output root must be a real directory")
		}
		prior = info
		hadPrior = true
		if err := tx.parentRoot.Rename(tx.base, backupName); err != nil {
			return fmt.Errorf("move prior output to backup: %w", err)
		}
		if hooks != nil && hooks.afterPriorBackup != nil {
			hooks.afterPriorBackup()
		}
		backup, err := tx.parentRoot.Lstat(backupName)
		if err != nil || !sameFileSnapshot(prior, backup) {
			return tx.rollbackFailed(fmt.Errorf("prior output backup identity mismatch"), backupName, tx.base)
		}
	} else if !os.IsNotExist(err) {
		return fmt.Errorf("inspect prior output: %w", err)
	}

	restorePrior := func(cause error) error {
		if hadPrior {
			if hooks != nil && hooks.beforeRestore != nil {
				if hookErr := hooks.beforeRestore(); hookErr != nil {
					return tx.rollbackFailed(errors.Join(cause, hookErr), backupName, tx.base)
				}
			}
			backup, err := tx.parentRoot.Lstat(backupName)
			if err != nil || !sameFileSnapshot(prior, backup) {
				return tx.rollbackFailed(errors.Join(cause, fmt.Errorf("backup identity changed")), backupName, tx.base)
			}
			if err := tx.parentRoot.Rename(backupName, tx.base); err != nil {
				return tx.rollbackFailed(errors.Join(cause, err), backupName, tx.base)
			}
			restored, err := tx.parentRoot.Lstat(tx.base)
			if err != nil || !sameFileSnapshot(prior, restored) {
				return tx.rollbackFailed(errors.Join(cause, fmt.Errorf("restored output identity mismatch")), tx.base)
			}
		}
		return cause
	}
	// Validate the bound backup after renaming it. A preflight pathname check
	// cannot protect files added immediately before the transaction takes over.
	var priorHash string
	if hadPrior {
		var inspectErr error
		priorHash, inspectErr = tx.inspectRecoveryTree(ctx, backupName, prior)
		if inspectErr != nil {
			return restorePrior(fmt.Errorf("inspect existing output before replacement: %w", inspectErr))
		}
	}

	if prepare != nil {
		var priorRoot *os.Root
		if hadPrior {
			opened, openErr := tx.parentRoot.OpenRoot(backupName)
			if openErr != nil {
				return restorePrior(fmt.Errorf("open prior output backup: %w", openErr))
			}
			openedInfo, statErr := opened.Stat(".")
			if statErr != nil || !sameFileSnapshot(prior, openedInfo) {
				_ = opened.Close()
				return restorePrior(fmt.Errorf("prior output backup changed during open"))
			}
			priorRoot = opened
		}
		preparedHash, prepareErr := prepare(ctx, priorRoot)
		if priorRoot != nil {
			prepareErr = errors.Join(prepareErr, priorRoot.Close())
		}
		if prepareErr != nil {
			return restorePrior(fmt.Errorf("prepare output stage for publish: %w", prepareErr))
		}
		*expectedHash = preparedHash
	}
	if err := ctx.Err(); err != nil {
		return restorePrior(err)
	}
	if hooks != nil && hooks.beforeStagePublish != nil {
		if hookErr := hooks.beforeStagePublish(); hookErr != nil {
			return restorePrior(fmt.Errorf("publish stage: %w", hookErr))
		}
	}
	stage, err = tx.parentRoot.Lstat(tx.stageName)
	if err != nil || !sameFileSnapshot(tx.stageInfo, stage) {
		return restorePrior(fmt.Errorf("output stage changed before rename"))
	}
	if err := tx.parentRoot.Rename(tx.stageName, tx.base); err != nil {
		return restorePrior(fmt.Errorf("publish stage: %w", err))
	}
	tx.stageName = ""
	published, err := tx.parentRoot.Lstat(tx.base)
	if err != nil || !sameFileSnapshot(tx.stageInfo, published) {
		return tx.rollbackFailed(fmt.Errorf("publish stage identity mismatch"), backupName, tx.base)
	}

	rollbackPublished := func(cause error) error {
		if err := tx.parentRoot.Rename(tx.base, quarantineName); err != nil {
			return tx.rollbackFailed(errors.Join(cause, err), backupName, tx.base)
		}
		quarantine, err := tx.parentRoot.Lstat(quarantineName)
		if err != nil || !sameFileSnapshot(tx.stageInfo, quarantine) {
			return tx.rollbackFailed(errors.Join(cause, fmt.Errorf("quarantine identity mismatch")), backupName, quarantineName)
		}
		if hadPrior {
			if hooks != nil && hooks.beforeRestore != nil {
				if hookErr := hooks.beforeRestore(); hookErr != nil {
					return tx.rollbackFailed(errors.Join(cause, hookErr), backupName, quarantineName)
				}
			}
			backup, err := tx.parentRoot.Lstat(backupName)
			if err != nil || !sameFileSnapshot(prior, backup) {
				return tx.rollbackFailed(errors.Join(cause, fmt.Errorf("backup identity changed")), backupName, quarantineName)
			}
			if err := tx.parentRoot.Rename(backupName, tx.base); err != nil {
				return tx.rollbackFailed(errors.Join(cause, err), backupName, quarantineName, tx.base)
			}
			restored, err := tx.parentRoot.Lstat(tx.base)
			if err != nil || !sameFileSnapshot(prior, restored) {
				return tx.rollbackFailed(errors.Join(cause, fmt.Errorf("restored output identity mismatch")), tx.base, quarantineName)
			}
		}
		current, err := tx.parentRoot.Lstat(quarantineName)
		if err != nil || !sameFileSnapshot(tx.stageInfo, current) {
			return tx.rollbackFailed(errors.Join(cause, fmt.Errorf("rollback restored prior output but quarantine identity changed")), tx.base, quarantineName)
		}
		// Child edits need not change the root directory identity. Only discard
		// the quarantined tree when its complete content still matches our stage.
		// Cancellation must not interrupt restoration, but any inspection failure
		// leaves the quarantined files available for manual recovery.
		quarantineHash, inspectErr := tx.inspectRecoveryTree(context.WithoutCancel(ctx), quarantineName, tx.stageInfo)
		if inspectErr != nil || quarantineHash != *expectedHash {
			recoveryNames := []string{quarantineName}
			if hadPrior {
				recoveryNames = append(recoveryNames, tx.base)
			}
			return tx.rollbackFailed(errors.Join(cause, fmt.Errorf("quarantined output changed or could not be verified; retained for recovery"), inspectErr), recoveryNames...)
		}
		if err := tx.parentRoot.RemoveAll(quarantineName); err != nil {
			return tx.rollbackFailed(errors.Join(cause, fmt.Errorf("rollback restored prior output but quarantine cleanup failed: %w", err)), tx.base, quarantineName)
		}
		return cause
	}

	if hooks != nil && hooks.afterStagePublish != nil {
		if hookErr := hooks.afterStagePublish(); hookErr != nil {
			return rollbackPublished(fmt.Errorf("post-publish validation: %w", hookErr))
		}
	}
	if err := ctx.Err(); err != nil {
		return rollbackPublished(err)
	}
	if err := tx.verifyParent(); err != nil {
		return rollbackPublished(err)
	}
	var validationHooks *themeTreeTestHooks
	if hooks != nil && hooks.duringPublishedValidation != nil {
		validationHooks = &themeTreeTestHooks{beforeFileRead: func(string) { hooks.duringPublishedValidation() }}
	}
	inspection, err := inspectThemeTreeCapability(ctx, tx.stageRoot, tx.stageInfo, false, validationHooks)
	if err != nil {
		return rollbackPublished(fmt.Errorf("validate published output: %w", err))
	}
	published, err = tx.parentRoot.Lstat(tx.base)
	if err != nil || !sameFileSnapshot(tx.stageInfo, published) {
		return rollbackPublished(fmt.Errorf("published output identity changed during validation"))
	}
	if inspection.SHA256 != *expectedHash {
		return rollbackPublished(fmt.Errorf("published output root hash mismatch: got %s want %s", inspection.SHA256, *expectedHash))
	}
	if err := ctx.Err(); err != nil {
		return rollbackPublished(err)
	}
	if err := tx.verifyParent(); err != nil {
		return rollbackPublished(err)
	}
	tx.committed = true

	if hadPrior {
		if hooks != nil && hooks.beforeBackupCleanup != nil {
			if hookErr := hooks.beforeBackupCleanup(); hookErr != nil {
				return &PublishedCleanupError{Cause: hookErr, RecoveryPaths: []string{backupName}}
			}
		}
		backup, err := tx.parentRoot.Lstat(backupName)
		if err != nil || !sameFileSnapshot(prior, backup) {
			return &PublishedCleanupError{Cause: fmt.Errorf("prior backup identity changed"), RecoveryPaths: []string{backupName}}
		}
		currentHash, inspectErr := tx.inspectRecoveryTree(ctx, backupName, prior)
		if inspectErr != nil || currentHash != priorHash {
			return &PublishedCleanupError{Cause: errors.Join(fmt.Errorf("prior backup contents changed; retained for recovery"), inspectErr), RecoveryPaths: []string{backupName}}
		}
		if err := tx.parentRoot.RemoveAll(backupName); err != nil {
			return &PublishedCleanupError{Cause: err, RecoveryPaths: []string{backupName}}
		}
	}
	if err := tx.verifyParent(); err != nil {
		return &PublishedCleanupError{Cause: err, RecoveryPaths: []string{filepath.Join(tx.parentPath, tx.base)}}
	}
	return nil
}

func (tx *outputTransaction) inspectRecoveryTree(ctx context.Context, name string, expected os.FileInfo) (string, error) {
	root, err := tx.parentRoot.OpenRoot(name)
	if err != nil {
		return "", err
	}
	defer root.Close()
	opened, err := root.Stat(".")
	if err != nil || !sameFileSnapshot(expected, opened) {
		return "", fmt.Errorf("recovery tree changed during open")
	}
	inspection, err := inspectThemeTreeCapability(ctx, root, opened, true, nil)
	if err != nil {
		return "", err
	}
	public, err := tx.parentRoot.Lstat(name)
	if err != nil || public.Mode()&os.ModeSymlink != 0 || !sameFileSnapshot(expected, public) {
		return "", fmt.Errorf("recovery tree changed during inspection")
	}
	return inspection.SHA256, nil
}

func (tx *outputTransaction) verifyParent() error {
	if tx.anchorPath != "" && tx.anchorPath != tx.parentPath {
		if err := safepath.RejectSymlinksBelow(tx.anchorPath, tx.parentPath, "output parent"); err != nil {
			return err
		}
	}
	currentPath, err := os.Lstat(tx.parentPath)
	if err != nil || !os.SameFile(tx.parentInfo, currentPath) {
		return fmt.Errorf("output parent identity changed")
	}
	opened, err := tx.parentRoot.Stat(".")
	if err != nil || !os.SameFile(tx.parentInfo, opened) {
		return fmt.Errorf("opened output parent identity changed")
	}
	return nil
}

func (tx *outputTransaction) rollbackFailed(cause error, names ...string) error {
	paths := make([]string, 0, len(names))
	seen := map[string]struct{}{}
	for _, name := range names {
		if name == "" {
			continue
		}
		candidate := filepath.Join(tx.parentPath, name)
		if _, exists := seen[candidate]; exists {
			continue
		}
		seen[candidate] = struct{}{}
		paths = append(paths, candidate)
		if name == tx.stageName {
			tx.retainStage = true
		}
		if name == tx.recoveryName {
			tx.retainRecovery = true
		}
	}
	return &RollbackFailedError{Cause: cause, RecoveryPaths: paths}
}

func (tx *outputTransaction) Committed() bool { return tx.committed }

func (tx *outputTransaction) Close() error {
	errs := []error{}
	if tx.stageRoot != nil {
		errs = append(errs, tx.stageRoot.Close())
		tx.stageRoot = nil
	}
	if tx.stageName != "" && tx.parentRoot != nil {
		if !tx.retainStage {
			current, err := tx.parentRoot.Lstat(tx.stageName)
			if err == nil && tx.stageInfo != nil && os.SameFile(tx.stageInfo, current) {
				errs = append(errs, tx.parentRoot.RemoveAll(tx.stageName))
			} else if err != nil && !os.IsNotExist(err) {
				errs = append(errs, fmt.Errorf("inspect stage during cleanup: %w", err))
			} else if err == nil {
				errs = append(errs, fmt.Errorf("refusing to clean replaced stage %q", tx.stageName))
			}
		}
		tx.stageName = ""
	}
	if tx.recoveryRoot != nil {
		errs = append(errs, tx.recoveryRoot.Close())
		tx.recoveryRoot = nil
	}
	if tx.recoveryName != "" && tx.parentRoot != nil {
		if !tx.retainRecovery {
			current, err := tx.parentRoot.Lstat(tx.recoveryName)
			if err == nil && tx.recoveryInfo != nil && os.SameFile(tx.recoveryInfo, current) {
				errs = append(errs, tx.parentRoot.RemoveAll(tx.recoveryName))
			} else if err != nil && !os.IsNotExist(err) {
				errs = append(errs, fmt.Errorf("inspect recovery during cleanup: %w", err))
			} else if err == nil {
				errs = append(errs, fmt.Errorf("refusing to clean replaced recovery %q", tx.recoveryName))
			}
		}
		tx.recoveryName = ""
	}
	if tx.lockFile != nil {
		current, err := tx.parentRoot.Lstat(tx.lockName)
		closeErr := tx.lockFile.Close()
		tx.lockFile = nil
		if err != nil {
			errs = append(errs, closeErr, fmt.Errorf("inspect materialization lock during release: %w", err))
		} else if !sameFileSnapshot(tx.lockInfo, current) {
			errs = append(errs, closeErr, fmt.Errorf("refusing to remove replaced materialization lock"))
		} else {
			errs = append(errs, closeErr, tx.parentRoot.Remove(tx.lockName))
		}
	}
	if tx.parentRoot != nil {
		errs = append(errs, tx.parentRoot.Close())
		tx.parentRoot = nil
	}
	joined := errors.Join(errs...)
	if joined != nil && tx.committed {
		return &PublishedCleanupError{Cause: joined}
	}
	return joined
}
