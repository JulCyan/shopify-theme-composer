package cli

import (
	"bytes"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
)

func sampleCommand(t *testing.T, root string, args ...string) map[string]any {
	t.Helper()
	code, r := initCommand(t, root, args...)
	if code != 0 {
		t.Fatalf("%v exit %d: %v", args, code, r)
	}
	return r
}

func TestBuildAndSnapshotIsolation(t *testing.T) {
	t.Setenv("PATH", t.TempDir())
	root := t.TempDir()
	sampleCommand(t, root, "init")
	other := filepath.Join(root, "themes/cedar")
	sampleCommand(t, other, "init")
	marker := filepath.Join(other, "theme/assets/cedar.css")
	if err := os.WriteFile(marker, []byte("cedar"), 0644); err != nil {
		t.Fatal(err)
	}
	for _, dest := range []string{"themes/cedar/theme", "tmp/beta", "snapshots/beta/run/theme", "dist/alpha/extra", "snapshots/alpha/run/theme/theme"} {
		if code, _ := initCommand(t, root, "build", "--out", dest); code == 0 {
			t.Errorf("accepted %q", dest)
		}
	}
	if body, err := os.ReadFile(marker); err != nil || string(body) != "cedar" {
		t.Errorf("other theme changed: %v", err)
	}
	const base = "snapshots/alpha/original/theme"
	const candidate = "snapshots/alpha/edited/theme"
	for _, dest := range []string{base, candidate} {
		sampleCommand(t, root, "build", "--out", dest)
	}
	if code, _ := initCommand(t, root, "build", "--out", candidate); code == 0 {
		t.Error("replaced existing snapshot")
	}
	pl := sampleCommand(t, root, "backfill", "plan", "--origin", "snapshot", "--base", base, "--candidate", candidate)
	for _, dest := range []string{"theme", "stores/alpha", "dist/alpha", "snapshots/beta/edited/theme", "review/beta", base} {
		if err := os.MkdirAll(filepath.Join(root, dest), 0755); err != nil {
			t.Fatal(err)
		}
		for _, cmd := range [][]string{{"backfill", "plan", "--origin", "snapshot"}, {"backfill", "apply", "--plan", pl["plan"].(string)}} {
			code, _ := initCommand(t, root, append(cmd, "--base", base, "--candidate", dest)...)
			if code != 3 {
				t.Errorf("%s accepted or misclassified %q: %d", cmd[1], dest, code)
			}
		}
	}
}

func TestStandaloneReferenceErrorsPreserveOutput(t *testing.T) {
	t.Setenv("PATH", t.TempDir())
	for _, mode := range []string{"folio", "import"} {
		t.Run(mode, func(t *testing.T) {
			root := t.TempDir()
			args := []string{"init"}
			if mode == "import" {
				args = append(args, "--from", "../../tests/testdata/minimal-theme")
			}
			sampleCommand(t, root, args...)
			sampleCommand(t, root, "build")
			index := func(dir string) string { return filepath.Join(root, dir, "alpha/templates/index.json") }
			before, err := os.ReadFile(index("dist"))
			if err != nil {
				t.Fatal(err)
			}
			if err = os.WriteFile(index("stores"), []byte(`{"sections":{"hero":{"type":"absent"}},"order":["hero"]}`), 0644); err != nil {
				t.Fatal(err)
			}
			for _, cmd := range []string{"check", "build"} {
				code, result := initCommand(t, root, cmd)
				out, _ := json.Marshal(result)
				if code == 0 || !strings.Contains(string(out), "sections/absent.liquid") || !strings.Contains(string(out), "templates/index.json") {
					t.Errorf("%s returned %d without expected missing reference", cmd, code)
				}
			}
			if body, err := os.ReadFile(index("dist")); err != nil || !bytes.Equal(body, before) {
				t.Error("changed previous artifact")
			}
		})
	}
}

func TestSnapshotRejectsBrokenProjection(t *testing.T) {
	root := t.TempDir()
	sampleCommand(t, root, "init")
	const base = "snapshots/alpha/original/theme"
	const edited = "snapshots/alpha/edited/theme"
	for _, dest := range []string{base, edited} {
		sampleCommand(t, root, "build", "--out", dest)
	}
	name := "templates/index.json"
	original, err := os.ReadFile(filepath.Join(root, base, name))
	if err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct{ from, to, want string }{{`"type": "cover"`, `"type": "unknown"`, "unknown.liquid"}, {`"heading", "intro"`, `"heading", "absent"`, "absent"}} {
		data := bytes.Replace(original, []byte(tc.from), []byte(tc.to), 1)
		if bytes.Equal(data, original) {
			t.Fatal("fixture mismatch")
		}
		if err := os.WriteFile(filepath.Join(root, edited, name), data, 0644); err != nil {
			t.Fatal(err)
		}
		code, result := initCommand(t, root, "backfill", "plan", "--origin", "snapshot", "--base", base, "--candidate", edited)
		out, _ := json.Marshal(result)
		if code == 0 || !strings.Contains(string(out), tc.want) {
			t.Errorf("invalid projection %s: exit %d", tc.want, code)
		}
	}
}

func TestUnconfirmedImportCannotSeedAnotherStore(t *testing.T) {
	root := t.TempDir()
	sampleCommand(t, root, "init", "--from", "../../tests/testdata/minimal-theme")
	sampleCommand(t, root, "build")
	file := filepath.Join(root, "composer.yaml")
	data, err := os.ReadFile(file)
	if err != nil {
		t.Fatal(err)
	}
	data = append(data, []byte("    beta:\n        domain: beta.myshopify.com\n")...)
	if err := os.WriteFile(file, data, 0644); err != nil {
		t.Fatal(err)
	}
	for _, args := range [][]string{{"check", "--store", "beta"}, {"build", "--store", "beta"}, {"store", "init", "--store", "beta"}, {"store", "init", "--store", "beta", "--execute"}} {
		code, result := initCommand(t, root, args...)
		msg, _ := json.Marshal(result)
		if code == 0 || !strings.Contains(string(msg), "shared_data_sha256") {
			t.Errorf("%v: exit %d without guidance", args, code)
		}
	}
	if _, err := os.Stat(filepath.Join(root, "stores/beta")); !os.IsNotExist(err) {
		t.Fatalf("beta files written: %v", err)
	}
}

func TestPlaceholderStoreNeverContactsShopify(t *testing.T) {
	dir := t.TempDir()
	t.Setenv("PATH", dir)
	t.Setenv("CALL_LOG", filepath.Join(dir, "calls"))
	if err := os.WriteFile(filepath.Join(dir, "shopify"), []byte("#!/bin/sh\necho called >> \"$CALL_LOG\"\nexit 1\n"), 0700); err != nil {
		t.Fatal(err)
	}
	for _, args := range [][]string{{"init"}, {"init", "--from", "../../tests/testdata/minimal-theme"}} {
		root := t.TempDir()
		sampleCommand(t, root, args...)
		sampleCommand(t, root, "dev", "preflight")
		build := sampleCommand(t, root, "build")
		sampleCommand(t, root, "run", "resume", "--run", build["run_id"].(string))
		for _, cmd := range [][]string{
			{"target", "inspect", "--context", "preview"},
			{"target", "create", "--role", "unpublished", "--name", "draft", "--execute"},
			{"dev", "--context", "preview", "--execute"},
			{"dev", "policy", "plan", "--context", "preview", "--add", "assets/example.js"},
			{"dev", "policy", "apply", "--plan", "draft", "--execute"},
			{"readback", "--theme", "101"},
			{"deploy", "plan", "--mode", "direct", "--theme", "101"},
			{"deploy", "apply", "--plan", "draft", "--execute"},
			{"backfill", "plan", "--origin", "snapshot", "--context", "preview"},
			{"backfill", "plan", "--origin", "dev", "--context", "preview"},
		} {
			code, result := initCommand(t, root, cmd...)
			b, _ := json.Marshal(result)
			if code != 2 || !strings.Contains(string(b), "样例域名") {
				t.Errorf("%v with placeholder: %d %s", cmd, code, b)
			}
		}
	}
	if _, err := os.Stat(os.Getenv("CALL_LOG")); !os.IsNotExist(err) {
		t.Fatal("called external CLI for placeholder store")
	}
}

func TestInvalidImportCanRetryInPlace(t *testing.T) {
	for _, existing := range []bool{true, false} {
		root := filepath.Join(t.TempDir(), "new-store")
		if existing {
			if err := os.Mkdir(root, 0755); err != nil {
				t.Fatal(err)
			}
		}
		empty := t.TempDir()
		if err := os.Mkdir(filepath.Join(empty, "download"), 0755); err != nil {
			t.Fatal(err)
		}
		code, result := initCommand(t, root, "init", "--from", empty)
		b, _ := json.Marshal(result)
		if code == 0 || !strings.Contains(string(b), "layout/theme.liquid") {
			t.Fatalf("empty import: %d %s", code, b)
		}
		if entries, err := os.ReadDir(root); len(entries) > 0 || (existing && err != nil) || (!existing && !os.IsNotExist(err)) {
			t.Fatalf("import reserved directory: %v %v", entries, err)
		}
		sampleCommand(t, root, "init", "--from", "../../tests/testdata/minimal-theme")
		sampleCommand(t, root, "check")
	}
}

func TestNoncanonicalJSONCannotBypassChecks(t *testing.T) {
	for _, name := range []string{"locales/fr.JSON", "templates/page.offer.JsOn", "config/Settings_Data.json"} {
		t.Run(name, func(t *testing.T) {
			root := t.TempDir()
			sampleCommand(t, root, "init")
			f := filepath.Join(root, "theme", name)
			if name == "config/Settings_Data.json" {
				if err := os.Remove(filepath.Join(root, "theme/config/settings_data.json")); err != nil {
					t.Fatal(err)
				}
			}
			if err := os.WriteFile(f, []byte(`{"sections":{"a":{"type":"absent"}},"order":["a"]}`), 0644); err != nil {
				t.Fatal(err)
			}
			for _, cmd := range []string{"source", "check", "build"} {
				code, res := initCommand(t, root, cmd)
				if code == 0 {
					t.Errorf("%s accepted %s", cmd, name)
				} else if b, _ := json.Marshal(res); !strings.Contains(string(b), name) && !strings.Contains(string(b), "settings_data.json") {
					t.Errorf("missing affected path: %s", b)
				}
			}
		})
	}
}

func TestExplainIncludesInheritedSection(t *testing.T) {
	root := t.TempDir()
	sampleCommand(t, root, "init")
	const name = "templates/index.context.ca.json"
	err := os.WriteFile(filepath.Join(root, "stores/alpha", name), []byte(`{"parent":"index.json","sections":{"cover":{"blocks":{"intro":{"settings":{"copy":"Regional"}}}}}}`), 0644)
	if err != nil {
		t.Fatal(err)
	}
	for file, want := range map[string]string{name: "sections/cover.liquid", "sections/cover.liquid": name} {
		report := sampleCommand(t, root, "explain", "--file", file)
		b, _ := json.Marshal(report)
		if !strings.Contains(string(b), want) || strings.Contains(string(b), "Regional") {
			t.Errorf("%s: missing %s or exposed settings", file, want)
		}
	}
}

func TestLocalHelpAndExitCodes(t *testing.T) {
	t.Setenv("PATH", t.TempDir())
	root := t.TempDir()
	sampleCommand(t, root, "init")
	if code, _ := initCommand(t, root, "theme-check"); code != 4 {
		t.Errorf("missing tool: %d", code)
	}
	args := []string{"build", "--out", "snapshots/alpha/unique/theme"}
	sampleCommand(t, root, args...)
	if code, _ := initCommand(t, root, args...); code != 3 {
		t.Errorf("snapshot conflict: %d", code)
	}
	if !strings.Contains(help("store init"), "必填") || strings.Contains(help("source"), "--store") {
		t.Errorf("inaccurate store help")
	}
}

func TestInheritedAppsRequireReview(t *testing.T) {
	root := t.TempDir()
	sampleCommand(t, root, "init")
	const parent = `{"sections":{"hero":{"type":"cover","blocks":{"badge":{"type":"shopify://apps/stationery/blocks/badge/sample","settings":{"caption":"base"}},"text":{"type":"text"}},"block_order":["text","badge"]},"other":{"type":"cover"}},"order":["other","hero"]}`
	const regional = `{"parent":"index.json","sections":{"hero":{"blocks":{"text":{"settings":{"copy":"north"}}},"block_order":["text","badge"]}},"order":["other","hero"]}`
	const name = "templates/index.context.ca.json"
	write := func(file, body string) {
		t.Helper()
		if err := os.WriteFile(filepath.Join(root, file), []byte(body), 0644); err != nil {
			t.Fatal(err)
		}
	}
	write("stores/alpha/templates/index.json", parent)
	write("stores/alpha/"+name, regional)
	const base = "snapshots/alpha/before/theme"
	const candidate = "snapshots/alpha/after/theme"
	for _, out := range []string{base, candidate} {
		sampleCommand(t, root, "build", "--out", out)
	}
	for _, test := range []struct{ old, new, status string }{
		{`"text","badge"`, `"badge","text"`, "rejected"},
		{`"other","hero"`, `"hero","other"`, "rejected"},
		{`"blocks":{`, `"blocks":{"badge":{"settings":{"caption":"other"}},`, "rejected"},
		{`"north"`, `"south"`, "accepted"},
	} {
		body := strings.Replace(regional, test.old, test.new, 1)
		write(candidate+"/"+name, body)
		pl := sampleCommand(t, root, "backfill", "plan", "--origin", "snapshot", "--base", base, "--candidate", candidate)
		counts := pl["counts"].(map[string]any)
		if counts[test.status] != float64(1) {
			t.Errorf("%s should be %s, got %v", test.new, test.status, counts)
			continue
		}
		sampleCommand(t, root, "backfill", "apply", "--plan", pl["plan"].(string))
		expected := regional
		if test.status == "accepted" {
			expected = body
		}
		actual, err := os.ReadFile(filepath.Join(root, "stores/alpha", name))
		same, compareErr := shopifyjson.SemanticEqual(actual, []byte(expected))
		if err != nil || compareErr != nil || !same || test.status == "rejected" && !bytes.Equal(actual, []byte(expected)) {
			t.Fatalf("unexpected regional file: %s %v", actual, err)
		}
	}
}

func TestFailedThemeCheckPreservesLastBuild(t *testing.T) {
	bin := t.TempDir()
	if err := os.WriteFile(filepath.Join(bin, "shopify"), []byte("#!/bin/sh\nexit 42\n"), 0755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", bin)
	root := t.TempDir()
	sampleCommand(t, root, "init")
	sampleCommand(t, root, "build")
	file := filepath.Join(root, "dist/alpha/assets/new.css")
	if err := os.MkdirAll(filepath.Join(root, "overlays/assets"), 0755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, "overlays/assets/new.css"), []byte("h1 { color: blue }"), 0644); err != nil {
		t.Fatal(err)
	}
	sampleCommand(t, root, "check")
	if code, result := initCommand(t, root, "theme-check"); code == 0 || result["out"] != nil {
		t.Fatalf("unexpected result: %d %+v", code, result)
	}
	if _, err := os.Stat(file); !os.IsNotExist(err) {
		t.Fatalf("failed check replaced output: %v", err)
	}
	sampleCommand(t, root, "build")
	if _, err := os.Stat(file); err != nil {
		t.Fatalf("fixture did not change effective output: %v", err)
	}
}

func TestThemeCheckReportPreservesPreviousArtifact(t *testing.T) {
	bin := t.TempDir()
	t.Setenv("PATH", bin)
	root := t.TempDir()
	sampleCommand(t, root, "init")
	sampleCommand(t, root, "build")
	source := filepath.Join(root, "theme/layout/theme.liquid")
	before, err := os.ReadFile(source)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(source, append(before, "changed"...), 0644); err != nil {
		t.Fatal(err)
	}
	const script = `#!/bin/sh
case "$*" in
 version) echo 5.2.9 ;;
 *"--output text") echo "Theme Check Summary. $SCANNED files inspected with no offenses found." ;;
 *"--output json") echo "$REPORT" ;;
 *) exit 42 ;;
esac
`
	if err := os.WriteFile(filepath.Join(bin, "shopify"), []byte(script), 0755); err != nil {
		t.Fatal(err)
	}
	const ok = `{"valid":true,"issues":[],"errorCount":0,"warningCount":0,"infoCount":0}`
	for _, tc := range []struct{ name, scanned, report string }{
		{name: "no coverage", scanned: "0", report: ok},
		{name: "invalid report", scanned: "1", report: `{"valid":true}`},
		{name: "clean", scanned: "1", report: ok},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Setenv("SCANNED", tc.scanned)
			t.Setenv("REPORT", tc.report)
			code, result := initCommand(t, root, "theme-check")
			pass := tc.name == "clean"
			if (code == 0) != pass || result["passed"] != pass {
				t.Fatalf("code %d: %v", code, result)
			}
			got, err := os.ReadFile(filepath.Join(root, "dist/alpha/layout/theme.liquid"))
			want := before
			if pass {
				want = append(before, "changed"...)
			}
			if err != nil || !bytes.Equal(got, want) {
				t.Fatalf("unexpected artifact, read err: %v", err)
			}
		})
	}
}
