package patchregistry

import (
	"context"
	"encoding/json"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
)

func testThemeContext(root string) themecontext.Context {
	c, err := themecontext.New(root, root, "default")
	if err != nil {
		return themecontext.Context{RepoRoot: root, ThemeRoot: root, ThemeKey: "default", SourceDir: themecontext.DefaultSource}
	}
	return c
}

func TestResolverBindsVendorAnchorsToNestedTheme(t *testing.T) {
	fixture := newGitObjectFixture(t, "sha1")
	for _, key := range []string{"alpha", "beta"} {
		writeBytes(t, filepath.Join(fixture.Root, "themes", key, "theme", "sections", "main-product.liquid"), fixture.Content)
	}
	runGitTest(t, fixture.Root, "add", "themes")
	runGitTest(t, fixture.Root, "commit", "-m", "test(theme): 添加嵌套主题基线")
	revision := strings.TrimSpace(runGitTest(t, fixture.Root, "rev-parse", "HEAD"))
	theme, err := themecontext.New(fixture.Root, "themes/alpha", "alpha")
	if err != nil {
		t.Fatal(err)
	}
	resolver, err := NewResolver(context.Background(), theme)
	if err != nil {
		t.Fatal(err)
	}
	base := VendorBase{Path: "sections/main-product.liquid", Locator: GitObjectLocator{Kind: "git-object", Revision: revision, TreePath: "themes/alpha/theme/sections/main-product.liquid"}, ReviewedSHA256: fixture.ContentSHA256}
	if _, err := resolver.ResolveVendor(context.Background(), base); err != nil {
		t.Fatalf("nested anchor rejected: %v", err)
	}
	base.Locator.TreePath = "themes/beta/theme/sections/main-product.liquid"
	if _, err := resolver.ResolveVendor(context.Background(), base); err == nil {
		t.Fatal("accepted another theme's same-byte anchor")
	}
}

func TestReviewEvidenceIsThemeRelativeAndProtectsSourceLayers(t *testing.T) {
	root := t.TempDir()
	writeBytes(t, filepath.Join(root, ".composer", "reviews", "patch", "validation.json"), []byte("review"))
	reader, err := newEvidenceReader(root, "vendor-base")
	if err != nil {
		t.Fatal(err)
	}
	defer reader.Close()
	writeBytes(t, filepath.Join(root, "vendor-base", "assets", "review.json"), []byte("not evidence"))
	if _, err := reader.Read("vendor-base/assets/review.json"); err == nil {
		t.Fatal("accepted custom source as review evidence")
	}
	if body, err := reader.Read(".composer/reviews/patch/validation.json"); err != nil || string(body) != "review" {
		t.Fatalf("review=%q,%v", body, err)
	}
	for _, path := range []string{"theme/config/settings_schema.json", "overlays/review.json", "stores/alpha/review.json", "../beta/review.json", "reviews/credentials/proof.json"} {
		if validEvidencePath(path) {
			t.Errorf("unsafe evidence accepted: %q", path)
		}
	}
}

func TestRegistryV2RoundTripsWithoutDerivedWireFields(t *testing.T) {
	registry := Registry{Version: 2, Patches: []PatchEntry{{ID: "example", DeclaredState: "active", Placement: PlacementOverlayReplacement, Scope: StoreScope{Stores: []string{}, AllStores: true}, Reason: "example", Risk: "low", ExitCondition: "remove customization", Changes: []PatchChange{{Path: "templates/index.json", OldVendor: PatchAnchor{Locator: GitAnchorLocator{Kind: "git-object", Revision: strings.Repeat("1", 40), TreePath: "theme/templates/index.json"}, SHA256: strings.Repeat("a", 64)}, CurrentPatched: PatchAnchor{Locator: GitAnchorLocator{Kind: "git-blob", ObjectID: strings.Repeat("2", 40)}, SHA256: strings.Repeat("b", 64)}}}, ValidationEvidence: []EvidenceRef{{Path: ".composer/reviews/example/review.json", SHA256: strings.Repeat("c", 64)}}}}}
	body, err := json.Marshal(registry)
	if err != nil {
		t.Fatal(err)
	}
	parsed, err := parseRegistry(body)
	if err != nil {
		t.Fatalf("v2 marshal cannot be loaded: %v", err)
	}
	if len(parsed.Patches[0].Payloads) != 1 || parsed.Patches[0].Payloads[0].Path != "templates/index.json" {
		t.Fatal("derived payload identity lost")
	}
}

func TestRegistryAndResolverAcceptPortableNestedThemePrefixes(t *testing.T) {
	for _, prefix := range []string{"themes/My Theme", "themes/冬季"} {
		t.Run(prefix, func(t *testing.T) {
			fixture := newGitObjectFixture(t, "sha1")
			logicalPath := "sections/main-product.liquid"
			writeBytes(t, filepath.Join(fixture.Root, filepath.FromSlash(prefix), "vendor-base", filepath.FromSlash(logicalPath)), fixture.Content)
			writeBytes(t, filepath.Join(fixture.Root, "themes", "other", "vendor-base", filepath.FromSlash(logicalPath)), fixture.Content)
			runGitTest(t, fixture.Root, "add", "themes")
			runGitTest(t, fixture.Root, "commit", "-m", "test(theme): 验证主题路径前缀")
			revision := strings.TrimSpace(runGitTest(t, fixture.Root, "rev-parse", "HEAD"))
			registry := Registry{Version: 2, Patches: []PatchEntry{{ID: "nested", DeclaredState: "active", Placement: PlacementOverlayReplacement, Scope: StoreScope{Stores: []string{}, AllStores: true}, Reason: "nested theme", Risk: "low", ExitCondition: "remove", Changes: []PatchChange{{Path: logicalPath, OldVendor: PatchAnchor{Locator: GitAnchorLocator{Kind: "git-object", Revision: revision, TreePath: prefix + "/vendor-base/" + logicalPath}, SHA256: fixture.ContentSHA256}, CurrentPatched: PatchAnchor{Locator: GitAnchorLocator{Kind: "git-blob", ObjectID: fixture.Blob}, SHA256: fixture.ContentSHA256}}}, ValidationEvidence: []EvidenceRef{{Path: ".composer/reviews/nested/review.json", SHA256: strings.Repeat("a", 64)}}}}}
			body, err := json.Marshal(registry)
			if err != nil {
				t.Fatal(err)
			}
			registryPath := filepath.Join(fixture.Root, filepath.FromSlash(prefix), "overlays", "patches.json")
			writeBytes(t, registryPath, body)
			parsed, err := Load(registryPath)
			if err != nil {
				t.Fatalf("nested registry rejected: %v", err)
			}
			theme, err := themecontext.NewWithSource(fixture.Root, prefix, "default", "vendor-base")
			if err != nil {
				t.Fatal(err)
			}
			resolver, err := NewResolver(context.Background(), theme)
			if err != nil {
				t.Fatal(err)
			}
			base := parsed.Patches[0].VendorBases[0]
			if _, err := resolver.ResolveVendor(context.Background(), base); err != nil {
				t.Fatal(err)
			}
			base.Locator.TreePath = "themes/other/vendor-base/" + logicalPath
			if _, err := resolver.ResolveVendor(context.Background(), base); err == nil {
				t.Fatal("same bytes from another theme accepted")
			}
		})
	}
}
