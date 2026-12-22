package project

import (
	"context"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestProjectGitIgnoresAmbientRepositoryConfiguration(t *testing.T) {
	root := t.TempDir()
	if out, err := exec.Command("git", "init", root).CombinedOutput(); err != nil {
		t.Fatalf("git init: %v: %s", err, out)
	}
	foreign := t.TempDir()
	t.Setenv("GIT_OBJECT_DIRECTORY", foreign)
	out, err := gitCommand(context.Background(), "-C", root, "rev-parse", "--path-format=absolute", "--git-path", "objects").Output()
	if err != nil {
		t.Fatal(err)
	}
	want, err := filepath.EvalSymlinks(root)
	if err != nil {
		t.Fatal(err)
	}
	want = filepath.Join(want, ".git", "objects")
	if got := strings.TrimSpace(string(out)); got != want {
		t.Fatalf("Git escaped selected project: got %q, want %q", got, want)
	}
}
