package themefs

import (
	"os"
	"path/filepath"
	"testing"
)

func TestClassifyStoreOverlayJSON(t *testing.T) {
	overlayPaths := []string{
		"config/settings_data.json",
		"sections/header-group.json",
		"templates/product.featured.json",
		"templates/customers/login.json",
	}

	for _, path := range overlayPaths {
		if got := Classify(path); got != StoreOverlay {
			t.Fatalf("Classify(%q) = %q, want %q", path, got, StoreOverlay)
		}
	}
}

func TestClassifySharedSource(t *testing.T) {
	sharedPaths := []string{
		"assets/theme.js",
		"config/settings_schema.json",
		"sections/main-product.liquid",
		"templates/gift_card.liquid",
	}

	for _, path := range sharedPaths {
		if got := Classify(path); got != SharedSource {
			t.Fatalf("Classify(%q) = %q, want %q", path, got, SharedSource)
		}
	}
}

func TestValidateThemeRootRejectsUnsupportedTopLevelDirectory(t *testing.T) {
	root := t.TempDir()
	if err := os.Mkdir(filepath.Join(root, "theme"), 0o755); err != nil {
		t.Fatal(err)
	}

	err := ValidateThemeRoot(root)
	if err == nil {
		t.Fatal("ValidateThemeRoot accepted unsupported top-level directory")
	}
}

func TestValidateThemeRootAcceptsShopifyThemeDirectories(t *testing.T) {
	root := t.TempDir()
	for _, dir := range AllowedRootDirs() {
		if err := os.Mkdir(filepath.Join(root, dir), 0o755); err != nil {
			t.Fatal(err)
		}
	}

	if err := ValidateThemeRoot(root); err != nil {
		t.Fatalf("ValidateThemeRoot returned error: %v", err)
	}
}
