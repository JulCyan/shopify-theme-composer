package e2e

import (
	"bytes"
	"context"
	"encoding/json"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"
)

func TestRepeatedBuildObservationChecksOutput(t *testing.T) {
	f := fixture{t, binary(t), t.TempDir(), t.TempDir(), ""}
	f.invoke(0, "init")
	put(t, filepath.Join(f.root, "theme/assets/test.css"), "a")
	r := f.invoke(0, "build", "--out", localCandidate)
	observed := f.invoke(0, "run", "resume", "--run", r["run_id"].(string))
	put(t, filepath.Join(f.root, localCandidate+"/assets/test.css"), "b")
	f.invoke(3, "run", "resume", "--run", observed["run_id"].(string))
}
func TestLocalSelectorsNeverProbeTools(t *testing.T) {
	f := fixture{t, binary(t), t.TempDir(), t.TempDir(), ""}
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	log := filepath.Join(t.TempDir(), "calls")
	t.Setenv("COMPOSER_TEST_CALLS", log)
	for _, tool := range []string{"shopify", "git"} {
		if e := os.WriteFile(filepath.Join(f.path, tool), []byte("#!/bin/sh\necho called >> \"$COMPOSER_TEST_CALLS\";exit 1\n"), 0700); e != nil {
			t.Fatal(e)
		}
	}
	oid := strings.Repeat("a", 40)
	for _, tt := range []struct {
		args []string
		code int
	}{
		{[]string{"backfill", "plan", "--origin", "snapshot", "--context", "bad/name"}, 2},
		{[]string{"dev", "--execute", "--context", "bad/name"}, 2},
		{[]string{"deploy", "plan", "--mode", "direct", "--theme", "101", "--take-local", "assets/missing.css"}, 3},
		{[]string{"backfill", "plan", "--origin", "connector", "--base", oid, "--candidate", oid}, 3},
		{[]string{"deploy", "plan", "--mode", "direct", "--theme", "101", "--take-local", "README.md"}, 2},
		{[]string{"deploy", "plan", "--mode", "direct", "--theme", "101", "--take-local", "assets/a.css", "--take-local", "assets/a.css"}, 2},
	} {
		t.Run(strings.Join(tt.args, " "), func(t *testing.T) { ff := f; ff.t = t; ff.invoke(tt.code, tt.args...) })
	}
	cfg := filepath.Join(f.root, "composer.yaml")
	b, err := os.ReadFile(cfg)
	if err != nil {
		t.Fatal(err)
	}
	put(t, cfg, string(b)+"        connector:\n            remote: origin\n            branch: theme-output\n            theme_id: \"101\"\n")
	f.invoke(3, "deploy", "plan", "--mode", "connector", "--theme", "102")
	if b, _ := os.ReadFile(log); len(b) > 0 {
		t.Fatalf("本地拒绝前有外部调用 %s", b)
	}
}
func TestIncompleteListRowIsExternal(t *testing.T) {
	f := fixture{t, binary(t), t.TempDir(), t.TempDir(), ""}
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	e := os.WriteFile(filepath.Join(f.path, "shopify"), []byte("#!/bin/sh\nif [ \"$1\" = version ];then echo 4.9.4;else echo '[{}]';fi\n"), 0700)
	if e != nil {
		t.Fatal(e)
	}
	f.invoke(5, "target", "inspect", "--context", "isolated")
}

func trapExternal(t *testing.T, f fixture) (fixture, func()) {
	t.Helper()
	f.path = t.TempDir()
	marker := filepath.Join(t.TempDir(), "calls")
	t.Setenv("COMPOSER_TEST_CALLS", marker)
	for _, tool := range []string{"shopify", "git"} {
		if e := os.WriteFile(filepath.Join(f.path, tool), []byte("#!/bin/sh\necho called >> \"$COMPOSER_TEST_CALLS\";exit 1\n"), 0700); e != nil {
			t.Fatal(e)
		}
	}
	return f, func() {
		t.Helper()
		if b, _ := os.ReadFile(marker); len(b) != 0 {
			t.Fatalf("拒绝前发生外部调用: %s", b)
		}
	}
}
func TestDeploymentFileSelectionPrecedesDispatch(t *testing.T) {
	state := t.TempDir()
	t.Setenv("COMPOSER_FAKE_STATE", state)
	fake, _ := fakePath(t)
	f := fixture{t, binary(t), t.TempDir(), fake + string(os.PathListSeparator) + os.Getenv("PATH"), ""}
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	f.invoke(0, "target", "create", "--execute", "--role", "unpublished", "--name", "draft")
	first := f.invoke(0, "deploy", "plan", "--mode", "direct", "--theme", "101", "--context", "one")
	second := f.invoke(0, "deploy", "plan", "--mode", "direct", "--theme", "101", "--context", "two")
	if first["plan"] == second["plan"] {
		t.Fatal("需要两份独立计划")
	}
	b, e := os.ReadFile(second["plan_file"].(string))
	if e != nil {
		t.Fatal(e)
	}
	if e = os.WriteFile(first["plan_file"].(string), b, 0600); e != nil {
		t.Fatal(e)
	}
	trapped, check := trapExternal(t, f)
	trapped.invoke(3, "readback", "--plan", first["plan_file"].(string))
	trapped.invoke(3, "deploy", "apply", "--execute", "--plan", first["plan_file"].(string))
	trapped.invoke(3, "deploy", "apply", "--execute", "--plan", first["plan"].(string))
	check()
}
func TestDevBaselineRequiresReview(t *testing.T) {
	state := t.TempDir()
	t.Setenv("COMPOSER_FAKE_STATE", state)
	fake, _ := fakePath(t)
	f := fixture{t, binary(t), t.TempDir(), fake + string(os.PathListSeparator) + os.Getenv("PATH"), ""}
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	info := f.invoke(0, "target", "inspect", "--context", "edit")
	put(t, filepath.Join(state, "202/name"), info["name"].(string)+"\n")
	put(t, filepath.Join(state, "202/role"), "development\n")
	const privateContent = "this-is-remote-content-not-a-diagnostic"
	put(t, filepath.Join(state, "202/tree/assets/test.css"), privateContent)
	l, e := net.Listen("tcp", "127.0.0.1:0")
	if e != nil {
		t.Fatal(e)
	}
	port := l.Addr().(*net.TCPAddr).Port
	l.Close()
	got := f.invoke(3, "dev", "--execute", "--context", "edit", "--preview", "local", "--port", strconv.Itoa(port))
	if got["code"] != "baseline_review" {
		t.Fatal(got)
	}
	review, ok := got["baseline_review"].(map[string]any)
	if !ok || !strings.Contains(review["input_ref"].(string), "/unbound-input/") ||
		!strings.Contains(review["readback_ref"].(string), "/unbound-readback/") ||
		!slices.Contains(review["paths"].([]any), any("assets/test.css")) {
		t.Fatalf("missing baseline differences or snapshot references: %v", review)
	}
	body, err := json.Marshal(got)
	if err != nil || bytes.Contains(body, []byte(privateContent)) || got["ready"] != false {
		t.Fatal("baseline mismatch must remain blocked and only expose metadata")
	}
	if data, err := os.ReadFile(filepath.Join(state, "202/tree/assets/test.css")); err != nil || string(data) != privateContent {
		t.Fatal("unbound remote theme was modified")
	}
}

func TestBackfillSelectionPreservesLocalData(t *testing.T) {
	f := fixture{t, binary(t), t.TempDir(), t.TempDir(), ""}
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	if err := os.MkdirAll(filepath.Join(f.root, localBase), 0755); err != nil {
		t.Fatal(err)
	}
	var plans []map[string]any
	for _, candidate := range []string{localCandidate, localOther} {
		put(t, filepath.Join(f.root, candidate, "templates/page.fixture.json"), `{"sections":{},"order":[],"name":"`+candidate+`"}`)
		plan := f.invoke(0, "backfill", "plan", "--origin", "snapshot", "--base", localBase, "--candidate", candidate)
		if plan["counts"].(map[string]any)["accepted"] != 1.0 {
			t.Fatal(plan)
		}
		plans = append(plans, plan)
	}
	selected := plans[0]["plan"].(string)
	file := plans[0]["plan_file"].(string)
	watcher := filepath.Join(".composer/dev/alpha/context/reviews", selected+".json")
	other, e := os.ReadFile(filepath.Join(f.root, plans[1]["plan_file"].(string)))
	if e != nil {
		t.Fatal(e)
	}
	for _, v := range []string{file, watcher} {
		put(t, filepath.Join(f.root, v), string(other))
	}
	trapped, check := trapExternal(t, f)
	for _, v := range []string{selected, file, watcher} {
		trapped.invoke(3, "backfill", "apply", "--plan", v)
	}
	check()
	if b := f.invoke(0, "status")["runs"].([]any); len(b) != 0 {
		t.Fatal(b)
	}
	for _, v := range []string{"stores/alpha/templates/page.fixture.json", ".composer/backfill/alpha/pending.json"} {
		if _, e := os.Stat(filepath.Join(f.root, v)); !os.IsNotExist(e) {
			t.Fatal(v, e)
		}
	}
}

func TestExplicitCheckPolicyIsFrozenBeforeExternalCalls(t *testing.T) {
	state := t.TempDir()
	t.Setenv("COMPOSER_FAKE_STATE", state)
	fake, _ := fakePath(t)
	f := fixture{t, binary(t), t.TempDir(), fake + string(os.PathListSeparator) + os.Getenv("PATH"), ""}
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	policy := filepath.Join(f.root, ".theme-check.yml")
	body := "MatchingTranslations:\n  enabled: true\nFormerRule: {enabled: false}\n"
	put(t, policy, body)
	create := []string{"target", "create", "--execute", "--role", "unpublished", "--name", "draft", "--theme-check-config", ".theme-check.yml"}
	created := f.invoke(0, create...)
	initialPolicy := created["theme_check_config"].(map[string]any)
	if initialPolicy["unrecognized_disabled_rules"].([]any)[0] != "FormerRule" {
		t.Fatal(initialPolicy)
	}
	base := []string{"deploy", "plan", "--mode", "direct", "--theme", "101", "--theme-check-config"}
	p := f.invoke(0, append(base, ".theme-check.yml")...)
	if got, err := os.ReadFile(filepath.Join(state, "observed-policy")); err != nil || string(got) != body {
		t.Fatal("official argument did not receive exact policy bytes", err)
	}
	meta := p["theme_check_config"].(map[string]any)
	if meta["path"] != ".theme-check.yml" || len(meta["sha256"].(string)) != 64 || len(meta) != 3 || meta["unrecognized_disabled_rules"].([]any)[0] != "FormerRule" {
		t.Fatal(meta)
	}
	trapped, verify := trapExternal(t, f)
	put(t, policy, body+"# changed\n")
	trapped.invoke(3, "run", "resume", "--run", created["run_id"].(string))
	trapped.invoke(3, "deploy", "apply", "--plan", p["plan"].(string), "--execute")
	put(t, policy, "require: ./custom.js\n")
	trapped.invoke(2, create...)
	trapped.invoke(2, append(base, ".theme-check.yml")...)
	for _, invalid := range []string{"FormerRule: {enabled: true}", "FormerRule: {enabled: false, severity: info}"} {
		put(t, policy, invalid)
		trapped.invoke(2, append(base, ".theme-check.yml")...)
	}
	trapped.invoke(2, append(base, "../escape.yml")...)
	if err := os.Symlink(policy, filepath.Join(f.root, "linked.yml")); err != nil {
		t.Fatal(err)
	}
	trapped.invoke(2, append(base, "linked.yml")...)
	put(t, filepath.Join(f.root, "theme/assets/policy.yml"), body)
	trapped.invoke(2, append(base, "theme/assets/policy.yml")...)
	verify()
	put(t, policy, body)
	if err := os.Remove(filepath.Join(f.root, "theme/assets/policy.yml")); err != nil {
		t.Fatal(err)
	}
	recovered := f.invoke(0, "run", "resume", "--run", created["run_id"].(string))
	if recovered["theme_check_config"].(map[string]any)["sha256"] != initialPolicy["sha256"] {
		t.Fatal(recovered)
	}
	applied := f.invoke(0, "deploy", "apply", "--plan", p["plan"].(string), "--execute")
	if applied["theme_check_config"].(map[string]any)["unrecognized_disabled_rules"].([]any)[0] != "FormerRule" {
		t.Fatal(applied)
	}
	put(t, policy, body+"# drift after successful apply\n")
	noshop, noCalls := trapExternal(t, f)
	noshop.invoke(3, "run", "resume", "--run", applied["run_id"].(string))
	noCalls()
	put(t, policy, body)
	repeated := f.invoke(0, "run", "resume", "--run", applied["run_id"].(string))
	if repeated["run_id"] == applied["run_id"] || repeated["parent_run"] != applied["run_id"] || repeated["readback_verified"] != true || repeated["git_push_attempted"] != false || repeated["theme_check_config"].(map[string]any)["sha256"] != meta["sha256"] {
		t.Fatal(repeated)
	}
	f.invoke(0, "evidence", "export", "--run", applied["run_id"].(string), "--out", "proof")
	evidence, err := os.ReadFile(filepath.Join(f.root, "proof", "evidence", "theme-check-policy.json"))
	if err != nil || !strings.Contains(string(evidence), meta["sha256"].(string)) || strings.Contains(string(evidence), "MatchingTranslations") || !strings.Contains(string(evidence), "FormerRule") {
		t.Fatalf("policy evidence: %s %v", evidence, err)
	}
	if _, err := os.Stat(filepath.Join(state, "101/tree/.theme-check.yml")); !os.IsNotExist(err) {
		t.Fatal(err)
	}
}

func TestDeliveryReportsStageBeforeToolFinishes(t *testing.T) {
	state := t.TempDir()
	t.Setenv("COMPOSER_FAKE_STATE", state)
	fake, _ := fakePath(t)
	f := fixture{t, binary(t), t.TempDir(), fake + string(os.PathListSeparator) + os.Getenv("PATH"), ""}
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	f.invoke(0, "target", "create", "--execute", "--role", "unpublished", "--name", "draft")
	put(t, filepath.Join(f.root, "theme/assets/base.css"), "new")
	wrapper := t.TempDir()
	real := filepath.Join(fake, "shopify")
	t.Setenv("COMPOSER_TEST_TOOL", real)
	script := `#!/bin/sh
if [ "$2" = check ]; then
 : > "$COMPOSER_FAKE_STATE/checking"
 while [ ! -f "$COMPOSER_FAKE_STATE/continue" ]; do sleep .02; done
 echo 'fixture-private-tool-diagnostic' >&2
 if [ -f "$COMPOSER_FAKE_STATE/fail" ]; then exit 1; fi
fi
exec "$COMPOSER_TEST_TOOL" "$@"
`
	if err := os.WriteFile(filepath.Join(wrapper, "shopify"), []byte(script), 0700); err != nil {
		t.Fatal(err)
	}
	f.path = wrapper + string(os.PathListSeparator) + f.path
	run := func(fail bool, args ...string) map[string]any {
		ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
		defer cancel()
		cmd := exec.CommandContext(ctx, f.exe, append([]string{"--json", "--root", f.root}, args...)...)
		cmd.Env = append(os.Environ(), "PATH="+f.path)
		var stdout bytes.Buffer
		cmd.Stdout = &stdout
		log, err := os.CreateTemp(t.TempDir(), "stderr")
		if err != nil {
			t.Fatal(err)
		}
		defer log.Close()
		cmd.Stderr = log
		if err := cmd.Start(); err != nil {
			t.Fatal(err)
		}
		done := make(chan error, 1)
		go func() { done <- cmd.Wait() }()
		marker := filepath.Join(state, "checking")
		for {
			if _, e := os.Stat(marker); e == nil {
				break
			}
			select {
			case e := <-done:
				t.Fatalf("before checker: %v %s", e, stdout.String())
			case <-time.After(5 * time.Millisecond):
			}
		}
		before, _ := os.ReadFile(log.Name())
		if !bytes.Contains(before, []byte("阶段 · Theme Check")) {
			t.Errorf("checker is running, stderr=%s", before)
		}
		if fail {
			put(t, filepath.Join(state, "fail"), "1")
		}
		cont := filepath.Join(state, "continue")
		put(t, cont, "1")
		e := <-done
		if (e != nil) != fail {
			t.Fatalf("tool exit: %v %s", e, stdout.String())
		}
		if err := os.Remove(marker); err != nil {
			t.Fatal(err)
		}
		if err := os.Remove(cont); err != nil {
			t.Fatal(err)
		}
		var result map[string]any
		if e := json.Unmarshal(stdout.Bytes(), &result); e != nil {
			t.Fatal(e)
		}
		out, _ := os.ReadFile(log.Name())
		if bytes.Contains(out, []byte("fixture-private-tool-diagnostic")) {
			t.Fatal("raw tool output forwarded")
		}
		stages := []string{"远端快照", "准备", "Theme Check"}
		if args[1] == "apply" && !fail {
			stages = append(stages, "推送", "读回")
		}
		for _, s := range stages {
			if !bytes.Contains(out, []byte("阶段 · "+s)) {
				t.Errorf("missing stage %s in %s", s, out)
			}
		}
		return result
	}
	pl := run(false, "deploy", "plan", "--mode", "direct", "--theme", "101")
	run(false, "deploy", "apply", "--plan", pl["plan"].(string), "--execute")
	run(true, "deploy", "plan", "--mode", "direct", "--theme", "101")
}

func TestPortableRemoteOwnershipCreateAndDeploy(t *testing.T) {
	exe := binary(t)
	for _, mode := range []string{"direct", "connector"} {
		t.Run(mode, func(t *testing.T) {
			state := t.TempDir()
			t.Setenv("COMPOSER_FAKE_STATE", state)
			fake, _ := fakePath(t)
			f := fixture{t, exe, t.TempDir(), fake + string(os.PathListSeparator) + os.Getenv("PATH"), ""}
			f.invoke(0, "init", "--domain", "alpha.myshopify.com")
			const settings = "config/settings_data.json"
			const accent = "assets/café.txt"
			names := []string{settings, accent}
			remoteNames := []string{"config/SETTINGS_data.json", "assets/Café.txt"}
			cfg := filepath.Join(f.root, "composer.yaml")
			config, e := os.ReadFile(cfg)
			if e != nil {
				t.Fatal(e)
			}
			put(t, cfg, string(config)+"        theme_id: '101'\n        remote_owned_patterns: [config/Settings_data.json, assets/CAFE\u0301.txt]\n        connector: {remote: origin, branch: artifact, theme_id: '101'}\n")
			put(t, filepath.Join(f.root, "theme", settings), `{"local":true}`)
			put(t, filepath.Join(f.root, "theme", accent), "local private")
			put(t, filepath.Join(f.root, "theme/assets/managed.txt"), "managed")
			bare := filepath.Join(t.TempDir(), "store.git")
			if mode == "connector" {
				git(t, f.root, "init", "--bare", bare)
				git(t, f.root, "init", "-b", "source")
				git(t, f.root, "config", "user.name", "Fixture")
				git(t, f.root, "config", "user.email", "fixture@example.invalid")
				git(t, f.root, "remote", "add", "origin", bare)
				git(t, f.root, "add", ".")
				git(t, f.root, "commit", "-qm", "fixture")
			}
			f.invoke(0, "target", "create", "--role", "unpublished", "--name", "draft", "--execute")
			for _, name := range names {
				if _, e := os.Stat(filepath.Join(state, "101/tree", name)); !os.IsNotExist(e) {
					t.Fatalf("created protected %s: %v", name, e)
				}
			}
			for _, existing := range []bool{false, true} {
				if existing {
					put(t, filepath.Join(state, "101/tree", remoteNames[0]), `{"editor":true}`)
					put(t, filepath.Join(state, "101/tree", remoteNames[1]), "editor value")
					if mode == "direct" {
						put(t, filepath.Join(f.root, "theme/assets/managed.txt"), "managed update")
					} else {
						// Composer must not import app-owned bytes into Connector. A
						// separate bot actor brings the receiver into the observed state.
						f.invoke(3, "deploy", "plan", "--mode", mode)
						receiver := t.TempDir()
						git(t, receiver, "clone", "--branch", "artifact", bare, receiver)
						git(t, receiver, "config", "user.name", "Shopify")
						git(t, receiver, "config", "user.email", "bot@shopify.com")
						for _, name := range remoteNames {
							body, err := os.ReadFile(filepath.Join(state, "101/tree", name))
							if err != nil {
								t.Fatal(err)
							}
							put(t, filepath.Join(receiver, name), string(body))
						}
						git(t, receiver, "add", "--", remoteNames[0], remoteNames[1])
						git(t, receiver, "commit", "-m", "chore(theme): 同步应用管理内容")
						git(t, receiver, "push", "origin", "artifact")
					}
				}
				plan := f.invoke(0, "deploy", "plan", "--mode", mode)
				for _, change := range plan["changes"].([]any) {
					if change.(map[string]any)["path"] != "assets/managed.txt" {
						t.Errorf("protected change: %v", change)
					}
				}
				args := []string{"deploy", "apply", "--plan", plan["plan"].(string), "--execute"}
				if mode == "connector" {
					args = append(args, "--push")
				}
				result := f.invoke(0, args...)
				if result["readback_verified"] != true {
					t.Fatal(result)
				}
				for i, name := range names {
					if existing {
						name = remoteNames[i]
						dir := filepath.Join(state, "101/tree", filepath.Dir(name))
						entries, e := os.ReadDir(dir)
						if e != nil || !slices.ContainsFunc(entries, func(v os.DirEntry) bool { return v.Name() == filepath.Base(name) }) {
							t.Fatalf("lost remote spelling %q: %v", name, entries)
						}
						if slices.ContainsFunc(entries, func(v os.DirEntry) bool { return v.Name() == filepath.Base(names[i]) }) {
							t.Fatalf("added local spelling %q: %v", names[i], entries)
						}
					}
					b, e := os.ReadFile(filepath.Join(state, "101/tree", name))
					if !existing {
						if !os.IsNotExist(e) {
							t.Fatalf("uploaded protected %s: %q", name, b)
						}
					} else if e != nil || !strings.Contains(string(b), "editor") {
						t.Fatalf("overwrote protected %s: %q %v", name, b, e)
					}
					if mode == "connector" {
						list := git(t, bare, "-c", "core.quotepath=false", "ls-tree", "-r", "--name-only", "artifact")
						if strings.Contains(list, name) != existing {
							t.Fatalf("wrong Git protected path %s: %s", name, list)
						}
						if existing && !strings.Contains(git(t, bare, "show", "artifact:"+name), "editor") {
							t.Fatalf("wrong protected Git bytes: %s", name)
						}
					}
				}
			}
			trapped, check := trapExternal(t, f)
			for _, name := range names {
				trapped.invoke(3, "deploy", "plan", "--mode", mode, "--take-local", name)
			}
			check()
		})
	}
}
