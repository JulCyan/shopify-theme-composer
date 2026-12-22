package delivery

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func TestOfficialCLIContractLostResponse(t *testing.T) {
	svc, _ := fixture(t, nil)
	dir := t.TempDir()
	remote := filepath.Join(dir, "remote")
	if e := os.Mkdir(remote, 0700); e != nil {
		t.Fatal(e)
	}
	t.Setenv("COMPOSER_FAKE_REMOTE", remote)
	bin := filepath.Join(dir, "shopify")
	fake := `#!/bin/sh
set -eu
action=$2
shift 2
target_path=
while test "$#" -gt 0; do
 case "$1" in --path) target_path=$2; shift 2;; --store) test "$2" = example.myshopify.com; shift 2;; --theme) test "$2" = 55; shift 2;; *) shift;; esac
done
case "$action" in
 info) echo '{"theme":{"id":55,"shop":"example.myshopify.com","name":"draft","role":"unpublished","preview_url":"https://example.myshopify.com/?preview_theme_id=55","editor_url":"https://example.myshopify.com/admin/themes/55/editor"}}';;
 check) echo '[]';;
 pull) cp -R "$COMPOSER_FAKE_REMOTE/." "$target_path";;
 push) cp -R "$target_path/." "$COMPOSER_FAKE_REMOTE"; exit 1;;
 *) exit 90;;
esac
`
	if e := os.WriteFile(bin, []byte(fake), 0755); e != nil {
		t.Fatal(e)
	}
	svc.Shopify = shopify.Client{Runner: process.Runner{Executable: bin}}
	p, e := svc.Plan(t.Context(), Options{Mode: "direct"})
	if e != nil {
		t.Fatal(e)
	}
	r, e := svc.Apply(t.Context(), p, Authorization{Execute: true})
	if e != nil || !r.Verified || r.Links.Editor == "" {
		t.Fatalf("%+v %v", r, e)
	}
	if _, e = svc.Apply(t.Context(), p, Authorization{}); !errors.Is(e, ErrAuthorization) {
		t.Fatal(e)
	}
}
func TestDriftOnRebindAndCorruptedPayload(t *testing.T) {
	svc, s := fixture(t, nil)
	o := Options{Mode: "direct"}
	p, e := svc.Plan(t.Context(), o)
	if e != nil {
		t.Fatal(e)
	}
	raw, _ := json.Marshal(p)
	raw = bytes.Replace(raw, []byte("c291cmNl"), []byte("Zm9yZ2Vk"), 1)
	if _, e = DecodePlan(raw); e == nil {
		t.Fatal("tampered payload accepted")
	}
	s.lost = true
	s.failRead = true
	r, e := svc.Apply(t.Context(), p, Authorization{Execute: true})
	if e == nil {
		t.Fatal("read failure accepted")
	}
	path := filepath.Join(svc.Project.Root, "composer.yaml")
	orig, e := os.ReadFile(path)
	if e != nil {
		t.Fatal(e)
	}
	for _, pair := range [][2]string{{"55", "56"}, {"example.myshopify.com", "beta.myshopify.com"}} {
		changed := bytes.ReplaceAll(orig, []byte(pair[0]), []byte(pair[1]))
		if e = os.WriteFile(path, changed, 0600); e != nil {
			t.Fatal(e)
		}
		if _, e = svc.Resume(t.Context(), "alpha", r.Run.ID, Authorization{}); !errors.Is(e, ErrConflict) || s.writes != 1 {
			t.Fatalf("rebound: %v", e)
		}
	}
}
func TestConnectorRejectsHooksAndReadsLargeBlob(t *testing.T) {
	svc, _, _ := repository(t)
	c, e := svc.scope("alpha", "")
	if e != nil {
		t.Fatal(e)
	}
	ctx := t.Context()
	o := Options{Mode: "connector"}
	p, e := svc.Plan(ctx, o)
	if e != nil {
		t.Fatal(e)
	}
	hooks := t.TempDir()
	if e = os.WriteFile(filepath.Join(hooks, "pre-commit"), []byte("#!/bin/sh\nexit 7\n"), 0755); e != nil {
		t.Fatal(e)
	}
	gitTest(t, c.p.Root, "config", "core.hooksPath", hooks)
	if _, e = svc.Apply(ctx, p, Authorization{Execute: true, Push: true}); e == nil {
		t.Fatal("commit hook bypassed")
	}
	dir := t.TempDir()
	gitTest(t, dir, "init", "-b", "artifact")
	gitTest(t, dir, "config", "user.name", "Blob Test")
	gitTest(t, dir, "config", "user.email", "blob@example.com")
	if e = os.Mkdir(filepath.Join(dir, "assets"), 0700); e != nil {
		t.Fatal(e)
	}
	data := bytes.Repeat([]byte{0, 0xff}, (17<<20)/2)
	if e = os.WriteFile(filepath.Join(dir, "assets/binary"), data, 0755); e != nil {
		t.Fatal(e)
	}
	gitTest(t, dir, "add", ".")
	gitTest(t, dir, "commit", "-qm", "binary")
	c.p.RepoRoot = dir
	tree, e := c.readTree(ctx, gitTest(t, dir, "rev-parse", "HEAD"))
	if e != nil || !bytes.Equal(tree["assets/binary"].Bytes, data) || tree["assets/binary"].Mode != 0755 {
		t.Fatal("large binary or mode lost", e)
	}
}

type lockProbe struct {
	*fakeShop
	s      scope
	locked bool
}

func (f *lockProbe) Pull(ctx context.Context, st project.Store, id, role string) (theme.Tree, error) {
	if f.writes > 0 {
		release, e := runstate.AcquireLock(f.s.p, f.s.alias, "other", id)
		if release != nil {
			release()
		}
		f.locked = errors.Is(e, runstate.ErrLocked)
	}
	return f.fakeShop.Pull(ctx, st, id, role)
}
func TestReadbackHoldsPhysicalLock(t *testing.T) {
	svc, s := fixture(t, nil)
	sc, e := svc.scope("alpha", "")
	if e != nil {
		t.Fatal(e)
	}
	probe := &lockProbe{fakeShop: s, s: sc}
	svc.Shopify = probe
	p, e := svc.Plan(t.Context(), Options{Mode: "direct"})
	if e != nil {
		t.Fatal(e)
	}
	if _, e = svc.Apply(t.Context(), p, Authorization{Execute: true}); e != nil || !probe.locked {
		t.Fatal("readback lost physical target lock", e)
	}
}
func TestReadbackUsesPlanTargetDefaults(t *testing.T) {
	svc, s := fixture(t, nil)
	p, e := svc.Plan(t.Context(), Options{Mode: "direct", ThemeID: "66", Context: "review"})
	if e != nil {
		t.Fatal(e)
	}
	s.remote = p.FinalTree.tree()
	r, e := svc.Readback(t.Context(), Options{}, &p)
	if e != nil || !r.Verified || r.Target.ID != "66" {
		t.Fatalf("%+v %v", r, e)
	}
}
func TestReviewMissingManagedPathReintroducedByEditor(t *testing.T) {
	svc, s := fixture(t, nil)
	p, e := svc.Plan(t.Context(), Options{Mode: "direct"})
	if e != nil {
		t.Fatal(e)
	}
	if _, e = svc.Apply(t.Context(), p, Authorization{Execute: true}); e != nil {
		t.Fatal(e)
	}
	delete(s.remote, "assets/a.txt")
	pl, e := svc.Plan(t.Context(), Options{Mode: "direct"})
	if !errors.Is(e, ErrConflict) || !strings.Contains(pl.Conflicts[0].Action, "drift") {
		t.Fatalf("%+v %v", pl, e)
	}
}

func TestGitImmutableReadsIgnoreReplacementRefs(t *testing.T) {
	svc, _, _ := repository(t)
	dir := t.TempDir()
	gitTest(t, dir, "init", "-b", "artifact")
	gitTest(t, dir, "config", "user.name", "Fixture")
	gitTest(t, dir, "config", "user.email", "fixture@example.com")
	if e := os.Mkdir(filepath.Join(dir, "assets"), 0700); e != nil {
		t.Fatal(e)
	}
	file := filepath.Join(dir, "assets/a")
	for _, v := range []string{"first", "second"} {
		if e := os.WriteFile(file, []byte(v), 0644); e != nil {
			t.Fatal(e)
		}
		gitTest(t, dir, "add", ".")
		gitTest(t, dir, "commit", "-qm", v)
	}
	first := gitTest(t, dir, "rev-parse", "HEAD~")
	gitTest(t, dir, "replace", first, "HEAD")
	s, e := svc.scope("alpha", "")
	if e != nil {
		t.Fatal(e)
	}
	s.p.RepoRoot = dir
	tree, e := s.readTree(t.Context(), first)
	if e != nil || string(tree["assets/a"].Bytes) != "first" {
		t.Fatalf("immutable object replaced: %q %v", tree["assets/a"].Bytes, e)
	}
}
func TestRoleMismatchAndRejectedPushGetDiagnosticReadback(t *testing.T) {
	svc, s := fixture(t, nil)
	p, e := svc.Plan(t.Context(), Options{Mode: "direct"})
	if e != nil {
		t.Fatal(e)
	}
	svc.Shopify = &rejectedPush{s}
	out, e := svc.Apply(t.Context(), p, Authorization{Execute: true})
	if e == nil || out.Verified || out.Run.Status != "incomplete" || len(out.Run.Evidence) == 0 {
		t.Fatalf("%+v %v", out, e)
	}
}

type rejectedPush struct{ *fakeShop }

func (r rejectedPush) PushWithPolicy(ctx context.Context, st project.Store, dir, id, role string, scope shopify.PushScope) (shopify.Theme, error) {
	v, e := r.fakeShop.PushWithPolicy(ctx, st, dir, id, role, scope)
	return v, errors.Join(e, shopify.ErrPushResponse)
}

func TestCreationRecoveryBindsFirstObservedID(t *testing.T) {
	svc, s := fixture(t, nil)
	f := &createObservation{fakeShop: s, fail: true, id: "99"}
	svc.Shopify = f
	s.lost = true
	out, e := svc.TargetCreate(t.Context(), CreateOptions{Store: "alpha", Name: "draft", Role: "unpublished"}, Authorization{Execute: true})
	if e == nil || out.Run.Target != nil {
		t.Fatal("expected unresolved create", e)
	}
	original := out.Run.ID
	f.fail = false
	out, e = svc.Resume(t.Context(), "alpha", original, Authorization{})
	if e != nil || !out.Verified {
		t.Fatal(e)
	}
	f.id = "100"
	if _, e = svc.Resume(t.Context(), "alpha", original, Authorization{}); !errors.Is(e, ErrConflict) || f.writes != 1 {
		t.Fatalf("substituted ID accepted: %v", e)
	}
}

type createObservation struct {
	*fakeShop
	fail bool
	id   string
}

func (f *createObservation) List(ctx context.Context, st project.Store, name string) ([]shopify.Theme, error) {
	if f.writes == 0 {
		return nil, nil
	}
	if f.fail {
		return nil, errors.New("connection lost")
	}
	v, e := f.Info(ctx, st, f.id)
	v.Name = name
	return []shopify.Theme{v}, e
}
func TestPlanRejectsAmbiguousCasing(t *testing.T) {
	svc, _ := fixture(t, nil)
	p, e := svc.Plan(t.Context(), Options{Mode: "direct"})
	if e != nil {
		t.Fatal(e)
	}
	b, _ := json.Marshal(p)
	b = bytes.Replace(b, []byte(`"version":2`), []byte(`"Version":0,"version":2`), 1)
	if _, e = DecodePlan(b); e == nil {
		t.Fatal("ambiguous schema accepted")
	}
}

func TestRejectReboundOrMultipleGitRecipients(t *testing.T) {
	svc, _, bare := repository(t)
	dir := svc.Project.Root
	ctx := t.Context()
	p, e := svc.Plan(ctx, Options{Mode: "connector"})
	if e != nil {
		t.Fatal(e)
	}
	other := filepath.Join(t.TempDir(), "other.git")
	gitTest(t, dir, "init", "--bare", other)
	gitTest(t, dir, "remote", "set-url", "origin", other)
	if _, e = svc.Apply(ctx, p, Authorization{Execute: true, Push: true}); !errors.Is(e, ErrConflict) {
		t.Fatal("rebound endpoint accepted", e)
	}
	if got := gitTest(t, other, "for-each-ref", "refs/heads"); got != "" {
		t.Fatalf("unexpected write %s", got)
	}
	gitTest(t, dir, "remote", "set-url", "origin", bare)
	gitTest(t, dir, "remote", "set-url", "--add", "--push", "origin", bare)
	gitTest(t, dir, "remote", "set-url", "--add", "--push", "origin", other)
	if _, e = svc.Plan(ctx, Options{Mode: "connector"}); e == nil {
		t.Fatal("multiple recipients accepted")
	}
}

func TestGitOnlyModeDriftNeedsDisposition(t *testing.T) {
	svc, s, bare := repository(t)
	dir := t.TempDir()
	gitTest(t, dir, "init", "-b", "artifact")
	gitTest(t, dir, "config", "user.name", "Mode Test")
	gitTest(t, dir, "config", "user.email", "mode@example.com")
	if e := os.Mkdir(filepath.Join(dir, "assets"), 0755); e != nil {
		t.Fatal(e)
	}
	if e := os.WriteFile(filepath.Join(dir, "assets/a.txt"), []byte("source"), 0755); e != nil {
		t.Fatal(e)
	}
	gitTest(t, dir, "add", ".")
	gitTest(t, dir, "commit", "-qm", "executable")
	gitTest(t, dir, "push", bare, "HEAD:refs/heads/artifact")
	s.remote["assets/a.txt"] = file("source")
	if _, e := svc.Plan(t.Context(), Options{Mode: "connector"}); !errors.Is(e, ErrConflict) {
		t.Fatal("Git-only mode silently overwritten", e)
	}
	if _, e := svc.Plan(t.Context(), Options{Mode: "connector", TakeLocal: []string{"assets/a.txt"}}); e != nil {
		t.Fatal(e)
	}
}

func TestConnectorObservesUniquePushRecipient(t *testing.T) {
	svc, _, fetch := repository(t)
	dir := svc.Project.Root
	push := filepath.Join(t.TempDir(), "receiver.git")
	gitTest(t, dir, "init", "--bare", push)
	gitTest(t, dir, "remote", "set-url", "--push", "origin", push)
	p, e := svc.Plan(t.Context(), Options{Mode: "connector"})
	if e != nil {
		t.Fatal(e)
	}
	r, e := svc.Apply(t.Context(), p, Authorization{Execute: true, Push: true})
	if e == nil || !r.GitVerified || !r.GitPushAcknowledged {
		t.Fatalf("%+v %v", r, e)
	}
	if gitTest(t, push, "rev-parse", "refs/heads/artifact") != r.Prepared || gitTest(t, fetch, "for-each-ref", "refs/heads") != "" {
		t.Fatal("wrong receiver")
	}
}

func TestResumeInterruptedRunKeepsSeparateObservations(t *testing.T) {
	svc, s := fixture(t, nil)
	p, e := svc.Plan(t.Context(), Options{Mode: "direct"})
	if e != nil {
		t.Fatal(e)
	}
	sc, e := svc.scope("alpha", "")
	if e != nil {
		t.Fatal(e)
	}
	prev, e := sc.start("deploy-apply", p.Digest, &p.Target)
	if e != nil {
		t.Fatal(e)
	}
	if e = step(prev, "upload-attempt", runstate.Running); e != nil {
		t.Fatal(e)
	}
	s.remote = p.FinalTree.tree()
	out, e := svc.Resume(t.Context(), "alpha", prev.Manifest.ID, Authorization{})
	if e != nil || !out.Verified || out.Run.ID == prev.Manifest.ID {
		t.Fatal(out, e)
	}
	old, e := runstate.Load(sc.p, "alpha", prev.Manifest.ID)
	if e != nil || old.Manifest.Status != runstate.Incomplete || s.writes != 0 {
		t.Fatalf("interrupted original %+v %v", old.Manifest, e)
	}
}

func TestConnectorRejectsInheritedRepositoryOverrides(t *testing.T) {
	svc, _, _ := repository(t)
	idx := filepath.Join(t.TempDir(), "other-index")
	t.Setenv("GIT_INDEX_FILE", idx)
	if _, e := svc.Plan(t.Context(), Options{Mode: "connector"}); e == nil {
		t.Fatal("inherited Git index accepted")
	}
	if _, e := os.Stat(idx); !os.IsNotExist(e) {
		t.Fatal("external index was touched", e)
	}
}

func TestNewTargetRespectsRemoteOwnership(t *testing.T) {
	svc, s := fixture(t, nil)
	put(t, svc.Project, "assets/remote.txt", "local placeholder")
	out, e := svc.TargetCreate(t.Context(), CreateOptions{Name: "draft", Role: "unpublished"}, Authorization{Execute: true})
	if e != nil || !out.Verified {
		t.Fatal(out, e)
	}
	if _, exists := s.remote["assets/remote.txt"]; exists {
		t.Fatal("creation seeded a remote-owned path from local source")
	}
}

func TestApplyRevalidatesCurrentThemeCheck(t *testing.T) {
	svc, s := fixture(t, nil)
	p, e := svc.Plan(t.Context(), Options{Mode: "direct"})
	if e != nil {
		t.Fatal(e)
	}
	s.checkError = true
	if _, e = svc.Apply(t.Context(), p, Authorization{Execute: true}); e == nil || s.writes != 0 {
		t.Fatal("stale Theme Check permitted upload")
	}
}

func TestReboundDomainKeepsActiveRun(t *testing.T) {
	svc, _ := fixture(t, nil)
	ctx := t.Context()
	p, e := svc.Plan(ctx, Options{Mode: "direct"})
	if e != nil {
		t.Fatal(e)
	}
	s, e := svc.scope("alpha", "")
	if e != nil {
		t.Fatal(e)
	}
	unlock, e := runstate.AcquireLock(s.p, s.alias, s.context, p.Target.ID)
	if e != nil {
		t.Fatal(e)
	}
	defer unlock()
	active, e := s.start("deploy-apply", p.Digest, &p.Target)
	if e != nil {
		t.Fatal(e)
	}
	name := filepath.Join(s.p.Root, "composer.yaml")
	b, e := os.ReadFile(name)
	if e != nil {
		t.Fatal(e)
	}
	if e = os.WriteFile(name, bytes.ReplaceAll(b, []byte(p.Target.Domain), []byte("beta.myshopify.com")), 0600); e != nil {
		t.Fatal(e)
	}
	if _, e = svc.Resume(ctx, s.alias, active.Manifest.ID, Authorization{}); !errors.Is(e, ErrConflict) {
		t.Fatal(e)
	}
	old, e := runstate.Load(s.p, s.alias, active.Manifest.ID)
	if e != nil || old.Manifest.Status != runstate.Running {
		t.Fatal("old run changed under another domain lock", e)
	}
}

type createWithDiagnostic struct{ *createObservation }

func (s createWithDiagnostic) Create(ctx context.Context, st project.Store, dir, name, role string) (shopify.Theme, error) {
	v, e := s.fakeShop.Create(ctx, st, dir, name, role)
	return v, errors.Join(e, shopify.ErrPermission)
}
func TestClassifiedCreateRetainsKnownID(t *testing.T) {
	svc, s := fixture(t, nil)
	f := &createObservation{fakeShop: s, id: "99"}
	svc.Shopify = createWithDiagnostic{f}
	r, e := svc.TargetCreate(t.Context(), CreateOptions{Name: "draft", Role: "unpublished"}, Authorization{Execute: true})
	if !errors.Is(e, shopify.ErrPermission) || r.Run.Target == nil || r.Run.Target.ID != "99" || r.Run.Status != runstate.Incomplete {
		t.Fatalf("lost known ID: %+v %v", r.Run.Target, e)
	}
	f.id = "100"
	if _, e = svc.Resume(t.Context(), "alpha", r.Run.ID, Authorization{}); !errors.Is(e, ErrConflict) || s.writes != 1 {
		t.Fatal("same-name replacement accepted", e)
	}
}
func TestOldGitStopsBeforeConnectorEffects(t *testing.T) {
	svc, s, _ := repository(t)
	ctx := t.Context()
	p, e := svc.Plan(ctx, Options{Mode: "connector"})
	if e != nil {
		t.Fatal(e)
	}
	bin := filepath.Join(t.TempDir(), "git-old")
	script := `#!/bin/sh
case " $* " in *" --version "*|*" version "*) echo "git version 2.39.5";exit 0;; esac
exec git "$@"
`
	if e = os.WriteFile(bin, []byte(script), 0755); e != nil {
		t.Fatal(e)
	}
	svc.Git.Executable = bin
	n := s.pulls
	if _, e = svc.Plan(ctx, Options{Mode: "connector"}); !errors.Is(e, ErrDependency) || !strings.Contains(e.Error(), "2.42") {
		t.Fatalf("old Git plan: %v", e)
	}
	if _, e = svc.Apply(ctx, p, Authorization{Execute: true, Push: true}); !errors.Is(e, ErrDependency) || !strings.Contains(e.Error(), "2.42") {
		t.Fatalf("old Git apply: %v", e)
	}
	runs, e := runstate.List(svc.Project, "alpha")
	if e != nil || len(runs) != 0 || s.pulls != n {
		t.Fatal("dependency failure left effects", e, len(runs), s.pulls-n)
	}
}

func TestVerifiedGitHeadAfterLostAcknowledgement(t *testing.T) {
	svc, _, bare := repository(t)
	bin := filepath.Join(t.TempDir(), "git")
	script := `#!/bin/sh
case " $* " in *" push "*) git "$@" || exit $?;exit 17;; esac
exec git "$@"
`
	if e := os.WriteFile(bin, []byte(script), 0755); e != nil {
		t.Fatal(e)
	}
	svc.Git.Executable = bin
	p, e := svc.Plan(t.Context(), Options{Mode: "connector"})
	if e != nil {
		t.Fatal(e)
	}
	r, e := svc.Apply(t.Context(), p, Authorization{Execute: true, Push: true})
	if gitTest(t, bare, "rev-parse", "refs/heads/artifact") != r.Prepared {
		t.Fatal("fixture push did not reach receiver")
	}
	if e == nil || r.Run.Status != runstate.Incomplete || !r.GitPushAttempted || r.GitPushAcknowledged || !r.GitVerified || r.Verified {
		t.Fatalf("lost confirmation facts: run=%s attempted=%t ack=%t git=%t shopify=%t err=%v", r.Run.Status, r.GitPushAttempted, r.GitPushAcknowledged, r.GitVerified, r.Verified, e)
	}
	stored, e := runstate.Load(svc.Project, "alpha", r.Run.ID)
	if e != nil {
		t.Fatal(e)
	}
	b, e := os.ReadFile(filepath.Join(stored.Dir(), "evidence", "git.json"))
	if e != nil {
		t.Fatal(e)
	}
	var evidence struct {
		Verified bool `json:"head_verified"`
		Ack      bool `json:"acknowledged"`
	}
	if e = json.Unmarshal(b, &evidence); e != nil || !evidence.Verified || evidence.Ack {
		t.Fatalf("wrong persisted Git facts: %s %v", b, e)
	}
}

func TestNativeConfiguredPrePushPreflight(t *testing.T) {
	svc, _, bare := repository(t)
	dir := svc.Project.Root
	ctx := t.Context()
	version, e := ConnectorGitVersion(ctx, svc.Git, dir)
	if e != nil {
		t.Fatal(e)
	}
	var major, minor int
	if _, e = fmt.Sscanf(version, "%d.%d", &major, &minor); e != nil {
		t.Fatal(e)
	}
	if major == 2 && minor < 54 {
		t.Skip("requires native Git 2.54+ hook list")
	}
	events := t.TempDir()
	hook := filepath.Join(events, "configured")
	log := filepath.Join(events, "executed")
	t.Setenv("COMPOSER_LOG_HOOK", log)
	if e = os.WriteFile(hook, []byte("#!/bin/sh\nprintf called > \"$COMPOSER_LOG_HOOK\"\nexit 71\n"), 0755); e != nil {
		t.Fatal(e)
	}
	// The friendly name contains dots; event declarations are ordered and multi-valued.
	const key = "hook.project.qa"
	gitTest(t, dir, "config", key+".command", hook)
	gitTest(t, dir, "config", "--add", key+".event", "pre-commit")
	gitTest(t, dir, "config", "--add", key+".event", "pre-push")
	// Already committed object; the test exercises push without invoking pre-commit.
	s, e := svc.scope("alpha", "")
	if e != nil {
		t.Fatal(e)
	}
	d, e := s.binding(ctx)
	if e != nil {
		t.Fatal(e)
	}
	id := gitTest(t, dir, "rev-parse", "HEAD")
	facts, e := s.push(ctx, DeploymentPlan{Connector: &d}, id)
	if !errors.Is(e, ErrConfiguredPrePush) || facts.Attempted || facts.Verified {
		t.Fatalf("configured pre-push was not refused before transport: %+v %v", facts, e)
	}
	if _, e = os.Stat(log); !os.IsNotExist(e) {
		t.Fatal("configured hook was run under temporary hooksPath")
	}
	if got := gitTest(t, bare, "for-each-ref", "refs/heads/artifact"); got != "" {
		t.Fatal("receiver changed")
	}
	// Disabled definitions remain registered in the native hook list.
	gitTest(t, dir, "config", key+".enabled", "false")
	facts, e = s.push(ctx, DeploymentPlan{Connector: &d}, id)
	if !errors.Is(e, ErrConfiguredPrePush) || facts.Attempted {
		t.Fatalf("disabled registration not diagnosed: %+v %v", facts, e)
	}
	gitTest(t, dir, "config", key+".enabled", "true")
	// Reset the event list without changing the command. Only an unrelated event remains.
	gitTest(t, dir, "config", "--add", key+".event", "")
	gitTest(t, dir, "config", "--add", key+".event", "pre-commit")
	facts, e = s.push(ctx, DeploymentPlan{Connector: &d}, id)
	if e != nil || !facts.Verified {
		t.Fatalf("unrelated event refused: %+v %v", facts, e)
	}
}

func TestConfiguredPrePushRegistryStopsTransport(t *testing.T) {
	svc, _, bare := repository(t)
	bin := filepath.Join(t.TempDir(), "git")
	log := filepath.Join(t.TempDir(), "push")
	t.Setenv("COMPOSER_LOG_PUSH", log)
	script := `#!/bin/sh
case " $* " in
 *" --version "*) echo 'git version 2.54.0';exit 0;;
 *" hook list "*) printf 'local\tproject.qa\0hook from hookdir\0';exit 0;;
 *" push "*) printf called > "$COMPOSER_LOG_PUSH";exit 9;;
esac
exec git "$@"
`
	if e := os.WriteFile(bin, []byte(script), 0755); e != nil {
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
	facts, e := s.push(t.Context(), DeploymentPlan{Connector: &d}, gitTest(t, svc.Project.Root, "rev-parse", "HEAD"))
	if !errors.Is(e, ErrConfiguredPrePush) || facts.Attempted {
		t.Fatalf("registry guard missing: %+v %v", facts, e)
	}
	if _, e = os.Stat(log); !os.IsNotExist(e) {
		t.Fatal("transport issued")
	}
	if gitTest(t, bare, "for-each-ref", "refs/heads/artifact") != "" {
		t.Fatal("receiver changed")
	}
}

func TestHookRefusalKeepsIndependentGitFact(t *testing.T) {
	svc, _, bare := repository(t)
	dir := svc.Project.Root
	ctx := t.Context()
	plan, e := svc.Plan(ctx, Options{Mode: "connector"})
	if e != nil {
		t.Fatal(e)
	}
	prepared, e := svc.Apply(ctx, plan, Authorization{Execute: true})
	if e != nil {
		t.Fatal(e)
	}
	gitTest(t, dir, "push", bare, prepared.Prepared+":refs/heads/parallel")
	// An independent fixture writer makes the exact commit visible while the user's hook refuses this attempt.
	t.Setenv("COMPOSER_PARALLEL_RECEIVER", bare)
	hooks := t.TempDir()
	script := `#!/bin/sh
git --git-dir="$COMPOSER_PARALLEL_RECEIVER" update-ref refs/heads/artifact refs/heads/parallel || exit 99
exit 62
`
	if e = os.WriteFile(filepath.Join(hooks, "pre-push"), []byte(script), 0755); e != nil {
		t.Fatal(e)
	}
	gitTest(t, dir, "config", "core.hooksPath", hooks)
	r, e := svc.Apply(ctx, plan, Authorization{Execute: true, Push: true})
	if e == nil || r.Run.Status != runstate.Incomplete || !r.GitVerified || r.GitPushAcknowledged || r.Verified {
		t.Fatalf("hook refusal and readback facts merged: %+v %v", r, e)
	}
}

func TestResumeChecksPolicyBeforeStoreObservation(t *testing.T) {
	svc, api := fixture(t, nil)
	policy := filepath.Join(svc.Project.Root, "policy.yml")
	if err := os.WriteFile(policy, []byte("FormerRule: {enabled: false}\n"), 0600); err != nil {
		t.Fatal(err)
	}
	p, err := svc.Plan(t.Context(), Options{Mode: "direct", CheckConfigPath: "policy.yml"})
	if err != nil {
		t.Fatal(err)
	}
	r, err := svc.Apply(t.Context(), p, Authorization{Execute: true})
	if err != nil {
		t.Fatal(err)
	}
	before := api.pulls
	if err = os.Remove(policy); err != nil {
		t.Fatal(err)
	}
	if _, err = svc.Resume(t.Context(), "alpha", r.Run.ID, Authorization{}); !errors.Is(err, ErrConflict) || api.pulls != before {
		t.Fatalf("resume: %v, pulls %d -> %d", err, before, api.pulls)
	}
}

// Old schema-1 plans could freeze a local payload under an equivalent spelling.
// Its original checksum, source, configuration, and Theme Check are all valid.
func TestLegacyPlanCannotWritePortableRemoteOwned(t *testing.T) {
	for _, mode := range []string{"direct", "connector"} {
		t.Run(mode, func(t *testing.T) {
			var svc Service
			var shop *fakeShop
			if mode == "connector" {
				svc, shop, _ = repository(t)
			} else {
				svc, shop = fixture(t, nil)
			}
			const local = "assets/Remote.txt"
			put(t, svc.Project, local, "private local")
			p, e := svc.Plan(t.Context(), Options{Mode: mode})
			if e != nil {
				t.Fatal(e)
			}
			b, e := theme.Compose(svc.Project, "alpha")
			if e != nil {
				t.Fatal(e)
			}
			tree := p.FinalTree.tree()
			tree[local] = b.Tree[local]
			if _, already := p.FinalTree[local]; !already {
				p.Changes = append(p.Changes, Change{local, "add"})
			}
			p.FinalTree = freeze(tree)
			p.Version, p.Theme, p.Evaluation, p.Artifact, p.GitBaseline, p.Quality = 1, nil, nil, nil, nil, nil
			p.Scope = svc.Project.LegacyAuditScope()
			p.RemoteOwnedPolicy = ""
			if p.Connector != nil {
				p.Connector.SourceCommit = ""
			}
			p.ThemeCheck.Digest = theme.RawDigest(tree)
			p.Digest = p.checksum()
			sc, e := svc.scope("alpha", p.Target.Context)
			if e != nil {
				t.Fatal(e)
			}
			if e := sc.persist("plans/"+p.Digest+".json", p, true); e != nil {
				t.Fatal(e)
			}
			old, e := sc.start("deploy-apply", p.Digest, &p.Target)
			if e != nil {
				t.Fatal(e)
			}
			manifest := filepath.Join(old.Dir(), "manifest.json")
			before, e := os.ReadFile(manifest)
			if e != nil {
				t.Fatal(e)
			}
			shop.pulls = 0
			if r, e := svc.Apply(t.Context(), p, Authorization{Execute: true}); !errors.Is(e, ErrConflict) || r.Prepared != "" || shop.writes != 0 {
				t.Errorf("legacy apply: prepared=%q writes=%d err=%v", r.Prepared, shop.writes, e)
			}
			shop.remote = tree
			if r, e := svc.Readback(t.Context(), Options{}, &p); !errors.Is(e, ErrConflict) || r.Verified {
				t.Errorf("legacy readback verified=%v err=%v", r.Verified, e)
			}
			if r, e := svc.Resume(t.Context(), "alpha", old.Manifest.ID, Authorization{}); !errors.Is(e, ErrConflict) || r.Verified {
				t.Errorf("legacy resume verified=%v err=%v", r.Verified, e)
			}
			if shop.pulls != 0 {
				t.Errorf("unsafe plan reached Shopify %d times", shop.pulls)
			}
			after, e := os.ReadFile(manifest)
			if e != nil || !bytes.Equal(before, after) {
				t.Fatal("historical run changed", e)
			}
			if _, e := svc.LoadAuditPlan("alpha", p.Digest); e != nil {
				t.Fatal("original saved schema-1 record not readable", e)
			}
		})
	}
}

// Legacy plans could classify identical local and remote bytes as local
// without listing the path in Changes.
func TestFrozenOwnershipWithoutChanges(t *testing.T) {
	const name = "assets/Café.txt"
	policy, err := pathpolicy.New([]string{"assets/CAFE\u0301.txt"})
	if err != nil {
		t.Fatal(err)
	}
	remote := Payload{Content: []byte("editor"), Owner: theme.OwnerRemote, SourcePath: name}
	for _, tt := range []struct {
		name         string
		final        Files
		take         []string
		wantConflict bool
	}{
		{"preserved", Files{name: remote}, nil, false},
		{"local owner", Files{name: {Content: remote.Content, Owner: theme.OwnerSource, SourcePath: name}}, nil, true},
		{"different bytes", Files{name: {Content: []byte("local"), Owner: theme.OwnerRemote, SourcePath: name}}, nil, true},
		{"different spelling", Files{"assets/café.txt": remote}, nil, true},
		{"missing", Files{}, nil, true},
		{"local choice", Files{name: remote}, []string{name}, true},
	} {
		t.Run(tt.name, func(t *testing.T) {
			p := DeploymentPlan{RemoteOwned: policy.Patterns(), RemoteOwnedPolicy: policy.SHA256(),
				Remote: Files{name: remote}, FinalTree: tt.final, TakeLocal: tt.take}
			e := p.validateOwnership(policy)
			if tt.wantConflict {
				if !errors.Is(e, ErrConflict) {
					t.Fatalf("want ownership conflict, got %v", e)
				}
			} else if e != nil {
				t.Fatal(e)
			}
		})
	}
}
