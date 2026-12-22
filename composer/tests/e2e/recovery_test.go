package e2e

import (
	"bytes"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestDevUncertainCreationResume(t *testing.T) {
	exe := binary(t)
	fake, _ := fakePath(t)
	state := t.TempDir()
	t.Setenv("COMPOSER_FAKE_STATE", state)
	f := fixture{t, exe, t.TempDir(), fake + string(os.PathListSeparator) + os.Getenv("PATH"), ""}
	src, _ := filepath.Abs("../../tests/testdata/minimal-theme")
	f.invoke(0, "init", "--domain", "alpha.myshopify.com", "--from", src)
	put(t, filepath.Join(state, "hide-created"), "1")
	r := f.invoke(5, "dev", "--execute", "--context", "late")
	if err := os.Remove(filepath.Join(state, "hide-created")); err != nil {
		t.Fatal(err)
	}
	old := r["run_id"].(string)
	before := f.invoke(0, "run", "show", "--run", old)["run"].(map[string]any)
	cfg := filepath.Join(f.root, "composer.yaml")
	original, e := os.ReadFile(cfg)
	if e != nil {
		t.Fatal(e)
	}
	for _, changed := range []string{strings.Replace(string(original), "alpha.myshopify.com", "changed.myshopify.com", 1), string(original) + "        auth_alias: changed\n"} {
		put(t, cfg, changed)
		trapped, check := trapExternal(t, f)
		trapped.invoke(3, "run", "resume", "--run", old)
		check()
	}
	put(t, cfg, string(original))
	r = f.invoke(0, "run", "resume", "--run", old)
	if r["run_id"] == old || r["parent_run"] != old || r["ready"] != false || r["target"].(map[string]any)["id"] != "202" {
		t.Fatal(r)
	}
	after := f.invoke(0, "run", "show", "--run", old)["run"].(map[string]any)
	if before["status"] != "incomplete" || before["updated_at"] != after["updated_at"] {
		t.Fatal(after)
	}
	pushes, e := os.ReadFile(filepath.Join(state, "pushes"))
	if e != nil || string(pushes) != "202\n" {
		t.Fatal(string(pushes), e)
	}
	snap := f.invoke(0, "backfill", "plan", "--origin", "snapshot", "--context", "late")
	applied := f.invoke(0, "backfill", "apply", "--plan", snap["plan"].(string))
	put(t, cfg, string(original)+"        auth_alias: replacement\n")
	trapped, check := trapExternal(t, f)
	trapped.invoke(3, "run", "resume", "--run", applied["run_id"].(string))
	trapped.invoke(3, "backfill", "apply", "--plan", snap["plan"].(string))
	check()
	put(t, cfg, string(original))
	if e = os.Rename(filepath.Join(state, "202"), filepath.Join(state, "101")); e != nil {
		t.Fatal(e)
	}
	drift := f.invoke(3, "target", "inspect", "--context", "late")
	if drift["code"] != "target_changed" {
		t.Fatal(drift)
	}
}
func TestDependencyVersionsInEvidence(t *testing.T) {
	exe := binary(t)
	fake, _ := fakePath(t)
	state := t.TempDir()
	t.Setenv("COMPOSER_FAKE_STATE", state)
	f := fixture{t, exe, t.TempDir(), fake + string(os.PathListSeparator) + os.Getenv("PATH"), ""}
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	r := f.invoke(0, "target", "create", "--name", "proof", "--role", "unpublished", "--execute")
	dir := filepath.Join(t.TempDir(), "export")
	f.invoke(0, "evidence", "export", "--run", r["run_id"].(string), "--out", dir)
	b, e := os.ReadFile(filepath.Join(dir, "manifest.json"))
	if e != nil || !bytes.Contains(b, []byte(`"shopify": "4.9.4"`)) || bytes.Contains(b, []byte(`"git":`)) || !bytes.Contains(b, []byte(`"actor_verified": false`)) {
		t.Fatal(string(b), e)
	}
}

func TestVersionIdentifiesTheExecutedBinary(t *testing.T) {
	f := fixture{t, binary(t), t.TempDir(), t.TempDir(), ""}
	b, e := os.ReadFile(f.exe)
	if e != nil {
		t.Fatal(e)
	}
	v := f.invoke(0, "version")["tools"].(map[string]any)
	if v["composer_sha256"] != fmt.Sprintf("%x", sha256.Sum256(b)) {
		t.Fatalf("版本证据无法识别实际二进制: %v", v)
	}
}

func TestConfirmedNoUploadNeverAcknowledgesMatchingTarget(t *testing.T) {
	exe := binary(t)
	fake, _ := fakePath(t)
	target := `{"id":"101","name":"draft","role":"unpublished","storeDomain":"alpha.myshopify.com","previewUrl":"https://alpha.myshopify.com/?preview_theme_id=101","editorUrl":"https://alpha.myshopify.com/admin/themes/101/editor"}`
	for _, tc := range []struct{ name, body string }{
		{"cancelled", `{"status":"cancelled"}`},
		{"skipped", `{"status":"skipped","reason":"unsafe-directory"}`},
		{"wrong-store-and-boolean-status", `{"theme":` + strings.ReplaceAll(target, "alpha.myshopify.com", "beta.myshopify.com") + `,"status":false,"changed":true,"issues":[]}`},
		{"right-store-and-boolean-status", `{"theme":` + target + `,"status":false,"changed":true,"issues":[]}`},
	} {
		t.Run(tc.name, func(t *testing.T) {
			state := t.TempDir()
			t.Setenv("COMPOSER_FAKE_STATE", state)
			f := fixture{t, exe, t.TempDir(), fake + string(os.PathListSeparator) + os.Getenv("PATH"), ""}
			f.invoke(0, "init", "--domain", "alpha.myshopify.com")
			put(t, filepath.Join(state, "push-response"), tc.body)
			refused := f.invoke(5, "target", "create", "--execute", "--role", "unpublished", "--name", "draft")
			checkRejectedUploadObservation(t, f, refused)
			put(t, filepath.Join(f.root, "theme/assets/a.css"), "new")
			plan := f.invoke(0, "deploy", "plan", "--mode", "direct", "--theme", "101")
			refused = f.invoke(5, "deploy", "apply", "--execute", "--plan", plan["plan"].(string))
			checkRejectedUploadObservation(t, f, refused)
		})
	}
}

func checkRejectedUploadObservation(t *testing.T, f fixture, refused map[string]any) {
	t.Helper()
	original := refused["run"].(map[string]any)
	if refused["readback_verified"] == true || original["status"] != "incomplete" || !strings.Contains(fmt.Sprint(original["error"]), "Shopify rejected upload") {
		t.Fatal(refused)
	}
	id := refused["run_id"].(string)
	recovered := f.invoke(0, "run", "resume", "--run", id)
	if recovered["run_id"] == id || recovered["parent_run"] != id || recovered["readback_verified"] != true || recovered["git_push_attempted"] != false {
		t.Fatal(recovered)
	}
	after := f.invoke(0, "run", "show", "--run", id)["run"].(map[string]any)
	if after["status"] != "incomplete" || after["updated_at"] != original["updated_at"] || after["error"] != original["error"] {
		t.Fatal(after)
	}
}

func TestDevelopmentResumeNormalizedUpload(t *testing.T) {
	fake, err := fakePath(t)
	if err != nil {
		t.Fatal(err)
	}
	f := fixture{t, binary(t), t.TempDir(), fake + string(os.PathListSeparator) + os.Getenv("PATH"), "beta"}
	state := t.TempDir()
	t.Setenv("COMPOSER_FAKE_STATE", state)
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	const schema = `{% schema %}{"name":"Card","settings":[{"id":"title","type":"text","label":"Title"}]}{% endschema %}`
	put(t, filepath.Join(f.root, "theme/sections/card.liquid"), schema)
	startRemoteDev(t, f, "beta")()
	const name = "templates/probe.json"
	const uploaded = `{"sections":{"one":{"type":"card","settings":{"title":"B","obsolete":"x"}}},"order":["one"]}`
	const normalized = `{"sections":{"one":{"type":"card","settings":{"title":"B"}}},"order":["one"]}`
	// A new store-owned JSON edit uses the governed one-time startup upload.
	// Active source transport is owned by the native CLI, not repeated push calls.
	source := filepath.Join(f.root, "stores/beta", name)
	put(t, source, uploaded)
	put(t, filepath.Join(state, "fail-upload-readback"), "1")
	failed := f.invoke(5, "dev", "--context", "isolated", "--execute")
	paths, _ := failed["pending_paths"].([]any)
	if len(paths) != 1 || paths[0] != name {
		t.Fatal("failure omitted pending paths", failed)
	}
	pushes, err := os.ReadFile(filepath.Join(state, "pushes"))
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(filepath.Join(state, "no-pull")); err != nil {
		t.Fatal(err)
	}
	put(t, filepath.Join(state, "202/tree", name), normalized)
	later := strings.Replace(uploaded, "B", "C", 1)
	put(t, source, later)
	seen := f.invoke(0, "run", "resume", "--run", failed["run_id"].(string))
	paths, _ = seen["pending_paths"].([]any)
	body, err := os.ReadFile(source)
	if len(paths) != 0 || err != nil || string(body) != later {
		t.Fatal("resume lost newer source", seen, err)
	}
	afterPushes, err := os.ReadFile(filepath.Join(state, "pushes"))
	remote, readErr := os.ReadFile(filepath.Join(state, "202/tree", name))
	if err != nil || readErr != nil || !bytes.Equal(afterPushes, pushes) || string(remote) != normalized {
		t.Fatal("resume replayed or changed the independently normalized target", err, readErr)
	}
}

func TestResumeCrashWithRegisteredUnsentReceipt(t *testing.T) {
	fake, err := fakePath(t)
	if err != nil {
		t.Fatal(err)
	}
	f := fixture{t, binary(t), t.TempDir(), fake + string(os.PathListSeparator) + os.Getenv("PATH"), "beta"}
	state := t.TempDir()
	t.Setenv("COMPOSER_FAKE_STATE", state)
	t.Setenv("COMPOSER_FAKE_PROJECT", f.root)
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	const name = "templates/crash.json"
	source := filepath.Join(f.root, "stores/beta", name)
	const before = `{"sections":{"one":{"type":"welcome","settings":{"heading":"A"}}},"order":["one"]}`
	uploaded := strings.Replace(before, `"A"`, `"B"`, 1)
	later := strings.Replace(before, `"A"`, `"C"`, 1)
	put(t, source, before)
	startRemoteDev(t, f, "beta")()
	p, err := project.Load(f.root)
	if err != nil {
		t.Fatal(err)
	}
	read := func(name string) string {
		t.Helper()
		b, e := os.ReadFile(name)
		if e != nil {
			t.Fatal(e)
		}
		return string(b)
	}
	bindings, err := filepath.Glob(filepath.Join(p.Root, project.StateDir, "dev/beta/*/binding.json"))
	if err != nil || len(bindings) != 1 {
		t.Fatal(bindings, err)
	}
	baseline := read(bindings[0])
	remote := filepath.Join(state, "202/tree", name)
	pushes := filepath.Join(state, "pushes")
	oldPushes := read(pushes)
	put(t, source, uploaded)
	hold := filepath.Join(state, "hold-last-info")
	put(t, hold, "1")
	cmd := exec.Command(f.exe, "--root", f.root, "--json", "--store", "beta", "dev", "--execute", "--context", "isolated")
	cmd.Env = append(os.Environ(), "PATH="+f.path, "COMPOSER_TEST_EXE="+os.Args[0])
	if err = cmd.Start(); err != nil {
		t.Fatal(err)
	}
	reaped := false
	t.Cleanup(func() {
		if !reaped {
			_ = cmd.Process.Kill()
			_ = cmd.Wait()
		}
		_ = os.Remove(hold)
	})
	for until := time.Now().Add(10 * time.Second); ; {
		if _, e := os.Stat(filepath.Join(state, "inside-last-info")); e == nil {
			break
		}
		if time.Now().After(until) {
			t.Fatal("final info did not start")
		}
		time.Sleep(15 * time.Millisecond)
	}
	runs, err := runstate.List(p, "beta")
	if err != nil {
		t.Fatal(err)
	}
	var run *runstate.Run
	for _, m := range runs {
		if m.Command == "dev" && m.Status == runstate.Running {
			run, err = runstate.Load(p, "beta", m.ID)
			if err != nil {
				t.Fatal(err)
			}
			break
		}
	}
	if run == nil {
		t.Fatal("no live run")
	}
	var id string
	for _, ev := range run.Manifest.Evidence {
		if strings.HasSuffix(ev.Path, "-intent.json") {
			id = ev.SHA256
		}
	}
	if len(id) != 64 || !strings.Contains(read(bindings[0]), id) {
		t.Fatal("no exact sent witness")
	}
	// At this controlled boundary the writer cannot have started. Register
	// the same durable fact as the supervisor, then kill it before rollback.
	body, err := json.Marshal(map[string]string{"intent_sha256": id, "upload_response": "not_sent"})
	if err != nil {
		t.Fatal(err)
	}
	if err = run.AddEvidence("uploads/"+id+"-not-sent.json", body); err != nil {
		t.Fatal(err)
	}
	if err = cmd.Process.Kill(); err != nil {
		t.Fatal(err)
	}
	if err = cmd.Wait(); err == nil {
		t.Fatal("supervisor unexpectedly finished normally")
	}
	reaped = true
	if err = os.Remove(hold); err != nil {
		t.Fatal(err)
	}
	crashed, err := runstate.Load(p, "beta", run.Manifest.ID)
	if err != nil || crashed.Manifest.Status != runstate.Running {
		t.Fatal("missing actual crash window", err)
	}
	put(t, source, later)
	for i := 0; i < 2; i++ {
		seen := f.invoke(0, "run", "resume", "--run", run.Manifest.ID)
		paths, _ := seen["pending_paths"].([]any)
		if len(paths) != 0 || read(pushes) != oldPushes || read(source) != later || read(remote) != before || read(bindings[0]) != baseline {
			t.Fatal("resume changed the base, source, remote or retried", seen)
		}
	}
	startRemoteDev(t, f, "beta")()
	if read(remote) != later || read(source) != later || read(pushes) != oldPushes+"202\n" {
		t.Fatal("explicit new C upload missing")
	}
}

func TestPreflightContextAcrossRecoveryAndBackfill(t *testing.T) {
	fake, err := fakePath(t)
	if err != nil {
		t.Fatal(err)
	}
	state := t.TempDir()
	t.Setenv("COMPOSER_FAKE_STATE", state)
	f := fixture{t: t, exe: binary(t), root: t.TempDir(), path: fake + string(os.PathListSeparator) + os.Getenv("PATH")}
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	pre := f.invoke(0, "dev", "preflight")
	name := pre["context"].(string)
	if !strings.HasPrefix(name, "composer-") || pre["remote_write"] != false {
		t.Fatal(pre)
	}
	put(t, filepath.Join(state, "hide-created"), "1")
	start := f.invoke(5, "dev", "--execute")
	if err := os.Remove(filepath.Join(state, "hide-created")); err != nil {
		t.Fatal(err)
	}
	f.invoke(0, "run", "resume", "--run", start["run_id"].(string))
	target := f.invoke(0, "target", "inspect", "--context", name)["target"].(map[string]any)
	if target["id"] != "202" || f.invoke(0, "target", "inspect", "--context", "preview")["target"] != nil {
		t.Fatal("unexpected target for development context", target)
	}
	for _, kind := range []string{"snapshot", "dev"} {
		plan := f.invoke(0, "backfill", "plan", "--origin", kind)
		bound := plan["origin"].(map[string]any)["target"].(map[string]any)
		if bound["context"] != name || bound["id"] != target["id"] {
			t.Fatal("lost original development target", bound)
		}
		f.invoke(3, "backfill", "apply", "--plan", plan["plan"].(string), "--context", "preview")
	}
	trapped, check := trapExternal(t, f)
	custom := trapped.invoke(0, "dev", "preflight", "--context", "existing")
	if custom["context"] != "existing" || custom["remote_verified"] != false {
		t.Fatal(custom)
	}
	trapped.invoke(2, "dev", "preflight", "--context", "bad/name")
	check()
}
