package delivery

import (
	"bytes"
	"context"
	"crypto/sha1"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"hash"
	"io/fs"
	"net/url"
	"os"
	"path/filepath"
	"strconv"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func oid(v string) bool {
	if len(v) != 40 && len(v) != 64 {
		return false
	}
	_, e := hex.DecodeString(v)
	return e == nil && v == strings.ToLower(v)
}
func (s scope) command(ctx context.Context, dir string, args ...string) ([]byte, error) {
	return s.git.Run(ctx, process.Command{Dir: dir, Args: append([]string{"--no-replace-objects"}, args...)})
}
func (s scope) gitText(ctx context.Context, args ...string) (string, error) {
	b, e := s.command(ctx, s.p.RepoRoot, args...)
	return strings.TrimSpace(string(b)), e
}
func (s scope) binding(ctx context.Context) (Declaration, error) {
	// Git hook callers may inherit an index or repository outside this worktree.
	// Refuse those overrides before resolving any object or preparing a commit.
	for _, key := range []string{"GIT_DIR", "GIT_COMMON_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_NAMESPACE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_SHALLOW_FILE", "GIT_GRAFT_FILE"} {
		if _, ok := os.LookupEnv(key); ok {
			return Declaration{}, fmt.Errorf("unset %s before running Connector in the project worktree", key)
		}
	}
	c := s.store.Connector
	if c == nil {
		return Declaration{}, errors.New("missing connector declaration")
	}
	d := Declaration{Remote: c.Remote, Branch: c.Branch}
	root, e := s.gitText(ctx, "rev-parse", "--show-toplevel")
	if e != nil {
		return d, e
	}
	root, e = fsutil.Absolute(root)
	if e != nil || root != s.p.RepoRoot {
		return d, errors.New("connector requires the configured Git worktree")
	}
	ref, e := s.gitText(ctx, "symbolic-ref", "HEAD")
	if e != nil {
		return d, e
	}
	var ok bool
	d.SourceBranch, ok = strings.CutPrefix(ref, "refs/heads/")
	if !ok {
		return d, errors.New("Git HEAD must identify the source branch")
	}
	if d.SourceBranch == d.Branch {
		return d, fmt.Errorf("%w: source and artifact branches must differ", ErrConflict)
	}
	// The source branch can track a differently named remote branch.
	upstream, e := s.gitText(ctx, "for-each-ref", "--format=%(upstream:remotename) %(upstream:remoteref)", "refs/heads/"+d.SourceBranch)
	if e != nil {
		return d, e
	}
	if upstream == d.Remote+" refs/heads/"+d.Branch {
		return d, fmt.Errorf("%w: artifact is the source upstream", ErrConflict)
	}
	raw, e := s.command(ctx, s.p.RepoRoot, "remote", "get-url", "--push", "--all", d.Remote)
	if e != nil {
		return d, e
	}
	push, ok := strings.CutSuffix(string(raw), "\n")
	if !ok {
		return d, errors.New("incomplete Git receiver address")
	}
	d.address, e = gitAddress(s.p.RepoRoot, push)
	if e != nil {
		return d, e
	}
	// Resolve the concrete argument exactly as Git will use it. A named
	// remote's explicit pushurl bypasses pushInsteadOf, while a literal URL
	// passed again to push does not. -n is essential: no transport is opened.
	if e = s.checkTransport(ctx, d.address); e != nil {
		return d, e
	}
	d.Endpoint = fsutil.Hash([]byte(d.address))
	return d, nil
}

func (s scope) checkTransport(ctx context.Context, address string) error {
	// remote show -n supports literal addresses as well as named remotes.
	// Pin only this read-only diagnostic's locale for its two output labels.
	args := []string{"LC_ALL=C", "LANGUAGE=C", s.git.Executable, "--no-replace-objects", "remote", "show", "-n", "--", address}
	raw, e := (process.Runner{Executable: "env"}).Run(ctx, process.Command{Dir: s.p.RepoRoot, Args: args})
	if e != nil {
		return e
	}
	var fetch, push []string
	for _, line := range strings.Split(string(raw), "\n") {
		if v, ok := strings.CutPrefix(line, "  Fetch URL: "); ok {
			fetch = append(fetch, v)
		}
		if v, ok := strings.CutPrefix(line, "  Push  URL: "); ok {
			push = append(push, v)
		}
	}
	if len(fetch) != 1 || len(push) != 1 || fetch[0] != address || push[0] != address {
		return fmt.Errorf("%w: Git URL rewriting changes the frozen Connector receiver", ErrConflict)
	}
	return nil
}

// Select a single concrete transport address rather than passing a mutable remote
// alias to a later Git child. Credentials, URL queries and helper commands are
// excluded from process arguments; Git's configured credential helper still works.
func gitAddress(root, raw string) (string, error) {
	bad := errors.New("connector requires one explicit Git receiver without embedded credentials or URL parameters")
	if raw == "" || strings.ContainsAny(raw, "\r\n\x00?#") || strings.HasPrefix(raw, "-") || strings.Contains(raw, "::") {
		return "", bad
	}
	if strings.Contains(raw, "://") {
		u, e := url.Parse(raw)
		if e != nil {
			return "", bad
		}
		switch u.Scheme {
		case "ssh":
			if u.User != nil {
				if _, ok := u.User.Password(); ok {
					return "", bad
				}
			}
		case "https", "http":
			if u.User != nil {
				return "", bad
			}
		case "file":
			if u.User != nil || u.Host != "" && u.Host != "localhost" || !filepath.IsAbs(u.Path) {
				return "", bad
			}
			return fsutil.Absolute(u.Path)
		default:
			return "", bad
		}
		if u.Host == "" {
			return "", bad
		}
		return raw, nil
	}
	if prefix, _, ok := strings.Cut(raw, ":"); ok && !strings.Contains(prefix, "/") {
		return raw, nil
	}
	if !filepath.IsAbs(raw) {
		raw = filepath.Join(root, raw)
	}
	return fsutil.Absolute(raw)
}
func (s scope) remoteHead(ctx context.Context, d Declaration) (string, error) {
	ref := "refs/heads/" + d.Branch
	v, e := s.gitText(ctx, "ls-remote", "--heads", d.address, ref)
	if e != nil || v == "" {
		return "", e
	}
	id, r, ok := strings.Cut(v, "\t")
	if !ok || !oid(id) || r != ref {
		return "", errors.New("unexpected Git remote branch response")
	}
	return id, nil
}
func (s scope) localHead(ctx context.Context, d Declaration) (string, error) {
	ref := "refs/heads/" + d.Branch
	v, e := s.gitText(ctx, "for-each-ref", "--format=%(objectname)%09%(refname)", ref)
	if e != nil || v == "" {
		return "", e
	}
	id, r, ok := strings.Cut(v, "\t")
	if !ok || !oid(id) || r != ref {
		return "", errors.New("ambiguous local artifact branch")
	}
	return id, nil
}
func (s scope) boundHead(ctx context.Context, p DeploymentPlan) (string, error) {
	d, e := s.boundBinding(ctx, p)
	if e != nil {
		return "", e
	}
	return s.remoteHead(ctx, d)
}
func (s scope) boundBinding(ctx context.Context, p DeploymentPlan) (Declaration, error) {
	if p.Connector == nil {
		return Declaration{}, ErrConflict
	}
	d, e := s.binding(ctx)
	if e != nil {
		return Declaration{}, e
	}
	want := p.Connector
	if d.Remote != want.Remote || d.Endpoint != want.Endpoint || d.Branch != want.Branch || d.SourceBranch != want.SourceBranch {
		return Declaration{}, fmt.Errorf("%w: Git binding changed", ErrConflict)
	}
	return d, nil
}
func (s scope) fetchHead(ctx context.Context, d Declaration) error {
	if !oid(d.Head) {
		return errors.New("invalid remote commit")
	}
	// Fetch the advertised commit only if the repository lacks it. No history
	// traversal, checkout, tracking-ref update, or FETCH_HEAD mutation is needed.
	if _, e := s.gitText(ctx, "cat-file", "-e", d.Head+"^{commit}"); e == nil {
		return nil
	}
	_, e := s.gitText(ctx, "fetch", "--no-tags", "--no-recurse-submodules", "--no-write-fetch-head", d.address, d.Head)
	return e
}

// Planning needs only the observed endpoint. A cold plan uses an isolated
// shallow object store; it never makes the user's source repository shallow.
func (s scope) endpointTree(ctx context.Context, d Declaration) (theme.Tree, error) {
	if _, e := s.gitText(ctx, "cat-file", "-e", d.Head+"^{commit}"); e == nil {
		return s.readTree(ctx, d.Head)
	}
	tmp, e := os.MkdirTemp("", "composer-endpoint-")
	if e != nil {
		return nil, e
	}
	defer os.RemoveAll(tmp)
	format := "sha1"
	if len(d.Head) == 64 {
		format = "sha256"
	}
	if _, e = s.gitText(ctx, "init", "--bare", "--object-format="+format, tmp); e != nil {
		return nil, e
	}
	args := []string{"--git-dir=" + tmp}
	// Let Git apply the project's own transport and authentication configuration.
	// Composer reads only the paths returned by rev-parse.
	for _, key := range []string{"config", "config.worktree"} {
		config, e := s.gitText(ctx, "rev-parse", "--path-format=absolute", "--git-path", key)
		if e != nil {
			return nil, e
		}
		if _, e = os.Stat(config); errors.Is(e, fs.ErrNotExist) {
			continue
		} else if e != nil {
			return nil, e
		}
		args = append(args, "-c", "include.path="+config)
	}
	args = append(args, "-c", "core.bare=true", "fetch", "--depth=1", "--no-tags", "--no-recurse-submodules", "--no-write-fetch-head", d.address, d.Head)
	if _, e = s.gitText(ctx, args...); e != nil {
		return nil, e
	}
	isolated := s
	isolated.p.RepoRoot = tmp
	return isolated.readTree(ctx, d.Head)
}

type blob struct {
	path, id string
	size     int
}

func (s scope) readTree(ctx context.Context, id string) (theme.Tree, error) {
	if !oid(id) {
		return nil, errors.New("Git tree requires full commit ID")
	}
	kind, e := s.gitText(ctx, "cat-file", "-t", id)
	if e != nil || kind != "commit" {
		return nil, errors.Join(errors.New("Git history endpoint is not a commit"), e)
	}
	list, e := s.command(ctx, s.p.RepoRoot, "ls-tree", "-rlz", id)
	if e != nil {
		return nil, e
	}
	result := theme.Tree{}
	entries := []blob{}
	for _, row := range bytes.Split(list, []byte{0}) {
		if len(row) == 0 {
			continue
		}
		meta, name, ok := strings.Cut(string(row), "\t")
		v := strings.Fields(meta)
		if !ok || len(v) != 4 || !theme.IsThemePath(name) || v[1] != "blob" || !oid(v[2]) {
			return nil, errors.New("artifact branch contains non-theme or invalid entries")
		}
		var mode fs.FileMode
		switch v[0] {
		case "100644":
			mode = 0644
		case "100755":
			mode = 0755
		default:
			return nil, errors.New("non-regular Git entry")
		}
		size, e := strconv.Atoi(v[3])
		if e != nil || size < 0 {
			return nil, errors.New("invalid Git blob size")
		}
		result[name] = theme.File{Mode: mode, Owner: theme.OwnerSource, SourcePath: name}
		entries = append(entries, blob{path: name, id: v[2], size: size})
	}
	if e := theme.ValidateTree(result); e != nil {
		return nil, e
	}
	for len(entries) > 0 {
		n, size := 1, entries[0].size
		for n < len(entries) && size < 8<<20 && entries[n].size <= 8<<20-size {
			size += entries[n].size
			n++
		}
		if e = s.readBatch(ctx, entries[:n], result); e != nil {
			return nil, e
		}
		entries = entries[n:]
	}
	return result, nil
}

// Bound binary stdout by the exact advertised payload sizes and protocol headers.
// Large individual assets are streamed separately from diagnostics.
type boundedBatch struct {
	data      bytes.Buffer
	remaining int
}

func (b *boundedBatch) Write(p []byte) (int, error) {
	if len(p) > b.remaining {
		return 0, errors.New("Git batch exceeded declared size")
	}
	b.remaining -= len(p)
	return b.data.Write(p)
}
func (s scope) readBatch(ctx context.Context, entries []blob, t theme.Tree) error {
	var input strings.Builder
	out := boundedBatch{}
	for _, b := range entries {
		input.WriteString(b.id + "\n")
		out.remaining += b.size + len(b.id) + 32
	}
	_, e := s.git.Run(ctx, process.Command{Dir: s.p.RepoRoot, Args: []string{"--no-replace-objects", "cat-file", "--batch"}, Stdin: strings.NewReader(input.String()), Stdout: &out})
	if e != nil {
		return e
	}
	for _, v := range entries {
		header, e := out.data.ReadString('\n')
		if e != nil || header != fmt.Sprintf("%s blob %d\n", v.id, v.size) || out.data.Len() <= v.size {
			return errors.New("unexpected Git batch object")
		}
		f := t[v.path]
		f.Bytes = out.data.Next(v.size)
		var h hash.Hash = sha1.New()
		if len(v.id) == 64 {
			h = sha256.New()
		}
		fmt.Fprintf(h, "blob %d\x00", len(f.Bytes))
		h.Write(f.Bytes)
		if hex.EncodeToString(h.Sum(nil)) != v.id {
			return errors.New("Git blob digest differs")
		}
		c, _ := out.data.ReadByte()
		if c != '\n' {
			return errors.New("invalid Git batch separator")
		}
		t[v.path] = f
	}
	if out.data.Len() != 0 {
		return errors.New("unexpected trailing Git objects")
	}
	return nil
}
func (s scope) connector(ctx context.Context, final, remote, base theme.Tree, pl *DeploymentPlan) (*Declaration, error) {
	d, e := s.binding(ctx)
	if e != nil {
		return nil, e
	}
	d.SourceCommit, e = s.gitText(ctx, "rev-parse", "--verify", "HEAD")
	if e != nil || !oid(d.SourceCommit) {
		return nil, errors.Join(fmt.Errorf("%w: Connector requires a committed source branch", ErrConflict), e)
	}
	if len(d.SourceCommit) != 40 {
		return nil, fmt.Errorf("%w: Connector lineage requires a SHA-1 Git repository", ErrDependency)
	}
	d.Head, e = s.remoteHead(ctx, d)
	if e != nil {
		return nil, e
	}
	d.LocalHead, e = s.localHead(ctx, d)
	if e != nil {
		return nil, e
	}
	if d.Head != "" {
		tree, e := s.endpointTree(ctx, d)
		if e != nil {
			return nil, e
		}
		pl.GitBaseline = freeze(tree)
		// Unreviewed edits on Git may precede Shopify propagation. Do not overwrite
		// new branch-only paths, or edited managed paths, based on Shopify alone.
		choices := map[string]bool{}
		for _, k := range pl.TakeLocal {
			choices[k] = true
		}
		all := map[string]bool{}
		for k := range tree {
			all[k] = true
		}
		for k := range remote {
			all[k] = true
		}
		var prior *DeploymentPlan
		for k := range all {
			g, hasGit := tree[k]
			f, hasFinal := final[k]
			if s.policy.Match(k) && !same(tree, remote, k) {
				return nil, fmt.Errorf("%w: remote-owned receiver path differs from observed theme at %q", ErrConflict, k)
			}
			if hasGit && hasFinal && f.Owner == theme.OwnerRemote {
				// Shopify owns these bytes and has no permission bits. Preserve the
				// actual immutable Git mode from this exact branch head.
				f.Mode = g.Mode
				final[k] = f
			}
			checkDelete := hasGit && !hasFinal
			checkChange := hasGit && hasFinal && g.Mode != f.Mode && !choices[k]
			if checkDelete || checkChange {
				if prior == nil && pl.Baseline != "" {
					v, e := (Service{Project: s.p}).LoadPlan(s.alias, pl.Baseline)
					if e != nil {
						return nil, e
					}
					prior = &v
				}
				bound := prior != nil && prior.Connector != nil && prior.Connector.Endpoint == d.Endpoint && prior.Connector.Branch == d.Branch
				if !bound || prior.FinalTree[k].Mode != g.Mode {
					return nil, fmt.Errorf("%w: connector mode differs at %q", ErrConflict, k)
				}
			}
			if same(tree, remote, k) || same(tree, final, k) || same(tree, base, k) || choices[k] {
				continue
			}
			return nil, fmt.Errorf("%w: connector artifact differs at %q", ErrConflict, k)
		}
	} else {
		for name := range remote {
			if s.policy.Match(name) {
				return nil, fmt.Errorf("%w: initialize the Connector receiver without losing remote-owned path %q", ErrConflict, name)
			}
		}
	}
	d.address = ""
	return &d, nil
}

type pushFacts struct{ Attempted, Acknowledged, Verified bool }

func (s scope) push(ctx context.Context, p DeploymentPlan, id string) (pushFacts, error) {
	var facts pushFacts
	d, e := s.boundBinding(ctx, p)
	if e != nil {
		return facts, e
	}
	head, e := s.remoteHead(ctx, d)
	if e != nil {
		return facts, e
	}
	if head != p.Connector.Head {
		return facts, ErrConflict
	}
	if head != id {
		d.Head = head
		pushErr := s.guardedPush(ctx, d, id, &facts)
		actual, readErr := s.boundHead(ctx, p)
		facts.Verified = readErr == nil && actual == id
		if pushErr != nil || !facts.Verified {
			return facts, errors.Join(ErrConflict, pushErr, readErr)
		}
	}
	facts.Verified = true
	return facts, nil
}
