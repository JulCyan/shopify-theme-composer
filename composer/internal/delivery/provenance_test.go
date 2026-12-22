package delivery

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/patchregistry"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"gopkg.in/yaml.v3"
)

func TestResumeReadsRemoteWithChangedSource(t *testing.T) {
	svc, shop := fixture(t, nil)
	p, err := svc.Plan(t.Context(), Options{Mode: "direct"})
	if err != nil {
		t.Fatal(err)
	}
	shop.lost = true
	shop.failRead = true
	original, err := svc.Apply(t.Context(), p, Authorization{Execute: true})
	if err == nil || original.Run.Status != "incomplete" {
		t.Fatal(err, original.Run.Status)
	}
	shop.failRead = false
	put(t, svc.Project, "assets/a.txt", "new draft")
	reads, writes := shop.pulls, shop.writes
	result, err := svc.Resume(t.Context(), "alpha", original.Run.ID, Authorization{})
	if err != nil || !result.Verified || !result.SourceDrift || shop.pulls <= reads || shop.writes != writes {
		t.Fatalf("resume %+v, pulls %d→%d, writes %d→%d: %v", result, reads, shop.pulls, writes, shop.writes, err)
	}
	draft, err := os.ReadFile(filepath.Join(svc.Project.Root, "theme/assets/a.txt"))
	if err != nil || string(draft) != "new draft" {
		t.Fatalf("source draft changed: %q %v", draft, err)
	}
}

func TestFailedReadbackJournalsEachResume(t *testing.T) {
	svc, shop := fixture(t, nil)
	ctx := t.Context()
	p, err := svc.Plan(ctx, Options{Mode: "direct"})
	if err != nil {
		t.Fatal(err)
	}
	shop.lost, shop.failRead = true, true
	original, err := svc.Apply(ctx, p, Authorization{Execute: true})
	if err == nil || original.Run.Status != runstate.Incomplete {
		t.Fatal(err, original.Run.Status)
	}

	parent := original.Run.ID
	seen := map[string]bool{parent: true}
	for range 2 {
		before := shop.pulls
		out, err := svc.Resume(ctx, "alpha", parent, Authorization{})
		if err == nil || out.Run.Command != "deploy-resume" || out.Run.ID == "" || seen[out.Run.ID] ||
			out.Run.Status != runstate.Incomplete || out.Run.Error == "" || out.Run.NextAction == "" ||
			shop.pulls != before+1 || shop.writes != 1 {
			t.Fatalf("failed recovery lacks independent evidence: %+v, pulls %d→%d, writes=%d: %v", out, before, shop.pulls, shop.writes, err)
		}
		reopened, err := runstate.Load(svc.Project, "alpha", out.Run.ID)
		if err != nil {
			t.Fatal(err)
		}
		witness, err := fsutil.ReadFile(reopened.Dir(), "evidence/parent.json")
		var reference struct {
			Run string `json:"run"`
		}
		if err != nil || json.Unmarshal(witness, &reference) != nil || reference.Run != parent {
			t.Fatalf("recovery parent = %q, want %q: %v", reference.Run, parent, err)
		}
		if len(reopened.Manifest.Steps) != 1 || reopened.Manifest.Steps[0].Name != "readback" ||
			reopened.Manifest.Steps[0].Status != runstate.Incomplete {
			t.Fatalf("terminal readback evidence missing: %+v", reopened.Manifest.Steps)
		}
		seen[out.Run.ID] = true
		parent = out.Run.ID
	}

	shop.failRead = false
	out, err := svc.Resume(ctx, "alpha", parent, Authorization{})
	if err != nil || !out.Verified || shop.writes != 1 {
		t.Fatalf("independent readback should recover without upload replay: %+v %v", out, err)
	}
}

func TestDeploymentBaselineDoesNotCrossThemeIdentities(t *testing.T) {
	svc, _ := fixture(t, nil)
	p, err := svc.Plan(t.Context(), Options{Mode: "direct"})
	if err != nil {
		t.Fatal(err)
	}
	r, err := svc.Apply(t.Context(), p, Authorization{Execute: true})
	if err != nil || !r.Verified {
		t.Fatal(err)
	}
	old, err := svc.scope("alpha", p.Target.Context)
	if err != nil {
		t.Fatal(err)
	}
	oldFile := filepath.Join(old.p.Root, filepath.FromSlash(old.dir()), filepath.FromSlash(old.baselinePath(p.Target)))
	contents, err := os.ReadFile(oldFile)
	if err != nil {
		t.Fatal(err)
	}
	c := svc.Project.Config
	c.Theme.Key = "new-local-theme"
	st := c.Stores["alpha"]
	st.Theme = c.Theme.Key
	c.Stores["alpha"] = st
	data, err := yaml.Marshal(c)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(svc.Project.ConfigRoot, "composer.yaml"), data, 0644); err != nil {
		t.Fatal(err)
	}
	svc.Project, err = project.Load(svc.Project.ConfigRoot)
	if err != nil {
		t.Fatal(err)
	}
	newPlan, err := svc.Plan(t.Context(), Options{Mode: "direct"})
	if err != nil || newPlan.Baseline != "" || newPlan.BaselineRun != "" {
		t.Fatalf("fresh theme inherited an old baseline: %q %q %v", newPlan.Baseline, newPlan.BaselineRun, err)
	}
	preserved, err := os.ReadFile(oldFile)
	if err != nil || string(preserved) != string(contents) {
		t.Fatalf("previous receipt changed: %v", err)
	}
}

func TestConnectorSourceCommitMustCoverArtifact(t *testing.T) {
	svc, shop, receiver := repository(t)
	root := svc.Project.Root
	ctx := t.Context()
	put(t, svc.Project, "assets/a.txt", "uncommitted-review")
	p, err := svc.Plan(ctx, Options{Mode: "connector"})
	if err != nil {
		t.Fatal(err)
	}
	r, err := svc.Apply(ctx, p, Authorization{Execute: true, Push: true})
	if !errors.Is(err, ErrConflict) || r.Prepared != "" || r.GitPushAttempted || shop.writes != 0 ||
		gitTest(t, receiver, "for-each-ref", "refs/heads") != "" ||
		gitTest(t, root, "for-each-ref", "refs/heads/artifact") != "" {
		t.Fatalf("dirty source produced Connector effects: %+v %v", r, err)
	}

	gitTest(t, root, "add", "--", "theme/assets/a.txt")
	gitTest(t, root, "commit", "-qm", "commit reviewed theme input")
	if err := os.WriteFile(filepath.Join(root, "notes.md"), []byte("unrelated draft"), 0644); err != nil {
		t.Fatal(err)
	}
	p, err = svc.Plan(ctx, Options{Mode: "connector"})
	if err != nil {
		t.Fatal(err)
	}
	r, err = svc.Apply(ctx, p, Authorization{Execute: true})
	if err != nil || r.Lineage == nil || r.Prepared == "" {
		t.Fatalf("unrelated draft blocked committed source: %+v %v", r, err)
	}
	source := gitTest(t, root, "show", r.Lineage.SourceCommit+":theme/assets/a.txt")
	artifact := gitTest(t, root, "show", r.Prepared+":assets/a.txt")
	if source != artifact || source != "uncommitted-review" {
		t.Errorf("source commit records %q, prepared deployed bytes %q", source, artifact)
	}
}

func TestConnectorSourceCommitMustCoverNestedPatchEvidence(t *testing.T) {
	svc, _, _ := repository(t)
	root := svc.Project.Root
	const payload = "assets/a.txt"
	const reviewName = "reviews/fixture.json"
	const validationName = "reviews/validation.json"
	write := func(name string, body []byte) {
		t.Helper()
		full := filepath.Join(root, name)
		if err := os.MkdirAll(filepath.Dir(full), 0755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, body, 0644); err != nil {
			t.Fatal(err)
		}
	}
	marshal := func(v any) []byte {
		t.Helper()
		b, err := json.Marshal(v)
		if err != nil {
			t.Fatal(err)
		}
		return b
	}

	vendor := gitTest(t, root, "rev-parse", "HEAD")
	patched, validation := []byte("reviewed replacement"), []byte(`{"result":"pass"}`)
	write("overlays/"+payload, patched)
	write(validationName, validation)
	blobID := gitTest(t, root, "hash-object", "-w", "overlays/"+payload)
	vendorHash, patchedHash := fsutil.Hash([]byte("source")), fsutil.Hash(patched)
	locator := patchregistry.GitBlobLocator{Kind: "git-blob", ObjectID: blobID}
	review := patchregistry.PatchReviewEvidence{
		SchemaVersion: 1, PatchID: "fixture", Result: "approved", Reviewer: "fixture", ReviewedAt: "2026-01-01T00:00:00Z",
		ReviewedVendorHashes: map[string]string{payload: vendorHash}, ReviewedPayloadHashes: map[string]string{payload: patchedHash},
		ReviewedPayloadLocators: map[string]patchregistry.GitBlobLocator{payload: locator},
		Validations:             []patchregistry.ValidationRef{{Kind: "test", Result: "pass", Evidence: patchregistry.EvidenceRef{Path: validationName, SHA256: fsutil.Hash(validation)}}},
	}
	body := marshal(review)
	write(reviewName, body)
	write("overlays/patches.json", marshal(patchregistry.Registry{Version: 1, Patches: []patchregistry.PatchEntry{{
		ID: "fixture", DeclaredState: "active", Scope: patchregistry.StoreScope{AllStores: true, Stores: []string{}},
		Reason: "fixture", Risk: "low", UpgradeStrategy: "three-way-rebase", ExitCondition: "remove fixture",
		Payloads: []patchregistry.PayloadReview{{Path: payload, Locator: locator, ReviewedSHA256: patchedHash}},
		VendorBases: []patchregistry.VendorBase{{Path: payload, ReviewedSHA256: vendorHash,
			Locator: patchregistry.GitObjectLocator{Kind: "git-object", Revision: vendor, TreePath: "theme/" + payload}}},
		ValidationEvidence: []patchregistry.EvidenceRef{{Path: reviewName, SHA256: fsutil.Hash(body)}},
	}}}))
	gitTest(t, root, "add", "--", "overlays", reviewName)
	gitTest(t, root, "commit", "-qm", "commit reviewed replacement without nested evidence")

	opts := Options{Mode: "connector"}
	p, err := svc.Plan(t.Context(), opts)
	if err != nil {
		t.Fatal(err)
	}
	r, err := svc.Apply(t.Context(), p, Authorization{Execute: true})
	if !errors.Is(err, ErrConflict) || !strings.Contains(err.Error(), validationName) || r.Prepared != "" {
		t.Fatalf("uncommitted nested evidence accepted: %+v %v", r, err)
	}
	gitTest(t, root, "add", "--", validationName)
	gitTest(t, root, "commit", "-qm", "commit review validation evidence")
	p, err = svc.Plan(t.Context(), opts)
	if err != nil {
		t.Fatal(err)
	}
	r, err = svc.Apply(t.Context(), p, Authorization{Execute: true})
	if err != nil || r.Prepared == "" || gitTest(t, root, "show", r.Prepared+":"+payload) != string(patched) {
		t.Fatalf("committed patch provenance did not prepare: %+v %v", r, err)
	}
}

func TestConnectorSourceCommitMustCoverManifestWhenArtifactUnchanged(t *testing.T) {
	svc, _, _ := repository(t)
	root := svc.Project.Root
	ctx := t.Context()
	options := Options{Mode: "connector"}
	original, err := svc.Plan(ctx, options)
	if err != nil {
		t.Fatal(err)
	}
	name := filepath.Join(root, "overlays/manifest.json")
	body, err := os.ReadFile(name)
	if err != nil {
		t.Fatal(err)
	}
	changed := strings.Replace(string(body), "default-overlays", "new-overlay-id", 1)
	if changed == string(body) {
		t.Fatal("manifest fixture did not change")
	}
	if err := os.WriteFile(name, []byte(changed), 0644); err != nil {
		t.Fatal(err)
	}
	p, err := svc.Plan(ctx, options)
	if err != nil {
		t.Fatal(err)
	}
	if p.Evaluation.ManifestSHA256 == original.Evaluation.ManifestSHA256 ||
		p.Evaluation.MaterializedRootSHA256 == nil || original.Evaluation.MaterializedRootSHA256 == nil ||
		*p.Evaluation.MaterializedRootSHA256 != *original.Evaluation.MaterializedRootSHA256 {
		t.Fatal("fixture must change manifest provenance while preserving the artifact bytes")
	}
	result, err := svc.Apply(ctx, p, Authorization{Execute: true})
	if !errors.Is(err, ErrConflict) || !strings.Contains(err.Error(), "overlays/manifest.json") || result.Prepared != "" {
		t.Fatalf("uncommitted governance accepted: %+v %v", result, err)
	}
}
