package e2e

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"

	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

type fixture struct {
	t               *testing.T
	exe, root, path string
	store           string
}

func binary(t *testing.T) string {
	t.Helper()
	exe := filepath.Join(t.TempDir(), "shopify-theme-composer")
	cmd := exec.Command("go", "build", "-o", exe, "../../cmd/shopify-theme-composer")
	if b, e := cmd.CombinedOutput(); e != nil {
		t.Fatalf("公开 binary 构建失败: %s", b)
	}
	return exe
}

// The only data these scenarios approve is the local test theme.
func (f fixture) confirmShared(config string) string {
	f.t.Helper()
	f.store = ""
	return withSharedData(config, f.invoke(0, "source")["shared_data_sha256"].(string))
}

func withSharedData(config, hash string) string {
	if strings.Contains(config, "theme:\n") {
		return strings.Replace(config, "theme:\n", "theme:\n    shared_data_sha256: "+hash+"\n", 1)
	}
	return "theme: {shared_data_sha256: " + hash + "}\n" + config
}
func (f fixture) invoke(code int, args ...string) map[string]any {
	f.t.Helper()
	// Consumer scenarios start with a valid neutral theme unless the test supplies one.
	if len(args) > 0 && args[0] == "init" && !slices.Contains(args, "--from") && !slices.Contains(args, "--help") {
		input, err := filepath.Abs("../../tests/testdata/minimal-theme")
		if err != nil {
			f.t.Fatal(err)
		}
		args = append(args, "--from", input)
	}
	if f.store != "" && !slices.Contains(args, "--store") {
		args = append([]string{"--store", f.store}, args...)
	}
	cmd := exec.Command(f.exe, append([]string{"--json", "--root", f.root}, args...)...)
	cmd.Env = append(os.Environ(), "PATH="+f.path)
	var stdout, stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	err := cmd.Run()
	actual := 0
	if err != nil {
		var x *exec.ExitError
		if !errors.As(err, &x) {
			f.t.Fatal(err)
		}
		actual = x.ExitCode()
	}
	var obj map[string]any
	if actual != code || json.Unmarshal(stdout.Bytes(), &obj) != nil || obj["version"] != 1.0 {
		f.t.Fatalf("%v: exit=%d stdout=%s stderr=%s", args, actual, stdout.String(), stderr.String())
	}
	if code != 0 && (obj["code"] == nil || obj["message"] == nil || obj["next_action"] == nil) {
		f.t.Fatalf("无诊断: %v", obj)
	}
	return obj
}
func TestLocalBinary(t *testing.T) {
	f := fixture{t, binary(t), t.TempDir(), t.TempDir(), ""}
	for _, name := range []string{"help", "version", "init", "check", "build", "dev", "status", "doctor", "target inspect", "target create", "readback", "backfill plan", "backfill apply", "deploy plan", "deploy apply", "run show", "run resume", "evidence export"} {
		f.invoke(0, append(strings.Fields(name), "--help")...)
	}
	f.invoke(0, "version")
	f.invoke(2, "build", "--port", "1")
	theme, _ := filepath.Abs("../../tests/testdata/minimal-theme")
	f.invoke(0, "init", "--from", theme)
	f.invoke(0, "check")
	result := f.invoke(0, "build")
	run := result["run_id"].(string)
	if _, err := os.Stat(filepath.Join(f.root, "dist/alpha/layout/theme.liquid")); err != nil {
		t.Fatal(err)
	}
	f.invoke(0, "run", "show", "--run", run)
	f.invoke(0, "run", "resume", "--run", run)
	archive := filepath.Join(t.TempDir(), "export")
	f.invoke(0, "evidence", "export", "--run", run, "--out", archive)
	data, err := os.ReadFile(filepath.Join(archive, "manifest.json"))
	if err != nil || !bytes.Contains(data, []byte("tool_versions")) {
		t.Fatalf("工具版本证据: %s %v", data, err)
	}
	f.invoke(0, "status")
	f.invoke(4, "doctor")
	for _, args := range [][]string{{"dev"}, {"target", "create", "--role", "unpublished", "--name", "test"}, {"deploy", "apply", "--plan", "missing"}} {
		f.invoke(2, args...)
	}
	cfg := filepath.Join(f.root, "composer.yaml")
	data, _ = os.ReadFile(cfg)
	data = append(data, []byte("    beta:\n        domain: beta.myshopify.com\n")...)
	if err = os.WriteFile(cfg, []byte(f.confirmShared(string(data))), 0644); err != nil {
		t.Fatal(err)
	}
	f.invoke(2, "check")
	f.invoke(0, "--store", "beta", "check")
	manifest := manifestPath(t, f.root, run)
	if err = os.WriteFile(manifest, []byte("{bad"), 0600); err != nil {
		t.Fatal(err)
	}
	f.invoke(1, "status", "--store", "alpha")
}

func git(t *testing.T, dir string, args ...string) string {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	if b, e := cmd.CombinedOutput(); e != nil {
		t.Fatalf("git %s: %s", args[0], b)
	} else {
		return strings.TrimSpace(string(b))
	}
	return ""
}
func TestIndependentDelivery(t *testing.T) {
	exe := binary(t)
	source := t.TempDir()
	if e := os.CopyFS(source, os.DirFS("../../tests/testdata/minimal-theme")); e != nil {
		t.Fatal(e)
	}
	fake, _ := fakePath(t)
	for _, alias := range []string{"alpha", "beta"} {
		t.Run(alias, func(t *testing.T) {
			root := t.TempDir()
			remote := filepath.Join(t.TempDir(), "receive.git")
			git(t, root, "init", "--bare", remote)
			git(t, root, "init", "-b", "main")
			git(t, root, "config", "user.email", "test@example.invalid")
			git(t, root, "config", "user.name", "Test")
			git(t, root, "remote", "add", "origin", remote)
			state := t.TempDir()
			t.Setenv("COMPOSER_FAKE_STATE", state)
			f := fixture{t, exe, root, fake + string(os.PathListSeparator) + os.Getenv("PATH"), alias}
			f.invoke(0, "init", "--store", alias, "--domain", alias+".myshopify.com", "--from", source)
			cfg := filepath.Join(root, "composer.yaml")
			b, _ := os.ReadFile(cfg)
			other := "beta"
			if alias == other {
				other = "alpha"
			}
			b = append(b, []byte("        connector:\n            remote: origin\n            branch: theme-output\n            theme_id: \"101\"\n    "+other+":\n        domain: "+other+".myshopify.com\n")...)
			if err := os.WriteFile(cfg, []byte(f.confirmShared(string(b))), 0644); err != nil {
				t.Fatal(err)
			}
			git(t, root, "add", ".")
			git(t, root, "commit", "-m", "fixture")
			f.invoke(0, "doctor")
			f.invoke(0, "target", "create", "--role", "unpublished", "--name", "draft", "--execute")
			f.invoke(0, "target", "inspect", "--theme", "101")
			a := f.invoke(0, "deploy", "plan", "--mode", "direct", "--theme", "101")
			d := a["plan"].(string)
			f.invoke(3, "readback", "--plan", d, "--theme", "202")
			f.invoke(3, "readback", "--store", other, "--plan", a["plan_file"].(string))
			put(t, filepath.Join(root, "theme/layout/theme.liquid"), "direct edit {{ content_for_layout }}")
			f.invoke(3, "deploy", "apply", "--plan", d, "--execute")
			a = f.invoke(0, "deploy", "plan", "--mode", "direct", "--theme", "101", "--take-local", "layout/theme.liquid")
			d = a["plan"].(string)
			r := f.invoke(0, "deploy", "apply", "--plan", d, "--execute")
			if r["readback_verified"] != true {
				t.Fatal(r)
			}
			f.invoke(0, "readback", "--plan", d)
			f.invoke(0, "run", "resume", "--run", r["run_id"].(string))
			git(t, root, "add", "--", "theme", "composer.yaml", "overlays")
			git(t, root, "commit", "-m", "fixture reviewed Connector source")
			a = f.invoke(0, "deploy", "plan", "--mode", "connector")
			d = a["plan"].(string)
			r = f.invoke(0, "deploy", "apply", "--plan", d, "--execute")
			if r["prepared_commit"] == "" || r["git_push_attempted"] != false || r["readback_verified"] != false {
				t.Fatal(r)
			}
			r = f.invoke(0, "deploy", "apply", "--plan", d, "--execute", "--push")
			if r["git_head_verified"] != true || r["git_push_acknowledged"] != true || r["readback_verified"] != true {
				t.Fatal(r)
			}
			f.invoke(0, "evidence", "export", "--run", r["run_id"].(string), "--out", filepath.Join(t.TempDir(), "result"))
			verifyHistory(t, f, remote, state, r["prepared_commit"].(string))
			runDevelopment(t, f, alias, state)
			verifyDelayedSync(t, f, state, remote)
			second := f.invoke(0, "--store", other, "build")
			primary := f.invoke(0, "build")
			if second["build"].(map[string]any)["digest"] == primary["build"].(map[string]any)["digest"] {
				t.Fatal("两店产物未隔离")
			}
			t.Logf("%s 完成两店隔离、三类回流及双交付", alias)
		})
	}
}

func verifyDelayedSync(t *testing.T, f fixture, state, remote string) {
	t.Helper()
	const name = "config/settings_data.json"
	const governance = ".theme-check.yml"
	const body = "FormerRule: {enabled: false}\n"
	put(t, filepath.Join(f.root, governance), body)
	git(t, f.root, "add", "--", "theme", "overlays", "stores/"+f.store, "composer.yaml", governance)
	git(t, f.root, "commit", "-m", "fixture reviewed development backfill")
	plan := f.invoke(0, "deploy", "plan", "--mode", "connector", "--take-local", name, "--theme-check-config", governance)
	conflict := f.invoke(3, "deploy", "apply", "--plan", plan["plan"].(string), "--execute")
	if conflict["git_push_attempted"] != false || conflict["lineage"] == nil {
		t.Fatal("native conflict did not retain local preparation", conflict)
	}
	connected := conflict["lineage"].(map[string]any)["connected_root"].(string)
	if _, err := os.Stat(filepath.Join(connected, name)); err != nil {
		t.Fatal(err)
	}
	resolved, err := os.ReadFile(filepath.Join(f.root, "stores", f.store, name))
	if err != nil {
		t.Fatal(err)
	}
	put(t, filepath.Join(connected, name), string(resolved))
	git(t, connected, "add", "--", name)
	git(t, connected, "commit", "--no-edit")
	git(t, f.root, "worktree", "remove", "--", connected)
	plan = f.invoke(0, "deploy", "plan", "--mode", "connector", "--take-local", name, "--theme-check-config", governance)
	pending := f.invoke(3, "deploy", "apply", "--plan", plan["plan"].(string), "--execute", "--push")
	if pending["git_head_verified"] != true || pending["readback_verified"] != false || pending["run"].(map[string]any)["status"] != "incomplete" {
		t.Fatal(pending)
	}
	run := pending["run_id"].(string)
	id := pending["prepared_commit"].(string)
	syncFakeConnector(t, remote, id, filepath.Join(state, "101/tree"))
	put(t, filepath.Join(f.root, governance), body+"# drift\n")
	trapped, verify := trapExternal(t, f)
	trapped.invoke(3, "run", "resume", "--run", run)
	verify()
	put(t, filepath.Join(f.root, governance), body)
	result := f.invoke(0, "run", "resume", "--run", run)
	if result["readback_verified"] != true || result["git_push_attempted"] != false || result["git_head_verified"] != true {
		t.Fatal(result)
	}
	selected := result["theme_check_config"].(map[string]any)
	if result["run_id"] == run || selected["sha256"] != plan["theme_check_config"].(map[string]any)["sha256"] || selected["unrecognized_disabled_rules"].([]any)[0] != "FormerRule" {
		t.Fatal(result)
	}
	exported := filepath.Join(t.TempDir(), "resumed")
	f.invoke(0, "evidence", "export", "--run", result["run_id"].(string), "--out", exported)
	proof, err := os.ReadFile(filepath.Join(exported, "evidence/theme-check-policy.json"))
	if err != nil || !strings.Contains(string(proof), selected["sha256"].(string)) || !strings.Contains(string(proof), "FormerRule") {
		t.Fatal(string(proof), err)
	}
}

// Model the Connector making the entire prepared Git tree visible at Shopify.
func syncFakeConnector(t *testing.T, remote, id, target string) {
	t.Helper()
	cmd := exec.Command("git", "--git-dir", remote, "ls-tree", "-rz", "--name-only", id)
	names, err := cmd.Output()
	if err != nil {
		t.Fatal(err)
	}
	wanted := map[string]bool{}
	for _, name := range bytes.Split(bytes.TrimSuffix(names, []byte{0}), []byte{0}) {
		if len(name) == 0 {
			continue
		}
		path := string(name)
		wanted[path] = true
		data, err := exec.Command("git", "--git-dir", remote, "show", id+":"+path).Output()
		if err != nil {
			t.Fatal(err)
		}
		put(t, filepath.Join(target, path), string(data))
	}
	err = filepath.WalkDir(target, func(path string, entry os.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		rel, err := filepath.Rel(target, path)
		if err != nil {
			return err
		}
		if !wanted[filepath.ToSlash(rel)] {
			return os.Remove(path)
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
}

func TestUnpublishedAttemptVisible(t *testing.T) {
	exe := binary(t)
	f := fixture{t: t, exe: exe, root: t.TempDir(), path: os.Getenv("PATH"), store: "alpha"}
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	dir := filepath.Join(f.root, ".composer/backfill/alpha/attempts/unlinked")
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"status", "doctor"} {
		code := 0
		if name == "doctor" {
			f.path = t.TempDir()
			code = 4
		}
		out := f.invoke(code, name)
		if data := fmt.Sprint(out["unlinked_backfill_attempts"]); data != "[unlinked]" {
			t.Fatalf("%s: %s", name, data)
		}
	}
}

func TestTwoStoresSameThemeIDDifferentContent(t *testing.T) {
	exe := binary(t)
	fake, _ := fakePath(t)
	f := fixture{t: t, exe: exe, root: t.TempDir(), path: fake + string(os.PathListSeparator) + os.Getenv("PATH")}
	f.invoke(0, "init")
	// Generate independent synthetic shop domains for this isolation scenario.
	cfg := "version: 2\nproject: sample\nsource: theme\nstores:\n"
	states := map[string]string{}
	base := t.TempDir()
	t.Setenv("COMPOSER_FAKE_STATE", base)
	t.Setenv("COMPOSER_FAKE_STORES", base)
	for _, alias := range []string{"alpha", "beta"} {
		cfg += fmt.Sprintf("  %s: {domain: %s.myshopify.com, theme_id: '101'}\n", alias, alias)
		state := filepath.Join(base, alias)
		states[alias] = state
		if err := os.CopyFS(filepath.Join(state, "101/tree"), os.DirFS(filepath.Join(f.root, "theme"))); err != nil {
			t.Fatal(err)
		}
		put(t, filepath.Join(state, "101/name"), "draft\n")
		put(t, filepath.Join(state, "101/role"), "unpublished\n")
		body := fmt.Sprintf(`{"current":{"store":%q}}`, alias)
		put(t, filepath.Join(state, "101/tree/config/settings_data.json"), body)
		put(t, filepath.Join(f.root, "stores", alias, "config/settings_data.json"), body)
	}
	put(t, filepath.Join(f.root, "composer.yaml"), f.confirmShared(cfg))
	plans := map[string]string{}
	for _, alias := range []string{"alpha", "beta"} {

		f.store = alias
		plan := f.invoke(0, "deploy", "plan", "--mode", "direct")
		plans[alias] = plan["plan_file"].(string)
		res := f.invoke(0, "readback", "--plan", plans[alias])
		if res["readback_verified"] != true && res["verified"] != true {
			t.Fatal(res)
		}
	}
	f.invoke(3, "readback", "--plan", plans["alpha"])
	// Change only beta and apply its reviewed, exact-target plan.
	body := `{"current":{"store":"beta-edited"}}`
	put(t, filepath.Join(f.root, "stores/beta/config/settings_data.json"), body)
	plan := f.invoke(0, "deploy", "plan", "--mode", "direct", "--take-local", "config/settings_data.json")
	f.invoke(0, "deploy", "apply", "--plan", plan["plan"].(string), "--execute")
	for _, alias := range []string{"alpha", "beta"} {
		data, err := os.ReadFile(filepath.Join(states[alias], "101/tree/config/settings_data.json"))
		if err != nil {
			t.Fatal(err)
		}
		log, err := os.ReadFile(filepath.Join(states[alias], "actions"))
		if err != nil {
			t.Fatal(err)
		}
		want := body
		pushes := 1
		if alias == "alpha" {
			want = `{"current":{"store":"alpha"}}`
			pushes = 0
		}
		if string(data) != want || strings.Count(string(log), "push\n") != pushes || !strings.Contains(string(log), "pull\n") {
			t.Fatalf("%s: %s %s", alias, data, log)
		}
	}
}

func manifestPath(t *testing.T, root, id string) string {
	t.Helper()
	matches, err := filepath.Glob(filepath.Join(root, ".composer/runs/*/*", id, "manifest.json"))
	if err != nil || len(matches) != 1 {
		t.Fatalf("run manifest lookup: %v, %v", matches, err)
	}
	return matches[0]
}

// Module archives do not retain executable bits. Never edit the fixture in place.
func fakePath(t *testing.T) (string, error) {
	t.Helper()
	body, err := os.ReadFile("testdata/shopify")
	if err != nil {
		return "", err
	}
	root := t.TempDir()
	return root, os.WriteFile(filepath.Join(root, "shopify"), body, 0755)
}
