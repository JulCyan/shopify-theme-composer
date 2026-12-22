//go:build darwin || linux

package shopify

import (
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
)

func TestSessionLeaseSurvivesSupervisor(t *testing.T) {
	if root := os.Getenv("COMPOSER_SESSION_PARENT"); root != "" {
		p, e := project.Load(root)
		if e != nil {
			t.Fatal(e)
		}
		l, e := runstate.AcquireTargetLease(p, "alpha", "context", "42")
		if e != nil {
			t.Fatal(e)
		}
		defer l.Close()
		c := Client{Runner: process.Runner{Executable: os.Getenv("COMPOSER_SESSION_EXE")}}
		_, e = c.execute(t.Context(), store, "push", process.Command{Lease: l})
		if e != nil {
			t.Fatal(e)
		}
		return
	}
	p, e := project.Init(project.InitOptions{Root: t.TempDir()})
	if e != nil {
		t.Fatal(e)
	}
	work := t.TempDir()
	t.Setenv("COMPOSER_SESSION_FAKE", work)
	bin := filepath.Join(work, "fake")
	script := "#!/usr/bin/env python3\n" + `import os, pathlib, sys, time
root=pathlib.Path(os.environ["COMPOSER_SESSION_FAKE"])
def open_fd(fd):
    try:
        os.fstat(fd)
        return True
    except OSError:
        return False
(root / "fds").write_text(str((open_fd(3),open_fd(4))))
until=time.monotonic()+12
while not (root / "release").exists() and time.monotonic()<until:
    time.sleep(.02)
`
	if e = os.WriteFile(bin, []byte(script), 0700); e != nil {
		t.Fatal(e)
	}
	cmd := exec.Command(os.Args[0], "-test.run=^TestSessionLeaseSurvivesSupervisor$")
	cmd.Env = append(os.Environ(), "COMPOSER_SESSION_PARENT="+p.Root, "COMPOSER_SESSION_EXE="+bin, "HOME="+t.TempDir(), "XDG_CACHE_HOME="+t.TempDir(), "TMPDIR="+t.TempDir())
	if e = cmd.Start(); e != nil {
		t.Fatal(e)
	}
	t.Cleanup(func() { _ = os.WriteFile(filepath.Join(work, "release"), nil, 0600); _ = cmd.Process.Kill() })
	var fds []byte
	for limit := time.Now().Add(5 * time.Second); time.Now().Before(limit); {
		fds, _ = os.ReadFile(filepath.Join(work, "fds"))
		if len(fds) > 0 {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	_ = cmd.Process.Kill()
	_ = cmd.Wait()
	if string(fds) != "(True, True)" {
		t.Fatal("writer did not inherit both descriptors", string(fds))
	}
	if l, e := runstate.AcquireTargetLease(p, "alpha", "second", "42"); !errors.Is(e, runstate.ErrLocked) {
		if e == nil {
			l.Close()
		}
		t.Fatal("orphan lost FD3", e)
	}
	// Another Composer executable, alias and store must share this user's lock.
	other := fake(t, `echo called >> "$COMPOSER_SESSION_FAKE/other";echo '[]'`)
	st := project.Store{Domain: "beta.myshopify.com", AuthAlias: "second"}
	ctx, cancel := context.WithTimeout(t.Context(), 160*time.Millisecond)
	defer cancel()
	if _, e = other.List(ctx, st, "other"); !errors.Is(e, context.DeadlineExceeded) {
		t.Fatal("competing read did not wait or cancel", e)
	}
	if b, _ := os.ReadFile(filepath.Join(work, "other")); len(b) > 0 {
		t.Fatal("waiter executed")
	}
	localCtx, finish := context.WithTimeout(t.Context(), 2*time.Second)
	defer finish()
	if _, err := other.execute(localCtx, project.Store{}, "check", process.Command{}); err != nil {
		t.Fatalf("local check blocked behind CLI session: %v", err)
	}
	if e = os.WriteFile(filepath.Join(work, "release"), nil, 0600); e != nil {
		t.Fatal(e)
	}
	ctx2, end := context.WithTimeout(t.Context(), 3*time.Second)
	defer end()
	if _, e = other.List(ctx2, st, "other"); e != nil {
		t.Fatal(e)
	}
	l, e := runstate.AcquireTargetLease(p, "alpha", "second", "42")
	if e != nil {
		t.Fatal(e)
	}
	l.Close()
	// With no physical target lease FD3 stays empty and FD4 remains the session lock.
	if _, e = (Client{Runner: process.Runner{Executable: bin}}).execute(ctx2, store, "info", process.Command{}); e != nil {
		t.Fatal(e)
	}
	fds, _ = os.ReadFile(filepath.Join(work, "fds"))
	if strings.TrimSpace(string(fds)) != "(False, True)" {
		t.Fatal("read descriptors", string(fds))
	}
}
