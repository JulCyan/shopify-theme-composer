//go:build linux

package delivery

import (
	"errors"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
)

func TestNoexecGateStopsBeforePush(t *testing.T) {
	dir, e := os.MkdirTemp("/dev/shm", "composer-noexec-")
	if e != nil {
		t.Skip("no writable /dev/shm", e)
	}
	defer os.RemoveAll(dir)
	// Establish the actual execution policy using an innocent executable.
	probe := filepath.Join(dir, "probe")
	if e = os.WriteFile(probe, []byte("#!/bin/sh\nexit 0\n"), 0700); e != nil {
		t.Fatal(e)
	}
	if e = exec.Command(probe).Run(); e == nil {
		t.Skip("/dev/shm permits execution")
	} else if !errors.Is(e, fs.ErrPermission) {
		t.Fatal(e)
	}
	svc, _, bare := repository(t)
	wt := filepath.Join(dir, "source")
	gitTest(t, svc.Project.Root, "worktree", "add", "-q", "-b", "secondary", wt, "HEAD")
	svc.Project, e = project.Load(wt)
	if e != nil {
		t.Fatal(e)
	}
	log := filepath.Join(t.TempDir(), "called")
	t.Setenv("COMPOSER_FIXTURE_LOG", log)
	// Even in RED, refuse the write in the test adapter. Any push invocation is a failure.
	bin := filepath.Join(t.TempDir(), "git")
	script := `#!/bin/sh
case " $* " in *" push "*) printf called > "$COMPOSER_FIXTURE_LOG";exit 9;; esac
exec git "$@"
`
	if e = os.WriteFile(bin, []byte(script), 0755); e != nil {
		t.Fatal(e)
	}
	svc.Git.Executable = bin
	s, e := svc.scope("alpha", "")
	if e != nil {
		t.Fatal(e)
	}
	d, e := s.binding(t.Context())
	if e != nil {
		t.Fatal(e)
	}
	id := gitTest(t, wt, "rev-parse", "HEAD")
	facts, e := s.push(t.Context(), DeploymentPlan{Connector: &d}, id)
	if _, err := os.Stat(log); !errors.Is(err, fs.ErrNotExist) || facts.Attempted {
		t.Fatal("issued push with an unexecutable gate")
	}
	if !errors.Is(e, ErrPushGate) || !strings.Contains(e.Error(), "executable filesystem") || facts.Acknowledged || facts.Verified {
		t.Fatalf("wrong noexec diagnosis: %+v %v", facts, e)
	}
	if gitTest(t, bare, "for-each-ref", "refs/heads/artifact") != "" {
		t.Fatal("receiver changed")
	}
}
