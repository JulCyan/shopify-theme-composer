package delivery

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/quality"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

type fakeShop struct {
	remote                     theme.Tree
	role                       string
	writes, pulls              int
	lost, failRead, checkError bool
}

func (s *fakeShop) Info(_ context.Context, st project.Store, id string) (shopify.Theme, error) {
	return shopify.Theme{ID: id, Domain: st.Domain, Role: s.role, Name: "draft"}, nil
}
func (s *fakeShop) Pull(context.Context, project.Store, string, string) (theme.Tree, error) {
	s.pulls++
	if s.failRead && s.writes > 0 {
		return nil, errors.New("disconnected")
	}
	return shopify.TransferTree(s.remote), nil
}
func (s *fakeShop) Push(ctx context.Context, _ project.Store, dir, id, role string) (shopify.Theme, error) {
	s.writes++
	r, e := theme.ReadStrict(ctx, dir)
	s.remote = r
	if s.lost {
		return shopify.Theme{}, errors.New("lost response")
	}
	return shopify.Theme{ID: id, Role: role, Domain: "example.myshopify.com"}, e
}
func (s *fakeShop) PushWithPolicy(ctx context.Context, st project.Store, dir, id, role string, scope shopify.PushScope) (shopify.Theme, error) {
	s.writes++
	tree, err := theme.ReadStrict(ctx, dir)
	if err != nil {
		return shopify.Theme{}, err
	}
	for _, name := range scope.Selected {
		if body, exists := tree[name]; exists {
			s.remote[name] = body
		} else {
			delete(s.remote, name)
		}
	}
	if s.lost {
		return shopify.Theme{}, errors.New("lost response")
	}
	return s.Info(ctx, st, id)
}

func (s *fakeShop) Identity(context.Context, string) (quality.ThemeCheckCLIIdentity, error) {
	return quality.ThemeCheckCLIIdentity{ExecutablePath: "/fixture/shopify", ExecutableSHA256: strings.Repeat("a", 64), Version: "4.9.4"}, nil
}

func (s *fakeShop) Run(ctx context.Context, _ string, args []string) ([]byte, error) {
	root := args[slices.Index(args, "--path")+1]
	tree, err := theme.ReadStrict(ctx, root)
	if err != nil {
		return nil, err
	}
	jsonOutput := args[slices.Index(args, "--output")+1] == "json"
	const offensePath = "assets/a.txt"
	if _, present := tree[offensePath]; s.checkError && present {
		exit := exec.CommandContext(ctx, "sh", "-c", "exit 1").Run()
		if jsonOutput {
			body, err := json.Marshal([]map[string]any{{
				"path": filepath.Join(root, offensePath), "errorCount": 1, "warningCount": 0, "infoCount": 0,
				"offenses": []quality.ThemeCheckOffense{{Check: "FixtureRule", Severity: "error", Message: "fixture offense",
					StartRow: 1, StartColumn: 1, EndRow: 1, EndColumn: 1}},
			}})
			return body, errors.Join(exit, err)
		}
		return []byte(fmt.Sprintf("Theme Check Summary. %d files inspected with 1 total offenses found across 1 file.\n1 error.", len(tree))), exit
	}
	if jsonOutput {
		return []byte("[]"), nil
	}
	return []byte(fmt.Sprintf("Theme Check Summary. %d files inspected with no offenses found.", len(tree))), nil
}

func (s *fakeShop) Check(ctx context.Context, dir string) (shopify.CheckResult, error) {
	r, e := theme.ReadStrict(ctx, dir)
	out := shopify.CheckResult{Digest: theme.RawDigest(r)}
	if s.checkError {
		out.Errors = 1
	}
	return out, e
}
func (s *fakeShop) CheckWithConfig(ctx context.Context, dir string, data []byte) (shopify.CheckResult, error) {
	if err := shopify.ValidateCheckConfig(data); err != nil {
		return shopify.CheckResult{}, err
	}
	return s.Check(ctx, dir)
}
func (s *fakeShop) List(ctx context.Context, st project.Store, name string) ([]shopify.Theme, error) {
	if s.writes == 0 {
		return []shopify.Theme{}, nil
	}
	v, e := s.Info(ctx, st, "99")
	v.Name = name
	return []shopify.Theme{v}, e
}
func (s *fakeShop) Create(ctx context.Context, st project.Store, dir, name, role string) (shopify.Theme, error) {
	v, e := s.Push(ctx, st, dir, "99", role)
	v.Name = name
	return v, e
}
func file(s string) theme.File {
	return theme.File{Bytes: []byte(s), Mode: 0644, Owner: theme.OwnerSource}
}
func fixture(t *testing.T, c *project.Connector) (Service, *fakeShop) {
	t.Helper()
	p, e := project.Init(project.InitOptions{Root: t.TempDir(), Project: "sample", Stores: map[string]project.Store{"alpha": {Domain: "example.myshopify.com", ThemeID: "55", RemoteOwnedPatterns: []string{"assets/remote.txt"}, Connector: c}}})
	if e != nil {
		t.Fatal(e)
	}
	s := &fakeShop{remote: theme.Tree{}, role: "unpublished"}
	svc := Service{Project: p, Shopify: s, ThemeCheckRunner: s}
	put(t, p, "layout/theme.liquid", "layout")
	put(t, p, "assets/a.txt", "source")
	put(t, p, "config/settings_schema.json", `[{"name":"theme_info","theme_name":"Example","theme_author":"Example","theme_version":"1.0.0"}]`)
	return svc, s
}
func put(t *testing.T, p project.Project, name, body string) {
	t.Helper()
	path := filepath.Join(p.Root, "theme", name)
	if e := os.MkdirAll(filepath.Dir(path), 0755); e != nil {
		t.Fatal(e)
	}
	if e := os.WriteFile(path, []byte(body), 0644); e != nil {
		t.Fatal(e)
	}
}
func TestPlanOwnershipAndFrozenInputs(t *testing.T) {
	svc, s := fixture(t, nil)
	ctx := t.Context()
	o := Options{Store: "alpha", Mode: "direct"}
	s.remote = theme.Tree{"assets/a.txt": file("editor"), "assets/remote.txt": file("keep"), "assets/unknown.txt": file("unknown")}
	pl, e := svc.Plan(ctx, o)
	if !errors.Is(e, ErrConflict) || len(pl.Conflicts) != 2 {
		t.Fatalf("expected both conflicts: %+v %v", pl.Conflicts, e)
	}
	o.TakeLocal = []string{"assets/a.txt", "assets/unknown.txt"}
	if _, e = svc.Plan(ctx, o); e == nil {
		t.Fatal("unknown deletion accepted")
	}
	delete(s.remote, "assets/unknown.txt")
	o.TakeLocal = []string{"assets/a.txt"}
	pl, e = svc.Plan(ctx, o)
	if e != nil {
		t.Fatal(e)
	}
	loaded, e := svc.LoadPlan("alpha", pl.Digest)
	if e != nil || string(loaded.FinalTree["assets/remote.txt"].Content) != "keep" {
		t.Fatalf("persisted remote payload %v", e)
	}
	s.remote["assets/remote.txt"] = file("changed")
	if _, e = svc.Apply(ctx, pl, Authorization{Execute: true}); !errors.Is(e, ErrConflict) || s.writes != 0 {
		t.Fatalf("stale apply %v", e)
	}
	pl, e = svc.Plan(ctx, o)
	if e != nil {
		t.Fatal(e)
	}
	if _, e = svc.Apply(ctx, pl, Authorization{Execute: true}); e != nil {
		t.Fatal(e)
	}
	s.remote["assets/a.txt"] = file("editor2")
	o.TakeLocal = nil
	if _, e = svc.Plan(ctx, o); !errors.Is(e, ErrConflict) {
		t.Fatal(e)
	}
	s.remote["assets/a.txt"] = file("source")
	if e = os.Remove(filepath.Join(svc.Project.Root, "theme/assets/a.txt")); e != nil {
		t.Fatal(e)
	}
	pl, e = svc.Plan(ctx, o)
	if e != nil || len(pl.Changes) != 1 || pl.Changes[0].Action != "delete" {
		t.Fatalf("managed deletion %+v %v", pl.Changes, e)
	}
}
func TestReadFirstRecovery(t *testing.T) {
	svc, s := fixture(t, nil)
	ctx := t.Context()
	p, e := svc.Plan(ctx, Options{Mode: "direct"})
	if e != nil {
		t.Fatal(e)
	}
	s.lost = true
	s.failRead = true
	r, e := svc.Apply(ctx, p, Authorization{Execute: true})
	if e == nil || r.Run.Status != "incomplete" {
		t.Fatalf("%+v %v", r, e)
	}
	s.failRead = false
	for range 2 {
		r, e = svc.Resume(ctx, "alpha", r.Run.ID, Authorization{})
		if e != nil || !r.Verified || s.writes != 1 {
			t.Fatalf("%+v %v writes=%d", r, e, s.writes)
		}
	}
}
func TestRecheckRoleSourceAndThemeCheck(t *testing.T) {
	svc, s := fixture(t, nil)
	ctx := t.Context()
	s.checkError = true
	if _, e := svc.Plan(ctx, Options{Mode: "direct"}); e == nil {
		t.Fatal("check accepted")
	}
	s.checkError = false
	p, e := svc.Plan(ctx, Options{Mode: "direct"})
	if e != nil {
		t.Fatal(e)
	}
	s.role = "live"
	if _, e = svc.Apply(ctx, p, Authorization{Execute: true}); e == nil {
		t.Fatal("live accepted")
	}
	s.role = "unpublished"
	put(t, svc.Project, "assets/b.txt", "new")
	if _, e = svc.Apply(ctx, p, Authorization{Execute: true}); e == nil || s.writes != 0 {
		t.Fatal("source drift accepted")
	}
}

func TestCreateNoBlindReplay(t *testing.T) {
	svc, s := fixture(t, nil)
	s.lost = true
	s.failRead = true
	out, e := svc.TargetCreate(t.Context(), CreateOptions{Store: "alpha", Name: "draft", Role: "unpublished"}, Authorization{Execute: true})
	if e == nil || out.Run.Status != "incomplete" || s.writes != 1 {
		t.Fatalf("%+v %v", out, e)
	}
	s.failRead = false
	out, e = svc.Resume(t.Context(), "alpha", out.Run.ID, Authorization{})
	if e != nil || !out.Verified || s.writes != 1 {
		t.Fatalf("%+v %v", out, e)
	}
}

func TestDeliverablePlanFreezesNewGovernedSchema(t *testing.T) {
	svc, _ := fixture(t, nil)
	pl, err := svc.Plan(t.Context(), Options{Mode: "direct"})
	if err != nil {
		t.Fatal(err)
	}
	if pl.Version != 2 || pl.Theme == nil || pl.Theme.ThemeKey != "default" ||
		pl.Evaluation == nil || pl.Evaluation.Purpose != "deploy" || pl.Quality == nil || !pl.Quality.Ratchet.Passed {
		t.Fatalf("delivery did not produce a governed plan: %+v", pl)
	}
}

func TestDeliveryRatchetKeepsUnchangedDebtAndRejectsChangedDebt(t *testing.T) {
	svc, shop := fixture(t, nil)
	shop.checkError = true
	shop.remote["assets/a.txt"] = file("source")
	pl, err := svc.Plan(t.Context(), Options{Mode: "direct"})
	if err != nil || pl.Quality == nil || !pl.Quality.Ratchet.Passed || pl.Quality.Ratchet.CandidateErrors != 1 ||
		pl.Quality.Ratchet.BaselineErrors != 1 {
		t.Fatalf("same legacy violation: %+v %v", pl.Quality, err)
	}
	result, err := svc.Apply(t.Context(), pl, Authorization{Execute: true})
	if err != nil || !result.Verified {
		t.Fatalf("apply qualified plan: %+v %v", result, err)
	}
	put(t, svc.Project, "assets/a.txt", "changed")
	if _, err := svc.Plan(t.Context(), Options{Mode: "direct"}); err == nil {
		t.Fatal("changed file inherited the old debt")
	}
}

type issueReportRunner struct {
	*fakeShop
	line int
}

func (r *issueReportRunner) Run(ctx context.Context, root string, args []string) ([]byte, error) {
	body, err := r.fakeShop.Run(ctx, root, args)
	if args[slices.Index(args, "--output")+1] != "json" {
		return body, err
	}
	if err == nil {
		return []byte(`{"valid":true,"issues":[],"errorCount":0,"warningCount":0,"infoCount":0}`), nil
	}
	path := filepath.Join(args[slices.Index(args, "--path")+1], "assets/a.txt")
	report := fmt.Sprintf(`{"valid":false,"errorCount":1,"warningCount":0,"infoCount":0,"issues":[{
		"filePath":%q,"check":"FixtureRule","severity":"error","message":"fixture offense",
		"startRow":%[2]d,"startColumn":1,"endRow":%[2]d,"endColumn":2}]}`, path, r.line)
	return []byte(report), err
}

func TestDeliveryRechecksIssueReports(t *testing.T) {
	svc, shop := fixture(t, nil)
	shop.checkError = true
	shop.remote["assets/a.txt"] = file("source")
	runner := &issueReportRunner{fakeShop: shop, line: 1}
	svc.ThemeCheckRunner = runner
	plan, err := svc.Plan(t.Context(), Options{Mode: "direct"})
	if err != nil || plan.Quality == nil || plan.Quality.Ratchet.BaselineErrors != 1 {
		t.Fatalf("unchanged issue: %v, %+v", err, plan.Quality)
	}
	runner.line++
	_, err = svc.Apply(t.Context(), plan, Authorization{Execute: true})
	if !errors.Is(err, ErrConflict) || shop.writes != 0 {
		t.Fatalf("changed location should stop upload: %v, writes=%d", err, shop.writes)
	}
}
