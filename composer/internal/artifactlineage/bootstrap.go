package artifactlineage

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
)

// Bootstrap establishes the first governed artifact parent from an explicitly
// frozen baseline. Existing receivers must already match that baseline (except
// remote-owned files). An empty ExpectedParent authorizes only a genuinely unborn,
// empty receiver branch; a normal root commit is then made with normal Git hooks
// and signing. Neither form performs a remote action or switches branches.
func Bootstrap(ctx context.Context, opts Options) (Report, error) {
	report := Report{Identity: opts.Identity, Stage: Stage, Store: opts.Store, DistRoot: opts.DistRoot, ConnectedRoot: opts.ConnectedRoot, ExpectedBranch: opts.ExpectedBranch, CurrentBranch: opts.ExpectedBranch, ParentCommit: opts.ExpectedParent, SourceCommit: opts.SourceCommit, ArtifactRootSHA256: opts.ArtifactRootSHA256, Bootstrap: true}
	fail := func(err error) (Report, error) { report.Error = err.Error(); return report, err }
	if err := opts.Identity.Validate(); err != nil {
		return fail(err)
	}
	if !safepath.IsSafeSegment(opts.Store) || !fullCommitPattern.MatchString(opts.SourceCommit) || !sha256Pattern.MatchString(opts.ArtifactRootSHA256) {
		return fail(fmt.Errorf("invalid frozen bootstrap identity"))
	}
	if strings.TrimSpace(opts.SourceRoot) == "" || strings.TrimSpace(opts.ConnectedRoot) == "" || strings.TrimSpace(opts.ExpectedBranch) == "" {
		return fail(fmt.Errorf("bootstrap roots and exact branch are required"))
	}
	if opts.ExpectedParent != "" && !fullCommitPattern.MatchString(opts.ExpectedParent) {
		return fail(fmt.Errorf("bootstrap expected parent must be an exact Git commit"))
	}
	if _, err := runGitCombined(ctx, opts.ConnectedRoot, "check-ref-format", "--branch", opts.ExpectedBranch); err != nil {
		return fail(err)
	}
	branch, err := gitOutput(ctx, opts.ConnectedRoot, "symbolic-ref", "--short", "HEAD")
	if err != nil || branch != opts.ExpectedBranch {
		return fail(fmt.Errorf("bootstrap receiver branch is not %q", opts.ExpectedBranch))
	}
	status, err := gitOutput(ctx, opts.ConnectedRoot, "status", "--porcelain", "--untracked-files=all")
	if err != nil {
		return fail(err)
	}
	if status != "" {
		return fail(fmt.Errorf("bootstrap receiver has local changes"))
	}
	baseline, err := overlay.InspectThemeTree(opts.DistRoot)
	if err != nil {
		return fail(err)
	}
	if baseline.SHA256 != opts.ArtifactRootSHA256 {
		return fail(fmt.Errorf("bootstrap baseline changed after freezing"))
	}
	if err := validateThemeJSONFiles(baseline.Files); err != nil {
		return fail(err)
	}
	policy, err := pathpolicy.New(opts.RemoteOwnedPatterns)
	if err != nil {
		return fail(err)
	}
	for _, file := range baseline.Files {
		if policy.Match(file.Path) {
			return fail(fmt.Errorf("bootstrap artifact includes remote-owned path %q", file.Path))
		}
	}
	head, headErr := gitOutput(ctx, opts.ConnectedRoot, "rev-parse", "--verify", "HEAD")
	if opts.ExpectedParent == "" {
		if headErr == nil {
			return fail(fmt.Errorf("bootstrap expected unborn branch but HEAD exists"))
		}
		if headErr := initializeReceiver(ctx, opts, baseline.Files); headErr != nil {
			return fail(headErr)
		}
		head, err = gitOutput(ctx, opts.ConnectedRoot, "rev-parse", "HEAD")
		if err != nil {
			return fail(err)
		}
		report.InitialCommit = head
		report.ParentCommit = head
	} else if headErr != nil || head != opts.ExpectedParent {
		return fail(fmt.Errorf("bootstrap receiver moved from expected parent"))
	}
	if err := requireConnectedReady(ctx, opts.ConnectedRoot, opts.ExpectedBranch, head); err != nil {
		return fail(err)
	}
	if _, found, err := FindLatestDeployMerge(ctx, opts.ConnectedRoot, opts.Store, head); err != nil {
		return fail(err)
	} else if found {
		return fail(fmt.Errorf("bootstrap refused: governed lineage already exists"))
	}
	connectedFiles, connectedTree, err := readThemeFilesFromCommit(ctx, opts.ConnectedRoot, head)
	if err != nil {
		return fail(err)
	}
	managed := make([]overlay.FrozenFile, 0, len(connectedFiles))
	for _, file := range connectedFiles {
		if !policy.Match(file.Path) {
			managed = append(managed, file)
		}
	}
	managedHash, err := overlay.HashThemeFiles(managed)
	if err != nil {
		return fail(err)
	}
	if managedHash != baseline.SHA256 {
		return fail(fmt.Errorf("bootstrap receiver tree does not match frozen baseline"))
	}
	artifact, err := createArtifactCommit(ctx, opts.SourceRoot, opts.ConnectedRoot, baseline.Files, "", opts.Store, opts.SourceCommit, baseline.SHA256, opts.Identity)
	if err != nil {
		return fail(err)
	}
	report.ArtifactCommit = artifact
	report.ReadbackBase = head
	if err := requireConnectedReady(ctx, opts.ConnectedRoot, opts.ExpectedBranch, head); err != nil {
		return fail(err)
	}
	message := strings.Replace(deployMergeMessage(opts.Store, opts.ExpectedBranch, artifact, baseline.SHA256, opts.SourceCommit, opts.Identity), "Composer-Deploy-Lineage-Bootstrap: false", "Composer-Deploy-Lineage-Bootstrap: true", 1)
	args := []string{"merge", "--allow-unrelated-histories", "--no-ff", "--no-commit", "--no-edit", "-m", message, artifact}
	report.MergeCommand = append([]string{"git", "--no-replace-objects", "-C", opts.ConnectedRoot}, args...)
	report.ContinueCommand = []string{"git", "--no-replace-objects", "-C", opts.ConnectedRoot, "merge", "--continue"}
	report.AbortCommand = []string{"git", "--no-replace-objects", "-C", opts.ConnectedRoot, "merge", "--abort"}
	output, mergeErr := runGitCombined(ctx, opts.ConnectedRoot, args...)
	if mergeErr != nil {
		report.ConflictPaths, _ = conflictPaths(ctx, opts.ConnectedRoot)
		if len(report.ConflictPaths) > 0 {
			return fail(&MergeConflictError{Paths: report.ConflictPaths, Cause: mergeErr})
		}
		return fail(fmt.Errorf("bootstrap native merge: %w: %s", mergeErr, strings.TrimSpace(string(output))))
	}
	mergedTree, err := gitOutput(ctx, opts.ConnectedRoot, "write-tree")
	if err != nil {
		return fail(err)
	}
	if mergedTree != connectedTree {
		return fail(fmt.Errorf("bootstrap merge changed the frozen receiver tree; merge retained for recovery"))
	}
	if _, err := runGitCombined(ctx, opts.ConnectedRoot, "commit", "--no-edit"); err != nil {
		return fail(fmt.Errorf("commit bootstrap merge: %w", err))
	}
	merge, err := gitOutput(ctx, opts.ConnectedRoot, "rev-parse", "HEAD")
	if err != nil {
		return fail(err)
	}
	lineage, declared, err := InspectDeployMerge(ctx, opts.ConnectedRoot, merge)
	if err != nil || !declared {
		return fail(fmt.Errorf("inspect bootstrap: declared=%t err=%v", declared, err))
	}
	tree, err := gitOutput(ctx, opts.ConnectedRoot, "rev-parse", merge+"^{tree}")
	if err != nil {
		return fail(err)
	}
	if !lineage.Bootstrap || lineage.FirstParent != head || lineage.Artifact.Commit != artifact || lineage.Identity != opts.Identity || tree != connectedTree {
		return fail(fmt.Errorf("bootstrap commit changed validated lineage or tree"))
	}
	report.Outcome = OutcomeMerged
	report.LineageCommit = merge
	report.DeployCommit = merge
	for _, file := range baseline.Files {
		report.ReadbackPaths = append(report.ReadbackPaths, file.Path)
	}
	report.ContinueCommand = nil
	report.AbortCommand = nil
	return report, nil
}

func initializeReceiver(ctx context.Context, opts Options, files []overlay.FrozenFile) error {
	root, err := filepath.Abs(opts.ConnectedRoot)
	if err != nil {
		return err
	}
	paths := []string{}
	for _, file := range files {
		if err := ctx.Err(); err != nil {
			return err
		}
		target := filepath.Join(root, filepath.FromSlash(file.Path))
		if !safepath.IsSubpath(root, target) {
			return fmt.Errorf("bootstrap path escapes receiver")
		}
		if err := safepath.RejectSymlinksBelow(root, target, "bootstrap path"); err != nil {
			return err
		}
		if err := os.MkdirAll(filepath.Dir(target), 0755); err != nil {
			return err
		}
		mode, err := overlay.GitFileModePermissions(file.Mode)
		if err != nil {
			return err
		}
		fileHandle, err := os.OpenFile(target, os.O_CREATE|os.O_EXCL|os.O_WRONLY, mode)
		if err != nil {
			return err
		}
		_, writeErr := fileHandle.Write(file.Bytes)
		closeErr := fileHandle.Close()
		if writeErr != nil {
			return writeErr
		}
		if closeErr != nil {
			return closeErr
		}
		if err := os.Chmod(target, mode); err != nil {
			return err
		}
		paths = append(paths, file.Path)
	}
	args := append([]string{"add", "--"}, paths...)
	if _, err := runGitCombined(ctx, root, args...); err != nil {
		return err
	}
	for _, file := range files {
		entry, err := gitOutput(ctx, root, "ls-files", "--stage", "--", file.Path)
		if err != nil {
			return err
		}
		fields := strings.Fields(entry)
		mode := file.Mode
		if mode == "" {
			mode = overlay.GitFileModeRegular
		}
		if len(fields) < 3 || fields[0] != mode || fields[2] != "0" {
			return fmt.Errorf("staged Git mode for %q differs from frozen baseline", file.Path)
		}
	}
	tree, err := gitOutput(ctx, root, "write-tree")
	if err != nil {
		return err
	}
	staged, _, err := readThemeFilesFromCommit(ctx, root, tree)
	if err != nil {
		return err
	}
	hash, err := overlay.HashThemeFiles(staged)
	if err != nil {
		return err
	}
	if hash != opts.ArtifactRootSHA256 {
		return fmt.Errorf("staged Git tree differs from frozen baseline")
	}
	if _, err := runGitCombined(ctx, root, "commit", "-m", "chore(deploy): 初始化独立主题基线"); err != nil {
		return err
	}
	return nil
}
