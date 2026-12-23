package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/starter"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func initCommand(t *testing.T, root string, args ...string) (int, map[string]any) {
	t.Helper()
	var stdout, stderr bytes.Buffer
	argv := append([]string{"--root", root, "--json"}, args...)
	code := Run(t.Context(), argv, &stdout, &stderr)
	var result map[string]any
	if err := json.Unmarshal(stdout.Bytes(), &result); err != nil {
		t.Fatalf("invalid command result: %s, %s: %v", stdout.Bytes(), stderr.Bytes(), err)
	}
	return code, result
}

func TestInitDefaultFolioBuildsOffline(t *testing.T) {
	// Neither Git nor Shopify nor a tool checkout is needed by the default starter.
	t.Setenv("PATH", t.TempDir())
	root := filepath.Join(t.TempDir(), "my-storefront")
	code, result := initCommand(t, root, "init")
	if code != 0 || result["starter"] != "folio" {
		t.Fatalf("init exit %d: %v", code, result)
	}
	p, err := project.Load(root)
	if err != nil {
		t.Fatal(err)
	}
	if p.Config.Project != "my-storefront" || p.Config.Stores["alpha"].Domain != "example.myshopify.com" {
		t.Fatalf("unexpected defaults: %+v", p.Config)
	}
	count := 0
	bundle, err := starter.Folio()
	if err != nil {
		t.Fatal(err)
	}
	err = fs.WalkDir(bundle, ".", func(name string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() {
			return nil
		}
		expected, err := fs.ReadFile(bundle, name)
		if err != nil {
			return err
		}
		count++
		if strings.EqualFold(filepath.Ext(name), ".json") {
			var err error
			expected, err = shopifyjson.SourceBytes(expected)
			if err != nil {
				return err
			}
		}
		actual, err := fsutil.ReadFile(root, "theme/"+name)
		if err != nil || !bytes.Equal(actual, expected) {
			t.Fatalf("default starter differs at %s: %v", name, err)
		}
		return nil
	})
	if err != nil || count != 17 {
		t.Fatalf("Folio source files = %d, %v", count, err)
	}
	build, err := theme.ComposeContext(t.Context(), p, "alpha")
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"config/settings_data.json", "sections/header-group.json", "templates/index.json"} {
		found := false
		for _, owner := range build.MaterializedOwners() {
			if owner.RuntimePath == name {
				found = true
				if !owner.RuntimeSyncWritable || owner.SourcePath != "stores/alpha/"+name {
					t.Errorf("starter Editor owner is not writable store data: %+v", owner)
				}
			}
		}
		if !found {
			t.Errorf("missing starter owner for %s", name)
		}
	}
	for _, command := range []string{"check", "build"} {
		if code, out := initCommand(t, root, command); code != 0 {
			t.Fatalf("%s exit %d: %v", command, code, out)
		}
	}
	guide, err := os.ReadFile(filepath.Join(root, "COMPOSER.md"))
	if err != nil {
		t.Fatal(err)
	}
	for _, required := range []string{"theme/", "overlays/", "stores/alpha",
		`"$composer_bin" check --store alpha`, "dev preflight --store alpha", "dev --store alpha --execute", "--backflow apply",
		"/.composer/", "/dist/", "/snapshots/", "run resume", "remote_owned_patterns", "Folio"} {
		if !bytes.Contains(guide, []byte(required)) {
			t.Errorf("project guide lacks %q", required)
		}
	}
	license, err := os.ReadFile(filepath.Join(root, "FOLIO-LICENSE.txt"))
	expected, readErr := os.ReadFile("../../LICENSE")
	if err != nil || readErr != nil || !bytes.Equal(license, expected) {
		t.Fatalf("Folio license was not preserved: %v, %v", err, readErr)
	}
	for _, untouched := range []string{".git", ".gitignore", "README.md"} {
		if _, err := os.Lstat(filepath.Join(root, untouched)); !os.IsNotExist(err) {
			t.Errorf("init unexpectedly created %s: %v", untouched, err)
		}
	}
}

func TestStarterHumanBuildLocatesArtifactAndKeepsMachineReport(t *testing.T) {
	root := filepath.Join(t.TempDir(), "shop")
	if code, out := initCommand(t, root, "init"); code != 0 {
		t.Fatal(out)
	}
	for _, command := range []string{"check", "build"} {
		var stdout, stderr bytes.Buffer
		if code := Run(t.Context(), []string{command, "--root", root}, &stdout, &stderr); code != 0 {
			t.Fatalf("%s: %s", command, stderr.String())
		}
		summary := stdout.String()
		for _, field := range []string{"Folio", "17", "alpha", "run_id", "--json"} {
			if !strings.Contains(summary, field) {
				t.Errorf("%s summary lacks %s", command, field)
			}
		}
		if strings.Contains(summary, "governanceHashAlgorithm") || strings.Contains(summary, "timings_ns") {
			t.Errorf("%s printed raw internals instead of a summary", command)
		}
		if command == "build" && !strings.Contains(summary, filepath.Join(root, "dist", "alpha")) {
			t.Error("build omitted the artifact directory")
		}
		code, out := initCommand(t, root, command)
		if code != 0 {
			t.Fatalf("%s failed: %v", command, out["message"])
		}
		eval := out["build"].(map[string]any)["evaluation"].(map[string]any)
		delivered := command == "build"
		if eval["purpose"] != command || eval["deliverable"] != delivered || (eval["materializedRootSha256"] != nil) != delivered {
			t.Errorf("%s reported purpose=%v, deliverable=%v, root=%v", command, eval["purpose"], eval["deliverable"], eval["materializedRootSha256"])
		}
		if command == "check" {
			if _, err := os.Lstat(filepath.Join(root, "dist")); !os.IsNotExist(err) {
				t.Fatalf("check created dist: %v", err)
			}
		}
	}
}

func TestInitPreservesScaffoldConflictsBeforeWriting(t *testing.T) {
	for _, name := range []string{"COMPOSER.md", "COMPOSER-PATCHES.md", "FOLIO-LICENSE.txt"} {
		t.Run(name, func(t *testing.T) {
			root := t.TempDir()
			file := filepath.Join(root, name)
			if err := os.WriteFile(file, []byte("user content"), 0o644); err != nil {
				t.Fatal(err)
			}
			code, out := initCommand(t, root, "init")
			if code != 3 || out["code"] != "init_conflict" {
				t.Fatalf("init exit %d: %v", code, out)
			}
			entries, err := os.ReadDir(root)
			if err != nil || len(entries) != 1 {
				t.Fatalf("conflicted init wrote inputs: %v, %v", entries, err)
			}
			data, err := os.ReadFile(file)
			if err != nil || string(data) != "user content" {
				t.Fatalf("existing content changed: %s, %v", data, err)
			}
		})
	}
}

func TestInitImportedThemeGetsIndependentGuide(t *testing.T) {
	root := t.TempDir()
	if err := os.WriteFile(filepath.Join(root, "README.md"), []byte("project notes"), 0o644); err != nil {
		t.Fatal(err)
	}
	code, out := initCommand(t, root, "init", "--from", "../../tests/testdata/minimal-theme", "--store", "test", "--domain", "test.myshopify.com")
	if code != 0 {
		t.Fatalf("import exit %d: %v", code, out)
	}
	guide, err := os.ReadFile(filepath.Join(root, "COMPOSER.md"))
	if err != nil || !bytes.Contains(guide, []byte("--store test")) || !bytes.Contains(guide, []byte("导入")) {
		t.Fatalf("missing selected-store guide: %s, %v", guide, err)
	}
	if _, err := os.Stat(filepath.Join(root, "FOLIO-LICENSE.txt")); !os.IsNotExist(err) {
		t.Fatalf("own theme was attributed to Folio: %v", err)
	}
	readme, err := os.ReadFile(filepath.Join(root, "README.md"))
	if err != nil || string(readme) != "project notes" {
		t.Fatalf("existing README changed: %s, %v", readme, err)
	}
}

func TestInitCanceledDoesNotPublishStarter(t *testing.T) {
	root := filepath.Join(t.TempDir(), "canceled")
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	var stdout, stderr bytes.Buffer
	if code := Run(ctx, []string{"init", "--root", root}, &stdout, &stderr); code != 130 {
		t.Fatalf("cancel exit %d: %s, %s", code, stdout.Bytes(), stderr.Bytes())
	}
	if _, err := os.Lstat(root); !os.IsNotExist(err) {
		t.Fatalf("canceled initializer published project: %v", err)
	}
}

func TestInitConflictListsOnlyPlannedInputs(t *testing.T) {
	for _, tc := range []struct {
		name    string
		args    []string
		license bool
	}{
		{"folio", nil, true},
		{"import", []string{"--from", "../../tests/testdata/minimal-theme"}, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			root := t.TempDir()
			argv := append([]string{"init"}, tc.args...)
			if code, res := initCommand(t, root, argv...); code != 0 {
				t.Fatal(res)
			}
			guide, err := os.ReadFile(filepath.Join(root, "COMPOSER.md"))
			if err != nil || !bytes.Contains(guide, []byte("](COMPOSER-PATCHES.md)")) || bytes.Contains(guide, []byte("](patches.md)")) {
				t.Fatalf("broken guide link: %v", err)
			}
			code, res := initCommand(t, root, argv...)
			want := []string{"theme/", "overlays/", "stores/", "composer.yaml", "COMPOSER.md", "COMPOSER-PATCHES.md"}
			if tc.license {
				want = append(want, "FOLIO-LICENSE.txt")
			}
			got, _ := json.Marshal(res["proposed_paths"])
			expected, _ := json.Marshal(want)
			if code != 3 || res["code"] != "init_conflict" || !bytes.Equal(got, expected) {
				t.Fatal(code, res)
			}
			for _, name := range []string{".specify", ".agents", "specs", "AGENTS.md", ".github", ".gitignore"} {
				if _, err := os.Lstat(filepath.Join(root, name)); !os.IsNotExist(err) {
					t.Fatalf("unexpected tool input %q: %v", name, err)
				}
			}
		})
	}
}
