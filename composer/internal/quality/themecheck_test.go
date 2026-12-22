package quality

import (
	"context"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/artifactlineage"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
)

func TestRunThemeCheckTextCommandAllocatesTTY(t *testing.T) {
	command := exec.CommandContext(
		context.Background(),
		"sh",
		"-c",
		`if [ -t 1 ]; then printf 'Theme Check Summary.\n1 file inspected with no offenses found.\n'; else exit 9; fi`,
	)

	output, err := runThemeCheckTextCommand(command)
	if err != nil {
		t.Fatalf("runThemeCheckTextCommand error = %v", err)
	}
	if _, err := parseThemeCheckTextSummary(output); err != nil {
		t.Fatalf("parseThemeCheckTextSummary error = %v; output = %q", err, output)
	}
}

func TestRunThemeCheckTextCommandPreservesExitOne(t *testing.T) {
	command := exec.CommandContext(
		context.Background(),
		"sh",
		"-c",
		`printf 'Theme Check Summary.\n1 file inspected with 1 total offenses found across 1 file.\n1 error.\n'; exit 1`,
	)

	output, err := runThemeCheckTextCommand(command)
	if !themeCheckExitOne(err) {
		t.Fatalf("runThemeCheckTextCommand error = %v, want exit status 1", err)
	}
	if _, err := parseThemeCheckTextSummary(output); err != nil {
		t.Fatalf("parseThemeCheckTextSummary error = %v; output = %q", err, output)
	}
}

func TestShellThemeCheckCommandRunnerCapturesRealCLIText(t *testing.T) {
	if os.Getenv("SHOPIFY_THEME_CHECK_INTEGRATION") != "1" {
		t.Skip("set SHOPIFY_THEME_CHECK_INTEGRATION=1 to run the Shopify CLI integration test")
	}
	if _, err := exec.LookPath("shopify"); err != nil {
		t.Skipf("Shopify CLI is unavailable: %v", err)
	}

	themeRoot := testutil.Root(t)
	configPath := filepath.Join(testutil.Root(t), "theme-check.yml")
	writeThemeCheckFixture(t, filepath.Join(themeRoot, "layout", "theme.liquid"), "<!doctype html><html><head>{{ content_for_header }}</head><body>{{ content_for_layout }}</body></html>\n")
	writeThemeCheckFixture(t, filepath.Join(themeRoot, "locales", "en.default.json"), "{}\n")
	writeThemeCheckFixture(t, configPath, "root: .\nextends:\n  - theme-check:recommended\n")
	command := []string{
		"shopify", "theme", "check",
		"--path", themeRoot,
		"--config", configPath,
		"--fail-level", "error",
		"--no-color",
		"--output", "text",
	}
	inspection, err := overlay.InspectThemeTree(themeRoot)
	if err != nil {
		t.Fatal(err)
	}
	configBody, err := os.ReadFile(configPath)
	if err != nil {
		t.Fatal(err)
	}
	frozen, err := freezeThemeCheckSnapshot("candidate", inspection.Files, configBody)
	if err != nil {
		t.Fatal(err)
	}
	defer frozen.Cleanup()

	run, err := runFrozenThemeCheck(context.Background(), shellThemeCheckCommandRunner{}, testutil.Root(t), command, frozen)
	if err != nil {
		t.Fatalf("real frozen Theme Check text/JSON run: %v", err)
	}
	if run.Summary.InspectedFiles == 0 {
		t.Fatal("real frozen Theme Check reported zero inspected files")
	}
}

func TestCompareThemeCheckSnapshotsAllowsIdenticalFrozenErrors(t *testing.T) {
	baseline := testThemeCheckSnapshot(t, map[string]string{
		"sections/legacy.liquid": "{% broken %}",
	}, map[string][]themeCheckOffense{
		"sections/legacy.liquid": {testThemeCheckError("LiquidHTMLSyntaxError", 1)},
	})
	candidate := testThemeCheckSnapshot(t, map[string]string{
		"sections/legacy.liquid": "{% broken %}",
	}, map[string][]themeCheckOffense{
		"sections/legacy.liquid": {testThemeCheckError("LiquidHTMLSyntaxError", 1)},
	})

	report := compareThemeCheckSnapshots(candidate, baseline)
	if !report.Passed || report.CandidateErrors != 1 || report.BaselineErrors != 1 || len(report.ChangedFiles) != 0 {
		t.Fatalf("report = %+v, want identical frozen error baseline to pass", report)
	}
}

func TestCompareThemeCheckSnapshotsRejectsErrorInChangedFile(t *testing.T) {
	baseline := testThemeCheckSnapshot(t, map[string]string{
		"sections/legacy.liquid": "{% broken %}",
	}, map[string][]themeCheckOffense{
		"sections/legacy.liquid": {testThemeCheckError("LiquidHTMLSyntaxError", 1)},
	})
	candidate := testThemeCheckSnapshot(t, map[string]string{
		"sections/legacy.liquid": "\n{% broken %}",
	}, map[string][]themeCheckOffense{
		"sections/legacy.liquid": {testThemeCheckError("LiquidHTMLSyntaxError", 2)},
	})

	report := compareThemeCheckSnapshots(candidate, baseline)
	if report.Passed || len(report.BlockingErrors) != 1 || report.BlockingErrors[0].Path != "sections/legacy.liquid" {
		t.Fatalf("report = %+v, want changed file error rejection", report)
	}
}

func TestCompareThemeCheckSnapshotsRejectsSameCountDifferentError(t *testing.T) {
	baseline := testThemeCheckSnapshot(t, map[string]string{
		"sections/legacy.liquid": "{% broken %}",
	}, map[string][]themeCheckOffense{
		"sections/legacy.liquid": {testThemeCheckError("LiquidHTMLSyntaxError", 1)},
	})
	candidate := testThemeCheckSnapshot(t, map[string]string{
		"sections/legacy.liquid": "{% broken %}",
	}, map[string][]themeCheckOffense{
		"sections/legacy.liquid": {testThemeCheckError("TranslationKeyExists", 1)},
	})

	report := compareThemeCheckSnapshots(candidate, baseline)
	if report.Passed || len(report.BlockingErrors) != 1 || report.BlockingErrors[0].Check != "TranslationKeyExists" {
		t.Fatalf("report = %+v, want same-count replacement error rejection", report)
	}
}

func TestCompareThemeCheckSnapshotsRejectsDuplicateErrorIncrement(t *testing.T) {
	errorFinding := testThemeCheckError("LiquidHTMLSyntaxError", 1)
	baseline := testThemeCheckSnapshot(t, map[string]string{
		"sections/legacy.liquid": "{% broken %}",
	}, map[string][]themeCheckOffense{
		"sections/legacy.liquid": {errorFinding},
	})
	candidate := testThemeCheckSnapshot(t, map[string]string{
		"sections/legacy.liquid": "{% broken %}",
	}, map[string][]themeCheckOffense{
		"sections/legacy.liquid": {errorFinding, errorFinding},
	})

	report := compareThemeCheckSnapshots(candidate, baseline)
	if report.Passed || len(report.BlockingErrors) != 1 {
		t.Fatalf("report = %+v, want duplicate offense increment rejection", report)
	}
}

func TestCompareThemeCheckSnapshotsAllowsResolvedErrors(t *testing.T) {
	baseline := testThemeCheckSnapshot(t, map[string]string{
		"sections/legacy.liquid": "{% broken %}",
	}, map[string][]themeCheckOffense{
		"sections/legacy.liquid": {testThemeCheckError("LiquidHTMLSyntaxError", 1)},
	})
	candidate := testThemeCheckSnapshot(t, map[string]string{
		"sections/legacy.liquid": "<div></div>",
	}, nil)

	report := compareThemeCheckSnapshots(candidate, baseline)
	if !report.Passed || report.CandidateErrors != 0 || len(report.ChangedFiles) != 1 {
		t.Fatalf("report = %+v, want resolved error to pass", report)
	}
}

func TestShellAdapterThemeCheckRatchetAllowsIdenticalFrozenErrors(t *testing.T) {
	project := testutil.Root(t)
	connected := testutil.Root(t)
	candidate := filepath.Join(project, "dist", "alpha")
	writeThemeCheckFixture(t, filepath.Join(connected, "sections", "legacy.liquid"), "{% broken %}")
	writeThemeCheckFixture(t, filepath.Join(candidate, "sections", "legacy.liquid"), "{% broken %}")
	writeThemeCheckFixture(t, filepath.Join(project, ".theme-check.yml"), "root: .\n")
	runThemeCheckGit(t, connected, "init", "-q")
	runThemeCheckGit(t, connected, "config", "user.name", "Codex Test")
	runThemeCheckGit(t, connected, "config", "user.email", "codex@example.com")
	runThemeCheckGit(t, connected, "add", "sections/legacy.liquid")
	runThemeCheckGit(t, connected, "commit", "-qm", "baseline")
	commit := strings.TrimSpace(runThemeCheckGit(t, connected, "rev-parse", "HEAD"))
	inspection, err := overlay.InspectThemeTree(candidate)
	if err != nil {
		t.Fatal(err)
	}
	plan := Plan{
		ProjectRoot:   project,
		DistRoot:      candidate,
		ConnectedRoot: connected,
		DeployRef:     commit,
		artifactReport: &artifactDigest{
			ArtifactRootSHA256: inspection.SHA256,
		},
	}
	step := Step{ID: StepThemeCheck, Command: []string{
		"shopify", "theme", "check",
		"--path", candidate,
		"--config", ".theme-check.yml",
		"--fail-level", "error",
		"--no-color",
		"--output", "text",
	}}
	adapter := ShellAdapter{Root: project, ThemeCheckRunner: fixtureThemeCheckRunner{}}

	result, err := adapter.RunStep(context.Background(), step, plan)
	if err != nil {
		t.Fatal(err)
	}
	if result.Evidence["policy"] != themeCheckRatchetPolicy || result.Evidence["candidate_errors"] != 1 || result.Evidence["baseline_errors"] != 1 {
		t.Fatalf("evidence = %+v, want frozen deploy Theme Check ratchet evidence", result.Evidence)
	}
}

func TestShellAdapterThemeCheckRatchetFailureReturnsFrozenPartialEvidence(t *testing.T) {
	project := testutil.Root(t)
	connected := testutil.Root(t)
	candidate := filepath.Join(project, "dist", "alpha")
	writeThemeCheckFixture(t, filepath.Join(connected, "sections", "legacy.liquid"), "<div>clean</div>")
	writeThemeCheckFixture(t, filepath.Join(candidate, "sections", "legacy.liquid"), "{% broken %}")
	writeThemeCheckFixture(t, filepath.Join(project, ".theme-check.yml"), "root: .\n")
	runThemeCheckGit(t, connected, "init", "-q")
	runThemeCheckGit(t, connected, "config", "user.name", "Codex Test")
	runThemeCheckGit(t, connected, "config", "user.email", "codex@example.com")
	runThemeCheckGit(t, connected, "add", "sections/legacy.liquid")
	runThemeCheckGit(t, connected, "commit", "-qm", "baseline")
	commit := strings.TrimSpace(runThemeCheckGit(t, connected, "rev-parse", "HEAD"))
	inspection, err := overlay.InspectThemeTree(candidate)
	if err != nil {
		t.Fatal(err)
	}
	plan := Plan{ProjectRoot: project, DistRoot: candidate, ConnectedRoot: connected, DeployRef: commit, artifactReport: &artifactDigest{ArtifactRootSHA256: inspection.SHA256}}
	step := Step{ID: StepThemeCheck, Command: []string{"shopify", "theme", "check", "--path", candidate, "--config", ".theme-check.yml", "--fail-level", "error", "--no-color", "--output", "text"}}

	result, err := (ShellAdapter{Root: project, ThemeCheckRunner: fixtureThemeCheckRunner{}}).RunStep(context.Background(), step, plan)
	if err == nil || !strings.Contains(err.Error(), "ratchet found") {
		t.Fatalf("Theme Check error = %v", err)
	}
	for _, key := range []string{"candidate_root_sha256", "baseline_root_sha256", "config_sha256", "shopify_cli_identity", "candidate_errors", "blocking_errors"} {
		if _, ok := result.Evidence[key]; !ok {
			t.Fatalf("partial evidence = %+v, missing %s", result.Evidence, key)
		}
	}
}

func TestShellAdapterThemeCheckRejectsConfigThatDiffersFromAuthoritativeSourceCommit(t *testing.T) {
	project := testutil.Root(t)
	connected := testutil.Root(t)
	candidate := filepath.Join(project, "dist", "alpha")
	writeThemeCheckFixture(t, filepath.Join(project, ".theme-check.yml"), "root: .\n")
	writeThemeCheckFixture(t, filepath.Join(candidate, "sections", "clean.liquid"), "<div>clean</div>")
	runThemeCheckGit(t, project, "init", "-q")
	runThemeCheckGit(t, project, "config", "user.name", "Codex Test")
	runThemeCheckGit(t, project, "config", "user.email", "codex@example.com")
	runThemeCheckGit(t, project, "add", ".theme-check.yml")
	runThemeCheckGit(t, project, "commit", "-qm", "authoritative config")
	sourceCommit := strings.TrimSpace(runThemeCheckGit(t, project, "rev-parse", "HEAD"))
	writeThemeCheckFixture(t, filepath.Join(project, ".theme-check.yml"), "root: mutable-drift\n")
	writeThemeCheckFixture(t, filepath.Join(connected, "sections", "clean.liquid"), "<div>clean</div>")
	runThemeCheckGit(t, connected, "init", "-q")
	runThemeCheckGit(t, connected, "config", "user.name", "Codex Test")
	runThemeCheckGit(t, connected, "config", "user.email", "codex@example.com")
	runThemeCheckGit(t, connected, "add", "sections/clean.liquid")
	runThemeCheckGit(t, connected, "commit", "-qm", "baseline")
	m0 := strings.TrimSpace(runThemeCheckGit(t, connected, "rev-parse", "HEAD"))
	inspection, err := overlay.InspectThemeTree(candidate)
	if err != nil {
		t.Fatal(err)
	}
	plan := Plan{ProjectRoot: project, DistRoot: candidate, ConnectedRoot: connected, DeployRef: m0, RemoteWrite: true, SourceBranchGate: &SourceBranchGate{Head: sourceCommit}, ThemeCheckMode: ThemeCheckModePre, artifactReport: &artifactDigest{ArtifactRootSHA256: inspection.SHA256}}
	step := Step{ID: StepThemeCheck, Command: []string{"shopify", "theme", "check", "--path", candidate, "--config", ".theme-check.yml", "--fail-level", "error", "--no-color", "--output", "text"}}

	_, err = (ShellAdapter{Root: project, ThemeCheckRunner: fixtureThemeCheckRunner{}}).RunStep(context.Background(), step, plan)
	if err == nil || !strings.Contains(err.Error(), "differs from authoritative source commit") {
		t.Fatalf("Theme Check error = %v", err)
	}
}

func TestShellAdapterThemeCheckAcceptsExplicitExternalToolingConfig(t *testing.T) {
	project := testutil.Root(t)
	toolRoot := testutil.Root(t)
	connected := testutil.Root(t)
	candidate := filepath.Join(project, "dist", "alpha")
	configPath := filepath.Join(toolRoot, ".theme-check.yml")
	writeThemeCheckFixture(t, configPath, "root: .\n")
	writeThemeCheckFixture(t, filepath.Join(project, "README.md"), "source\n")
	writeThemeCheckFixture(t, filepath.Join(candidate, "sections", "legacy.liquid"), "<div>clean</div>")
	writeThemeCheckFixture(t, filepath.Join(connected, "sections", "legacy.liquid"), "<div>clean</div>")
	for _, root := range []string{project, connected} {
		runThemeCheckGit(t, root, "init", "-q")
		runThemeCheckGit(t, root, "config", "user.name", "Codex Test")
		runThemeCheckGit(t, root, "config", "user.email", "codex@example.com")
		runThemeCheckGit(t, root, "add", ".")
		runThemeCheckGit(t, root, "commit", "-qm", "fixture")
	}
	sourceCommit := strings.TrimSpace(runThemeCheckGit(t, project, "rev-parse", "HEAD"))
	m0 := strings.TrimSpace(runThemeCheckGit(t, connected, "rev-parse", "HEAD"))
	inspection, err := overlay.InspectThemeTree(candidate)
	if err != nil {
		t.Fatal(err)
	}
	plan := Plan{
		ProjectRoot: project, DistRoot: candidate, ConnectedRoot: connected, DeployRef: m0,
		RemoteWrite: true, SourceBranchGate: &SourceBranchGate{Head: sourceCommit}, ThemeCheckMode: ThemeCheckModePre,
		ThemeCheckConfigPath: configPath,
		artifactReport:       &artifactDigest{ArtifactRootSHA256: inspection.SHA256},
	}
	step := Step{ID: StepThemeCheck, Command: []string{"shopify", "theme", "check", "--path", candidate, "--config", configPath, "--fail-level", "error", "--no-color", "--output", "text"}}

	result, err := (ShellAdapter{Root: project, ThemeCheckRunner: fixtureThemeCheckRunner{}}).RunStep(context.Background(), step, plan)
	if err != nil {
		t.Fatal(err)
	}
	if result.Evidence["config_source"] != "explicit-tooling-path" {
		t.Fatalf("evidence = %+v, want explicit tooling config source", result.Evidence)
	}
}

func TestShellAdapterPostThemeCheckUsesExactDeployMergeInsteadOfMutableDist(t *testing.T) {
	project := testutil.Root(t)
	connected := testutil.Root(t)
	dist := filepath.Join(project, "dist", "alpha")
	writeThemeCheckFixture(t, filepath.Join(project, ".theme-check.yml"), "root: .\n")
	writeThemeCheckFixture(t, filepath.Join(dist, "sections", "legacy.liquid"), "<div>mutable dist differs</div>")
	writeThemeCheckFixture(t, filepath.Join(connected, "sections", "legacy.liquid"), "{% broken %}")
	runThemeCheckGit(t, connected, "init", "-q")
	runThemeCheckGit(t, connected, "config", "user.name", "Codex Test")
	runThemeCheckGit(t, connected, "config", "user.email", "codex@example.com")
	runThemeCheckGit(t, connected, "add", "sections/legacy.liquid")
	runThemeCheckGit(t, connected, "commit", "-qm", "frozen M0")
	m0 := strings.TrimSpace(runThemeCheckGit(t, connected, "rev-parse", "HEAD"))
	mainBranch := strings.TrimSpace(runThemeCheckGit(t, connected, "branch", "--show-current"))
	runThemeCheckGit(t, connected, "checkout", "-qb", "artifact")
	runThemeCheckGit(t, connected, "commit", "--allow-empty", "-qm", "artifact")
	artifact := strings.TrimSpace(runThemeCheckGit(t, connected, "rev-parse", "HEAD"))
	runThemeCheckGit(t, connected, "checkout", "-q", mainBranch)
	runThemeCheckGit(t, connected, "merge", "--no-ff", "--no-edit", "artifact")
	deployMerge := strings.TrimSpace(runThemeCheckGit(t, connected, "rev-parse", "HEAD"))
	distInspection, err := overlay.InspectThemeTree(dist)
	if err != nil {
		t.Fatal(err)
	}
	_, candidateRootSHA, err := readDeployBaseline(context.Background(), connected, deployMerge)
	if err != nil {
		t.Fatal(err)
	}
	plan := Plan{
		ProjectRoot: project, DistRoot: dist, ConnectedRoot: connected, DeployRef: m0,
		ThemeCheckMode: ThemeCheckModePost, deployCommit: deployMerge, lineageCommit: deployMerge,
		lineageOutcome: artifactlineage.OutcomeMerged, artifactCommit: artifact,
		artifactReport: &artifactDigest{ArtifactRootSHA256: distInspection.SHA256},
	}
	step := Step{ID: StepThemeCheck, Command: []string{
		"shopify", "theme", "check", "--path", dist,
		"--config", ".theme-check.yml", "--fail-level", "error", "--no-color", "--output", "text",
	}}

	result, err := (ShellAdapter{Root: project, ThemeCheckRunner: fixtureThemeCheckRunner{}}).RunStep(context.Background(), step, plan)
	if err != nil {
		t.Fatalf("post Theme Check returned error: %v", err)
	}
	if result.Evidence["candidate_root_sha256"] != candidateRootSHA || result.Evidence["candidate_commit"] != deployMerge {
		t.Fatalf("evidence = %+v, want exact governed candidate commit/root", result.Evidence)
	}
	if result.Evidence["candidate_root_sha256"] == distInspection.SHA256 {
		t.Fatalf("post Theme Check used mutable dist root %s", distInspection.SHA256)
	}
}

func TestShellAdapterPostThemeCheckAcceptsReusedExactDeployCommit(t *testing.T) {
	project := testutil.Root(t)
	connected := testutil.Root(t)
	dist := filepath.Join(project, "dist", "alpha")
	writeThemeCheckFixture(t, filepath.Join(project, ".theme-check.yml"), "root: .\n")
	writeThemeCheckFixture(t, filepath.Join(dist, "sections", "legacy.liquid"), "<div>mutable dist differs</div>")
	writeThemeCheckFixture(t, filepath.Join(connected, "sections", "legacy.liquid"), "{% broken %}")
	runThemeCheckGit(t, connected, "init", "-q")
	runThemeCheckGit(t, connected, "config", "user.name", "Codex Test")
	runThemeCheckGit(t, connected, "config", "user.email", "codex@example.com")
	runThemeCheckGit(t, connected, "add", "sections/legacy.liquid")
	runThemeCheckGit(t, connected, "commit", "-qm", "frozen M0")
	mainBranch := strings.TrimSpace(runThemeCheckGit(t, connected, "branch", "--show-current"))
	runThemeCheckGit(t, connected, "checkout", "-qb", "artifact")
	runThemeCheckGit(t, connected, "commit", "--allow-empty", "-qm", "artifact")
	artifact := strings.TrimSpace(runThemeCheckGit(t, connected, "rev-parse", "HEAD"))
	runThemeCheckGit(t, connected, "checkout", "-q", mainBranch)
	runThemeCheckGit(t, connected, "merge", "--no-ff", "--no-edit", "artifact")
	lineageCommit := strings.TrimSpace(runThemeCheckGit(t, connected, "rev-parse", "HEAD"))
	writeThemeCheckFixture(t, filepath.Join(connected, "sections", "editor.liquid"), "<div>editor</div>")
	runThemeCheckGit(t, connected, "add", "sections/editor.liquid")
	runThemeCheckGit(t, connected, "commit", "-qm", "Shopify-connected descendant")
	deployCommit := strings.TrimSpace(runThemeCheckGit(t, connected, "rev-parse", "HEAD"))
	distInspection, err := overlay.InspectThemeTree(dist)
	if err != nil {
		t.Fatal(err)
	}
	_, candidateRootSHA, err := readDeployBaseline(context.Background(), connected, deployCommit)
	if err != nil {
		t.Fatal(err)
	}
	plan := Plan{
		ProjectRoot: project, DistRoot: dist, ConnectedRoot: connected, DeployRef: deployCommit,
		ThemeCheckMode: ThemeCheckModePost, deployCommit: deployCommit, lineageCommit: lineageCommit,
		lineageOutcome: artifactlineage.OutcomeReused, artifactCommit: artifact,
		artifactReport: &artifactDigest{ArtifactRootSHA256: distInspection.SHA256},
	}
	step := Step{ID: StepThemeCheck, Command: []string{
		"shopify", "theme", "check", "--path", dist,
		"--config", ".theme-check.yml", "--fail-level", "error", "--no-color", "--output", "text",
	}}

	result, err := (ShellAdapter{Root: project, ThemeCheckRunner: fixtureThemeCheckRunner{}}).RunStep(context.Background(), step, plan)
	if err != nil {
		t.Fatalf("reused Theme Check returned error: %v", err)
	}
	if result.Evidence["candidate_root_sha256"] != candidateRootSHA || result.Evidence["candidate_commit"] != deployCommit {
		t.Fatalf("evidence = %+v, want reused exact deploy commit/root", result.Evidence)
	}
}

func TestParseThemeCheckSnapshotRejectsCounterMismatch(t *testing.T) {
	files := []overlay.FrozenFile{{Path: "sections/legacy.liquid", Bytes: []byte("{% broken %}")}}
	sha, err := overlay.HashThemeFiles(files)
	if err != nil {
		t.Fatal(err)
	}
	body := []byte(`[{"path":"sections/legacy.liquid","offenses":[{"check":"LiquidHTMLSyntaxError","severity":"error","start_row":1,"start_column":1,"end_row":1,"end_column":1,"message":"broken"}],"errorCount":0,"warningCount":0,"infoCount":0}]`)
	if _, err := parseThemeCheckSnapshot(body, ".", overlay.ThemeTreeInspection{Files: files, SHA256: sha}); err == nil || !strings.Contains(err.Error(), "counters") {
		t.Fatalf("parse error = %v, want counter mismatch rejection", err)
	}
}

func TestParseThemeCheckSnapshotAllowsThemeCheckZeroPositionWarning(t *testing.T) {
	files := []overlay.FrozenFile{{Path: "sections/legacy.liquid", Bytes: []byte("{% assign unused = true %}")}}
	sha, err := overlay.HashThemeFiles(files)
	if err != nil {
		t.Fatal(err)
	}
	body := []byte(`[{"path":"sections/legacy.liquid","offenses":[{"check":"UnusedAssign","severity":"warning","start_row":0,"start_column":0,"end_row":0,"end_column":24,"message":"unused"}],"errorCount":0,"warningCount":1,"infoCount":0}]`)
	snapshot, err := parseThemeCheckSnapshot(body, ".", overlay.ThemeTreeInspection{Files: files, SHA256: sha})
	if err != nil {
		t.Fatal(err)
	}
	if countThemeCheckOffenses(snapshot.Warnings) != 1 {
		t.Fatalf("snapshot = %+v, want one zero-position warning", snapshot)
	}
}

func TestParseThemeCheckTextSummary(t *testing.T) {
	output := []byte("offense details\nTheme Check Summary.\n475 files inspected with 1963 total offenses found across 77 files.\n1725 errors.\n238 warnings.")
	summary, err := parseThemeCheckTextSummary(output)
	if err != nil {
		t.Fatal(err)
	}
	if summary.InspectedFiles != 475 || summary.OffenseFiles != 77 || summary.Errors != 1725 || summary.Warnings != 238 || summary.Infos != 0 {
		t.Fatalf("summary = %+v, want exact Theme Check totals", summary)
	}
}

func TestParseThemeCheckTextSummaryRejectsZeroCoverage(t *testing.T) {
	_, err := parseThemeCheckTextSummary([]byte("Theme Check Summary. 0 files inspected with no offenses found."))
	if err == nil || !strings.Contains(err.Error(), "inspected 0 files") {
		t.Fatalf("parse error = %v, want zero coverage rejection", err)
	}
}

func TestShellAdapterThemeCheckRejectsCandidateDriftDuringRun(t *testing.T) {
	project := testutil.Root(t)
	candidate := filepath.Join(project, "dist", "alpha")
	writeThemeCheckFixture(t, filepath.Join(candidate, "sections", "clean.liquid"), "<div></div>")
	writeThemeCheckFixture(t, filepath.Join(project, ".theme-check.yml"), "root: .\n")
	inspection, err := overlay.InspectThemeTree(candidate)
	if err != nil {
		t.Fatal(err)
	}
	connected, baseline := frozenThemeCheckTestBaseline(t, inspection.Files)
	plan := Plan{ProjectRoot: project, DistRoot: candidate, ConnectedRoot: connected, DeployRef: baseline, artifactReport: &artifactDigest{ArtifactRootSHA256: inspection.SHA256}}
	step := Step{ID: StepThemeCheck, Command: []string{
		"shopify", "theme", "check", "--path", candidate,
		"--config", ".theme-check.yml", "--fail-level", "error", "--no-color", "--output", "text",
	}}
	adapter := ShellAdapter{Root: project, ThemeCheckRunner: mutatingThemeCheckRunner{candidate: candidate}}
	if _, err := adapter.RunStep(context.Background(), step, plan); err == nil || !strings.Contains(err.Error(), "changed during validation") {
		t.Fatalf("RunStep error = %v, want candidate drift rejection", err)
	}
}

func TestFreezeThemeCheckSnapshotMaterializesReadOnlyInputs(t *testing.T) {
	files := []overlay.FrozenFile{{Path: "sections/clean.liquid", Bytes: []byte("<div></div>")}}
	frozen, err := freezeThemeCheckSnapshot("candidate", files, []byte("root: .\n"))
	if err != nil {
		t.Fatal(err)
	}
	defer frozen.Cleanup()
	for _, path := range []string{filepath.Join(frozen.ThemeRoot, "sections", "clean.liquid"), frozen.ConfigPath} {
		info, err := os.Stat(path)
		if err != nil {
			t.Fatal(err)
		}
		if info.Mode().Perm()&0o222 != 0 {
			t.Fatalf("mode for %s = %o, want read-only", path, info.Mode().Perm())
		}
	}
	if err := verifyFrozenThemeCheckSnapshot(frozen); err != nil {
		t.Fatal(err)
	}
}

func TestFreezeThemeCheckSnapshotPreservesExecutableIdentityReadOnly(t *testing.T) {
	files := []overlay.FrozenFile{{
		Path:  "assets/executable.js",
		Bytes: []byte("console.log('mode')\n"),
		Mode:  overlay.GitFileModeExecutable,
	}}
	frozen, err := freezeThemeCheckSnapshot("candidate", files, []byte("root: .\n"))
	if err != nil {
		t.Fatal(err)
	}
	defer frozen.Cleanup()

	info, err := os.Stat(filepath.Join(frozen.ThemeRoot, "assets", "executable.js"))
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode().Perm() != 0o555 {
		t.Fatalf("executable snapshot mode = %o, want read-only executable 555", info.Mode().Perm())
	}
	if frozen.Inspection.Files[0].Mode != overlay.GitFileModeExecutable {
		t.Fatalf("frozen inspection mode = %s, want %s", frozen.Inspection.Files[0].Mode, overlay.GitFileModeExecutable)
	}
}

func TestRunFrozenThemeCheckRejectsTextJSONTotalsMismatch(t *testing.T) {
	files := []overlay.FrozenFile{{Path: "sections/legacy.liquid", Bytes: []byte("{% broken %}")}}
	frozen, err := freezeThemeCheckSnapshot("candidate", files, []byte("root: .\n"))
	if err != nil {
		t.Fatal(err)
	}
	defer frozen.Cleanup()
	command := []string{
		"shopify", "theme", "check", "--path", "/candidate",
		"--config", ".theme-check.yml", "--fail-level", "error", "--no-color", "--output", "text",
	}
	_, err = runFrozenThemeCheck(context.Background(), mismatchedThemeCheckRunner{}, testutil.Root(t), command, frozen)
	if err == nil || !strings.Contains(err.Error(), "severity totals do not match") {
		t.Fatalf("run error = %v, want text/JSON mismatch rejection", err)
	}
}

func TestShellAdapterThemeCheckRejectsCLIIdentityDrift(t *testing.T) {
	project := testutil.Root(t)
	candidate := filepath.Join(project, "dist", "alpha")
	writeThemeCheckFixture(t, filepath.Join(candidate, "sections", "clean.liquid"), "<div></div>")
	writeThemeCheckFixture(t, filepath.Join(project, ".theme-check.yml"), "root: .\n")
	inspection, err := overlay.InspectThemeTree(candidate)
	if err != nil {
		t.Fatal(err)
	}
	connected, baseline := frozenThemeCheckTestBaseline(t, inspection.Files)
	plan := Plan{ProjectRoot: project, DistRoot: candidate, ConnectedRoot: connected, DeployRef: baseline, artifactReport: &artifactDigest{ArtifactRootSHA256: inspection.SHA256}}
	command := []string{
		"shopify", "theme", "check", "--path", candidate,
		"--config", ".theme-check.yml", "--fail-level", "error", "--no-color", "--output", "text",
	}
	runner := &identityDriftThemeCheckRunner{}
	adapter := ShellAdapter{Root: project, ThemeCheckRunner: runner}
	if _, err := adapter.RunStep(context.Background(), Step{ID: StepThemeCheck, Command: command}, plan); err == nil || !strings.Contains(err.Error(), "identity changed") {
		t.Fatalf("RunStep error = %v, want CLI identity drift rejection", err)
	}
}

func TestReadDeployBaselineRejectsUnsupportedTopLevelEntry(t *testing.T) {
	connected := testutil.Root(t)
	writeThemeCheckFixture(t, filepath.Join(connected, "sections", "clean.liquid"), "<div></div>")
	writeThemeCheckFixture(t, filepath.Join(connected, "README.md"), "not a theme root")
	runThemeCheckGit(t, connected, "init", "-q")
	runThemeCheckGit(t, connected, "config", "user.name", "Codex Test")
	runThemeCheckGit(t, connected, "config", "user.email", "codex@example.com")
	runThemeCheckGit(t, connected, "add", ".")
	runThemeCheckGit(t, connected, "commit", "-qm", "baseline")
	commit := strings.TrimSpace(runThemeCheckGit(t, connected, "rev-parse", "HEAD"))
	if _, _, err := readDeployBaseline(context.Background(), connected, commit); err == nil || !strings.Contains(err.Error(), "unsupported theme path") {
		t.Fatalf("readDeployBaseline error = %v, want unsupported root rejection", err)
	}
}

type fixtureThemeCheckRunner struct{}

func (fixtureThemeCheckRunner) Run(_ context.Context, _ string, command []string) ([]byte, error) {
	if len(command) == 2 && command[0] == "shopify" && command[1] == "version" {
		return []byte("4.6.0\n"), nil
	}
	root := themeCheckCommandOption(command, "--path")
	output := themeCheckCommandOption(command, "--output")
	exitError := exec.Command("sh", "-c", "exit 1").Run()
	if output == "json" {
		body, _ := json.Marshal([]themeCheckJSONFile{{
			Path: filepath.Join(root, "sections", "legacy.liquid"),
			Offenses: []themeCheckOffense{{
				Check: "LiquidHTMLSyntaxError", Severity: "error",
				StartRow: 1, StartColumn: 1, EndRow: 1, EndColumn: 1, Message: "broken",
			}},
			ErrorCount: 1,
		}})
		return body, exitError
	}
	return []byte("Theme Check Summary. 1 file inspected with 1 total offenses found across 1 files.\n1 errors."), exitError
}

func (fixtureThemeCheckRunner) Identity(_ context.Context, _ string) (themeCheckCLIIdentity, error) {
	return themeCheckCLIIdentity{ExecutablePath: "/fixture/shopify", ExecutableSHA256: strings.Repeat("a", 64), Version: "4.6.0"}, nil
}

type mutatingThemeCheckRunner struct {
	candidate string
}

func (runner mutatingThemeCheckRunner) Run(_ context.Context, _ string, command []string) ([]byte, error) {
	if len(command) == 2 && command[0] == "shopify" && command[1] == "version" {
		return []byte("4.6.0\n"), nil
	}
	_ = os.WriteFile(filepath.Join(runner.candidate, "sections", "clean.liquid"), []byte("<p>changed</p>"), 0o644)
	if themeCheckCommandOption(command, "--output") == "json" {
		return []byte("[]"), nil
	}
	return []byte("Theme Check Summary. 1 file inspected with no offenses found."), nil
}

func (mutatingThemeCheckRunner) Identity(_ context.Context, _ string) (themeCheckCLIIdentity, error) {
	return themeCheckCLIIdentity{ExecutablePath: "/fixture/shopify", ExecutableSHA256: strings.Repeat("a", 64), Version: "4.6.0"}, nil
}

type mismatchedThemeCheckRunner struct{}

func (mismatchedThemeCheckRunner) Run(_ context.Context, _ string, command []string) ([]byte, error) {
	exitError := exec.Command("sh", "-c", "exit 1").Run()
	if themeCheckCommandOption(command, "--output") == "json" {
		root := themeCheckCommandOption(command, "--path")
		body, _ := json.Marshal([]themeCheckJSONFile{{
			Path: filepath.Join(root, "sections", "legacy.liquid"),
			Offenses: []themeCheckOffense{{
				Check: "LiquidHTMLSyntaxError", Severity: "error",
				StartRow: 1, StartColumn: 1, EndRow: 1, EndColumn: 1, Message: "broken",
			}},
			ErrorCount: 1,
		}})
		return body, exitError
	}
	return []byte("Theme Check Summary. 1 file inspected with 2 total offenses found across 1 files.\n2 errors."), exitError
}

func (mismatchedThemeCheckRunner) Identity(_ context.Context, _ string) (themeCheckCLIIdentity, error) {
	return themeCheckCLIIdentity{ExecutablePath: "/fixture/shopify", ExecutableSHA256: strings.Repeat("a", 64), Version: "4.6.0"}, nil
}

type identityDriftThemeCheckRunner struct {
	identityCalls int
}

func (runner *identityDriftThemeCheckRunner) Run(_ context.Context, _ string, command []string) ([]byte, error) {
	if themeCheckCommandOption(command, "--output") == "json" {
		return []byte("[]"), nil
	}
	return []byte("Theme Check Summary. 1 file inspected with no offenses found."), nil
}

func (runner *identityDriftThemeCheckRunner) Identity(_ context.Context, _ string) (themeCheckCLIIdentity, error) {
	runner.identityCalls++
	return themeCheckCLIIdentity{
		ExecutablePath: "/fixture/shopify", ExecutableSHA256: strings.Repeat(string(rune('a'+runner.identityCalls-1)), 64), Version: "4.6.0",
	}, nil
}

func themeCheckCommandOption(command []string, name string) string {
	for index, value := range command {
		if value == name && index+1 < len(command) {
			return command[index+1]
		}
	}
	return ""
}

func writeThemeCheckFixture(t *testing.T, path string, body string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
}

func runThemeCheckGit(t *testing.T, root string, args ...string) string {
	t.Helper()
	output, err := exec.Command("git", append([]string{"-C", root}, args...)...).CombinedOutput()
	if err != nil {
		t.Fatalf("git %v: %v: %s", args, err, output)
	}
	return string(output)
}

func testThemeCheckSnapshot(t *testing.T, files map[string]string, errors map[string][]themeCheckOffense) themeCheckSnapshot {
	t.Helper()
	frozen := make([]overlay.FrozenFile, 0, len(files))
	for path, body := range files {
		frozen = append(frozen, overlay.FrozenFile{Path: path, Bytes: []byte(body)})
	}
	sha, err := overlay.HashThemeFiles(frozen)
	if err != nil {
		t.Fatal(err)
	}
	return newThemeCheckSnapshot(frozen, sha, errors, nil, nil)
}

func testThemeCheckError(check string, row int) themeCheckOffense {
	return themeCheckOffense{
		Check:       check,
		Severity:    "error",
		StartRow:    row,
		StartColumn: 1,
		EndRow:      row,
		EndColumn:   1,
		Message:     check + " fixture",
	}
}

func TestShellThemeCheckJSONDoesNotMixStderrDiagnostics(t *testing.T) {
	root := testutil.Root(t)
	shim := filepath.Join(root, "fixture-check")
	if err := os.WriteFile(shim, []byte("#!/bin/sh\nprintf '[]\\n'\nprintf 'private-diagnostic-fixture\\n' >&2\n"), 0755); err != nil {
		t.Fatal(err)
	}
	output, err := (shellThemeCheckCommandRunner{}).Run(context.Background(), root, []string{shim, "theme", "check", "--output", "json"})
	if err != nil {
		t.Fatal(err)
	}
	if strings.TrimSpace(string(output)) != "[]" {
		t.Fatalf("JSON stdout mixed with diagnostic output: %q", output)
	}
}

func TestCheckerUsesSameEnvironmentAsOtherShopifyCommands(t *testing.T) {
	root := testutil.Root(t)
	t.Setenv("PATH", root)
	t.Setenv("SHOPIFY_FLAG_STORE", "should-not-reach-check")
	t.Setenv("SHOPIFY_CLI_NO_ANALYTICS", "0")
	shim := []byte("#!/bin/sh\n[ -z \"$SHOPIFY_FLAG_STORE\" ] && [ \"$SHOPIFY_CLI_NO_ANALYTICS\" = 1 ] || exit 2\n")
	if err := os.WriteFile(filepath.Join(root, "shopify"), shim, 0755); err != nil {
		t.Fatal(err)
	}
	if _, err := (shellThemeCheckCommandRunner{}).Run(t.Context(), root, []string{"shopify", "theme", "check", "--output", "json"}); err != nil {
		t.Fatal(err)
	}
}
