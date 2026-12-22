package delivery

import (
	"bytes"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
)

func gitTest(t *testing.T, dir string, args ...string) string {
	t.Helper()
	c := exec.Command("git", args...)
	c.Dir = dir
	b, e := c.CombinedOutput()
	if e != nil {
		t.Fatalf("git %s: %s %v", args[0], b, e)
	}
	return strings.TrimSpace(string(b))
}
func repository(t *testing.T) (Service, *fakeShop, string) {
	t.Helper()
	svc, f := fixture(t, &project.Connector{Remote: "origin", Branch: "artifact", ThemeID: "55"})
	d := svc.Project.Root
	gitTest(t, d, "init", "-q", "-b", "source")
	gitTest(t, d, "config", "user.name", "Composer Test")
	gitTest(t, d, "config", "user.email", "composer@example.com")
	gitTest(t, d, "add", ".")
	gitTest(t, d, "commit", "-qm", "initial")
	bare := filepath.Join(t.TempDir(), "sample.git")
	gitTest(t, d, "init", "-q", "--bare", bare)
	gitTest(t, d, "remote", "add", "origin", bare)
	return svc, f, bare
}
func TestConnectorPreparePushReadbackAndHistory(t *testing.T) {
	svc, s, bare := repository(t)
	ctx := t.Context()
	o := Options{Mode: "connector"}
	p, e := svc.Plan(ctx, o)
	if e != nil {
		t.Fatal(e)
	}
	r, e := svc.Apply(ctx, p, Authorization{Execute: true})
	if e != nil || r.Verified || r.GitVerified || !r.Declared || r.Prepared == "" {
		t.Fatalf("%+v %v", r, e)
	}
	if got := gitTest(t, svc.Project.Root, "ls-tree", "--name-only", "-r", r.Prepared); got != "assets/a.txt\nconfig/settings_schema.json\nlayout/theme.liquid" {
		t.Fatalf("artifact contains %s", got)
	}
	if got := gitTest(t, bare, "for-each-ref", "refs/heads/artifact"); got != "" {
		t.Fatal("prepare pushed")
	}
	r, e = svc.Apply(ctx, p, Authorization{Execute: true, Push: true})
	if e == nil || !r.GitVerified || r.Verified || s.writes != 0 {
		t.Fatalf("%+v %v", r, e)
	}
	s.remote = p.FinalTree.tree()
	r, e = svc.Resume(ctx, "alpha", r.Run.ID, Authorization{})
	if e != nil || !r.Verified {
		t.Fatalf("%+v %v", r, e)
	}
	base := r.Prepared
	p, e = svc.Plan(ctx, o)
	if e != nil {
		t.Fatal(e)
	}
	r, e = svc.Apply(ctx, p, Authorization{Execute: true, Push: true})
	if e != nil || r.Prepared != base || !r.Verified {
		t.Fatalf("noop %+v %v", r, e)
	}
	edit := t.TempDir()
	gitTest(t, edit, "clone", "--quiet", "-b", "artifact", bare, ".")
	gitTest(t, edit, "config", "user.name", "shopify[bot]")
	gitTest(t, edit, "config", "user.email", "79544226+shopify[bot]@users.noreply.github.com")
	if e = os.MkdirAll(filepath.Join(edit, "templates"), 0755); e != nil {
		t.Fatal(e)
	}
	if e = os.WriteFile(filepath.Join(edit, "templates/index.json"), []byte(`{"sections":{},"order":[]}`), 0644); e != nil {
		t.Fatal(e)
	}
	p, e = svc.Plan(ctx, o)
	if e != nil {
		t.Fatal(e)
	}
	gitTest(t, edit, "add", ".")
	gitTest(t, edit, "commit", "-qm", "editor")
	gitTest(t, edit, "push", "origin", "HEAD:refs/heads/artifact")
	if _, e = svc.Apply(ctx, p, Authorization{Execute: true, Push: true}); e == nil {
		t.Fatal("concurrent head accepted")
	}
	head := gitTest(t, edit, "rev-parse", "HEAD")
	plan, e := svc.HistoryPlan(ctx, o, base, head)
	if e != nil {
		t.Fatal(e)
	}
	result, e := svc.HistoryApply(ctx, o, plan)
	if e != nil || result.Accepted != 1 {
		t.Fatalf("%+v %v", result, e)
	}
	s.remote["templates/index.json"] = file(`{"sections":{},"order":[]}`)
	put(t, svc.Project, "assets/a.txt", "next")
	gitTest(t, svc.Project.Root, "add", "--", "theme/assets/a.txt", "stores/alpha/templates/index.json")
	gitTest(t, svc.Project.Root, "commit", "-qm", "commit Composer inputs after backfill")
	o.TakeLocal = []string{"templates/index.json"}
	p, e = svc.Plan(ctx, o)
	if e != nil {
		t.Fatal(e)
	}
	r, e = svc.Apply(ctx, p, Authorization{Execute: true, Push: true})
	if !r.GitVerified || e == nil {
		t.Fatalf("post-backfill delivery failed: %+v %v", r, e)
	}
	if got := strings.Fields(gitTest(t, bare, "show", "-s", "--format=%P", r.Prepared)); len(got) != 2 || got[0] != head ||
		r.Lineage == nil || got[1] != r.Lineage.ArtifactCommit {
		t.Fatal("missing exact receiver or independent artifact parent", got)
	}
	s.remote = p.FinalTree.tree()
	put(t, svc.Project, "assets/a.txt", "new draft during Connector readback")
	r, e = svc.Resume(ctx, "alpha", r.Run.ID, Authorization{})
	if e != nil || !r.Verified || !r.GitVerified || !r.SourceDrift || s.writes != 0 {
		t.Fatal(r, e)
	}
	if _, e = svc.HistoryApply(ctx, o, plan); e == nil {
		t.Fatal("historical plan accepted after observed head changed")
	}
}
func TestConnectorHistoryCost(t *testing.T) {
	for _, n := range []int{0, 100, 1000} {
		t.Run(fmt.Sprint(n), func(t *testing.T) {
			svc, s, bare := repository(t)
			ctx := t.Context()
			if n > 0 {
				var stream bytes.Buffer
				for i := 1; i <= n; i++ {
					fmt.Fprintf(&stream, "commit refs/heads/artifact\nmark :%d\ncommitter Composer <composer@example.com> %d +0000\ndata 5\ntheme\n", i, 1000000000+i)
					if i > 1 {
						fmt.Fprintf(&stream, "from :%d\n", i-1)
					}
					value := fmt.Sprintf("old-%d", i)
					if i == n {
						value = "source"
					}
					fmt.Fprintf(&stream, "M 100644 inline assets/a.txt\ndata %d\n%s\n\n", len(value), value)
				}
				c := exec.Command("git", "fast-import", "--quiet")
				c.Dir = bare
				c.Stdin = &stream
				if b, e := c.CombinedOutput(); e != nil {
					t.Fatalf("import %s %v", b, e)
				}
				s.remote["assets/a.txt"] = file("source")
			}
			log := filepath.Join(t.TempDir(), "argv")
			bin := filepath.Join(t.TempDir(), "git-log")
			if e := os.WriteFile(bin, []byte("#!/bin/sh\necho \"$2\" >> \"$COMPOSER_TEST_LOG\"\nexec git \"$@\"\n"), 0755); e != nil {
				t.Fatal(e)
			}
			t.Setenv("COMPOSER_TEST_LOG", log)
			svc.Git.Executable = bin
			var cursor int
			previousObjectCount, previousKiB := objectUsage(t, svc.Project.Root)
			record := func(phase string) {
				t.Helper()
				data, e := os.ReadFile(log)
				if e != nil {
					t.Fatal(e)
				}
				calls := strings.Fields(string(data))
				trees, objects, heads := 0, 0, 0
				for _, c := range calls[cursor:] {
					switch c {
					case "log", "rev-list":
						if strings.HasSuffix(phase, "-plan") {
							t.Fatal("planning traversed Git history")
						}
					case "ls-tree":
						trees++
					case "cat-file":
						objects++
					case "ls-remote":
						heads++
					}
				}
				if heads < 1 || heads > 8 || trees > 6 || objects > 10 {
					t.Fatalf("%s history=%d heads=%d trees=%d object calls=%d", phase, n, heads, trees, objects)
				}
				count, kib := objectUsage(t, svc.Project.Root)
				t.Logf("%s history=%d ls-remote=%d ls-tree=%d cat-file=%d local_object_delta=%d storage_delta_KiB=%d", phase, n, heads, trees, objects, count-previousObjectCount, kib-previousKiB)
				previousObjectCount, previousKiB, cursor = count, kib, len(calls)
			}
			for _, temperature := range []string{"cold", "warm"} {
				p, e := svc.Plan(ctx, Options{Mode: "connector"})
				if e != nil {
					t.Fatal(e)
				}
				record(temperature + "-plan")
				if _, e = svc.Apply(ctx, p, Authorization{Execute: true}); e != nil {
					t.Fatal(e)
				}
				record(temperature + "-prepare")
			}
		})
	}
}

func TestColdPlanDoesNotImportHistoricalBlobs(t *testing.T) {
	svc, s, bare := repository(t)
	dir := t.TempDir()
	gitTest(t, dir, "init", "-b", "artifact")
	gitTest(t, dir, "config", "user.name", "History Test")
	gitTest(t, dir, "config", "user.email", "history@example.com")
	if e := os.Mkdir(filepath.Join(dir, "assets"), 0755); e != nil {
		t.Fatal(e)
	}
	for _, value := range []string{"historic-only-blob", "source"} {
		if e := os.WriteFile(filepath.Join(dir, "assets/a.txt"), []byte(value), 0644); e != nil {
			t.Fatal(e)
		}
		gitTest(t, dir, "add", ".")
		gitTest(t, dir, "commit", "-qm", value)
	}
	old := gitTest(t, dir, "rev-parse", "HEAD~:assets/a.txt")
	gitTest(t, dir, "push", bare, "HEAD:refs/heads/artifact")
	s.remote["assets/a.txt"] = file("source")
	if _, e := svc.Plan(t.Context(), Options{Mode: "connector"}); e != nil {
		t.Fatal(e)
	}
	c := exec.Command("git", "cat-file", "-e", old)
	c.Dir = svc.Project.Root
	if e := c.Run(); e == nil {
		t.Fatal("planning imported an unnecessary historical blob")
	}
}

func TestSourceBranchIdentityAndUnbornSource(t *testing.T) {
	for _, scenario := range []string{"ambiguous-ref", "unborn-source"} {
		t.Run(scenario, func(t *testing.T) {
			svc, _, _ := repository(t)
			d := svc.Project.Root
			if scenario == "ambiguous-ref" {
				gitTest(t, d, "branch", "-m", "artifact")
				gitTest(t, d, "tag", "artifact")
				if _, e := svc.Plan(t.Context(), Options{Mode: "connector"}); e == nil {
					t.Fatal("source branch accepted", e)
				}
				return
			}
			gitTest(t, d, "switch", "--orphan", "new-source")
			gitTest(t, d, "checkout", "source", "--", "composer.yaml", "theme", "overlays")
			if _, err := svc.Plan(t.Context(), Options{Mode: "connector"}); err == nil ||
				!strings.Contains(err.Error(), "committed source branch") {
				t.Fatalf("Connector did not require stable source commit: %v", err)
			}
			if gitTest(t, d, "symbolic-ref", "HEAD") != "refs/heads/new-source" {
				t.Fatal("source HEAD changed")
			}
		})
	}
}

func objectUsage(t *testing.T, dir string) (objects, kib int) {
	t.Helper()
	for _, line := range strings.Split(gitTest(t, dir, "count-objects", "-v"), "\n") {
		k, v, _ := strings.Cut(line, ": ")
		n, _ := strconv.Atoi(v)
		switch k {
		case "count", "in-pack":
			objects += n
		case "size", "size-pack":
			kib += n
		}
	}
	return objects, kib
}

func TestConcurrentWinnerBetweenHeadCheckAndPush(t *testing.T) {
	svc, _, bare := repository(t)
	gitTest(t, svc.Project.Root, "push", bare, "HEAD:refs/heads/concurrent")
	runner := filepath.Join(t.TempDir(), "git-race")
	script := `#!/bin/sh
set -eu
if test "$2" = push || test "${4:-}" = push; then
 git --git-dir="$COMPOSER_FIXTURE_RECEIVER" update-ref refs/heads/artifact refs/heads/concurrent
fi
exec git "$@"
`
	if e := os.WriteFile(runner, []byte(script), 0755); e != nil {
		t.Fatal(e)
	}
	t.Setenv("COMPOSER_FIXTURE_RECEIVER", bare)
	svc.Git.Executable = runner
	p, e := svc.Plan(t.Context(), Options{Mode: "connector"})
	if e != nil {
		t.Fatal(e)
	}
	out, e := svc.Apply(t.Context(), p, Authorization{Execute: true, Push: true})
	if e == nil || !out.GitPushAttempted || out.GitPushAcknowledged || out.GitVerified || out.Verified {
		t.Fatalf("concurrent write %+v %v", out, e)
	}
	if gitTest(t, bare, "rev-parse", "refs/heads/artifact") != gitTest(t, bare, "rev-parse", "refs/heads/concurrent") {
		t.Fatal("concurrent winner replaced")
	}
}

func TestGitPushRecipientCannotBeRewritten(t *testing.T) {
	svc, _, bare := repository(t)
	dir := svc.Project.Root
	other := filepath.Join(t.TempDir(), "unexpected.git")
	gitTest(t, dir, "init", "--bare", other)
	gitTest(t, dir, "remote", "set-url", "--push", "origin", bare)
	p, e := svc.Plan(t.Context(), Options{Mode: "connector"})
	if e != nil {
		t.Fatal(e)
	}
	canonical, e := filepath.EvalSymlinks(bare)
	if e != nil {
		t.Fatal(e)
	}
	gitTest(t, dir, "config", "url."+other+".pushInsteadOf", canonical)
	r, e := svc.Apply(t.Context(), p, Authorization{Execute: true, Push: true})
	if got := gitTest(t, other, "for-each-ref", "refs/heads"); got != "" {
		t.Fatalf("wrote to unreviewed receiver: %s", got)
	}
	if e == nil || r.GitVerified {
		t.Fatalf("ambiguous receiver accepted: %+v", r)
	}
}
func TestManagedDeletionChecksGitMode(t *testing.T) {
	svc, s, bare := repository(t)
	ctx := t.Context()
	p, e := svc.Plan(ctx, Options{Mode: "connector"})
	if e != nil {
		t.Fatal(e)
	}
	r, _ := svc.Apply(ctx, p, Authorization{Execute: true, Push: true})
	if !r.GitVerified {
		t.Fatal(r)
	}
	s.remote = p.FinalTree.tree()
	if _, e = svc.Resume(ctx, "alpha", r.Run.ID, Authorization{}); e != nil {
		t.Fatal(e)
	}
	edit := t.TempDir()
	gitTest(t, edit, "clone", "-b", "artifact", bare, ".")
	gitTest(t, edit, "config", "user.name", "Editor")
	gitTest(t, edit, "config", "user.email", "editor@example.com")
	gitTest(t, edit, "update-index", "--chmod=+x", "assets/a.txt")
	gitTest(t, edit, "commit", "-qm", "mode")
	gitTest(t, edit, "push", "origin", "HEAD:artifact")
	if e = os.Remove(filepath.Join(svc.Project.Root, "theme/assets/a.txt")); e != nil {
		t.Fatal(e)
	}
	if _, e = svc.Plan(ctx, Options{Mode: "connector"}); e == nil {
		t.Fatal("deleted Git mode drift without review")
	}
}
func TestGitModeForRemoteOwnedBytes(t *testing.T) {
	svc, s, bare := repository(t)
	dir := t.TempDir()
	gitTest(t, dir, "init", "-b", "artifact")
	gitTest(t, dir, "config", "user.name", "Editor")
	gitTest(t, dir, "config", "user.email", "editor@example.com")
	if e := os.Mkdir(filepath.Join(dir, "assets"), 0755); e != nil {
		t.Fatal(e)
	}
	if e := os.WriteFile(filepath.Join(dir, "assets/remote.txt"), []byte("remote"), 0755); e != nil {
		t.Fatal(e)
	}
	gitTest(t, dir, "add", ".")
	gitTest(t, dir, "commit", "-qm", "executable")
	gitTest(t, dir, "push", bare, "HEAD:artifact")
	s.remote["assets/remote.txt"] = file("remote")
	p, e := svc.Plan(t.Context(), Options{Mode: "connector"})
	if e != nil {
		t.Fatal(e)
	}
	v := p.FinalTree["assets/remote.txt"]
	if v.Mode != 0755 || v.Owner != "remote" || string(v.Content) != "remote" {
		t.Fatalf("lost ownership or git mode %+v", v)
	}
	direct, e := svc.Plan(t.Context(), Options{Mode: "direct"})
	if e != nil || !sameRemote(p.FinalTree.tree(), direct.FinalTree.tree()) {
		t.Fatal("transfer semantics differ", e)
	}
}

func TestPushFreezesAdvertisedOldOIDAndRunsHooks(t *testing.T) {
	for _, scenario := range []string{"before-delete", "before-rewind", "after-delete", "after-rewind", "extra-ref", "user-reject", "receiver-reject", "allowed"} {
		t.Run(scenario, func(t *testing.T) {
			svc, _, bare := repository(t)
			if scenario == "allowed" {
				dir := filepath.Join(t.TempDir(), "review [ordinary] repo's space")
				if e := os.Rename(svc.Project.Root, dir); e != nil {
					t.Fatal(e)
				}
				var e error
				svc.Project, e = project.Load(dir)
				if e != nil {
					t.Fatal(e)
				}
			}
			dir := svc.Project.Root
			ctx := t.Context()
			first := gitTest(t, dir, "rev-parse", "HEAD")
			gitTest(t, dir, "commit", "--allow-empty", "-qm", "middle")
			middle := gitTest(t, dir, "rev-parse", "HEAD")
			gitTest(t, dir, "commit", "--allow-empty", "-qm", "next")
			next := gitTest(t, dir, "rev-parse", "HEAD")
			gitTest(t, dir, "push", bare, middle+":refs/heads/artifact")
			bin := filepath.Join(t.TempDir(), "git-fixture")
			events := t.TempDir()
			t.Setenv("FIX_RECEIVER", bare)
			t.Setenv("FIX_FIRST", first)
			t.Setenv("FIX_MODE", scenario)
			t.Setenv("FIX_EVENTS", events)
			script := `#!/bin/sh
case " $* " in *" push "*)
 case "$FIX_MODE" in
 before-delete) git --git-dir="$FIX_RECEIVER" update-ref -d refs/heads/artifact;;
 before-rewind) git --git-dir="$FIX_RECEIVER" update-ref refs/heads/artifact "$FIX_FIRST";;
 extra-ref) set -- "$@" HEAD:refs/heads/extra;;
 esac
esac
exec git "$@"
`
			if e := os.WriteFile(bin, []byte(script), 0755); e != nil {
				t.Fatal(e)
			}
			hooks := filepath.Join(dir, "custom hook\x27s path")
			if e := os.Mkdir(hooks, 0755); e != nil {
				t.Fatal(e)
			}
			hookSetting := filepath.Base(hooks)
			if scenario == "allowed" || scenario == "user-reject" {
				hookSetting = hooks
			}
			gitTest(t, dir, "config", "core.hooksPath", hookSetting)
			hook := `#!/bin/sh
set -eu
pwd > "$FIX_EVENTS/cwd"
git config --get core.hooksPath > "$FIX_EVENTS/hook-config"
printf '%s\n' "$@" > "$FIX_EVENTS/argv"
cat > "$FIX_EVENTS/stdin"
case "$FIX_MODE" in
 after-delete) git --git-dir="$FIX_RECEIVER" update-ref -d refs/heads/artifact;;
 after-rewind) git --git-dir="$FIX_RECEIVER" update-ref refs/heads/artifact "$FIX_FIRST";;
 user-reject) exit 31;;
esac
`
			if e := os.WriteFile(filepath.Join(hooks, "pre-push"), []byte(hook), 0755); e != nil {
				t.Fatal(e)
			}
			if scenario == "receiver-reject" {
				if e := os.WriteFile(filepath.Join(bare, "hooks", "pre-receive"), []byte("#!/bin/sh\necho called > \"$FIX_EVENTS/receiver\"\nexit 32\n"), 0755); e != nil {
					t.Fatal(e)
				}
			}
			svc.Git.Executable = bin
			s, e := svc.scope("alpha", "")
			if e != nil {
				t.Fatal(e)
			}
			d, e := s.binding(ctx)
			if e != nil {
				t.Fatal(e)
			}
			d.Head = middle
			facts, e := s.push(ctx, DeploymentPlan{Connector: &d}, next)
			if scenario == "allowed" {
				if e != nil || !facts.Verified {
					t.Fatal(facts, e)
				}
			} else if e == nil || facts.Verified {
				t.Fatalf("unsafe push accepted: %+v %v", facts, e)
			}
			wantHead := middle
			switch scenario {
			case "before-delete", "after-delete":
				wantHead = ""
			case "before-rewind", "after-rewind":
				wantHead = first
			case "allowed":
				wantHead = next
			}
			if got := gitTest(t, bare, "for-each-ref", "--format=%(objectname)", "refs/heads/artifact"); got != wantHead {
				t.Fatalf("unexpected receiver head %q want %q", got, wantHead)
			}
			if got := gitTest(t, bare, "for-each-ref", "refs/heads/extra"); got != "" {
				t.Fatal("extra ref written")
			}
			if scenario == "allowed" || scenario == "user-reject" || scenario == "after-delete" || scenario == "after-rewind" || scenario == "receiver-reject" {
				expected := map[string]string{"hook-config": hookSetting + "\n", "cwd": dir + "\n", "argv": d.address + "\n" + d.address + "\n", "stdin": next + " " + next + " refs/heads/artifact " + middle + "\n"}
				for name, want := range expected {
					v, e := os.ReadFile(filepath.Join(events, name))
					if e != nil || string(v) != want {
						t.Fatalf("original hook %s: %q want %q (%v)", name, v, want, e)
					}
				}
			}
			if scenario == "receiver-reject" {
				if _, e := os.Stat(filepath.Join(events, "receiver")); e != nil {
					t.Fatal("receiver hook did not run", e)
				}
			}
		})
	}
}

func TestGitRecipientPreservesTrailingSpace(t *testing.T) {
	svc, _, _ := repository(t)
	dir := svc.Project.Root
	other := filepath.Join(t.TempDir(), "receiver")
	actual := other + " "
	for _, d := range []string{actual, other} {
		gitTest(t, dir, "init", "--bare", d)
	}
	gitTest(t, dir, "remote", "set-url", "--push", "origin", actual)
	p, e := svc.Plan(t.Context(), Options{Mode: "connector"})
	if e != nil {
		t.Fatal(e)
	}
	r, _ := svc.Apply(t.Context(), p, Authorization{Execute: true, Push: true})
	if !r.GitVerified || gitTest(t, other, "for-each-ref", "refs/heads") != "" || gitTest(t, actual, "rev-parse", "refs/heads/artifact") != r.Prepared {
		t.Fatal("Git receiver path was trimmed")
	}
}

func TestConnectorSourceModesAndDrift(t *testing.T) {
	svc, _, _ := repository(t)
	ctx := t.Context()
	opts := Options{Mode: "connector"}
	cases := map[string]os.FileMode{"assets/a.txt": 0664, "assets/private.txt": 0600, "assets/executable.txt": 0775, "assets/group.txt": 0655}
	for name, mode := range cases {
		put(t, svc.Project, name, name)
		if err := os.Chmod(filepath.Join(svc.Project.Root, "theme", name), mode); err != nil {
			t.Fatal(err)
		}
	}
	gitTest(t, svc.Project.Root, "add", "--", "theme")
	gitTest(t, svc.Project.Root, "commit", "-qm", "commit source mode fixtures")
	plan, err := svc.Plan(ctx, opts)
	if err != nil {
		t.Fatal(err)
	}
	for name, mode := range cases {
		want := os.FileMode(0644)
		if mode&0100 != 0 {
			want = 0755
		}
		if plan.FinalTree[name].Mode != want {
			t.Fatalf("%s mode %o want %o", name, plan.FinalTree[name].Mode, want)
		}
	}
	result, err := svc.Apply(ctx, plan, Authorization{Execute: true})
	if err != nil {
		t.Fatal(err)
	}
	got := gitTest(t, svc.Project.Root, "ls-tree", "-r", result.Prepared)
	if !strings.Contains(got, "100755 blob") {
		t.Fatal(got)
	}
	if err := os.Chmod(filepath.Join(svc.Project.Root, "theme/assets/a.txt"), 0755); err != nil {
		t.Fatal(err)
	}
	if _, err = svc.Apply(ctx, plan, Authorization{Execute: true}); err == nil {
		t.Fatal("accepted changed source mode")
	}
}

func TestConnectorFileModeFalseFailsBeforeCommit(t *testing.T) {
	svc, _, _ := repository(t)
	gitTest(t, svc.Project.Root, "config", "core.fileMode", "false")
	if err := os.Chmod(filepath.Join(svc.Project.Root, "theme/assets/a.txt"), 0755); err != nil {
		t.Fatal(err)
	}
	plan, err := svc.Plan(t.Context(), Options{Mode: "connector"})
	if err != nil {
		t.Fatal(err)
	}
	result, err := svc.Apply(t.Context(), plan, Authorization{Execute: true})
	if !errors.Is(err, ErrConflict) || !strings.Contains(err.Error(), "Git mode: theme/assets/a.txt") || result.Prepared != "" ||
		gitTest(t, svc.Project.Root, "for-each-ref", "refs/heads/artifact") != "" {
		t.Fatalf("want diagnostic before commit, got %v", err)
	}
}

func TestConnectorHonorsConfiguredSigning(t *testing.T) {
	if _, err := exec.LookPath("ssh-keygen"); err != nil {
		t.Skip("SSH signing tools unavailable")
	}
	t.Setenv("SSH_AUTH_SOCK", "")
	svc, _, _ := repository(t)
	key := filepath.Join(t.TempDir(), "signing")
	cmd := exec.Command("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", key)
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("keygen: %s %v", out, err)
	}
	// Trust the temporary public half for this repository only.
	pub, err := os.ReadFile(key + ".pub")
	if err != nil {
		t.Fatal(err)
	}
	signers := filepath.Join(t.TempDir(), "allowed")
	if err = os.WriteFile(signers, append([]byte("composer@example.com "), pub...), 0600); err != nil {
		t.Fatal(err)
	}
	root := svc.Project.Root
	gitTest(t, root, "config", "gpg.format", "ssh")
	gitTest(t, root, "config", "user.signingkey", key)
	gitTest(t, root, "config", "gpg.ssh.allowedSignersFile", signers)
	gitTest(t, root, "config", "commit.gpgsign", "true")
	plan, err := svc.Plan(t.Context(), Options{Mode: "connector"})
	if err != nil {
		t.Fatal(err)
	}
	res, err := svc.Apply(t.Context(), plan, Authorization{Execute: true})
	if err != nil {
		t.Fatal(err)
	}
	gitTest(t, root, "verify-commit", res.Prepared)
}

func TestConnectorNativeConflictRetainsReceiverWorktree(t *testing.T) {
	svc, shop, receiver := repository(t)
	ctx := t.Context()
	o := Options{Mode: "connector"}
	initial, err := svc.Plan(ctx, o)
	if err != nil {
		t.Fatal(err)
	}
	prepared, err := svc.Apply(ctx, initial, Authorization{Execute: true, Push: true})
	if err == nil || !prepared.GitVerified {
		t.Fatalf("expected a Git-only application before readback: %+v %v", prepared, err)
	}
	shop.remote = initial.FinalTree.tree()
	if _, err := svc.Resume(ctx, "alpha", prepared.Run.ID, Authorization{}); err != nil {
		t.Fatal(err)
	}
	editor := t.TempDir()
	gitTest(t, editor, "clone", "--quiet", "-b", "artifact", receiver, ".")
	gitTest(t, editor, "config", "user.name", "Fixture")
	gitTest(t, editor, "config", "user.email", "fixture@example.test")
	if err := os.WriteFile(filepath.Join(editor, "assets", "a.txt"), []byte("editor"), 0644); err != nil {
		t.Fatal(err)
	}
	gitTest(t, editor, "add", "assets/a.txt")
	gitTest(t, editor, "commit", "-qm", "editor change")
	head := gitTest(t, editor, "rev-parse", "HEAD")
	gitTest(t, editor, "push", "origin", "HEAD:refs/heads/artifact")
	shop.remote["assets/a.txt"] = file("editor")

	put(t, svc.Project, "assets/a.txt", "local")
	gitTest(t, svc.Project.Root, "add", "--", "theme/assets/a.txt")
	gitTest(t, svc.Project.Root, "commit", "-qm", "commit local conflict variant")
	o.TakeLocal = []string{"assets/a.txt"}
	plan, err := svc.Plan(ctx, o)
	if err != nil {
		t.Fatal(err)
	}
	result, err := svc.Apply(ctx, plan, Authorization{Execute: true, Push: true})
	if err == nil || result.Run.Status != runstate.Incomplete || result.GitPushAttempted || result.Lineage == nil ||
		len(result.Lineage.ConflictPaths) != 1 || result.Lineage.ConflictPaths[0] != "assets/a.txt" ||
		len(result.Lineage.AbortCommand) == 0 {
		t.Fatalf("missing native merge conflict evidence: %+v %v", result, err)
	}
	if actual := gitTest(t, receiver, "rev-parse", "refs/heads/artifact"); actual != head {
		t.Fatalf("conflict changed receiver: %s", actual)
	}
	wt := result.Lineage.ConnectedRoot
	if gitTest(t, wt, "rev-parse", "MERGE_HEAD") != result.Lineage.ArtifactCommit ||
		gitTest(t, wt, "ls-files", "--unmerged") == "" {
		t.Fatal("missing original Git conflict state")
	}
}
