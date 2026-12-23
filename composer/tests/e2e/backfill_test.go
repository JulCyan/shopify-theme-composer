package e2e

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func put(t *testing.T, file, content string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(file), 0755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(file, []byte(content), 0644); err != nil {
		t.Fatal(err)
	}
}

const (
	localBase      = "snapshots/alpha/base/theme"
	localCandidate = "snapshots/alpha/candidate/theme"
	localOther     = "snapshots/alpha/other/theme"
)

func TestOfflineReview(t *testing.T) {
	exe := binary(t)
	f := fixture{t, exe, t.TempDir(), t.TempDir(), ""}
	source, _ := filepath.Abs("../../tests/testdata/minimal-theme")
	f.invoke(0, "init", "--from", source)
	for _, dir := range []string{localBase, localCandidate, localOther} {
		f.invoke(0, "build", "--out", dir)
	}
	f.invoke(2, "backfill", "plan", "--origin", "snapshot", "--base", localBase)
	put(t, filepath.Join(f.root, localCandidate+"/config/settings_data.json"), `{"current":{"color":"green"}}`)
	put(t, filepath.Join(f.root, localCandidate+"/layout/theme.liquid"), "editor layout")
	p := f.invoke(0, "backfill", "plan", "--origin", "snapshot", "--base", localBase, "--candidate", localCandidate)
	other := fixture{t, exe, t.TempDir(), t.TempDir(), ""}
	other.invoke(0, "init", "--from", source)
	originalPlan, e := os.ReadFile(filepath.Join(f.root, p["plan_file"].(string)))
	if e != nil {
		t.Fatal(e)
	}
	put(t, filepath.Join(other.root, p["plan_file"].(string)), string(originalPlan))
	other.invoke(3, "backfill", "apply", "--plan", p["plan"].(string))
	args := []string{"backfill", "apply", "--plan", p["plan"].(string)}
	f.invoke(3, append(args, "--base", localOther, "--candidate", localCandidate)...)
	r := f.invoke(0, args...)
	if r["applied"].(map[string]any)["accepted"] != 1.0 || r["applied"].(map[string]any)["rejected"] != 1.0 || r["next_action"] == nil {
		t.Fatal(r)
	}
	resumed := f.invoke(0, "run", "resume", "--run", r["run_id"].(string))
	hint := resumed["next_action"].(string)
	if !strings.Contains(hint, exe) || !strings.Contains(hint, "backfill show --store alpha --plan "+p["plan"].(string)) ||
		!strings.Contains(hint, "--root") || !strings.Contains(hint, f.root) {
		t.Fatalf("missing scoped plan review after resume: %s", hint)
	}
	file := filepath.Join(f.root, "theme/layout/theme.liquid")
	original, err := os.ReadFile(file)
	if err != nil {
		t.Fatal(err)
	}
	put(t, file, "changed")
	f.invoke(3, "run", "resume", "--run", r["run_id"].(string))
	put(t, file, string(original))
	r = f.invoke(0, args...)
	if r["applied"].(map[string]any)["replayed"] != true {
		t.Fatal(r)
	}
	f.invoke(0, "build")
	b, err := os.ReadFile(filepath.Join(f.root, "dist/alpha/config/settings_data.json"))
	if err != nil || !bytes.Contains(b, []byte("green")) {
		t.Fatal(string(b), err)
	}
	put(t, filepath.Join(f.root, localCandidate+"/config/settings_data.json"), `{"current":{"color":"blue"}}`)
	f.invoke(3, args...)
	f.invoke(3, "backfill", "apply", "--plan", filepath.Join(t.TempDir(), "wrong-plan.json"))
}
func TestDoctorBothDependencies(t *testing.T) {
	f := fixture{t, binary(t), t.TempDir(), t.TempDir(), ""}
	f.invoke(0, "init")
	r := f.invoke(4, "doctor")
	checks, ok := r["dependencies"].(map[string]any)
	if !ok || checks["shopify"] == nil || checks["git"] == nil {
		t.Fatalf("doctor 应独立报告两个工具: %v", r)
	}
}
func TestPlanInputRestricted(t *testing.T) {
	f := fixture{t, binary(t), t.TempDir(), t.TempDir(), ""}
	f.invoke(0, "init")
	// Non-plan paths must fail before file decoding.
	put(t, filepath.Join(f.root, "unrelated.txt"), "fixture not a plan")
	r := f.invoke(2, "backfill", "apply", "--plan", "unrelated.txt")
	if strings.Contains(r["message"].(string), "fixture") {
		t.Fatal(r)
	}
}

func verifyHistory(t *testing.T, f fixture, remote, state, base string) {
	t.Helper()
	checkout := filepath.Join(t.TempDir(), "editor")
	git(t, f.root, "clone", "--branch", "theme-output", remote, checkout)
	git(t, checkout, "config", "user.name", "shopify[bot]")
	git(t, checkout, "config", "user.email", "79544226+shopify[bot]@users.noreply.github.com")
	const name = "config/settings_data.json"
	content := `{"current":{"color":"connector"}}`
	put(t, filepath.Join(checkout, name), content)
	git(t, checkout, "add", name)
	git(t, checkout, "commit", "-m", "fixture editor")
	git(t, checkout, "push", "origin", "theme-output")
	put(t, filepath.Join(state, "101/tree", name), content)
	head := git(t, checkout, "rev-parse", "HEAD")
	plan := f.invoke(0, "backfill", "plan", "--origin", "connector", "--base", base, "--candidate", head)
	result := f.invoke(0, "backfill", "apply", "--plan", plan["plan"].(string))
	if result["applied"].(map[string]any)["accepted"] != 1.0 {
		t.Fatal(result)
	}
	f.invoke(0, "build")
	f.invoke(0, "readback", "--theme", "101")
}

func TestOfflineSnapshotRejectsOtherConfiguredStore(t *testing.T) {
	f := fixture{t, binary(t), t.TempDir(), t.TempDir(), ""}
	src, _ := filepath.Abs("../../tests/testdata/minimal-theme")
	f.invoke(0, "init", "--from", src)
	cfg := filepath.Join(f.root, "composer.yaml")
	b, e := os.ReadFile(cfg)
	if e != nil {
		t.Fatal(e)
	}
	put(t, cfg, f.confirmShared(string(b)+"    beta:\n        domain: beta.myshopify.com\n"))
	f.invoke(0, "build", "--store", "alpha")
	f.invoke(0, "build", "--store", "beta")
	f.invoke(3, "backfill", "plan", "--store", "alpha", "--origin", "snapshot", "--base", "dist/alpha", "--candidate", "dist/beta")
}

func TestBackfillInterruptAfterReceipt(t *testing.T) {
	f := fixture{t, binary(t), t.TempDir(), t.TempDir(), ""}
	f.invoke(0, "init")
	if err := os.MkdirAll(filepath.Join(f.root, localBase), 0755); err != nil {
		t.Fatal(err)
	}
	const accepted = 240
	for i := range accepted {
		put(t, filepath.Join(f.root, localCandidate+"/templates", fmt.Sprintf("page.test%d.json", i)), `{"sections":{},"order":[],"name":"s"}`)
	}
	pl := f.invoke(0, "backfill", "plan", "--origin", "snapshot", "--base", localBase, "--candidate", localCandidate)
	digest := pl["plan"].(string)
	state := filepath.Join(f.root, ".composer/backfill/alpha")
	receipt := filepath.Join(state, "receipts", digest+".json")
	ctx, cancel := context.WithTimeout(t.Context(), time.Minute)
	defer cancel()
	cmd := exec.CommandContext(ctx, f.exe, "--json", "--root", f.root, "backfill", "apply", "--plan", digest)
	cmd.Env = append(os.Environ(), "PATH="+f.path)
	var stdout, stderr bytes.Buffer
	cmd.Stdout, cmd.Stderr = &stdout, &stderr
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	done := make(chan struct{})
	go func() {
		_ = cmd.Wait()
		close(done)
	}()
	defer func() {
		cancel()
		<-done
	}()
	tick := time.NewTicker(100 * time.Microsecond)
	defer tick.Stop()
	for {
		if _, err := os.Stat(receipt); err == nil {
			break
		} else if !errors.Is(err, os.ErrNotExist) {
			t.Fatal(err)
		}
		select {
		case <-done:
			t.Fatalf("未观察到提交回执，退出码 %d：%s", cmd.ProcessState.ExitCode(), stderr.String())
		case <-tick.C:
		}
	}
	pending := filepath.Join(state, "pending.json")
	if _, err := os.Stat(pending); err != nil {
		t.Fatalf("发送 SIGINT 前 pending journal 已不可见：%v", err)
	}
	if err := cmd.Process.Signal(os.Interrupt); err != nil {
		t.Fatal(err)
	}
	<-done
	type observation struct {
		Code    string `json:"code"`
		RunID   string `json:"run_id"`
		Outcome string `json:"transaction_outcome"`
		Applied struct {
			Accepted int `json:"accepted"`
		} `json:"applied"`
	}
	var result observation
	if err := json.Unmarshal(stdout.Bytes(), &result); err != nil {
		t.Fatalf("无法读取结果：%v；%s", err, stderr.String())
	}
	if _, err := os.Stat(pending); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("已提交事务仍需清理：%v", err)
	}
	m := f.invoke(0, "run", "show", "--run", result.RunID)["run"].(map[string]any)
	archive := filepath.Join(t.TempDir(), "evidence")
	f.invoke(0, "evidence", "export", "--run", result.RunID, "--out", archive)
	b, err := os.ReadFile(filepath.Join(archive, "evidence/backfill.json"))
	if err != nil {
		t.Fatal(err)
	}
	var proof observation
	if err := json.Unmarshal(b, &proof); err != nil {
		t.Fatal(err)
	}
	t.Logf("exit=%d code=%q outcome=%s accepted=%d manifest=%s evidence=%s/%d", cmd.ProcessState.ExitCode(), result.Code, result.Outcome, result.Applied.Accepted, m["status"], proof.Outcome, proof.Applied.Accepted)
	if cmd.ProcessState.ExitCode() != 130 || result.Code != "interrupted" || m["status"] != "succeeded" || result.Outcome != "committed" || result.Applied.Accepted != accepted || proof.RunID != result.RunID || proof.Outcome != "committed" || proof.Applied.Accepted != accepted {
		t.Fatal("SIGINT 退出码与已提交的事务事实不符")
	}
}

func interruptLocalApply(t *testing.T, f fixture, digest string) string {
	t.Helper()
	cmd := exec.CommandContext(t.Context(), f.exe, "--json", "--root", f.root, "--store", "alpha", "backfill", "apply", "--plan", digest)
	cmd.Env = append(os.Environ(), "PATH="+f.path)
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	first := filepath.Join(f.root, "stores/alpha/templates/page.t000.json")
	for until := time.Now().Add(time.Minute); ; {
		if _, e := os.Stat(first); e == nil {
			break
		}
		if time.Now().After(until) {
			cmd.Process.Kill()
			cmd.Wait()
			t.Fatal("first write missing")
		}
		time.Sleep(time.Millisecond)
	}
	if e := cmd.Process.Kill(); e != nil {
		t.Fatal(e)
	}
	cmd.Wait()
	return first
}

func TestLocalRecoveryAfterCandidateAdvances(t *testing.T) {
	f := fixture{t, binary(t), t.TempDir(), t.TempDir(), ""}
	f.invoke(0, "init")
	if err := os.MkdirAll(filepath.Join(f.root, localBase), 0755); err != nil {
		t.Fatal(err)
	}
	for i := range 70 {
		put(t, filepath.Join(f.root, localCandidate+"/templates", fmt.Sprintf("page.t%03d.json", i)), `{"sections":{},"order":[],"v":2}`)
	}
	cfg := filepath.Join(f.root, "composer.yaml")
	config, e := os.ReadFile(cfg)
	if e != nil {
		t.Fatal(e)
	}
	config = append(config, []byte("    beta:\n        domain: beta.myshopify.com\n")...)
	config = []byte(f.confirmShared(string(config)))
	put(t, cfg, string(config))
	f.store = "alpha"
	pl := f.invoke(0, "backfill", "plan", "--origin", "snapshot", "--base", localBase, "--candidate", localCandidate)
	digest := pl["plan"].(string)
	first := interruptLocalApply(t, f, digest)
	runs, _ := filepath.Glob(filepath.Join(f.root, ".composer/runs/*/alpha/*/manifest.json"))
	if len(runs) != 1 {
		t.Fatal(runs)
	}
	original, e := os.ReadFile(runs[0])
	if e != nil {
		t.Fatal(e)
	}
	if e := os.Rename(filepath.Join(f.root, localCandidate), filepath.Join(f.root, "advanced")); e != nil {
		t.Fatal(e)
	}
	args := []string{"backfill", "recover", "--plan", digest}
	f.invoke(2, args...)
	args = append(args, "--execute")
	f.invoke(3, append(args, "--store", "beta")...)
	f.invoke(3, "backfill", "recover", "--plan", strings.Repeat("b", 64), "--execute")
	put(t, cfg, strings.Replace(string(config), "example.myshopify.com", "alpha.myshopify.com", 1))
	f.invoke(3, args...)
	put(t, cfg, string(config))
	if _, e := os.Stat(first); e != nil {
		t.Fatal("wrong recovery changed destination", e)
	}
	// The journal alone must suffice after the public saved plan is moved.
	planFile := filepath.Join(f.root, pl["plan_file"].(string))
	if e := os.Rename(planFile, planFile+".saved"); e != nil {
		t.Fatal(e)
	}
	recovered := f.invoke(0, args...)
	if recovered["transaction_outcome"] != "rolled_back" || recovered["applied"] != nil || recovered["run_id"] == nil {
		t.Fatal(recovered)
	}
	if _, e := os.Stat(first); !errors.Is(e, os.ErrNotExist) {
		t.Fatal("partial batch survived", e)
	}
	if e := os.Rename(planFile+".saved", planFile); e != nil {
		t.Fatal(e)
	}
	again := f.invoke(0, "backfill", "recover", "--plan", pl["plan_file"].(string), "--execute")
	if again["transaction_outcome"] != "no_pending" {
		t.Fatal(again)
	}
	after, e := os.ReadFile(runs[0])
	if e != nil || !bytes.Equal(original, after) {
		t.Fatal("original run changed", e)
	}
}

func TestSnapshotExclusiveStoreOwnership(t *testing.T) {
	f := fixture{t, binary(t), t.TempDir(), t.TempDir(), "alpha"}
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	cfg := filepath.Join(f.root, "composer.yaml")
	config := "version: 2\nproject: sample\nsource: theme\nstores:\n  alpha: {domain: alpha.myshopify.com}\n  beta: {domain: beta.myshopify.com}\n"
	config = f.confirmShared(config)
	put(t, cfg, config)
	for _, dir := range []string{localBase, localCandidate, "stores/beta/templates"} {
		if err := os.MkdirAll(filepath.Join(f.root, dir), 0755); err != nil {
			t.Fatal(err)
		}
	}
	put(t, filepath.Join(f.root, "stores/beta/templates/page.json"), `{"sections":{},"order":[]}`)
	plan := func(code int, base, candidate string) map[string]any {
		return f.invoke(code, "backfill", "plan", "--origin", "snapshot", "--base", base, "--candidate", candidate)
	}
	for _, name := range []string{"stores", "stores/beta", "stores/beta/templates"} {
		plan(3, name, localBase)
		plan(3, localBase, name)
	}
	plan(3, localBase, "theme")
	valid := plan(0, localBase, localCandidate)
	for _, reverse := range []bool{false, true} {
		base, candidate := localBase, "stores/beta"
		if reverse {
			base, candidate = candidate, base
		}
		f.invoke(3, "backfill", "apply", "--plan", valid["plan"].(string), "--base", base, "--candidate", candidate)
	}
	// Unconfigured store data is not a snapshot either. Changes to the store
	// configuration still invalidate a previously valid local plan.
	put(t, cfg, strings.Replace(config, "  beta: {domain: beta.myshopify.com}\n", "", 1))
	plan(3, localBase, "stores/beta")
	detached := plan(0, localBase, localCandidate)
	put(t, cfg, config)
	f.invoke(3, "backfill", "apply", "--plan", detached["plan"].(string))
}

func TestResumeRecoveryOnlyReadsOriginalRecord(t *testing.T) {
	f := fixture{t, binary(t), t.TempDir(), t.TempDir(), ""}
	f.invoke(0, "init")
	for _, name := range []string{localBase, localCandidate} {
		if e := os.MkdirAll(filepath.Join(f.root, name), 0755); e != nil {
			t.Fatal(e)
		}
	}
	for i := range 70 {
		put(t, filepath.Join(f.root, localCandidate+"/templates", fmt.Sprintf("page.t%03d.json", i)), `{"sections":{},"order":[],"v":2}`)
	}
	pl := f.invoke(0, "backfill", "plan", "--origin", "snapshot", "--base", localBase, "--candidate", localCandidate)
	original := f.invoke(0, "backfill", "recover", "--plan", pl["plan"].(string), "--execute")
	id := original["run_id"].(string)
	manifest := manifestPath(t, f.root, id)
	before, e := os.ReadFile(manifest)
	if e != nil {
		t.Fatal(e)
	}
	pending := filepath.Join(f.root, ".composer/backfill/alpha/pending.json")
	first := interruptLocalApply(t, f, pl["plan"].(string))
	partial, e := os.ReadFile(first)
	if e != nil || len(partial) == 0 {
		t.Fatal("missing partial write", e)
	}
	later, e := os.ReadFile(pending)
	if e != nil {
		t.Fatal(e)
	}
	if e := os.Rename(filepath.Join(f.root, localCandidate), filepath.Join(f.root, "moved")); e != nil {
		t.Fatal(e)
	}
	for range 2 {
		res := f.invoke(0, "run", "resume", "--run", id)
		if res["recorded_transaction_outcome"] != "no_pending" || res["run_id"] != id || res["next_action"] == nil {
			t.Fatal(res)
		}
	}
	after, e := os.ReadFile(manifest)
	if e != nil || !bytes.Equal(after, before) {
		t.Fatal("original manifest changed")
	}
	b, e := os.ReadFile(pending)
	if e != nil || !bytes.Equal(b, later) {
		t.Fatal("later transaction changed", e)
	}
	runs, _ := filepath.Glob(filepath.Join(f.root, ".composer/runs/*/alpha/*/manifest.json"))
	if data, e := os.ReadFile(first); e != nil || !bytes.Equal(data, partial) {
		t.Fatal("resume changed partial write", e)
	}
	if len(runs) != 2 {
		t.Fatal("created a new recovery", runs)
	}
}
