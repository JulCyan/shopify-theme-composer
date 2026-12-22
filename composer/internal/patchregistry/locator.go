package patchregistry

import (
	"bytes"
	"context"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
)

type Resolver struct {
	theme          themecontext.Context
	gitPath        string
	gitEnv         []string
	repoRoot       string
	gitDir         string
	commonDir      string
	rootIdentity   os.FileInfo
	gitIdentity    os.FileInfo
	commonIdentity os.FileInfo
	objectFormat   string
	oidLength      int
}

type ResolvedBlob struct {
	ObjectID string
	Mode     string
	Bytes    []byte
	SHA256   string
}

func NewResolver(ctx context.Context, theme themecontext.Context) (*Resolver, error) {
	if err := theme.Validate(); err != nil {
		return nil, err
	}
	repoRoot := theme.RepoRoot
	gitPath, err := exec.LookPath("git")
	if err != nil {
		return nil, fmt.Errorf("locate git executable: %w", err)
	}
	gitPath, err = filepath.Abs(gitPath)
	if err != nil {
		return nil, fmt.Errorf("resolve git executable: %w", err)
	}
	gitEnv := sanitizedGitEnvironment(os.Environ())
	rootAbs, err := filepath.Abs(repoRoot)
	if err != nil {
		return nil, err
	}
	info, err := os.Lstat(rootAbs)
	if err != nil {
		return nil, fmt.Errorf("inspect repository root: %w", err)
	}
	if info.Mode()&os.ModeSymlink != 0 {
		return nil, fmt.Errorf("repository root must not be a symlink")
	}
	if !info.IsDir() {
		return nil, fmt.Errorf("repository root must be a directory")
	}
	canonicalRoot, err := safepath.CanonicalAbs(rootAbs)
	if err != nil {
		return nil, err
	}
	rootIdentity, err := stableDirectoryIdentity(canonicalRoot, "repository root")
	if err != nil {
		return nil, err
	}

	topOutput, err := runGitAt(ctx, gitPath, gitEnv, canonicalRoot, "rev-parse", "--show-toplevel")
	if err != nil {
		return nil, fmt.Errorf("resolve repository root: %w", err)
	}
	top := strings.TrimSpace(string(topOutput))
	canonicalTop, err := safepath.CanonicalAbs(top)
	if err != nil {
		return nil, err
	}
	if canonicalTop != canonicalRoot {
		return nil, fmt.Errorf("path is not the repository root: resolved %q", filepath.ToSlash(top))
	}

	gitDirOutput, err := runGitAt(ctx, gitPath, gitEnv, canonicalRoot, "rev-parse", "--absolute-git-dir")
	if err != nil {
		return nil, fmt.Errorf("resolve repository git dir: %w", err)
	}
	gitDir, err := safepath.CanonicalAbs(strings.TrimSpace(string(gitDirOutput)))
	if err != nil {
		return nil, fmt.Errorf("canonicalize repository git dir: %w", err)
	}
	commonDirOutput, err := runGitAt(ctx, gitPath, gitEnv, canonicalRoot, "rev-parse", "--path-format=absolute", "--git-common-dir")
	if err != nil {
		return nil, fmt.Errorf("resolve repository common dir: %w", err)
	}
	commonDir, err := safepath.CanonicalAbs(strings.TrimSpace(string(commonDirOutput)))
	if err != nil {
		return nil, fmt.Errorf("canonicalize repository common dir: %w", err)
	}
	gitIdentity, err := stableDirectoryIdentity(gitDir, "repository git dir")
	if err != nil {
		return nil, err
	}
	commonIdentity, err := stableDirectoryIdentity(commonDir, "repository common dir")
	if err != nil {
		return nil, err
	}

	formatOutput, err := runGitObjectDB(ctx, gitPath, gitEnv, commonDir, "rev-parse", "--show-object-format=storage")
	if err != nil {
		return nil, fmt.Errorf("resolve repository object format: %w", err)
	}
	format := strings.TrimSpace(string(formatOutput))
	length := 0
	switch format {
	case "sha1":
		length = 40
	case "sha256":
		length = 64
	default:
		return nil, fmt.Errorf("unsupported repository object format %q", format)
	}
	resolver := &Resolver{
		theme: theme, gitPath: gitPath, gitEnv: append([]string(nil), gitEnv...), repoRoot: canonicalRoot,
		gitDir: gitDir, commonDir: commonDir, rootIdentity: rootIdentity,
		gitIdentity: gitIdentity, commonIdentity: commonIdentity,
		objectFormat: format, oidLength: length,
	}
	if err := resolver.validateRepositoryIdentity(); err != nil {
		return nil, err
	}
	return resolver, nil
}

func (resolver *Resolver) ObjectFormat() string {
	return resolver.objectFormat
}

func (resolver *Resolver) ResolveVendor(ctx context.Context, base VendorBase) (ResolvedBlob, error) {
	if base.Locator.Kind != "git-object" {
		return ResolvedBlob{}, fmt.Errorf("vendor locator kind must be git-object")
	}
	if err := validateThemePath(base.Path); err != nil {
		return ResolvedBlob{}, err
	}
	wantTreePath, err := resolver.theme.RepoPath(resolver.theme.SourceDir + "/" + base.Path)
	if err != nil {
		return ResolvedBlob{}, err
	}
	if base.Locator.TreePath != wantTreePath {
		return ResolvedBlob{}, fmt.Errorf("vendor locator treePath %q must equal %q", base.Locator.TreePath, wantTreePath)
	}
	if err := resolver.validateOID(base.Locator.Revision); err != nil {
		return ResolvedBlob{}, err
	}
	if !sha256Pattern.MatchString(base.ReviewedSHA256) {
		return ResolvedBlob{}, fmt.Errorf("reviewed vendor hash must be a lowercase SHA-256")
	}

	typeOutput, err := resolver.runGit(ctx, "cat-file", "-t", base.Locator.Revision)
	if err != nil {
		return ResolvedBlob{}, fmt.Errorf("inspect vendor revision: %w", err)
	}
	if objectType := strings.TrimSpace(string(typeOutput)); objectType != "commit" {
		return ResolvedBlob{}, fmt.Errorf("vendor revision must be a direct commit object, got %q", objectType)
	}

	treeOutput, err := resolver.runGit(ctx, "ls-tree", "-z", "--full-tree", base.Locator.Revision, "--", base.Locator.TreePath)
	if err != nil {
		return ResolvedBlob{}, fmt.Errorf("read vendor tree path %q: %w", base.Locator.TreePath, err)
	}
	mode, objectType, objectID, treePath, err := parseTreeEntry(treeOutput)
	if err != nil {
		return ResolvedBlob{}, fmt.Errorf("vendor tree path %q: %w", base.Locator.TreePath, err)
	}
	if treePath != base.Locator.TreePath {
		return ResolvedBlob{}, fmt.Errorf("vendor tree returned path %q, want %q", treePath, base.Locator.TreePath)
	}
	if mode != "100644" && mode != "100755" {
		return ResolvedBlob{}, fmt.Errorf("vendor tree path %q must use regular mode, got %s", treePath, mode)
	}
	if objectType != "blob" {
		return ResolvedBlob{}, fmt.Errorf("vendor tree path %q must resolve to blob, got %s", treePath, objectType)
	}
	if err := resolver.validateOID(objectID); err != nil {
		return ResolvedBlob{}, fmt.Errorf("vendor tree object id: %w", err)
	}
	body, err := resolver.runGit(ctx, "cat-file", "blob", objectID)
	if err != nil {
		return ResolvedBlob{}, fmt.Errorf("read vendor blob: %w", err)
	}
	hash := digestSHA256(body)
	if hash != base.ReviewedSHA256 {
		return ResolvedBlob{}, fmt.Errorf("vendor SHA-256 mismatch for %q: got %s want %s", base.Path, hash, base.ReviewedSHA256)
	}
	return ResolvedBlob{ObjectID: objectID, Mode: mode, Bytes: body, SHA256: hash}, nil
}

func (resolver *Resolver) ResolvePayload(ctx context.Context, payload PayloadReview) (ResolvedBlob, error) {
	if payload.Locator.Kind != "git-blob" {
		return ResolvedBlob{}, fmt.Errorf("payload locator kind must be git-blob")
	}
	if err := validateThemePath(payload.Path); err != nil {
		return ResolvedBlob{}, err
	}
	if err := resolver.validateOID(payload.Locator.ObjectID); err != nil {
		return ResolvedBlob{}, err
	}
	if !sha256Pattern.MatchString(payload.ReviewedSHA256) {
		return ResolvedBlob{}, fmt.Errorf("reviewed payload hash must be a lowercase SHA-256")
	}
	typeOutput, err := resolver.runGit(ctx, "cat-file", "-t", payload.Locator.ObjectID)
	if err != nil {
		return ResolvedBlob{}, fmt.Errorf("inspect payload object: %w", err)
	}
	if objectType := strings.TrimSpace(string(typeOutput)); objectType != "blob" {
		return ResolvedBlob{}, fmt.Errorf("payload object must be a direct blob, got %q", objectType)
	}
	body, err := resolver.runGit(ctx, "cat-file", "blob", payload.Locator.ObjectID)
	if err != nil {
		return ResolvedBlob{}, fmt.Errorf("read payload blob: %w", err)
	}
	hash := digestSHA256(body)
	if hash != payload.ReviewedSHA256 {
		return ResolvedBlob{}, fmt.Errorf("payload SHA-256 mismatch for %q: got %s want %s", payload.Path, hash, payload.ReviewedSHA256)
	}
	return ResolvedBlob{ObjectID: payload.Locator.ObjectID, Bytes: body, SHA256: hash}, nil
}

func (resolver *Resolver) validateOID(objectID string) error {
	if len(objectID) != resolver.oidLength {
		return fmt.Errorf("object id must be a full %s object id (%d lowercase hex characters)", resolver.objectFormat, resolver.oidLength)
	}
	for _, char := range objectID {
		if (char < '0' || char > '9') && (char < 'a' || char > 'f') {
			return fmt.Errorf("object id must be a full %s object id (%d lowercase hex characters)", resolver.objectFormat, resolver.oidLength)
		}
	}
	return nil
}

func (resolver *Resolver) runGit(ctx context.Context, args ...string) ([]byte, error) {
	if err := resolver.validateRepositoryIdentity(); err != nil {
		return nil, err
	}
	output, commandErr := runGitObjectDB(ctx, resolver.gitPath, resolver.gitEnv, resolver.commonDir, args...)
	if identityErr := resolver.validateRepositoryIdentity(); identityErr != nil {
		return nil, identityErr
	}
	return output, commandErr
}

func (resolver *Resolver) validateRepositoryIdentity() error {
	checks := []struct {
		path     string
		expected os.FileInfo
	}{
		{path: resolver.repoRoot, expected: resolver.rootIdentity},
		{path: resolver.gitDir, expected: resolver.gitIdentity},
		{path: resolver.commonDir, expected: resolver.commonIdentity},
	}
	for _, check := range checks {
		current, err := os.Lstat(check.path)
		if err != nil || current.Mode()&os.ModeSymlink != 0 || !current.IsDir() || !os.SameFile(check.expected, current) {
			return fmt.Errorf("repository identity changed at %q", filepath.ToSlash(check.path))
		}
	}
	return nil
}

func stableDirectoryIdentity(path, label string) (os.FileInfo, error) {
	info, err := os.Lstat(path)
	if err != nil {
		return nil, fmt.Errorf("inspect %s: %w", label, err)
	}
	if info.Mode()&os.ModeSymlink != 0 || !info.IsDir() {
		return nil, fmt.Errorf("%s must be a non-symlink directory", label)
	}
	return info, nil
}

func sanitizedGitEnvironment(source []string) []string {
	environment := make([]string, 0, len(source)+5)
	for _, entry := range source {
		key := strings.SplitN(entry, "=", 2)[0]
		if strings.HasPrefix(strings.ToUpper(key), "GIT_") {
			continue
		}
		environment = append(environment, entry)
	}
	return append(environment,
		"GIT_NO_REPLACE_OBJECTS=1",
		"GIT_NO_LAZY_FETCH=1",
		"GIT_TERMINAL_PROMPT=0",
		"GIT_CONFIG_NOSYSTEM=1",
		"GIT_CONFIG_GLOBAL="+os.DevNull,
	)
}

func runGitAt(ctx context.Context, gitPath string, environment []string, root string, args ...string) ([]byte, error) {
	commandArgs := append([]string{"--no-replace-objects", "-C", root}, args...)
	return runGitCommand(ctx, gitPath, environment, commandArgs, args)
}

func runGitObjectDB(ctx context.Context, gitPath string, environment []string, gitDir string, args ...string) ([]byte, error) {
	commandArgs := append([]string{"--no-replace-objects", "--git-dir=" + gitDir}, args...)
	return runGitCommand(ctx, gitPath, environment, commandArgs, args)
}

func runGitCommand(ctx context.Context, gitPath string, environment, commandArgs, displayArgs []string) ([]byte, error) {
	command := exec.CommandContext(ctx, gitPath, commandArgs...)
	command.Env = append([]string(nil), environment...)
	var stderr bytes.Buffer
	command.Stderr = &stderr
	output, err := command.Output()
	if err != nil {
		message := strings.TrimSpace(stderr.String())
		if message == "" {
			message = err.Error()
		}
		return nil, fmt.Errorf("git %s: %s", strings.Join(displayArgs, " "), message)
	}
	return output, nil
}

func parseTreeEntry(output []byte) (mode, objectType, objectID, path string, err error) {
	if len(output) == 0 {
		return "", "", "", "", fmt.Errorf("missing tree entry")
	}
	if bytes.Count(output, []byte{0}) != 1 || output[len(output)-1] != 0 {
		return "", "", "", "", fmt.Errorf("expected exactly one NUL-terminated tree entry")
	}
	record := output[:len(output)-1]
	tab := bytes.IndexByte(record, '\t')
	if tab < 0 {
		return "", "", "", "", fmt.Errorf("malformed tree entry")
	}
	metadata := strings.Fields(string(record[:tab]))
	if len(metadata) != 3 {
		return "", "", "", "", fmt.Errorf("malformed tree metadata")
	}
	return metadata[0], metadata[1], metadata[2], string(record[tab+1:]), nil
}
