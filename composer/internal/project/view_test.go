package project

import (
	"os"
	"path/filepath"
	"testing"
)

func TestLoadProjectsOnlyComposerConfig(t *testing.T) {
	root := t.TempDir()
	if err := os.MkdirAll(filepath.Join(root, "themes", "primary"), 0755); err != nil {
		t.Fatal(err)
	}
	body := []byte("version: 2\nproject: fixture\ntheme: {key: primary, root: themes/primary}\nremote_owned_patterns: [assets/remote-*]\nstores:\n  alpha:\n    domain: alpha.myshopify.com\n    remote_owned_patterns: [templates/remote.*]\n")
	if err := os.WriteFile(filepath.Join(root, "composer.yaml"), body, 0644); err != nil {
		t.Fatal(err)
	}
	cfg, err := LoadView(filepath.Join(root, "themes", "primary"))
	if err != nil {
		t.Fatal(err)
	}
	store, ok := cfg.Store("alpha")
	if !ok || store.ShopifyStore != "alpha.myshopify.com" {
		t.Fatalf("store=%+v", store)
	}
	if cfg.Context.ThemeKey != "primary" || !store.RemotePolicy.Match("assets/remote-generated.js") || !store.RemotePolicy.Match("templates/remote.test.json") {
		t.Fatalf("context/policy=%+v", cfg)
	}
}
