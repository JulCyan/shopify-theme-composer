package themeenv

import (
	"context"
	"os"
	"os/exec"
	"strings"
)

// GitEnvironment binds a child to the repository selected by its explicit argv.
// Ambient repository, index, object and history routing cannot replace that
// selection. Normal Git config files, hooks, signing, transport and author
// settings remain in effect; no global/system configuration is disabled.
func GitEnvironment(base []string) []string {
	result := make([]string, 0, len(base)+2)
	for _, entry := range base {
		key, _, _ := strings.Cut(entry, "=")
		key = strings.ToUpper(key)
		if gitRoutingVariable(key) {
			continue
		}
		result = append(result, entry)
	}
	return append(result, "GIT_NO_REPLACE_OBJECTS=1", "GIT_NO_LAZY_FETCH=1")
}

func gitRoutingVariable(key string) bool {
	switch key {
	case "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_PREFIX",
		"GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_REPLACE_REF_BASE",
		"GIT_NAMESPACE", "GIT_QUARANTINE_PATH", "GIT_SHALLOW_FILE", "GIT_GRAFT_FILE",
		"GIT_CEILING_DIRECTORIES", "GIT_DISCOVERY_ACROSS_FILESYSTEM", "GIT_ATTR_SOURCE",
		"GIT_CONFIG", "GIT_CONFIG_PARAMETERS", "GIT_CONFIG_COUNT",
		"GIT_NO_REPLACE_OBJECTS", "GIT_NO_LAZY_FETCH":
		return true
	}
	return strings.HasPrefix(key, "GIT_CONFIG_KEY_") || strings.HasPrefix(key, "GIT_CONFIG_VALUE_")
}

// GitCommandContext is the common Git constructor for workflow consumers. A
// caller-owned private index must be appended only after this boundary, never
// recovered from inherited environment entries.
func GitCommandContext(ctx context.Context, args ...string) *exec.Cmd {
	commandArgs := append([]string(nil), args...)
	if len(commandArgs) == 0 || commandArgs[0] != "--no-replace-objects" {
		commandArgs = append([]string{"--no-replace-objects"}, commandArgs...)
	}
	command := exec.CommandContext(ctx, "git", commandArgs...)
	command.Env = GitEnvironment(os.Environ())
	return command
}
