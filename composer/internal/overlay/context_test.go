package overlay

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlaymanifest"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/patchregistry"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
)

func TestNestedInspectionFreezesOwnersAndRemoteOwnedPolicyWithoutGit(t *testing.T) {
	repo := t.TempDir()
	root := filepath.Join(repo, "themes", "alpha")
	writeFile(t, filepath.Join(root, "theme", "config", "settings_schema.json"), `[{"name":"theme_info","theme_name":"Neutral","theme_author":"Example","theme_version":"1"}]`)
	writeFile(t, filepath.Join(root, "theme", "layout", "theme.liquid"), "original")
	writeFile(t, filepath.Join(root, "theme", "assets", "external.js"), "remote")
	writeFile(t, filepath.Join(root, "overlays", "manifest.json"), `{"version":2,"id":"customizations","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}`)
	writeFile(t, filepath.Join(root, "overlays", "patches.json"), `{"version":2,"patches":[]}`)
	writeFile(t, filepath.Join(root, "overlays", "assets", "custom.js"), "custom")
	writeFile(t, filepath.Join(root, "stores", "alpha", "templates", "index.json"), `{"sections":{},"order":[]}`)
	c, err := themecontext.New(repo, root, "alpha")
	if err != nil {
		t.Fatal(err)
	}
	inspection, err := Inspect(context.Background(), InspectOptions{Context: c, Store: "alpha", Purpose: PurposeDev, RemoteOwnedPatterns: []string{"assets/external*"}})
	if err != nil {
		t.Fatal(err)
	}
	if inspection.PreflightStatus() != PreflightReady {
		t.Fatalf("preflight: %+v", inspection.Report())
	}
	for _, file := range inspection.FrozenFiles() {
		if file.Path == "assets/external.js" {
			t.Fatal("remote-owned path entered artifact")
		}
	}
	for _, owner := range inspection.MaterializedOwners() {
		if owner.ThemeKey != "alpha" {
			t.Fatalf("missing theme owner: %+v", owner)
		}
		if _, err := c.ThemePath(owner.SourcePath); err != nil {
			t.Fatalf("owner escaped theme: %+v, %v", owner, err)
		}
	}
	writeFile(t, filepath.Join(root, "theme", "layout", "theme.liquid"), "changed after inspection")
	out := filepath.Join(root, ".composer", "runtime", "alpha")
	if _, err := Materialize(context.Background(), inspection, out); err != nil {
		t.Fatal(err)
	}
	assertFile(t, filepath.Join(out, "layout", "theme.liquid"), "original")
	if _, err := os.Stat(filepath.Join(out, "assets", "external.js")); !os.IsNotExist(err) {
		t.Fatalf("remote-owned output exists: %v", err)
	}
	report := inspection.ExpectedMaterializationReport()
	if report.ThemeKey != "alpha" || report.ThemeRoot != "themes/alpha" || report.RemoteOwnedPolicySHA256 == "" {
		t.Fatalf("identity missing: %+v", report)
	}
	writeFile(t, filepath.Join(out, "assets", "external.js"), "observed remote bytes")
	if _, err := MaterializePreserving(context.Background(), inspection, out); err != nil {
		t.Fatal(err)
	}
	assertFile(t, filepath.Join(out, "assets", "external.js"), "observed remote bytes")
}

func TestInspectionRejectsDuplicateKeysInStoreData(t *testing.T) {
	fixture := newMaterializerFixture(t)
	writeFile(t, fixture.storeFile, `{"sections":{},"sections":{"changed":{}}}`)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err == nil && inspection.PreflightStatus() != PreflightBlocked {
		t.Fatal("duplicate store keys accepted")
	}
}

func TestDirectSourcePatchMaterializesFromFrozenSource(t *testing.T) {
	fixture := newMaterializerFixture(t)
	body := []byte("{% comment %} composer-patch:main-product-b2:begin {% endcomment %}\ncustom\n{% comment %} composer-patch:main-product-b2:end {% endcomment %}\n")
	writeBinary(t, fixture.vendorFile, body)
	if err := os.Remove(fixture.overlayFile); err != nil {
		t.Fatal(err)
	}
	patch := &fixture.registry.Patches[0]
	patch.Placement = patchregistry.PlacementDirectSource
	patch.Scope = patchregistry.StoreScope{Stores: []string{}, AllStores: true}
	oid := strings.TrimSpace(runMaterializerGit(t, fixture.root, "hash-object", "-w", "theme/"+fixture.payloadPath))
	patch.Payloads[0].Locator.ObjectID = oid
	patch.Payloads[0].ReviewedSHA256 = sha256HexBytes(body)
	base := patch.VendorBases[0]
	patch.Changes = []patchregistry.PatchChange{{Path: fixture.payloadPath, OldVendor: patchregistry.PatchAnchor{Locator: patchregistry.GitAnchorLocator{Kind: base.Locator.Kind, Revision: base.Locator.Revision, TreePath: base.Locator.TreePath}, SHA256: base.ReviewedSHA256}, CurrentPatched: patchregistry.PatchAnchor{Locator: patchregistry.GitAnchorLocator{Kind: "git-blob", ObjectID: oid}, SHA256: sha256HexBytes(body)}}}
	fixture.registry.Version = 2
	fixture.rewritePatchReview(t, 0, ".composer/reviews/direct/review.json")
	fixture.rewriteRegistry(t)
	fixture.writeManifest(t, overlaymanifest.Manifest{Version: 2, ID: "all", IncludeMode: "all", Includes: []string{}, Excludes: []string{}, Stores: []string{}, AllStores: true})
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	if inspection.PreflightStatus() != PreflightReady {
		t.Fatalf("direct source gate: %+v", inspection.Report())
	}
	protectedOptions := fixture.options(PurposeBuild, "")
	protectedOptions.RemoteOwnedPatterns = []string{fixture.payloadPath}
	protected, err := Inspect(context.Background(), protectedOptions)
	if err != nil {
		t.Fatal(err)
	}
	if protected.PreflightStatus() != PreflightBlocked || !containsFinding(protected.Report().Findings, "remote_owned_patch_conflict") {
		t.Fatalf("remote-owned direct-source patch was not blocked: %+v", protected.Report())
	}
	writeFile(t, fixture.vendorFile, "changed after inspect")
	report, err := Materialize(context.Background(), inspection, fixture.outRoot)
	if err != nil {
		t.Fatal(err)
	}
	assertBinaryFile(t, filepath.Join(fixture.outRoot, filepath.FromSlash(fixture.payloadPath)), body)
	if !report.Patches[0].Materialized {
		t.Fatal("direct source patch not reported as materialized")
	}
}

func TestInspectionKeepsTwoStoreDataAndOwnersSeparate(t *testing.T) {
	fixture := newMaterializerFixture(t)
	writeFile(t, filepath.Join(fixture.root, "stores", "beta", "templates", "index.json"), `{"sections":{"beta":{}}}`)
	alpha, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	betaOptions := fixture.options(PurposeBuild, "")
	betaOptions.Store = "beta"
	beta, err := Inspect(context.Background(), betaOptions)
	if err != nil {
		t.Fatal(err)
	}
	if alpha.PreflightStatus() != PreflightReady || beta.PreflightStatus() != PreflightReady {
		t.Fatalf("store preflight: alpha=%+v beta=%+v", alpha.Report(), beta.Report())
	}
	for _, test := range []struct {
		store, want string
		inspection  Inspection
	}{{"alpha", `{"sections":{}}`, alpha}, {"beta", `{"sections":{"beta":{}}}`, beta}} {
		out := filepath.Join(fixture.root, "dist", test.store)
		if _, err := Materialize(context.Background(), test.inspection, out); err != nil {
			t.Fatal(err)
		}
		assertFile(t, filepath.Join(out, "templates", "index.json"), test.want)
		for _, owner := range test.inspection.MaterializedOwners() {
			if owner.RuntimePath == "templates/index.json" && owner.SourcePath != "stores/"+test.store+"/templates/index.json" {
				t.Fatalf("cross-store owner: %+v", owner)
			}
		}
	}
}

func TestInspectionGovernanceIdentityChangesWithoutArtifactByteChanges(t *testing.T) {
	fixture := newMaterializerFixture(t)
	before, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	fixture.registry.Patches[0].Reason = "updated review context"
	fixture.rewriteRegistry(t)
	after, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	a, b := before.ExpectedMaterializationReport(), after.ExpectedMaterializationReport()
	if a.RegistrySHA256 == "" || a.RegistrySHA256 == b.RegistrySHA256 {
		t.Fatal("registry review context change did not invalidate governance identity")
	}
	if a.ManifestSHA256 == "" || a.ManifestSHA256 != b.ManifestSHA256 {
		t.Fatal("unchanged manifest identity drifted")
	}
	if a.MaterializedRootSHA256 == nil || b.MaterializedRootSHA256 == nil || *a.MaterializedRootSHA256 != *b.MaterializedRootSHA256 {
		t.Fatal("fixture unexpectedly changed artifact bytes")
	}
}

func TestRemoteOwnedPunctuationFilesNeverEnterManagedArtifactOrOwners(t *testing.T) {
	fixture := newMaterializerFixture(t)
	for _, file := range []string{"chunk[1].js", "chunk{1}.js"} {
		writeFile(t, filepath.Join(fixture.root, "theme", "assets", file), "remote-owned")
	}
	options := fixture.options(PurposeBuild, "")
	options.RemoteOwnedPatterns = []string{"assets/**"}
	inspection, err := Inspect(context.Background(), options)
	if err != nil {
		t.Fatal(err)
	}
	for _, file := range inspection.FrozenFiles() {
		if strings.HasPrefix(file.Path, "assets/") {
			t.Errorf("remote-owned file leaked: %s", file.Path)
		}
	}
	for _, owner := range inspection.MaterializedOwners() {
		if strings.HasPrefix(owner.RuntimePath, "assets/") {
			t.Errorf("remote-owned owner leaked: %+v", owner)
		}
	}
}

func TestInspectRejectsSymlinkedStoreAncestorWithoutRegistry(t *testing.T) {
	fixture := newMaterializerFixture(t)
	configureV2ManagedAdditiveFixture(t, fixture)
	external := filepath.Join(t.TempDir(), "stores")
	stores := filepath.Join(fixture.root, "stores")
	if err := os.Rename(stores, external); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(external, stores); err != nil {
		t.Fatal(err)
	}
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err == nil {
		t.Fatalf("froze outside store through symlink: %+v", inspection.MaterializedOwners())
	}
}

func TestInspectRejectsPartialOverlaySnapshotWithControlFiles(t *testing.T) {
	fixture := newMaterializerFixture(t)
	configureV2ManagedAdditiveFixture(t, fixture)
	writeFile(t, filepath.Join(fixture.root, "overlays", "assets", "a.js"), "selected")
	if err := os.Mkdir(filepath.Join(fixture.root, "overlays", "assets", "cache"), 0o755); err != nil {
		t.Fatal(err)
	}
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err == nil {
		t.Fatalf("partial overlay scan yielded %s: %+v", inspection.PreflightStatus(), inspection.FrozenFiles())
	}
}

func TestContainedMaterializationAcceptsXInParent(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	out := filepath.Join(fixture.root, "snapshots", "alpha", "box", "theme")
	if _, err := Materialize(context.Background(), inspection, out); err != nil {
		t.Fatal(err)
	}
	if _, err := InspectThemeTreeContained(fixture.root, out); err != nil {
		t.Fatal(err)
	}
}

func TestRemoteOwnershipDoesNotBlockAnotherStoreScopedPatch(t *testing.T) {
	fixture := newMaterializerFixture(t)
	fixture.registry.Patches[0].Scope = patchregistry.StoreScope{Stores: []string{"beta"}}
	fixture.rewriteRegistry(t)
	fixture.writeManifest(t, overlaymanifest.Manifest{Version: 2, ID: "all-stores", IncludeMode: "all", Includes: []string{}, Excludes: []string{}, Stores: []string{}, AllStores: true})
	writeFile(t, filepath.Join(fixture.root, "stores", "beta", "templates", "index.json"), `{"sections":{}}`)
	for _, test := range []struct {
		name, store string
		protect     bool
		want        PreflightStatus
	}{{"other store", "alpha", true, PreflightReady}, {"owning store", "beta", false, PreflightReady}, {"same store conflict", "beta", true, PreflightBlocked}} {
		t.Run(test.name, func(t *testing.T) {
			options := fixture.options(PurposeBuild, "")
			options.Store = test.store
			if test.protect {
				options.RemoteOwnedPatterns = []string{fixture.payloadPath}
			}
			inspection, err := Inspect(context.Background(), options)
			if err != nil {
				t.Fatal(err)
			}
			if inspection.PreflightStatus() != test.want {
				t.Fatalf("preflight=%s findings=%+v", inspection.PreflightStatus(), inspection.Report().Findings)
			}
		})
	}
}

func TestInspectRejectsCrossLayerFileDirectoryCollisions(t *testing.T) {
	for _, test := range []struct {
		name        string
		sourcePaths []string
		overlayPath string
	}{
		{"nonadjacent parent", []string{"assets/a", "assets/a-b"}, "assets/a/child.js"},
		{"case ambiguous directory", []string{"assets/Foo/a.js"}, "assets/foo/b.js"},
	} {
		t.Run(test.name, func(t *testing.T) {
			fixture := newMaterializerFixture(t)
			configureV2ManagedAdditiveFixture(t, fixture)
			for _, path := range test.sourcePaths {
				writeFile(t, filepath.Join(fixture.root, "theme", filepath.FromSlash(path)), "source")
			}
			writeFile(t, filepath.Join(fixture.root, "overlays", filepath.FromSlash(test.overlayPath)), "overlay")
			inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
			if err == nil {
				t.Fatalf("unmaterializable tree yielded %s", inspection.PreflightStatus())
			}
		})
	}
}

func TestInspectRejectsEmptyManagedArtifact(t *testing.T) {
	fixture := newMaterializerFixture(t)
	configureV2ManagedAdditiveFixture(t, fixture)
	options := fixture.options(PurposeBuild, "")
	options.RemoteOwnedPatterns = []string{"**"}
	if inspection, err := Inspect(context.Background(), options); err == nil {
		t.Fatalf("empty managed artifact was %s", inspection.PreflightStatus())
	}
}

func TestClonedProjectTreatsMissingStoreLayerAsReadOnlyEmpty(t *testing.T) {
	fixture := newMaterializerFixture(t)
	configureV2ManagedAdditiveFixture(t, fixture)
	runMaterializerGit(t, fixture.root, "add", "overlays")
	runMaterializerGit(t, fixture.root, "commit", "-m", "neutral controls")
	for _, parentExists := range []bool{false, true} {
		clone := filepath.Join(t.TempDir(), "clone")
		runMaterializerGit(t, fixture.root, "clone", "--no-hardlinks", fixture.root, clone)
		if parentExists {
			if err := os.Mkdir(filepath.Join(clone, "stores"), 0o755); err != nil {
				t.Fatal(err)
			}
		}
		c, err := themecontext.New(clone, clone, "default")
		if err != nil {
			t.Fatal(err)
		}
		inspection, err := Inspect(context.Background(), InspectOptions{Context: c, Store: "alpha", Purpose: PurposeBuild})
		if err != nil || inspection.PreflightStatus() != PreflightReady {
			t.Fatalf("cloned empty store: status=%s err=%v", inspection.PreflightStatus(), err)
		}
		for _, owner := range inspection.MaterializedOwners() {
			if owner.Layer == MaterializedLayerStore {
				t.Fatalf("missing store created owner: %+v", owner)
			}
		}
		if _, err := os.Lstat(filepath.Join(clone, "stores", "alpha")); !os.IsNotExist(err) {
			t.Fatalf("inspection wrote store layer: %v", err)
		}
		if !parentExists {
			if _, err := os.Lstat(filepath.Join(clone, "stores")); !os.IsNotExist(err) {
				t.Fatalf("inspection wrote store parent: %v", err)
			}
		}
	}
}

func TestMissingStoreDoesNotBypassUnsafeParent(t *testing.T) {
	for _, link := range []bool{false, true} {
		fixture := newMaterializerFixture(t)
		configureV2ManagedAdditiveFixture(t, fixture)
		stores := filepath.Join(fixture.root, "stores")
		if err := os.Rename(stores, stores+"-original"); err != nil {
			t.Fatal(err)
		}
		if link {
			if err := os.Symlink(t.TempDir(), stores); err != nil {
				t.Fatal(err)
			}
		} else {
			writeFile(t, stores, "not a directory")
		}
		if _, err := Inspect(context.Background(), fixture.options(PurposeBuild, "")); err == nil {
			t.Fatal("missing leaf bypassed unsafe parent")
		}
	}
}
