package theme

import (
	"context"
	"os"
	"path/filepath"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
)

func TestEvaluateStandaloneProjectWithoutWorkflowTooling(t *testing.T) {
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	files := map[string]string{"overlays/manifest.json": `{"version":2,"id":"fixture","includeMode":"all","includes":[],"excludes":[],"stores":["alpha"],"allStores":false}`, "overlays/patches.json": `{"version":2,"patches":[]}`, "composer.yaml": "version: 2\nproject: fixture\nstores:\n  alpha:\n    domain: alpha.myshopify.com\n", "theme/layout/theme.liquid": "{{ content_for_layout }}", "theme/config/settings_schema.json": "[{\"name\":\"theme_info\",\"theme_name\":\"Fixture\",\"theme_author\":\"Fixture\",\"theme_version\":\"1\"}]", "stores/alpha/templates/index.json": "{\"sections\":{},\"order\":[]}"}
	for path, body := range files {
		target := filepath.Join(root, path)
		if err := os.MkdirAll(filepath.Dir(target), 0755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(target, []byte(body), 0644); err != nil {
			t.Fatal(err)
		}
	}
	p, err := project.Load(root)
	if err != nil {
		t.Fatal(err)
	}
	for _, purpose := range []overlay.Purpose{overlay.PurposeBuild, overlay.PurposeDev} {
		b, err := ComposeForPurpose(context.Background(), p, "alpha", purpose)
		if err != nil || b.Tree["templates/index.json"].Owner != OwnerStore {
			t.Fatalf("standalone evaluation: %v", err)
		}
	}
	name := filepath.Join(root, "stores/alpha/templates/index.json")
	if err := os.WriteFile(name, []byte(`{"a":1,"a":2}`), 0644); err != nil {
		t.Fatal(err)
	}
	for _, purpose := range []overlay.Purpose{overlay.PurposeBuild, overlay.PurposeDev} {
		if _, err := ComposeForPurpose(context.Background(), p, "alpha", purpose); err == nil {
			t.Fatal("duplicate store JSON passed")
		}
	}
	cfg := filepath.Join(root, "composer.yaml")
	if err := os.WriteFile(cfg, []byte(files["composer.yaml"]+"remote_owned_patterns: [templates/index.json]\n"), 0644); err != nil {
		t.Fatal(err)
	}
	p, err = project.Load(root)
	if err != nil {
		t.Fatal(err)
	}
	built, err := ComposeForPurpose(context.Background(), p, "alpha", overlay.PurposeDev)
	if err != nil {
		t.Fatal(err)
	}
	if _, exists := built.Tree["templates/index.json"]; exists {
		t.Fatal("remote-owned path was composed")
	}
}
