package artifactlineage

import (
	"bytes"
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
)

func TestGitRoutingEnvironmentCannotReadOrWriteAnotherRepository(t *testing.T) {
	local := newFixture(t)
	foreign := newFixture(t)
	foreign.writeConnected(t, "layout/theme.liquid", []byte("foreign theme\n"))
	foreign.git(t, "add", ".")
	foreign.git(t, "commit", "-m", "foreign fixture")
	expected := local.git(t, "show", "HEAD:layout/theme.liquid")
	foreignIndex, err := os.ReadFile(filepath.Join(foreign.connected, ".git/index"))
	if err != nil {
		t.Fatal(err)
	}
	t.Run("polluted subprocess", func(t *testing.T) {
		for key, value := range map[string]string{
			"GIT_DIR": filepath.Join(foreign.connected, ".git"), "GIT_WORK_TREE": foreign.connected,
			"GIT_INDEX_FILE": filepath.Join(foreign.connected, ".git/index"), "GIT_COMMON_DIR": filepath.Join(foreign.connected, ".git"),
			"GIT_OBJECT_DIRECTORY": filepath.Join(foreign.connected, ".git/objects"), "GIT_ALTERNATE_OBJECT_DIRECTORIES": filepath.Join(foreign.connected, ".git/objects"),
			"GIT_PREFIX": "foreign/", "GIT_NAMESPACE": "foreign", "GIT_REPLACE_REF_BASE": "refs/foreign/",
		} {
			t.Setenv(key, value)
		}
		got, err := gitOutput(context.Background(), local.connected, "show", "HEAD:layout/theme.liquid")
		if err != nil || got != expected {
			t.Errorf("selected repository read redirected: %q %v", got, err)
		}
		if _, err := runGitCombined(context.Background(), local.connected, "config", "--local", "composer.route-test", "selected"); err != nil {
			t.Fatal(err)
		}
	})
	if got := local.git(t, "config", "--local", "--get", "composer.route-test"); got != "selected" {
		t.Fatalf("write did not reach selected repository: %q", got)
	}
	if out, err := exec.Command("git", "-C", foreign.connected, "config", "--local", "--get", "composer.route-test").Output(); err == nil || len(out) > 0 {
		t.Fatalf("foreign config was modified: %q", out)
	}
	after, err := os.ReadFile(filepath.Join(foreign.connected, ".git/index"))
	if err != nil || !bytes.Equal(after, foreignIndex) {
		t.Fatal("foreign index changed")
	}
}

func TestMissingBlobCannotBorrowObjectsFromAmbientAlternate(t *testing.T) {
	local := newFixture(t)
	foreign := newFixture(t)
	command := exec.Command("git", "-C", foreign.connected, "hash-object", "-w", "--stdin")
	command.Stdin = strings.NewReader("foreign-only object\n")
	blob, err := command.Output()
	if err != nil {
		t.Fatal(err)
	}
	treeCommand := exec.Command("git", "-C", local.connected, "mktree", "--missing")
	treeCommand.Stdin = strings.NewReader("100644 blob " + strings.TrimSpace(string(blob)) + "\tonly.js\n")
	assets, err := treeCommand.Output()
	if err != nil {
		t.Fatal(err)
	}
	treeCommand = exec.Command("git", "-C", local.connected, "mktree")
	treeCommand.Stdin = strings.NewReader("040000 tree " + strings.TrimSpace(string(assets)) + "\tassets\n")
	tree, err := treeCommand.Output()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("GIT_ALTERNATE_OBJECT_DIRECTORIES", filepath.Join(foreign.connected, ".git/objects"))
	if files, _, err := readThemeFilesFromCommit(context.Background(), local.connected, strings.TrimSpace(string(tree))); err == nil {
		t.Fatalf("missing local blob was borrowed from ambient alternate: %+v", files)
	}
}

func TestArtifactPrivateIndexDoesNotUseAmbientConsumerIndex(t *testing.T) {
	local := newFixture(t)
	foreign := newFixture(t)
	localIndex, err := os.ReadFile(filepath.Join(local.connected, ".git/index"))
	if err != nil {
		t.Fatal(err)
	}
	foreignIndex, err := os.ReadFile(filepath.Join(foreign.connected, ".git/index"))
	if err != nil {
		t.Fatal(err)
	}
	inspection := local.inspectDist(t)
	source := local.git(t, "rev-parse", "HEAD")
	var artifact string
	t.Run("ambient index", func(t *testing.T) {
		t.Setenv("GIT_INDEX_FILE", filepath.Join(foreign.connected, ".git/index"))
		artifact, err = createArtifactCommit(context.Background(), local.connected, local.connected, inspection.Files, "", "alpha", source, inspection.SHA256, fixtureIdentity)
		if err != nil {
			t.Fatal(err)
		}
	})
	for _, item := range []struct {
		root   string
		before []byte
	}{{local.connected, localIndex}, {foreign.connected, foreignIndex}} {
		after, err := os.ReadFile(filepath.Join(item.root, ".git/index"))
		if err != nil || !bytes.Equal(after, item.before) {
			t.Fatal("artifact generation mutated a consumer index")
		}
	}
	if _, declared, err := InspectArtifact(context.Background(), local.connected, artifact); err != nil || !declared {
		t.Fatalf("private artifact index failed: declared=%t err=%v", declared, err)
	}
}

func TestGitEnvironmentPreservesConfiguredHooksAndSigning(t *testing.T) {
	local := newFixture(t)
	configuration := filepath.Join(testutil.Root(t), "global.gitconfig")
	hooks := filepath.Join(testutil.Root(t), "hooks")
	if err := os.Mkdir(hooks, 0755); err != nil {
		t.Fatal(err)
	}
	hookMarker := filepath.Join(testutil.Root(t), "hook-called")
	signerMarker := filepath.Join(testutil.Root(t), "signer-called")
	if err := os.WriteFile(filepath.Join(hooks, "pre-commit"), []byte("#!/bin/sh\nprintf called > \"$COMPOSER_TEST_HOOK_MARKER\"\n"), 0755); err != nil {
		t.Fatal(err)
	}
	signer := filepath.Join(testutil.Root(t), "fixture-signer")
	if err := os.WriteFile(signer, []byte("#!/bin/sh\nprintf called > \"$COMPOSER_TEST_SIGNER_MARKER\"\nexit 1\n"), 0755); err != nil {
		t.Fatal(err)
	}
	local.git(t, "config", "--file", configuration, "core.hooksPath", hooks)
	local.git(t, "config", "--file", configuration, "commit.gpgsign", "true")
	local.git(t, "config", "--file", configuration, "gpg.program", signer)
	local.writeConnected(t, "layout/theme.liquid", []byte("signing fixture update\n"))
	local.git(t, "add", ".")
	before := local.git(t, "rev-parse", "HEAD")
	t.Run("normal configuration", func(t *testing.T) {
		t.Setenv("GIT_CONFIG_GLOBAL", configuration)
		t.Setenv("COMPOSER_TEST_HOOK_MARKER", hookMarker)
		t.Setenv("COMPOSER_TEST_SIGNER_MARKER", signerMarker)
		if _, err := runGitCombined(context.Background(), local.connected, "commit", "-m", "signing must execute"); err == nil {
			t.Fatal("configured signing rejection was bypassed")
		}
	})
	for _, marker := range []string{hookMarker, signerMarker} {
		if _, err := os.Stat(marker); err != nil {
			t.Fatalf("configured hook or signer did not execute: %v", err)
		}
	}
	if local.git(t, "rev-parse", "HEAD") != before {
		t.Fatal("signing failure created a commit")
	}
}
