package delivery

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"os"
	"path"
	"path/filepath"
	"strconv"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
)

var ErrPushGate = errors.New("Git could not execute the Connector pre-push check; use a project worktree on an executable filesystem and retry")
var ErrConfiguredPrePush = errors.New("Connector push does not support registered configured pre-push hooks, including disabled definitions; use your approved native Git workflow for the prepared commit, then verify readback")

// Git invokes this hook after receiving the ref advertisement, before sending
// the pack or ref commands. receive-pack checks the advertised old OID again
// when locking the ref. The immutable one-line input carries the exact refspec.
const pushHook = `#!/bin/sh
set -eu
dir=${0%/*}
if test "$#" -eq 1 && test "$1" = "--composer-probe"; then
 printf '%s\n' ready > "$dir/probe"
 exit 0
fi
IFS= read -r receiver < "$dir/receiver"
IFS= read -r original < "$dir/original"
test "$#" -eq 2 && test "$1" = "$receiver" && test "$2" = "$receiver" || exit 1
cmp -s "$dir/update" - || exit 1
# Nested Git commands in the user's hook use the original configuration.
rm -f "$dir/client.config"
if test -x "$original"; then
 "$original" "$@" < "$dir/update" || exit $?
fi
printf '%s\n' approved > "$dir/approval"
`

// Only the pushing repository receives the additional hook. A local Git
// receiver may inherit command-scope config; its own receive hooks must run.
func (s scope) guardedPush(ctx context.Context, d Declaration, id string, facts *pushFacts) error {
	root, e := s.gitText(ctx, "rev-parse", "--absolute-git-dir")
	if e != nil {
		return e
	}
	original, e := s.gitText(ctx, "rev-parse", "--path-format=absolute", "--git-path", "hooks/pre-push")
	if e != nil {
		return e
	}
	if !filepath.IsAbs(root) || !filepath.IsAbs(original) || strings.ContainsAny(root+original, "\r\n") {
		return errors.New("cannot identify exact Git worktree or original pre-push hook")
	}
	rel := path.Join(s.dir(), "push-checks")
	if e = fsutil.MkdirAll(s.p.Root, rel, 0700); e != nil {
		return e
	}
	parent, e := fsutil.Resolve(s.p.Root, rel)
	if e != nil {
		return e
	}
	tmp, e := os.MkdirTemp(parent, "attempt-")
	if e != nil {
		return e
	}
	defer os.RemoveAll(tmp)
	old := d.Head
	if old == "" {
		old = strings.Repeat("0", len(id))
	}
	ref := "refs/heads/" + d.Branch
	update := fmt.Sprintf("%s %s %s %s\n", id, id, ref, old)
	for name, body := range map[string]string{"update": update, "original": original + "\n", "receiver": d.address + "\n"} {
		if e = fsutil.AtomicCreate(tmp, name, []byte(body), 0600); e != nil {
			return e
		}
	}
	if e = fsutil.AtomicCreate(tmp, "pre-push", []byte(pushHook), 0700); e != nil {
		return e
	}
	config := filepath.Join(tmp, "client.config")
	if _, e = s.gitText(ctx, "config", "--file", config, "core.hooksPath", tmp); e != nil {
		return e
	}
	// Escape Git wildmatch metacharacters to scope the include to one gitdir.
	pattern := strings.NewReplacer("\\", "\\\\", "*", "\\*", "?", "\\?", "[", "\\[").Replace(root)
	include := "includeIf.gitdir:" + pattern + ".path=" + config
	actual, e := s.gitText(ctx, "-c", include, "rev-parse", "--path-format=absolute", "--git-path", "hooks/pre-push")
	if e != nil || actual != filepath.Join(tmp, "pre-push") {
		return errors.Join(errors.New("Git did not select the per-push precondition hook"), e)
	}
	if e = s.probePushGate(ctx, include, tmp); e != nil {
		return e
	}
	facts.Attempted = true
	_, pushErr := s.gitText(ctx, "-c", include, "push", "--porcelain", "--no-follow-tags", "--recurse-submodules=no", d.address, id+":"+ref)
	facts.Acknowledged = pushErr == nil
	approval, readErr := fsutil.ReadFile(tmp, "approval")
	if readErr != nil || string(approval) != "approved\n" {
		return errors.Join(fmt.Errorf("%w: pre-push ref precondition or original hook did not approve", ErrConflict), pushErr)
	}
	return pushErr
}

// A path from rev-parse and Unix mode bits do not prove that Git can execute
// the hook (e.g. a writable noexec mount). Run the exact hook locally using
// the same repository/config/UID before issuing a push. The one-argument probe
// never calls the user's hook or creates the push's approval record.
func (s scope) probePushGate(ctx context.Context, include, tmp string) error {
	version, e := ConnectorGitVersion(ctx, s.git, s.p.Root)
	if e != nil {
		return e
	}
	parts := strings.Split(version, ".")
	major, _ := strconv.Atoi(parts[0])
	minor, _ := strconv.Atoi(parts[1])
	if major > 2 || minor >= 54 {
		if e = s.checkHookRegistry(ctx, include); e != nil {
			return e
		}
	}
	if _, e = s.gitText(ctx, "-c", include, "hook", "run", "pre-push", "--", "--composer-probe"); e != nil {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		return errors.Join(ErrPushGate, e)
	}
	ready, e := fsutil.ReadFile(tmp, "probe")
	if e != nil || string(ready) != "ready\n" {
		return ErrPushGate
	}
	return nil
}

// Native Git owns multi-value events, resets, ordering and scope. Only the
// selected traditional hook is supported. Never read users' hook commands.
func (s scope) checkHookRegistry(ctx context.Context, include string) error {
	args := []string{"LC_ALL=C", "LANGUAGE=C", s.git.Executable, "--no-replace-objects", "-c", include, "hook", "list", "-z", "--show-scope", "pre-push"}
	raw, e := (process.Runner{Executable: "env"}).Run(ctx, process.Command{Dir: s.p.Root, Args: args})
	if e != nil {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		return errors.Join(ErrPushGate, e)
	}
	const traditional = "hook from hookdir"
	if bytes.Equal(raw, []byte(traditional+"\x00")) {
		return nil
	}
	data, terminated := bytes.CutSuffix(raw, []byte{0})
	if !terminated {
		return ErrPushGate
	}
	for entry := range bytes.SplitSeq(data, []byte{0}) {
		scope, name, ok := strings.Cut(string(entry), "\t")
		if !ok || name == "" {
			continue
		}
		switch scope {
		case "system", "global", "local", "worktree", "command":
			return ErrConfiguredPrePush
		}
	}
	return ErrPushGate
}
