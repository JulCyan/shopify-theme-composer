package quality

import (
	"bytes"
	"context"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/artifactlineage"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themeenv"
)

// The historical fixtures cover both disk and Git inputs. Keep the translation
// into frozen checks here, without embedding a deployment executor in the CLI.
type Plan struct {
	ProjectRoot, DistRoot, ConnectedRoot, DeployRef, ThemeCheckConfigPath, ThemeCheckMode string
	RemoteWrite                                                                           bool
	SourceBranchGate                                                                      *SourceBranchGate
	artifactReport                                                                        *artifactDigest
	deployCommit, lineageCommit, artifactCommit                                           string
	lineageOutcome                                                                        artifactlineage.Outcome
}
type SourceBranchGate struct{ Head string }
type artifactDigest struct{ ArtifactRootSHA256 string }
type Step struct {
	ID      string
	Command []string
}
type StepResult struct {
	Summary  string
	Evidence map[string]any
}
type ShellAdapter struct {
	Root             string
	ThemeCheckRunner themeCheckCommandRunner
}

const StepThemeCheck = "theme-check"
const ThemeCheckModePost = "post"
const ThemeCheckModePre = "pre"

var fullCommitPattern = regexp.MustCompile(`^[a-f0-9]{40}$`)

func gitOutput(ctx context.Context, root string, args ...string) (string, error) {
	command := append([]string{"--no-replace-objects", "-C", root}, args...)
	out, err := themeenv.GitCommandContext(ctx, command...).CombinedOutput()
	if err != nil {
		return "", fmt.Errorf("%w: %s", err, strings.TrimSpace(string(out)))
	}
	return strings.TrimSpace(string(out)), nil
}

func gitCommitPathBytes(root, commit, themePath string) ([]byte, error) {
	out, exists, err := gitCommitPathBytesIfExists(root, commit, themePath)
	if err != nil {
		return nil, err
	}
	if !exists {
		return nil, fmt.Errorf("path is missing from commit")
	}
	return bytes.Clone(out), nil
}

func gitCommitPathBytesIfExists(root, commit, themePath string) ([]byte, bool, error) {
	cmd := themeenv.GitCommandContext(context.Background(), "--no-replace-objects", "-C", root, "ls-tree", "-z", commit, "--", themePath)
	entry, err := cmd.Output()
	if err != nil {
		return nil, false, err
	}
	if len(entry) == 0 {
		return nil, false, nil
	}
	entry = bytes.TrimSuffix(entry, []byte{0})
	metadata, pathBody, found := bytes.Cut(entry, []byte{'\t'})
	fields := strings.Fields(string(metadata))
	if !found || string(pathBody) != themePath || len(fields) != 3 || fields[1] != "blob" ||
		(fields[0] != "100644" && fields[0] != "100755") {
		return nil, false, fmt.Errorf("path is not a unique regular Git blob")
	}
	body, err := themeenv.GitCommandContext(context.Background(), "--no-replace-objects", "-C", root, "cat-file", "blob", fields[2]).Output()
	if err != nil {
		return nil, false, err
	}
	return bytes.Clone(body), true, nil
}

func exactCommitParents(ctx context.Context, root, commit string) ([]string, error) {
	out, err := themeenv.GitCommandContext(ctx, "--no-replace-objects", "-C", root, "show", "-s", "--format=%P", commit).Output()
	if err != nil {
		return nil, err
	}
	parents := strings.Fields(string(out))
	for _, parent := range parents {
		if !fullCommitPattern.MatchString(parent) {
			return nil, fmt.Errorf("commit has invalid full parents %q", strings.TrimSpace(string(out)))
		}
	}
	return parents, nil
}

func validateFrozenDeployBinding(ctx context.Context, plan Plan) error {
	if !fullCommitPattern.MatchString(plan.deployCommit) || !fullCommitPattern.MatchString(plan.lineageCommit) || !fullCommitPattern.MatchString(plan.artifactCommit) {
		return fmt.Errorf("exact deploy, lineage, and artifact commits are required")
	}
	lineageParents, err := exactCommitParents(ctx, plan.ConnectedRoot, plan.lineageCommit)
	if err != nil {
		return fmt.Errorf("inspect lineage parents: %w", err)
	}
	if len(lineageParents) != 2 || lineageParents[1] != plan.artifactCommit {
		return fmt.Errorf("lineage parents=%v, want artifact second parent %s", lineageParents, plan.artifactCommit)
	}
	switch plan.lineageOutcome {
	case artifactlineage.OutcomeMerged:
		if plan.deployCommit != plan.lineageCommit || lineageParents[0] != plan.DeployRef {
			return fmt.Errorf("merged binding deploy=%s lineage=%s parents=%v frozen_M0=%s", plan.deployCommit, plan.lineageCommit, lineageParents, plan.DeployRef)
		}
	case artifactlineage.OutcomeReused:
		if plan.deployCommit != plan.DeployRef {
			return fmt.Errorf("reused deploy=%s, want frozen connected head %s", plan.deployCommit, plan.DeployRef)
		}
		if err := requireFirstParentAncestor(ctx, plan.ConnectedRoot, plan.lineageCommit, plan.deployCommit); err != nil {
			return fmt.Errorf("reused lineage is not on deploy first-parent chain: %w", err)
		}
	default:
		return fmt.Errorf("unsupported deploy lineage outcome %q", plan.lineageOutcome)
	}
	return nil
}

func requireFirstParentAncestor(ctx context.Context, root, ancestor, head string) error {
	out, err := gitOutput(ctx, root, "rev-list", "--first-parent", head)
	if err != nil {
		return err
	}
	if slices.Contains(strings.Fields(out), ancestor) {
		return nil
	}
	return fmt.Errorf("commit %s is not first-parent reachable from %s", ancestor, head)
}

type themeCheckCandidateInput struct {
	Files      []overlay.FrozenFile
	RootSHA256 string
	Commit     string
	Source     string
}

func (adapter ShellAdapter) themeCheckCommandRunner() themeCheckCommandRunner {
	if adapter.ThemeCheckRunner != nil {
		return adapter.ThemeCheckRunner
	}
	return shellThemeCheckCommandRunner{}
}

func (adapter ShellAdapter) RunStep(ctx context.Context, step Step, plan Plan) (StepResult, error) {
	if err := validateCanonicalThemeCheckCommand(step.Command, plan); err != nil {
		return StepResult{}, err
	}
	root := adapter.Root
	if root == "" {
		root = plan.ProjectRoot
	}
	if root == "" {
		root = "."
	}
	candidateBefore, err := themeCheckCandidate(ctx, plan)
	if err != nil {
		return StepResult{}, err
	}
	configPath, err := themeCheckConfigPath(root, step.Command)
	if err != nil {
		return StepResult{}, err
	}
	configBefore, err := readThemeCheckConfig(plan.ProjectRoot, configPath)
	if err != nil {
		return StepResult{}, fmt.Errorf("read Theme Check config: %w", err)
	}
	configSourceCommit := ""
	configSource := "source-commit"
	if plan.RemoteWrite {
		if plan.SourceBranchGate == nil || !fullCommitPattern.MatchString(plan.SourceBranchGate.Head) {
			return StepResult{}, fmt.Errorf("Theme Check requires a frozen authoritative source commit")
		}
		defaultConfigPath := filepath.Join(plan.ProjectRoot, ".theme-check.yml")
		if _, statErr := os.Stat(configPath); sameCleanPath(configPath, defaultConfigPath) && statErr == nil {
			configSourceCommit = plan.SourceBranchGate.Head
			configRepoPath := ".theme-check.yml"
			if cfg, cfgErr := project.LoadView(plan.ProjectRoot); cfgErr == nil {
				configRepoPath, _ = cfg.Context.RepoPath(configRepoPath)
			}
			authoritative, err := gitCommitPathBytes(plan.ProjectRoot, configSourceCommit, configRepoPath)
			if err != nil {
				return StepResult{}, fmt.Errorf("read Theme Check config from authoritative source commit: %w", err)
			}
			if !bytes.Equal(configBefore, authoritative) {
				return StepResult{}, fmt.Errorf("Theme Check config differs from authoritative source commit %s", configSourceCommit)
			}
			configBefore = authoritative
		} else {
			configSource = "explicit-tooling-path"
		}
	}
	configSHA := themeCheckOutputSHA256(configBefore)
	baselineFiles, _, err := readDeployBaseline(ctx, plan.ConnectedRoot, plan.DeployRef)
	if err != nil {
		return StepResult{}, err
	}
	evidence, evaluationErr := EvaluateFrozenThemeCheck(ctx, ThemeCheckOptions{
		Root: root, CandidateFiles: candidateBefore.Files, BaselineFiles: baselineFiles,
		Config: configBefore, Runner: adapter.themeCheckCommandRunner(),
	})
	if evidence.Ratchet.Policy == "" {
		return StepResult{}, evaluationErr
	}
	if err := verifyThemeCheckInputsStable(ctx, plan, candidateBefore, configPath, configSHA); err != nil {
		return StepResult{}, err
	}
	ratchet := evidence.Ratchet
	result := StepResult{
		Evidence: map[string]interface{}{
			"policy":                    ratchet.Policy,
			"frozen_theme_check":        evidence,
			"baseline_commit":           plan.DeployRef,
			"candidate_inspected_files": evidence.CandidateInspectedFiles,
			"baseline_inspected_files":  evidence.BaselineInspectedFiles,
			"candidate_root_sha256":     ratchet.CandidateRootSHA256,
			"candidate_source":          candidateBefore.Source,
			"candidate_commit":          candidateBefore.Commit,
			"baseline_root_sha256":      ratchet.BaselineRootSHA256,
			"candidate_errors":          ratchet.CandidateErrors,
			"baseline_errors":           ratchet.BaselineErrors,
			"candidate_warnings":        ratchet.CandidateWarnings,
			"baseline_warnings":         ratchet.BaselineWarnings,
			"candidate_infos":           ratchet.CandidateInfos,
			"baseline_infos":            ratchet.BaselineInfos,
			"warning_delta":             ratchet.WarningDelta,
			"changed_files":             ratchet.ChangedFiles,
			"removed_files":             ratchet.RemovedFiles,
			"unchanged_mismatch_files":  ratchet.UnchangedMismatchFiles,
			"blocking_errors":           ratchet.BlockingErrors,
			"config_sha256":             configSHA,
			"config_source":             configSource,
			"config_source_commit":      configSourceCommit,
			"shopify_cli_identity":      evidence.Tool,
			"candidate_text_sha256":     evidence.CandidateTextSHA256,
			"candidate_json_sha256":     evidence.CandidateJSONSHA256,
			"baseline_text_sha256":      evidence.BaselineTextSHA256,
			"baseline_json_sha256":      evidence.BaselineJSONSHA256,
		},
	}
	if evaluationErr != nil {
		if ratchet.Passed {
			return result, evaluationErr
		}
		result.Summary = fmt.Sprintf("Theme Check ratchet failed with %d error regressions", len(ratchet.BlockingErrors))
		return result, fmt.Errorf("Theme Check ratchet found %d error regressions across %d changed files and %d unchanged mismatches: %s", len(ratchet.BlockingErrors), len(ratchet.ChangedFiles), len(ratchet.UnchangedMismatchFiles), summarizeThemeCheckBlockers(ratchet))
	}
	result.Summary = fmt.Sprintf("Theme Check ratchet passed: %d candidate files inspected, %d frozen errors inherited, %d changed files have zero errors", evidence.CandidateInspectedFiles, ratchet.CandidateErrors, len(ratchet.ChangedFiles))
	return result, nil
}

func themeCheckCandidate(ctx context.Context, plan Plan) (themeCheckCandidateInput, error) {
	if fullCommitPattern.MatchString(plan.deployCommit) {
		if err := validateFrozenDeployBinding(ctx, plan); err != nil {
			return themeCheckCandidateInput{}, fmt.Errorf("verify deploy binding for Theme Check: %w", err)
		}
		files, rootSHA, err := readDeployBaseline(ctx, plan.ConnectedRoot, plan.deployCommit)
		if err != nil {
			return themeCheckCandidateInput{}, fmt.Errorf("freeze deploy merge for Theme Check: %w", err)
		}
		return themeCheckCandidateInput{
			Files: files, RootSHA256: rootSHA, Commit: plan.deployCommit, Source: "governed_deploy_commit",
		}, nil
	}
	if plan.artifactReport == nil {
		return themeCheckCandidateInput{}, fmt.Errorf("Theme Check ratchet requires validated artifact evidence")
	}
	inspection, err := overlay.InspectThemeTree(plan.DistRoot)
	if err != nil {
		return themeCheckCandidateInput{}, fmt.Errorf("inspect Theme Check candidate: %w", err)
	}
	if inspection.SHA256 != plan.artifactReport.ArtifactRootSHA256 {
		return themeCheckCandidateInput{}, fmt.Errorf("Theme Check candidate hash does not match artifact evidence")
	}
	return themeCheckCandidateInput{
		Files: inspection.Files, RootSHA256: inspection.SHA256, Source: "deploy_artifact",
	}, nil
}

func verifyThemeCheckInputsStable(ctx context.Context, plan Plan, candidate themeCheckCandidateInput, configPath string, configSHA string) error {
	if candidate.Commit == "" {
		after, err := overlay.ThemeTreeSHA256(plan.DistRoot)
		if err != nil {
			return fmt.Errorf("reinspect Theme Check candidate: %w", err)
		}
		if after != candidate.RootSHA256 {
			return fmt.Errorf("Theme Check candidate changed during validation")
		}
	} else {
		if err := validateFrozenDeployBinding(ctx, plan); err != nil {
			return fmt.Errorf("Theme Check deploy binding changed during validation: %w", err)
		}
		_, rootSHA, err := readDeployBaseline(ctx, plan.ConnectedRoot, candidate.Commit)
		if err != nil {
			return fmt.Errorf("reinspect Theme Check deploy merge: %w", err)
		}
		if rootSHA != candidate.RootSHA256 {
			return fmt.Errorf("Theme Check deploy merge tree changed during validation")
		}
	}
	configAfter, err := readThemeCheckConfig(plan.ProjectRoot, configPath)
	if err != nil {
		return fmt.Errorf("reread Theme Check config: %w", err)
	}
	if themeCheckOutputSHA256(configAfter) != configSHA {
		return fmt.Errorf("Theme Check config changed during validation")
	}
	return nil
}

func themeCheckConfigPath(root string, command []string) (string, error) {
	for index := 0; index < len(command); index++ {
		if command[index] != "--config" && command[index] != "-C" {
			continue
		}
		if index+1 >= len(command) {
			return "", fmt.Errorf("Theme Check command has no --config value")
		}
		configPath := command[index+1]
		if !filepath.IsAbs(configPath) {
			configPath = filepath.Join(root, configPath)
		}
		return filepath.Clean(configPath), nil
	}
	return "", fmt.Errorf("Theme Check command is missing --config")
}

func sameCleanPath(left, right string) bool {
	leftAbs, leftErr := filepath.Abs(left)
	rightAbs, rightErr := filepath.Abs(right)
	return leftErr == nil && rightErr == nil && filepath.Clean(leftAbs) == filepath.Clean(rightAbs)
}

func readDeployBaseline(ctx context.Context, gitRoot string, commit string) ([]overlay.FrozenFile, string, error) {
	files, _, err := artifactlineage.ReadThemeFilesFromCommit(ctx, gitRoot, commit)
	if err != nil {
		return nil, "", fmt.Errorf("freeze exact Theme Check deploy baseline: %w", err)
	}
	rootSHA, err := overlay.HashThemeFiles(files)
	if err != nil {
		return nil, "", fmt.Errorf("hash Theme Check deploy baseline: %w", err)
	}
	return files, rootSHA, nil
}

func validateCanonicalThemeCheckCommand(command []string, plan Plan) error {
	expected := []string{
		"shopify", "theme", "check",
		"--path", plan.DistRoot,
		"--config", effectiveThemeCheckConfigPath(plan),
		"--fail-level", "error",
		"--no-color",
		"--output", "text",
	}
	if !slices.Equal(command, expected) {
		return fmt.Errorf("Theme Check step must use the canonical deploy command without extra or duplicate flags")
	}
	return nil
}

func effectiveThemeCheckConfigPath(plan Plan) string {
	if strings.TrimSpace(plan.ThemeCheckConfigPath) == "" {
		return ".theme-check.yml"
	}
	return plan.ThemeCheckConfigPath
}

func readThemeCheckConfig(root, filename string) ([]byte, error) {
	body, err := os.ReadFile(filename)
	if os.IsNotExist(err) && sameCleanPath(filename, filepath.Join(root, ".theme-check.yml")) {
		return DefaultThemeCheckConfig(), nil
	}
	return body, err
}
