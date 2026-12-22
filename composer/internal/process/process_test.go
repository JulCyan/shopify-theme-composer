//go:build darwin || linux

package process

import (
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"
)

type rejectingOutput struct{}

func (rejectingOutput) Write([]byte) (int, error) { return 0, errors.New("private-output") }

func TestFailureStartAndCollectionKeepSafeFacts(t *testing.T) {
	for _, tc := range []struct {
		name, executable, phase string
		output                  rejectingOutput
		useOutput               bool
	}{
		{name: "start", executable: filepath.Join(t.TempDir(), "private-executable"), phase: "start"},
		{name: "collect", executable: "/bin/sh", phase: "collect", useOutput: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			command := Command{Dir: t.TempDir(), Args: []string{"-c", "printf hello"}}
			if tc.useOutput {
				command.Stdout = tc.output
			}
			_, err := (Runner{Executable: tc.executable}).Run(t.Context(), command)
			var failure *Failure
			if !errors.As(err, &failure) || failure.Phase() != tc.phase || !errors.Is(err, ErrExternal) {
				t.Fatalf("failure facts missing: %v", err)
			}
			code, hasCode := failure.ExitCode()
			if hasCode != tc.useOutput || code != 0 || strings.Contains(err.Error(), "private-") {
				t.Fatalf("unsafe or misleading facts: %v", err)
			}
		})
	}
}

type readyOutput struct {
	ready chan struct{}
	once  sync.Once
}

func (w *readyOutput) Write(p []byte) (int, error) {
	w.once.Do(func() { close(w.ready) })
	return len(p), nil
}

func TestFailureDiagnosticsPreserveNativeLease(t *testing.T) {
	file := filepath.Join(t.TempDir(), "lease")
	lease, err := os.OpenFile(file, os.O_CREATE|os.O_RDWR, 0600)
	if err != nil {
		t.Fatal(err)
	}
	defer lease.Close()
	if err = syscall.Flock(int(lease.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		t.Fatal(err)
	}
	observer := &readyOutput{ready: make(chan struct{})}
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	done := make(chan error, 1)
	go func() {
		_, err := (Runner{Executable: "/bin/sh"}).Run(ctx, Command{Dir: t.TempDir(), Args: []string{"-c", `test -e /dev/fd/3 || exit 7; printf ready; exec sleep 45`}, Lease: lease, Observe: observer, Diagnose: func([]byte) error { return ErrExternal }})
		done <- err
	}()
	select {
	case <-observer.ready:
	case err := <-done:
		t.Fatalf("child failed before holding lease: %v", err)
	case <-time.After(5 * time.Second):
		t.Fatal("child startup timeout")
	}
	// Observing child stdout proves Start completed before closing the parent FD.
	if err = lease.Close(); err != nil {
		t.Fatal(err)
	}
	probe, err := os.OpenFile(file, os.O_RDWR, 0600)
	if err != nil {
		t.Fatal(err)
	}
	defer probe.Close()
	if err = syscall.Flock(int(probe.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); !errors.Is(err, syscall.EWOULDBLOCK) {
		t.Fatalf("native child lost lease: %v", err)
	}
	cancel()
	select {
	case err := <-done:
		if !errors.Is(err, context.Canceled) {
			t.Fatal(err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("child shutdown timeout")
	}
	if err = syscall.Flock(int(probe.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		t.Fatalf("lease retained after cleanup: %v", err)
	}
}

func TestFailureRetainsSafeProcessFacts(t *testing.T) {
	for _, tc := range []struct {
		name, script, phase, signal string
		code                        int
		hasCode                     bool
	}{
		{"exit", "echo private-output >&2; exit 17", "exit", "", 17, true},
		{"wait-delay", "sleep 45 & exit 0", "wait_delay", "", 0, true},
		{"signal", "kill -TERM $$", "exit", "SIGTERM", 0, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			_, err := (Runner{Executable: "/bin/sh"}).Run(t.Context(), Command{Dir: t.TempDir(), Args: []string{"-c", tc.script}})
			var facts interface {
				Phase() string
				ExitCode() (int, bool)
				Signal() string
			}
			if !errors.As(err, &facts) {
				t.Fatalf("process failure facts lost: %v", err)
			}
			code, ok := facts.ExitCode()
			if facts.Phase() != tc.phase || facts.Signal() != tc.signal || code != tc.code || ok != tc.hasCode || !errors.Is(err, ErrExternal) {
				t.Fatalf("incorrect process facts: %v", err)
			}
			if tc.phase == "wait_delay" && !errors.Is(err, exec.ErrWaitDelay) {
				t.Fatal("wait delay identity lost")
			}
			if strings.Contains(err.Error(), "private-output") {
				t.Fatal("private output leaked")
			}
		})
	}
}

func TestExplicitArgsWorkingDirectoryAndCleanEnvironment(t *testing.T) {
	dir, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	for _, key := range []string{"SHOPIFY_FLAG_STORE", "SHOPIFY_FLAG_THEME_ID", "SHOPIFY_FLAG_PUBLISH", "SHOPIFY_FLAG_ALLOW_LIVE"} {
		t.Setenv(key, "unwanted")
	}
	r := Runner{Executable: "/bin/sh"}
	out, err := r.Run(context.Background(), Command{Dir: dir, Args: []string{"-c", `pwd; printf '%s\n' "$1"; env | cut -d= -f1 | sed -n '/^SHOPIFY_FLAG_/p'`, "fake", "a b;$HOME"}})
	if err != nil || strings.TrimSpace(string(out)) != dir+"\na b;$HOME" {
		t.Fatalf("out=%q err=%v", out, err)
	}
	_, err = r.Run(context.Background(), Command{Dir: dir, Args: []string{"-c", "echo private-value >&2; echo private-value; exit 12"}})
	if err == nil || strings.Contains(err.Error(), "private-value") || !strings.Contains(err.Error(), "12") {
		t.Fatalf("unsafe failure: %v", err)
	}
}

func TestCancelReapsProcessGroup(t *testing.T) {
	dir, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	done := make(chan error, 1)
	go func() {
		_, err := (Runner{Executable: "/bin/sh"}).Run(ctx, Command{Dir: dir, Args: []string{"-c", `sleep 45 & echo $! > child; wait`}})
		done <- err
	}()
	var pid int
	for limit := time.Now().Add(4 * time.Second); time.Now().Before(limit); {
		data, _ := os.ReadFile(filepath.Join(dir, "child"))
		pid, _ = strconv.Atoi(strings.TrimSpace(string(data)))
		if pid > 0 {
			break
		}
		time.Sleep(time.Millisecond * 10)
	}
	if pid == 0 {
		t.Fatal("child did not start")
	}
	cancel()
	select {
	case err := <-done:
		if !errors.Is(err, context.Canceled) {
			t.Fatal(err)
		}
	case <-time.After(4 * time.Second):
		t.Fatal("child did not stop")
	}
	for limit := time.Now().Add(time.Second); time.Now().Before(limit); {
		if errors.Is(syscall.Kill(pid, 0), syscall.ESRCH) {
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatal("descendant still present")
}

func TestLargeOutputEnforcesBound(t *testing.T) {
	out, err := (Runner{Executable: "/bin/sh"}).Run(t.Context(), Command{Dir: t.TempDir(), Args: []string{"-c", "dd if=/dev/zero bs=1048576 count=17 2>/dev/null"}})
	if err == nil || len(out) != 0 {
		t.Fatalf("oversized output accepted (%d bytes)", len(out))
	}
}
func TestUnexpectedExitReapsDetachedFromOutput(t *testing.T) {
	dir := t.TempDir()
	_, err := (Runner{Executable: "/bin/sh"}).Run(t.Context(), Command{Dir: dir, Args: []string{"-c", `sleep 45 </dev/null >/dev/null 2>&1 & echo $! > child;exit 9`}})
	if err == nil {
		t.Fatal("unexpected success")
	}
	pid, _ := strconv.Atoi(strings.TrimSpace(string(mustPID(t, dir))))
	if pid <= 0 {
		t.Fatal("missing child pid")
	}
	defer syscall.Kill(pid, syscall.SIGKILL)
	for deadline := time.Now().Add(time.Second); time.Now().Before(deadline); {
		if errors.Is(syscall.Kill(pid, 0), syscall.ESRCH) {
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatal("orphaned process after unexpected exit")
}
func mustPID(t *testing.T, dir string) []byte {
	t.Helper()
	b, e := os.ReadFile(filepath.Join(dir, "child"))
	if e != nil {
		t.Fatal(e)
	}
	return b
}

func TestStructuredBinaryStreams(t *testing.T) {
	input := "asset\x00\xff"
	var stdout strings.Builder
	_, err := (Runner{Executable: "/bin/sh"}).Run(t.Context(), Command{Dir: t.TempDir(), Args: []string{"-c", "cat; echo diagnostic >&2"}, Stdin: strings.NewReader(input), Stdout: &stdout})
	if err != nil || stdout.String() != input {
		t.Fatalf("binary stdout %q err=%v", stdout.String(), err)
	}
}
