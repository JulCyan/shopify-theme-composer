package theme

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
)

func governedProject(t *testing.T) project.Project {
	t.Helper()
	from := t.TempDir()
	put(t, filepath.Join(from, "layout/theme.liquid"), "{{ content_for_header }}{{ content_for_layout }}")
	put(t, filepath.Join(from, "config/settings_schema.json"), `[{"name":"theme_info","theme_name":"Example","theme_author":"Example","theme_version":"1.0"}]`)
	put(t, filepath.Join(from, "config/settings_data.json"), `{"current":{}}`)
	p, err := project.Init(project.InitOptions{Root: t.TempDir(), From: from, Project: "example", Stores: map[string]project.Store{
		"alpha": {Domain: "example.myshopify.com"}, "beta": {Domain: "beta.myshopify.com"},
	}})
	if err != nil {
		t.Fatal(err)
	}
	p.Config.Theme.SharedData, _, err = InspectSource(t.Context(), p)
	if err != nil {
		t.Fatal(err)
	}
	return p
}

func TestComposeUsesGovernedManifestSelection(t *testing.T) {
	t.Parallel()
	p := governedProject(t)
	put(t, filepath.Join(p.Root, "overlays/assets/custom.css"), "selected payload")
	put(t, filepath.Join(p.Root, "overlays/manifest.json"), `{"version":2,"id":"alpha-custom","includeMode":"all","includes":[],"excludes":[],"stores":["alpha"],"allStores":false}`)
	a, err := Compose(p, "alpha")
	if err != nil {
		t.Fatal(err)
	}
	b, err := Compose(p, "beta")
	if err != nil {
		t.Fatal(err)
	}
	file, ok := a.Tree["assets/custom.css"]
	if !ok || string(file.Bytes) != "selected payload" || file.Owner != OwnerOverlay || file.SourcePath != "overlays/assets/custom.css" {
		t.Fatalf("managed additive missing or wrong owner: %#v", file)
	}
	if _, ok := b.Tree["assets/custom.css"]; ok {
		t.Fatal("alpha-only selection leaked into beta")
	}
}

func TestComposeAppliesRemoteOwnershipPolicy(t *testing.T) {
	t.Parallel()
	p := governedProject(t)
	put(t, filepath.Join(p.Root, "theme/assets/app-generated.js"), "remote owned")
	p.Config.RemoteOwnedPatterns = []string{"assets/app-*"}
	b, err := Compose(p, "alpha")
	if err != nil {
		t.Fatal(err)
	}
	if _, exists := b.Tree["assets/app-generated.js"]; exists {
		t.Fatal("remote-owned bytes entered managed artifact")
	}
}

func TestComposeRejectsStoreSettingsSchemaOwnership(t *testing.T) {
	t.Parallel()
	p := governedProject(t)
	put(t, filepath.Join(p.Root, "stores/alpha/config/settings_schema.json"), `[]`)
	if _, err := Compose(p, "alpha"); err == nil {
		t.Fatal("store took ownership of shared schema")
	}
}

func TestFrozenBuildMaterializesOriginalInspection(t *testing.T) {
	t.Parallel()
	p := governedProject(t)
	b, err := Compose(p, "alpha")
	if err != nil {
		t.Fatal(err)
	}
	put(t, filepath.Join(p.Root, "theme/layout/theme.liquid"), "new user edit")
	out := filepath.Join(p.Root, "dist/alpha")
	if err := Materialize(b, out); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(filepath.Join(out, "layout/theme.liquid"))
	if err != nil || strings.Contains(string(data), "new user edit") {
		t.Fatalf("materialization reread source: %q, %v", data, err)
	}
}

func TestReadRejectsNonShopifyJSONC(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	put(t, filepath.Join(root, "templates/index.json"), "/* arbitrary comment */{\"sections\":{},\"order\":[]}")
	if _, err := Read(root); err == nil {
		t.Fatal("non-governed JSONC entered source parsing")
	}
}

func TestMaterializePreservesUserFilesInExistingOutput(t *testing.T) {
	p := governedProject(t)
	b, err := Compose(p, "alpha")
	if err != nil {
		t.Fatal(err)
	}
	out := filepath.Join(p.Root, "dist/alpha")
	put(t, filepath.Join(out, "user-notes.txt"), "user content")
	if err := Materialize(b, out); err == nil {
		t.Error("replaced an output containing user content")
	}
	body, err := os.ReadFile(filepath.Join(out, "user-notes.txt"))
	if err != nil || string(body) != "user content" {
		t.Fatalf("user file lost: %q %v", body, err)
	}
}

func TestEmptyObservationHasCanonicalDigest(t *testing.T) {
	empty := Tree{}
	raw := RawDigest(empty)
	semantic, err := SemanticDigest(empty)
	if len(raw) != 64 || err != nil || raw != semantic {
		t.Fatalf("empty observation identity raw=%q semantic=%q err=%v", raw, semantic, err)
	}
}

func TestBuildAllowsExplicitSafeOutput(t *testing.T) {
	p := governedProject(t)
	b, err := Compose(p, "alpha")
	if err != nil {
		t.Fatal(err)
	}
	if err := Materialize(b, filepath.Join(p.Root, "snapshots/alpha/base/theme")); err != nil {
		t.Fatal(err)
	}
}
