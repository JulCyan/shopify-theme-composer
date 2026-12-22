package e2e

import (
	"bufio"
	"bytes"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// Exercise the installed command, including repeatable --add, the canonical
// store-specific plan selector, the manual edit and both sides of recovery.
func TestDevelopmentPolicyMigration(t *testing.T) {
	fake, err := fakePath(t)
	if err != nil {
		t.Fatal(err)
	}
	f := fixture{t, binary(t), t.TempDir(), fake + string(os.PathListSeparator) + os.Getenv("PATH"), "beta"}
	state := t.TempDir()
	t.Setenv("COMPOSER_FAKE_STATE", state)
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	runDevelopment(t, f, "beta", state)
	pl := f.invoke(0, "dev", "policy", "plan", "--context", "isolated", "--add", "assets/owned-*.css", "--add", "templates/owned-*.json")
	if pl["remote_write"] != false || len(pl["remote_owned_patterns"].([]any)) != 2 {
		t.Fatal(pl)
	}
	digest := pl["plan"].(string)
	f.invoke(0, "dev", "policy", "show", "--plan", pl["plan_file"].(string))
	f.invoke(2, "dev", "policy", "apply", "--plan", digest)
	f.invoke(3, "dev", "policy", "apply", "--plan", digest, "--execute")
	cfg := filepath.Join(f.root, "composer.yaml")
	b, err := os.ReadFile(cfg)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(b), "owned-") {
		t.Fatal("plan edited config")
	}
	put(t, cfg, string(b)+"        remote_owned_patterns: [assets/owned-*.css, templates/owned-*.json]\n")
	f.invoke(0, "dev", "policy", "apply", "--plan", digest, "--execute")
	f.invoke(0, "dev", "policy", "apply", "--plan", pl["plan_file"].(string), "--execute")
}

func TestPolicyMaintenanceAcrossStores(t *testing.T) {
	fake, err := fakePath(t)
	if err != nil {
		t.Fatal(err)
	}
	f := fixture{t, binary(t), t.TempDir(), fake + string(os.PathListSeparator) + os.Getenv("PATH"), "alpha"}
	state := t.TempDir()
	t.Setenv("COMPOSER_FAKE_STATE", state)
	t.Setenv("COMPOSER_FAKE_STORES", state)
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	cfg := filepath.Join(f.root, "composer.yaml")
	header := f.confirmShared("version: 2\nproject: sample\nsource: theme\nstores:\n")
	writeConfig := func(alphaRule, betaRule string) {
		put(t, cfg, header+"  alpha:\n    domain: alpha.myshopify.com\n"+alphaRule+"  beta:\n    domain: beta.myshopify.com\n"+betaRule)
	}
	writeConfig("", "")
	for _, alias := range []string{"alpha", "beta"} {
		if err := os.Mkdir(filepath.Join(state, alias), 0700); err != nil {
			t.Fatal(err)
		}
	}
	startRemoteDev(t, f, "alpha")()
	stopBeta := startRemoteDev(t, f, "beta")
	plan := func(store string, exit int) map[string]any {
		return f.invoke(exit, "--store", store, "dev", "policy", "plan", "--context", "isolated", "--add", "assets/owned.css")
	}
	blocked := plan("alpha", 3)
	if blocked["code"] != "policy_maintenance" || !strings.Contains(blocked["message"].(string), "beta/isolated") {
		t.Fatal(blocked)
	}
	stopBeta()
	stale := plan("beta", 0)["plan"].(string)
	alpha := plan("alpha", 0)
	contexts, _ := alpha["maintenance_contexts"].([]any)
	if len(contexts) != 2 || contexts[0] != "alpha/isolated" || contexts[1] != "beta/isolated" {
		t.Fatal("missing shared configuration contexts", alpha)
	}
	rule := "    remote_owned_patterns: [assets/owned.css]\n"
	writeConfig(rule, "")
	f.invoke(0, "--store", "alpha", "dev", "policy", "apply", "--plan", alpha["plan"].(string), "--execute")
	writeConfig(rule, rule) // Matches beta's frozen store edit, but alpha has since changed.
	f.invoke(0, "--store", "beta", "dev", "policy", "show", "--plan", stale)
	if r := f.invoke(3, "--store", "beta", "dev", "policy", "apply", "--plan", stale, "--execute"); r["code"] != "policy_drift" {
		t.Fatal(r)
	}
	writeConfig(rule, "")
	beta := plan("beta", 0)
	writeConfig(rule, rule)
	f.invoke(0, "--store", "beta", "dev", "policy", "apply", "--plan", beta["plan"].(string), "--execute")
	startRemoteDev(t, f, "alpha")()
	startRemoteDev(t, f, "beta")()
}

func startRemoteDev(t *testing.T, f fixture, store string) func() {
	t.Helper()
	cmd := exec.Command(f.exe, "--json", "--root", f.root, "--store", store, "dev", "--context", "isolated", "--execute")
	cmd.Env = append(os.Environ(), "PATH="+f.path, "COMPOSER_TEST_EXE="+os.Args[0])
	var out bytes.Buffer
	var log bytes.Buffer
	cmd.Stdout = &out
	stderr, err := cmd.StderrPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err = cmd.Start(); err != nil {
		t.Fatal(err)
	}
	ready := make(chan struct{}, 1)
	done := make(chan error, 1)
	go func() {
		s := bufio.NewScanner(stderr)
		for s.Scan() {
			log.WriteString(s.Text() + "\n")
			if strings.Contains(s.Text(), "Theme Editor") {
				select {
				case ready <- struct{}{}:
				default:
				}
			}
		}
		done <- cmd.Wait()
	}()
	stopped := false
	t.Cleanup(func() {
		if !stopped {
			_ = cmd.Process.Kill()
			<-done
		}
	})
	select {
	case <-ready:
	case err := <-done:
		stopped = true
		t.Fatalf("dev exited before ready %s: %v\nstdout=%s\nstderr=%s", store, err, out.String(), log.String())
	case <-time.After(15 * time.Second):
		t.Fatal("dev readiness timed out", store)
	}
	return func() {
		t.Helper()
		_ = cmd.Process.Signal(os.Interrupt)
		err := <-done
		stopped = true
		var result map[string]any
		if e, ok := err.(*exec.ExitError); !ok || e.ExitCode() != 130 || json.Unmarshal(out.Bytes(), &result) != nil {
			t.Fatalf("dev stop %s: %v\nstdout=%s\nstderr=%s", store, err, out.String(), log.String())
		}
		verifyCleanDevelopmentStop(t, f, store, result)
		f.invoke(0, "--store", store, "run", "resume", "--run", result["run_id"].(string))
	}
}
