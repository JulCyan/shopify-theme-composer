package delivery

import (
	"context"
	"errors"
	"strconv"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
)

var ErrDependency = errors.New("Connector requires Git 2.42 or newer; install or select a supported Git executable")

// ConnectorGitVersion is a local, read-only dependency check suitable for doctor.
func ConnectorGitVersion(ctx context.Context, runner process.Runner, dir string) (string, error) {
	if runner.Executable == "" {
		runner.Executable = "git"
	}
	b, e := runner.Run(ctx, process.Command{Dir: dir, Args: []string{"--no-replace-objects", "--version"}})
	if ctx.Err() != nil {
		return "", ctx.Err()
	}
	if e != nil {
		return "", ErrDependency
	}
	words := strings.Fields(string(b))
	if len(words) < 3 || words[0] != "git" || words[1] != "version" {
		return "", ErrDependency
	}
	parts := strings.Split(words[2], ".")
	if len(parts) < 2 {
		return "", ErrDependency
	}
	major, e1 := strconv.Atoi(parts[0])
	minor, e2 := strconv.Atoi(parts[1])
	if e1 != nil || e2 != nil || major < 2 || major == 2 && minor < 42 {
		return "", ErrDependency
	}
	return words[2], nil
}
func (s scope) dependency(ctx context.Context, mode string) error {
	if mode != "connector" {
		return nil
	}
	_, e := ConnectorGitVersion(ctx, s.git, s.p.RepoRoot)
	return e
}
