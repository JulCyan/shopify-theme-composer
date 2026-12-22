package themeenv

import (
	"context"
	"reflect"
	"strings"
	"testing"
)

func TestGitEnvironmentRemovesRoutingAndKeepsUserConfiguration(t *testing.T) {
	forbidden := []string{"GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_PREFIX", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_REPLACE_REF_BASE", "GIT_NAMESPACE", "GIT_QUARANTINE_PATH", "GIT_SHALLOW_FILE", "GIT_GRAFT_FILE", "GIT_CEILING_DIRECTORIES", "GIT_DISCOVERY_ACROSS_FILESYSTEM", "GIT_ATTR_SOURCE", "GIT_CONFIG", "GIT_CONFIG_PARAMETERS", "GIT_CONFIG_COUNT", "GIT_CONFIG_KEY_0", "GIT_CONFIG_VALUE_0"}
	preserved := []string{"PATH=/fixture/bin", "GIT_CONFIG_GLOBAL=/fixture/global.config", "GIT_CONFIG_SYSTEM=/fixture/system.config", "GIT_CONFIG_NOSYSTEM=0", "GIT_SSH_COMMAND=fixture-ssh", "GIT_ASKPASS=fixture-askpass", "GIT_AUTHOR_NAME=Fixture Author", "GIT_COMMITTER_EMAIL=fixture@example.test", "GIT_TRACE2_EVENT=/fixture/trace"}
	input := append([]string(nil), preserved...)
	for _, name := range forbidden {
		input = append(input, name+"=foreign")
	}
	input = append(input, "git_dir=another-foreign", "GIT_NO_REPLACE_OBJECTS=0", "GIT_NO_LAZY_FETCH=0")
	before := append([]string(nil), input...)
	result := GitEnvironment(input)
	want := append(append([]string(nil), preserved...), "GIT_NO_REPLACE_OBJECTS=1", "GIT_NO_LAZY_FETCH=1")
	if !reflect.DeepEqual(result, want) {
		t.Fatalf("environment boundary = %q, want %q", result, want)
	}
	if !reflect.DeepEqual(input, before) {
		t.Fatal("caller environment mutated")
	}
	if !reflect.DeepEqual(GitEnvironment(result), result) {
		t.Fatal("environment boundary is not idempotent")
	}
}

func TestGitCommandContextUsesSanitizedEnvironment(t *testing.T) {
	t.Setenv("GIT_DIR", "/fixture/foreign.git")
	cmd := GitCommandContext(context.Background(), "-C", "/fixture/selected", "status")
	if !reflect.DeepEqual(cmd.Args, []string{"git", "--no-replace-objects", "-C", "/fixture/selected", "status"}) {
		t.Fatalf("argv: %q", cmd.Args)
	}
	for _, entry := range cmd.Env {
		if strings.HasPrefix(entry, "GIT_DIR=") {
			t.Fatal("ambient GIT_DIR reached child")
		}
	}
}
