package project

import (
	"os"
	"path/filepath"
	"testing"
)

func TestInitSeedsIndependentStoreData(t *testing.T) {
	from := t.TempDir()
	files := map[string]string{
		"layout/theme.liquid":                  "layout",
		"config/settings_data.json":            `{"current":{}}`,
		"sections/header-group.json":           `{"type":"header","sections":{},"order":[]}`,
		"templates/index.json":                 `{"sections":{},"order":[]}`,
		"templates/customers/account.json":     `{"sections":{},"order":[]}`,
		"templates/remote.app.json":            `{"sections":{},"order":[]}`,
		"sections/header.context.example.json": `{"type":"header","sections":{},"order":[]}`,
		"sections/nested/unsupported.json":     `{}`,
		"config/settings_schema.json":          `[]`,
		"locales/en.default.json":              `{}`,
		"assets/example.json":                  `{}`,
	}
	for name, body := range files {
		put(t, filepath.Join(from, name), body)
	}
	p, err := Init(InitOptions{Root: t.TempDir(), From: from, Stores: map[string]Store{
		"alpha": {Domain: "alpha.myshopify.com", RemoteOwnedPatterns: []string{"templates/remote.*.json"}},
		"beta":  {Domain: "beta.myshopify.com"},
	}})
	if err != nil {
		t.Fatal(err)
	}
	for name, body := range files {
		data, err := os.ReadFile(filepath.Join(p.Root, "theme", name))
		if err != nil || string(data) != body {
			t.Fatalf("vendor source changed at %s: %s, %v", name, data, err)
		}
	}
	for _, alias := range []string{"alpha", "beta"} {
		for _, name := range []string{"config/settings_data.json", "sections/header-group.json", "templates/index.json", "templates/customers/account.json"} {
			data, err := os.ReadFile(filepath.Join(p.Root, "stores", alias, name))
			if err != nil || string(data) != files[name] {
				t.Fatalf("missing initial %s owner at %s: %s, %v", alias, name, data, err)
			}
		}
		for _, name := range []string{"config/settings_schema.json", "locales/en.default.json", "assets/example.json", "sections/header.context.example.json", "sections/nested/unsupported.json"} {
			if _, err := os.Stat(filepath.Join(p.Root, "stores", alias, name)); !os.IsNotExist(err) {
				t.Errorf("unsupported store seed %s/%s: %v", alias, name, err)
			}
		}
	}
	if _, err := os.Stat(filepath.Join(p.Root, "stores/alpha/templates/remote.app.json")); !os.IsNotExist(err) {
		t.Errorf("remote-owned path seeded into alpha: %v", err)
	}
	if _, err := os.Stat(filepath.Join(p.Root, "stores/beta/templates/remote.app.json")); err != nil {
		t.Errorf("alpha protection leaked into beta: %v", err)
	}
	put(t, filepath.Join(p.Root, "stores/alpha/templates/index.json"), `{"custom":"alpha"}`)
	data, err := os.ReadFile(filepath.Join(p.Root, "stores/beta/templates/index.json"))
	if err != nil || string(data) != files["templates/index.json"] {
		t.Fatalf("store seeds share mutable content: %s, %v", data, err)
	}
}

func TestInitPreservesExistingStoreCustomization(t *testing.T) {
	root := t.TempDir()
	path := filepath.Join(root, "stores/alpha/templates/index.json")
	put(t, path, `{"custom":"keep"}`)
	if _, err := Init(InitOptions{Root: root, Starter: "folio"}); err == nil {
		t.Fatal("initializer accepted an existing store layer")
	}
	data, err := os.ReadFile(path)
	if err != nil || string(data) != `{"custom":"keep"}` {
		t.Fatalf("initializer replaced store customization: %s, %v", data, err)
	}
	if _, err := os.Stat(filepath.Join(root, "theme")); !os.IsNotExist(err) {
		t.Fatalf("conflicted initialization wrote source: %v", err)
	}
}
