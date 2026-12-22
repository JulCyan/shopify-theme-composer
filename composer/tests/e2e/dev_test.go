package e2e

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/http"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/devworkflow"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
)

func TestFakeDevelopmentServer(t *testing.T) {
	port := os.Getenv("FAKE_DEV_PORT")
	if port == "" {
		return
	}
	l, e := net.Listen("tcp", "127.0.0.1:"+port)
	if e != nil {
		t.Fatal(e)
	}
	defer l.Close()
	transport := fakeNativeTransport{
		t: t, runtime: os.Getenv("FAKE_DEV_RUNTIME"), remote: os.Getenv("FAKE_DEV_REMOTE"),
		ignore: strings.Fields(os.Getenv("FAKE_DEV_IGNORE")),
	}
	transport.reconcile()
	ctx, stop := signal.NotifyContext(t.Context(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	server := &http.Server{Handler: http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = w.Write([]byte("<!doctype html><title>Neutral development preview</title>"))
	})}
	served := make(chan error, 1)
	go func() { served <- server.Serve(l) }()
	defer server.Close()
	fmt.Printf("http://%s\nhttps://%s/?preview_theme_id=%s\n", l.Addr(), os.Getenv("FAKE_DEV_DOMAIN"), os.Getenv("FAKE_DEV_THEME"))
	ticker := time.NewTicker(20 * time.Millisecond)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case err := <-served:
			if !errors.Is(err, http.ErrServerClosed) {
				t.Fatal(err)
			}
			return
		case <-ticker.C:
			transport.tick()
		}
	}
}
func runDevelopment(t *testing.T, f fixture, alias, state string) {
	t.Helper()
	args := []string{"--root", f.root, "--store", alias, "--json", "dev", "--execute", "--context", "isolated", "--backflow", "apply"}
	mode := "remote"
	if alias == "alpha" {
		mode = "local"
		l, err := net.Listen("tcp", "127.0.0.1:0")
		if err != nil {
			t.Fatal(err)
		}
		port := l.Addr().(*net.TCPAddr).Port
		l.Close()
		args = append(args, "--preview", "local", "--port", strconv.Itoa(port))
	}
	cmd := exec.Command(f.exe, args...)
	cmd.Env = append(os.Environ(), "PATH="+f.path, "COMPOSER_TEST_EXE="+os.Args[0])
	var out bytes.Buffer
	var log bytes.Buffer
	cmd.Stdout = &out
	stream, e := cmd.StderrPipe()
	if e != nil {
		t.Fatal(e)
	}
	if e = cmd.Start(); e != nil {
		t.Fatal(e)
	}
	stopped := false
	done := make(chan error, 1)
	defer func() {
		if !stopped {
			cmd.Process.Signal(os.Interrupt)
			<-done
		}
	}()
	ready := make(chan string, 1)
	applied := make(chan struct{}, 1)
	go func() {
		seenPreview := false
		s := bufio.NewScanner(stream)
		for s.Scan() {
			line := s.Text()
			log.WriteString(line + "\n")
			if strings.Contains(line, "Editor / runtime 修改已回流：config/settings_data.json → stores/"+alias+"/config/settings_data.json") {
				select {
				case applied <- struct{}{}:
				default:
				}
			}
			if strings.Contains(line, "Storefront Preview") && strings.Contains(line, "preview_theme_id=202") {
				seenPreview = true
			}
			if seenPreview && strings.Contains(line, "Theme Editor") && strings.Contains(line, "/202/editor") {
				ready <- line
			}
		}
		done <- cmd.Wait()
	}()
	select {
	case <-ready:
	case err := <-done:
		stopped = true
		t.Fatalf("dev exited before ready: %v\nstdout=%s\nstderr=%s", err, out.String(), log.String())
	case <-time.After(15 * time.Second):
		t.Fatal("未收到真实 ready 和两个链接")
	}
	name := "config/settings_data.json"
	v := `{"current":{"color":"watcher"}}`
	put(t, filepath.Join(state, "202/tree", name), v)
	select {
	case <-applied:
	case err := <-done:
		stopped = true
		t.Fatalf("dev exited before backflow: %v\nstdout=%s\nstderr=%s", err, out.String(), log.String())
	case <-time.After(15 * time.Second):
		t.Fatal("watcher 未确认回流事务")
	}
	b, err := os.ReadFile(filepath.Join(f.root, "stores", alias, name))
	if err != nil || string(b) != v {
		t.Fatalf("native Editor save did not reach its store owner: %s %v", b, err)
	}
	cmd.Process.Signal(os.Interrupt)
	e = <-done
	stopped = true
	if x, ok := e.(*exec.ExitError); !ok || x.ExitCode() != 130 {
		t.Fatalf("dev stop: %v\nstdout=%s\nstderr=%s", e, out.String(), log.String())
	}
	var result map[string]any
	if e = json.Unmarshal(out.Bytes(), &result); e != nil || result["ready"] != true || result["run"] == nil || result["preview"] != mode {
		t.Fatal(e, out.String())
	}
	verifyCleanDevelopmentStop(t, f, alias, result)
	verifyRuntimeEvidence(t, f, result["run_id"].(string), name)
	f.invoke(0, "run", "resume", "--run", result["run_id"].(string))
	v = `{"current":{"color":"stopped"}}`
	put(t, filepath.Join(state, "202/tree", name), v)
	for _, kind := range []string{"dev", "snapshot"} {
		plan := f.invoke(0, "backfill", "plan", "--origin", kind, "--context", "isolated")
		canonical := map[string]string{"dev": "active-dev", "snapshot": "dev-snapshot"}[kind]
		if plan["origin"].(map[string]any)["kind"] != canonical {
			t.Fatal(plan)
		}
		if kind == "snapshot" {
			f.invoke(0, "backfill", "apply", "--plan", plan["plan"].(string))
		}
	}
	b, _ = os.ReadFile(filepath.Join(f.root, "stores", alias, name))
	if !bytes.Contains(b, []byte("stopped")) {
		t.Fatal(string(b))
	}
	r := f.invoke(0, "target", "inspect", "--context", "isolated")
	if r["ready"] != false {
		t.Fatal(r)
	}
}

func verifyCleanDevelopmentStop(t *testing.T, f fixture, store string, result map[string]any) {
	t.Helper()
	pending, _ := result["pending_paths"].([]any)
	manifest, ok := result["run"].(map[string]any)
	if result["code"] != "interrupted" || result["ready"] != true || len(pending) != 0 || !ok || manifest["status"] != "succeeded" {
		t.Fatal("confirmed SIGINT stop did not finish successfully", result)
	}
	p, err := project.Load(f.root)
	if err != nil {
		t.Fatal(err)
	}
	run, err := runstate.Load(p, store, result["run_id"].(string))
	if err != nil {
		t.Fatal(err)
	}
	if run.Manifest.Status != runstate.Succeeded || run.Manifest.Error != "" {
		t.Fatal("successful stop was not persisted", run.Manifest.Status, run.Manifest.Error)
	}
	for _, evidence := range run.Manifest.Evidence {
		if evidence.Path == "external-failure.json" {
			t.Fatal("user SIGINT fabricated a native external failure")
		}
	}
}

func verifyRuntimeEvidence(t *testing.T, f fixture, id, name string) {
	t.Helper()
	p, err := project.Load(f.root)
	if err != nil {
		t.Fatal(err)
	}
	run, err := runstate.Load(p, f.store, id)
	if err != nil {
		t.Fatal(err)
	}
	for _, evidence := range run.Manifest.Evidence {
		if !strings.HasPrefix(evidence.Path, "runtime/") {
			continue
		}
		body, err := run.ReadEvidence(evidence.Path)
		var event devworkflow.WatchEvent
		if err != nil || json.Unmarshal(body, &event) != nil {
			t.Fatalf("runtime evidence is unreadable: %s %v", evidence.Path, err)
		}
		if event.Type == devworkflow.WatchEventRuntimeJSONApplied && event.RuntimePath == name && event.SourcePath == "stores/"+f.store+"/"+name {
			return
		}
	}
	t.Fatal("native backflow did not retain its owner evidence")
}
