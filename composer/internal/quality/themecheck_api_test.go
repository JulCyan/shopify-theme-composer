package quality

import (
	"context"
	"encoding/json"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
)

func TestFrozenThemeCheckEvidenceRoundTripAndInputDrift(t *testing.T) {
	files := []overlay.FrozenFile{{Path: "sections/legacy.liquid", Bytes: []byte("legacy error\n"), Mode: overlay.GitFileModeRegular}}
	opts := ThemeCheckOptions{Root: testutil.Root(t), CandidateFiles: files, BaselineFiles: files, Config: DefaultThemeCheckConfig(), Runner: fixtureThemeCheckRunner{}}
	evidence, err := EvaluateFrozenThemeCheck(context.Background(), opts)
	if err != nil {
		t.Fatal(err)
	}
	if !evidence.Ratchet.Passed || evidence.Ratchet.CandidateErrors != 1 {
		t.Fatalf("unexpected ratchet: %+v", evidence.Ratchet)
	}
	body, err := json.Marshal(evidence)
	if err != nil {
		t.Fatal(err)
	}
	var restored ThemeCheckEvidence
	if err := json.Unmarshal(body, &restored); err != nil {
		t.Fatal(err)
	}
	if err := VerifyFrozenThemeCheck(context.Background(), opts, restored); err != nil {
		t.Fatal(err)
	}
	changed := opts
	changed.CandidateFiles = []overlay.FrozenFile{{Path: files[0].Path, Bytes: []byte("new error\n"), Mode: files[0].Mode}}
	if err := VerifyFrozenThemeCheck(context.Background(), changed, restored); err == nil {
		t.Fatal("changed candidate passed frozen validation")
	}
	changed = opts
	changed.Config = []byte("extends: []\n")
	if err := VerifyFrozenThemeCheck(context.Background(), changed, restored); err == nil {
		t.Fatal("changed config passed frozen validation")
	}
	restored.Tool.Version = "changed"
	if err := VerifyFrozenThemeCheck(context.Background(), opts, restored); err == nil {
		t.Fatal("changed tool passed frozen validation")
	}
}

func TestFrozenThemeCheckChangedFileCannotInheritErrors(t *testing.T) {
	candidate := []overlay.FrozenFile{{Path: "sections/legacy.liquid", Bytes: []byte("changed\n"), Mode: overlay.GitFileModeRegular}}
	baseline := []overlay.FrozenFile{{Path: "sections/legacy.liquid", Bytes: []byte("original\n"), Mode: overlay.GitFileModeRegular}}
	result, err := EvaluateFrozenThemeCheck(context.Background(), ThemeCheckOptions{Root: testutil.Root(t), CandidateFiles: candidate, BaselineFiles: baseline, Config: DefaultThemeCheckConfig(), Runner: fixtureThemeCheckRunner{}})
	if err == nil || !strings.Contains(err.Error(), "ratchet failed") || result.Ratchet.Passed {
		t.Fatalf("changed-file errors passed: %+v %v", result, err)
	}
}

func TestFrozenThemeCheckEmptyBaselineDoesNotCarryDebt(t *testing.T) {
	files := []overlay.FrozenFile{{Path: "sections/legacy.liquid", Bytes: []byte("legacy error\n"), Mode: overlay.GitFileModeRegular}}
	opts := ThemeCheckOptions{Root: testutil.Root(t), CandidateFiles: files, Config: DefaultThemeCheckConfig(), Runner: fixtureThemeCheckRunner{}}
	result, err := EvaluateFrozenThemeCheck(context.Background(), opts)
	if err == nil || result.Ratchet.Passed || result.Ratchet.BaselineErrors != 0 {
		t.Fatalf("empty baseline inherited debt: %+v %v", result, err)
	}
	opts.Runner = zeroDebtRunner{}
	result, err = EvaluateFrozenThemeCheck(context.Background(), opts)
	if err != nil {
		t.Fatal(err)
	}
	body, _ := json.Marshal(result)
	var restored ThemeCheckEvidence
	if err := json.Unmarshal(body, &restored); err != nil {
		t.Fatal(err)
	}
	if err := VerifyFrozenThemeCheck(context.Background(), opts, restored); err != nil {
		t.Fatal(err)
	}
}

type zeroDebtRunner struct{ fixtureThemeCheckRunner }

func (zeroDebtRunner) Run(_ context.Context, _ string, command []string) ([]byte, error) {
	if themeCheckCommandOption(command, "--output") == "json" {
		return []byte("[]"), nil
	}
	return []byte("Theme Check Summary. 1 file inspected with no offenses found."), nil
}

func TestThemeCheckHumanLineNumbers(t *testing.T) {
	report := themeCheckRatchetReport{BlockingErrors: []themeCheckOffense{
		{Path: "sections/header.liquid", StartRow: 0, Check: "MissingTemplate"},
	}}
	if got := summarizeThemeCheckBlockers(report); got != "sections/header.liquid:1 MissingTemplate" || report.BlockingErrors[0].StartRow != 0 {
		t.Fatalf("human summary should be one-based, evidence zero-based: %s", got)
	}
}
