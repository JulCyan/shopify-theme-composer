package quality

import (
	"context"
	"fmt"
	"reflect"
	"regexp"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
)

// These aliases expose the same parser, frozen runner and ratchet used by the
// Connector workflow. Direct delivery must not define a second lint policy.
type ThemeCheckCommandRunner = themeCheckCommandRunner
type ThemeCheckCLIIdentity = themeCheckCLIIdentity
type ThemeCheckSnapshot = themeCheckSnapshot
type ThemeCheckOffense = themeCheckOffense
type ThemeCheckRatchetReport = themeCheckRatchetReport

var frozenThemeCheckDigest = regexp.MustCompile(`^[a-f0-9]{64}$`)

// DefaultThemeCheckConfig uses the CLI bundled recommended rules without adding a project file.
func DefaultThemeCheckConfig() []byte { return []byte("extends:\n  - theme-check:recommended\n") }

type ThemeCheckOptions struct {
	Root           string
	CandidateFiles []overlay.FrozenFile
	BaselineFiles  []overlay.FrozenFile
	Config         []byte
	Runner         ThemeCheckCommandRunner
}

type ThemeCheckEvidence struct {
	CandidateInspectedFiles int                     `json:"candidate_inspected_files"`
	BaselineInspectedFiles  int                     `json:"baseline_inspected_files"`
	SchemaVersion           int                     `json:"schema_version"`
	Policy                  string                  `json:"policy"`
	Tool                    ThemeCheckCLIIdentity   `json:"tool"`
	ConfigSHA256            string                  `json:"config_sha256"`
	Candidate               ThemeCheckSnapshot      `json:"candidate"`
	Baseline                ThemeCheckSnapshot      `json:"baseline"`
	CandidateTextSHA256     string                  `json:"candidate_text_sha256"`
	CandidateJSONSHA256     string                  `json:"candidate_json_sha256"`
	BaselineTextSHA256      string                  `json:"baseline_text_sha256"`
	BaselineJSONSHA256      string                  `json:"baseline_json_sha256"`
	Ratchet                 ThemeCheckRatchetReport `json:"ratchet"`
}

// EvaluateFrozenThemeCheck inspects private immutable copies of both trees with
// identical configuration and tool identity. Nonzero errors can pass only under
// the established per-file ratchet; invalid or incomplete CLI output never passes.
func EvaluateFrozenThemeCheck(ctx context.Context, opts ThemeCheckOptions) (ThemeCheckEvidence, error) {
	if len(opts.CandidateFiles) == 0 {
		return ThemeCheckEvidence{}, fmt.Errorf("Theme Check candidate is empty")
	}
	result := ThemeCheckEvidence{SchemaVersion: 2, Policy: themeCheckRatchetPolicy, ConfigSHA256: themeCheckOutputSHA256(opts.Config)}
	runner := opts.Runner
	if runner == nil {
		runner = shellThemeCheckCommandRunner{}
	}
	identity, err := runner.Identity(ctx, opts.Root)
	if err != nil {
		return result, err
	}
	result.Tool = identity
	candidate, err := freezeThemeCheckSnapshot("candidate", opts.CandidateFiles, opts.Config)
	if err != nil {
		return result, err
	}
	defer candidate.Cleanup()
	command := []string{"shopify", "theme", "check", "--path", candidate.ThemeRoot, "--config", candidate.ConfigPath, "--fail-level", "error", "--no-color", "--output", "text"}
	candidateRun, err := runFrozenThemeCheck(ctx, runner, opts.Root, command, candidate)
	if err != nil {
		return result, fmt.Errorf("candidate Theme Check: %w", err)
	}
	emptySHA, err := overlay.HashThemeFiles(nil)
	if err != nil {
		return result, err
	}
	baselineRun := frozenThemeCheckRun{Snapshot: newThemeCheckSnapshot(nil, emptySHA, nil, nil, nil), TextSHA256: themeCheckOutputSHA256(nil), JSONSHA256: themeCheckOutputSHA256(nil)}
	if len(opts.BaselineFiles) > 0 {
		baseline, err := freezeThemeCheckSnapshot("baseline", opts.BaselineFiles, opts.Config)
		if err != nil {
			return result, err
		}
		defer baseline.Cleanup()
		baselineRun, err = runFrozenThemeCheck(ctx, runner, opts.Root, command, baseline)
		if err != nil {
			return result, fmt.Errorf("baseline Theme Check: %w", err)
		}
	}
	after, err := runner.Identity(ctx, opts.Root)
	if err != nil || after != identity {
		return result, fmt.Errorf("Shopify CLI identity changed during Theme Check")
	}
	result.CandidateInspectedFiles = candidateRun.Summary.InspectedFiles
	result.BaselineInspectedFiles = baselineRun.Summary.InspectedFiles
	result.Candidate = candidateRun.Snapshot
	result.Baseline = baselineRun.Snapshot
	result.CandidateTextSHA256 = candidateRun.TextSHA256
	result.CandidateJSONSHA256 = candidateRun.JSONSHA256
	result.BaselineTextSHA256 = baselineRun.TextSHA256
	result.BaselineJSONSHA256 = baselineRun.JSONSHA256
	result.Ratchet = compareThemeCheckSnapshots(result.Candidate, result.Baseline)
	if err := VerifyFrozenThemeCheck(ctx, opts, result); err != nil {
		return result, err
	}
	return result, nil
}

// VerifyFrozenThemeCheck checks frozen evidence against current input bytes and
// tool identity. The caller persists these bytes and evidence in one sealed plan.
func VerifyFrozenThemeCheck(ctx context.Context, opts ThemeCheckOptions, evidence ThemeCheckEvidence) error {
	if len(opts.CandidateFiles) == 0 {
		return fmt.Errorf("Theme Check candidate is empty")
	}
	if evidence.CandidateInspectedFiles <= 0 || (len(opts.BaselineFiles) > 0 && evidence.BaselineInspectedFiles <= 0) || (len(opts.BaselineFiles) == 0 && evidence.BaselineInspectedFiles != 0) {
		return fmt.Errorf("invalid frozen Theme Check inspection coverage")
	}
	if len(opts.BaselineFiles) == 0 && (countThemeCheckOffenses(evidence.Baseline.Errors) != 0 || countThemeCheckOffenses(evidence.Baseline.Warnings) != 0 || countThemeCheckOffenses(evidence.Baseline.Infos) != 0 || evidence.BaselineTextSHA256 != themeCheckOutputSHA256(nil) || evidence.BaselineJSONSHA256 != themeCheckOutputSHA256(nil)) {
		return fmt.Errorf("empty baseline cannot contain inherited offenses")
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	if evidence.SchemaVersion != 2 || evidence.Policy != themeCheckRatchetPolicy {
		return fmt.Errorf("unsupported frozen Theme Check evidence")
	}
	if evidence.ConfigSHA256 != themeCheckOutputSHA256(opts.Config) {
		return fmt.Errorf("Theme Check config changed after freezing")
	}
	for _, item := range []struct {
		files    []overlay.FrozenFile
		snapshot themeCheckSnapshot
	}{{opts.CandidateFiles, evidence.Candidate}, {opts.BaselineFiles, evidence.Baseline}} {
		hash, err := overlay.HashThemeFiles(item.files)
		if err != nil {
			return err
		}
		expected := newThemeCheckSnapshot(item.files, hash, nil, nil, nil)
		if hash != item.snapshot.RootSHA256 || !reflect.DeepEqual(expected.FileHashes, item.snapshot.FileHashes) {
			return fmt.Errorf("Theme Check theme files changed after freezing")
		}
	}
	for _, hash := range []string{evidence.CandidateTextSHA256, evidence.CandidateJSONSHA256, evidence.BaselineTextSHA256, evidence.BaselineJSONSHA256, evidence.Tool.ExecutableSHA256} {
		if !frozenThemeCheckDigest.MatchString(hash) {
			return fmt.Errorf("invalid frozen Theme Check digest")
		}
	}
	if evidence.Tool.ExecutablePath == "" || evidence.Tool.Version == "" {
		return fmt.Errorf("incomplete frozen Theme Check tool identity")
	}
	runner := opts.Runner
	if runner == nil {
		runner = shellThemeCheckCommandRunner{}
	}
	identity, err := runner.Identity(ctx, opts.Root)
	if err != nil {
		return err
	}
	if identity != evidence.Tool {
		return fmt.Errorf("Theme Check tool identity changed after freezing")
	}
	ratchet := compareThemeCheckSnapshots(evidence.Candidate, evidence.Baseline)
	if !reflect.DeepEqual(ratchet, evidence.Ratchet) {
		return fmt.Errorf("frozen Theme Check ratchet evidence is inconsistent")
	}
	if !ratchet.Passed {
		return fmt.Errorf("Theme Check ratchet failed: %s", summarizeThemeCheckBlockers(ratchet))
	}
	return nil
}
