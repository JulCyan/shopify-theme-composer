package quality

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
)

func TestReadDeployBaselineIgnoresExportAttributes(t *testing.T) {
	root := testutil.Root(t)
	body := "{% broken %}\n$Format:%H$\n"
	writeThemeCheckFixture(t, filepath.Join(root, "sections/legacy.liquid"), body)
	writeThemeCheckFixture(t, filepath.Join(root, "layout/theme.liquid"), "<main></main>\n")
	runThemeCheckGit(t, root, "init", "-q")
	runThemeCheckGit(t, root, "config", "user.name", "Fixture")
	runThemeCheckGit(t, root, "config", "user.email", "fixture@example.test")
	runThemeCheckGit(t, root, "add", ".")
	runThemeCheckGit(t, root, "update-index", "--chmod=+x", "sections/legacy.liquid")
	runThemeCheckGit(t, root, "commit", "-qm", "fixture baseline")
	commit := strings.TrimSpace(runThemeCheckGit(t, root, "rev-parse", "HEAD"))
	for _, attr := range []string{"export-ignore", "export-subst"} {
		t.Run(attr, func(t *testing.T) {
			writeThemeCheckFixture(t, filepath.Join(root, ".git/info/attributes"), "sections/legacy.liquid "+attr+"\n")
			files, _, err := readDeployBaseline(context.Background(), root, commit)
			if err != nil {
				t.Fatal(err)
			}
			for _, file := range files {
				if file.Path == "sections/legacy.liquid" {
					if file.Mode != overlay.GitFileModeExecutable {
						t.Fatalf("committed mode lost: %s", file.Mode)
					}
					if string(file.Bytes) != body {
						t.Fatalf("attribute changed bytes=%q", file.Bytes)
					}
					return
				}
			}
			t.Fatal("export attribute omitted committed Liquid")
		})
	}
}

func TestShellRatchetFreezesZeroErrorCandidateAndUnchangedDebt(t *testing.T) {
	project, connected := testutil.Root(t), testutil.Root(t)
	candidate := filepath.Join(project, "dist/alpha")
	for _, root := range []string{connected, candidate} {
		writeThemeCheckFixture(t, filepath.Join(root, "sections/legacy.liquid"), "{% render 'fixed' %}\n")
	}
	writeThemeCheckFixture(t, filepath.Join(candidate, "snippets/fixed.liquid"), "fixed\n")
	runThemeCheckGit(t, connected, "init", "-q")
	runThemeCheckGit(t, connected, "config", "user.name", "Fixture")
	runThemeCheckGit(t, connected, "config", "user.email", "fixture@example.test")
	runThemeCheckGit(t, connected, "add", ".")
	runThemeCheckGit(t, connected, "commit", "-qm", "fixture baseline")
	commit := strings.TrimSpace(runThemeCheckGit(t, connected, "rev-parse", "HEAD"))
	inspection, err := overlay.InspectThemeTree(candidate)
	if err != nil {
		t.Fatal(err)
	}
	plan := Plan{ProjectRoot: project, DistRoot: candidate, ConnectedRoot: connected, DeployRef: commit, artifactReport: &artifactDigest{ArtifactRootSHA256: inspection.SHA256}}
	step := Step{ID: StepThemeCheck, Command: []string{"shopify", "theme", "check", "--path", candidate, "--config", ".theme-check.yml", "--fail-level", "error", "--no-color", "--output", "text"}}
	runner := crossFileFixRunner{}
	result, shellErr := (ShellAdapter{Root: project, ThemeCheckRunner: runner}).RunStep(context.Background(), step, plan)
	baseline, _, err := readDeployBaseline(context.Background(), connected, commit)
	if err != nil {
		t.Fatal(err)
	}
	evidence, directErr := EvaluateFrozenThemeCheck(context.Background(), ThemeCheckOptions{Root: project, CandidateFiles: inspection.Files, BaselineFiles: baseline, Config: DefaultThemeCheckConfig(), Runner: runner})
	if shellErr == nil || directErr == nil || evidence.Ratchet.Passed {
		t.Fatalf("shell=%v direct=%v evidence=%+v", shellErr, directErr, result.Evidence)
	}
	for _, key := range []string{"baseline_root_sha256", "baseline_errors", "frozen_theme_check"} {
		if _, ok := result.Evidence[key]; !ok {
			t.Errorf("missing %s in %+v", key, result.Evidence)
		}
	}
}

type crossFileFixRunner struct{ fixtureThemeCheckRunner }

func (r crossFileFixRunner) Run(ctx context.Context, root string, command []string) ([]byte, error) {
	if _, err := os.Stat(filepath.Join(themeCheckCommandOption(command, "--path"), "snippets/fixed.liquid")); err == nil {
		if themeCheckCommandOption(command, "--output") == "json" {
			return []byte("[]"), nil
		}
		return []byte("Theme Check Summary. 2 files inspected with no offenses found."), nil
	}
	return r.fixtureThemeCheckRunner.Run(ctx, root, command)
}

func frozenThemeCheckTestBaseline(t *testing.T, files []overlay.FrozenFile) (string, string) {
	t.Helper()
	root := testutil.Root(t)
	for _, file := range files {
		writeThemeCheckFixture(t, filepath.Join(root, filepath.FromSlash(file.Path)), string(file.Bytes))
	}
	runThemeCheckGit(t, root, "init", "-q")
	runThemeCheckGit(t, root, "config", "user.name", "Fixture")
	runThemeCheckGit(t, root, "config", "user.email", "fixture@example.test")
	runThemeCheckGit(t, root, "add", ".")
	runThemeCheckGit(t, root, "commit", "-qm", "fixture baseline")
	return root, strings.TrimSpace(runThemeCheckGit(t, root, "rev-parse", "HEAD"))
}
