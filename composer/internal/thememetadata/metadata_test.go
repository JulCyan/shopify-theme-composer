package thememetadata

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
)

const fixturePath = "vendor-base/config/settings_schema.json"

func loadFixture(t *testing.T, root string) (Identity, error) {
	t.Helper()
	c, err := themecontext.NewWithSource(root, root, "sample", "vendor-base")
	if err != nil {
		t.Fatal(err)
	}
	return Load(c)
}

func TestLoadReadsUniqueThemeInfoAndHashesRawSource(t *testing.T) {
	root := t.TempDir()
	body := "[\n{\"name\":\"theme_info\",\"theme_name\":\"Fixture Theme\",\"theme_author\":\"Fixture Author\",\"theme_version\":\"3.4.5\",\"extra\":\"kept\"}\n]\n"
	writeSettingsSchema(t, root, body)

	identity, err := loadFixture(t, root)
	if err != nil {
		t.Fatalf("Load returned error: %v", err)
	}

	if identity.Name != "Fixture Theme" || identity.Author != "Fixture Author" || identity.Version != "3.4.5" {
		t.Fatalf("identity = %+v, want source theme_info values", identity)
	}
	if identity.SourcePath != fixturePath {
		t.Fatalf("SourcePath const/identity = %q/%q, want canonical source path", fixturePath, identity.SourcePath)
	}
	const wantSHA256 = "7ab7ecf5fb67afa2edd7f58acf54aa565e09d6f31b3b95d27970e52d1ab2ecdb"
	if identity.SourceSHA256 != wantSHA256 {
		t.Fatalf("SourceSHA256 = %q, want raw-byte digest %q", identity.SourceSHA256, wantSHA256)
	}
}

func TestLoadRejectsInvalidThemeInfo(t *testing.T) {
	tests := []struct {
		name      string
		body      string
		wantError string
	}{
		{name: "invalid JSON", body: `[`, wantError: "parse"},
		{name: "trailing JSON value", body: `[{"name":"theme_info","theme_name":"A","theme_author":"B","theme_version":"1"}] {}`, wantError: "parse"},
		{name: "top level object", body: `{}`, wantError: "array"},
		{name: "missing theme info", body: `[{"name":"colors"}]`, wantError: "exactly one theme_info"},
		{name: "duplicate theme info", body: `[{"name":"theme_info","theme_name":"A","theme_author":"B","theme_version":"1"},{"name":"theme_info","theme_name":"C","theme_author":"D","theme_version":"2"}]`, wantError: "exactly one theme_info"},
		{name: "missing name", body: `[{"name":"theme_info","theme_author":"B","theme_version":"1"}]`, wantError: "theme_name"},
		{name: "empty author", body: `[{"name":"theme_info","theme_name":"A","theme_author":" ","theme_version":"1"}]`, wantError: "theme_author"},
		{name: "missing version", body: `[{"name":"theme_info","theme_name":"A","theme_author":"B"}]`, wantError: "theme_version"},
		{name: "wrong name type", body: `[{"name":"theme_info","theme_name":7,"theme_author":"B","theme_version":"1"}]`, wantError: "theme_name"},
		{name: "wrong author type", body: `[{"name":"theme_info","theme_name":"A","theme_author":true,"theme_version":"1"}]`, wantError: "theme_author"},
		{name: "wrong version type", body: `[{"name":"theme_info","theme_name":"A","theme_author":"B","theme_version":1}]`, wantError: "theme_version"},
	}

	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			root := t.TempDir()
			writeSettingsSchema(t, root, test.body)

			_, err := loadFixture(t, root)
			if err == nil {
				t.Fatal("Load returned nil error, want invalid theme_info rejection")
			}
			if !strings.Contains(err.Error(), test.wantError) {
				t.Fatalf("error = %v, want %q", err, test.wantError)
			}
		})
	}
}

func TestLoadHashChangesWhenRawWhitespaceChanges(t *testing.T) {
	compactRoot := t.TempDir()
	prettyRoot := t.TempDir()
	writeSettingsSchema(t, compactRoot, `[{"name":"theme_info","theme_name":"A","theme_author":"B","theme_version":"1"}]`)
	writeSettingsSchema(t, prettyRoot, "[\n  {\"name\": \"theme_info\", \"theme_name\": \"A\", \"theme_author\": \"B\", \"theme_version\": \"1\"}\n]\n")

	compact, err := loadFixture(t, compactRoot)
	if err != nil {
		t.Fatalf("Load compact source: %v", err)
	}
	pretty, err := loadFixture(t, prettyRoot)
	if err != nil {
		t.Fatalf("Load pretty source: %v", err)
	}
	if compact.Name != pretty.Name || compact.Author != pretty.Author || compact.Version != pretty.Version {
		t.Fatalf("semantic identity differs: compact=%+v pretty=%+v", compact, pretty)
	}
	if compact.SourceSHA256 == pretty.SourceSHA256 {
		t.Fatalf("raw source hashes are equal %q, want whitespace-sensitive digest", compact.SourceSHA256)
	}
}

func TestLoadRejectsMissingSettingsSchema(t *testing.T) {
	_, err := loadFixture(t, t.TempDir())
	if err == nil {
		t.Fatal("Load returned nil error, want missing settings_schema rejection")
	}
	if !strings.Contains(err.Error(), fixturePath) {
		t.Fatalf("error = %v, want source path", err)
	}
}

func writeSettingsSchema(t *testing.T, root string, body string) {
	t.Helper()
	path := filepath.Join(root, filepath.FromSlash(fixturePath))
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
}
