package project

import (
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func put(t *testing.T, path, data string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(data), 0o644); err != nil {
		t.Fatal(err)
	}
}

func TestInitAndLoad(t *testing.T) {
	t.Parallel()
	from := t.TempDir()
	put(t, filepath.Join(from, "layout", "theme.liquid"), "original")
	put(t, filepath.Join(from, "README.md"), "outside theme")
	for _, tt := range []struct {
		name string
		from string
	}{
		{name: "empty directory"},
		{name: "import", from: from},
	} {
		t.Run(tt.name, func(t *testing.T) {
			root := t.TempDir()
			p, err := Init(InitOptions{Root: root, From: tt.from})
			if err != nil {
				t.Fatal(err)
			}
			loaded, err := Load(root)
			if err != nil || loaded.Config.Project != p.Config.Project {
				t.Fatalf("Load = %#v, %v", loaded, err)
			}
			alias, store, err := loaded.SelectStore("")
			if err != nil || alias != "alpha" || store.Data != "stores/alpha" {
				t.Fatalf("SelectStore = %q, %#v, %v", alias, store, err)
			}
			if tt.from != "" {
				file := filepath.Join(root, p.Config.Source, "layout", "theme.liquid")
				if data, err := os.ReadFile(file); err != nil || string(data) != "original" {
					t.Fatalf("imported content = %q, %v", data, err)
				}
			}
			if _, err := os.Stat(filepath.Join(root, p.Config.Source, "README.md")); !os.IsNotExist(err) {
				t.Fatalf("non-theme file was imported: %v", err)
			}
			if _, err := Init(InitOptions{Root: root}); err == nil {
				t.Fatal("second init succeeded")
			}
		})
	}
}

func TestInitConflictAndInvalidImport(t *testing.T) {
	t.Parallel()
	t.Run("existing destination", func(t *testing.T) {
		root := t.TempDir()
		existing := filepath.Join(root, "theme", "assets", "base.css")
		put(t, existing, "existing")
		if _, err := Init(InitOptions{Root: root}); err == nil {
			t.Fatal("initialized over existing theme")
		}
		if data, err := os.ReadFile(existing); err != nil || string(data) != "existing" {
			t.Fatalf("existing content = %q, %v", data, err)
		}
		if _, err := os.Stat(filepath.Join(root, "composer.yaml")); !os.IsNotExist(err) {
			t.Fatalf("conflicted init left config: %v", err)
		}
	})
	t.Run("input symlink", func(t *testing.T) {
		root := t.TempDir()
		from := t.TempDir()
		put(t, filepath.Join(from, "assets", "a.css"), "ok")
		if err := os.Symlink("a.css", filepath.Join(from, "assets", "z.css")); err != nil {
			t.Fatal(err)
		}
		if _, err := Init(InitOptions{Root: root, From: from}); err == nil {
			t.Fatal("imported symlink")
		}
		if entries, err := os.ReadDir(root); err != nil || len(entries) != 0 {
			t.Fatalf("failed init left files: %v, %v", entries, err)
		}
	})
}

const validConfig = "version: 2\nproject: sample\nstores:\n  alpha:\n    domain: example.myshopify.com\n  beta:\n    domain: beta.myshopify.com\n    auth_alias: beta_operator\n"

func TestStrictConfigAndSelection(t *testing.T) {
	t.Parallel()
	for _, tt := range []struct{ name, config string }{
		{"unknown field", validConfig + "extra: true\n"},
		{"unknown nested field", strings.Replace(validConfig, "    domain: example.myshopify.com", "    domain: example.myshopify.com\n    extra: true", 1)},
		{"duplicate field", validConfig + "version: 2\n"},
		{"duplicate alias", validConfig + "  alpha: {domain: example.myshopify.com}\n"},
		{"duplicate store overlay", strings.Replace(validConfig, "    auth_alias:", "    overlays: [layer, layer]\n    auth_alias:", 1)},
		{"store overlay uses data", strings.Replace(validConfig, "    auth_alias:", "    overlays: [stores/alpha]\n    auth_alias:", 1)},
		{"store overlay uses source", strings.Replace(validConfig, "    auth_alias:", "    overlays: [theme]\n    auth_alias:", 1)},
		{"overlays have equivalent spellings", strings.Replace(strings.Replace(validConfig, "  alpha:\n", "  alpha:\n    overlays: [Layer]\n", 1), "  beta:\n", "  beta:\n    overlays: [layer]\n", 1)},
		{"overlays overlap across stores", strings.Replace(strings.Replace(validConfig, "  alpha:\n", "  alpha:\n    overlays: [layer]\n", 1), "  beta:\n", "  beta:\n    overlays: [layer/nested]\n", 1)},
		{"invalid store overlay", strings.Replace(validConfig, "    auth_alias:", "    overlays: [../layer]\n    auth_alias:", 1)},
		{"invalid domain", strings.Replace(validConfig, "example.myshopify.com", "https://example.myshopify.com/path", 1)},
		{"invalid path", validConfig + "source: ../theme\n"},
		{"invalid alias", strings.Replace(validConfig, "alpha:", "../alpha:", 1)},
		{"source within output", validConfig + "source: dist/alpha/source\n"},
		{"output inside source", validConfig + "source: dist\n"},
		{"overlap with the store", validConfig + "source: stores\n"},
		{"second document", validConfig + "---\nnull\n"},
		{"numeric domain", strings.Replace(validConfig, "example.myshopify.com", "123", 1)},
		{"empty source", validConfig + "source: ''\n"},
		{"null field", validConfig + "source: null\n"},
		{"plain numeric theme id", strings.Replace(validConfig, "    domain: example.myshopify.com", "    domain: example.myshopify.com\n    theme_id: 123", 1)},
		{"invalid auth alias", strings.Replace(validConfig, "beta_operator", "../operator", 1)},
		{"alias node", strings.Replace(validConfig, "example.myshopify.com", "&shop example.myshopify.com", 1) + "source: *shop\n"},
	} {
		t.Run(tt.name, func(t *testing.T) {
			root := t.TempDir()
			put(t, filepath.Join(root, "composer.yaml"), tt.config)
			if _, err := Load(root); err == nil {
				t.Fatal("accepted invalid configuration")
			}
		})
	}

	root := t.TempDir()
	put(t, filepath.Join(root, "composer.yaml"), validConfig)
	p, err := Load(root)
	if err != nil {
		t.Fatal(err)
	}
	if _, _, err := p.SelectStore(""); err == nil {
		t.Fatal("selected implicit store for multi-store project")
	}
	if got, store, err := p.SelectStore("beta"); err != nil || got != "beta" || store.Data != "stores/beta" || store.AuthAlias != "beta_operator" {
		t.Fatalf("SelectStore(beta) = %q, %#v, %v", got, store, err)
	}
	if err := os.Symlink(t.TempDir(), filepath.Join(root, "theme")); err != nil {
		t.Fatal(err)
	}
	if _, err := Load(root); err == nil {
		t.Fatal("accepted symlink source")
	}
}

func TestInitCannotWriteInsideImportSource(t *testing.T) {
	t.Parallel()
	for _, existing := range []bool{false, true} {
		name := "new"
		if existing {
			name = "existing"
		}
		t.Run(name, func(t *testing.T) {
			from := t.TempDir()
			original := filepath.Join(from, "assets", "base.css")
			put(t, original, "original source")
			target := filepath.Join(from, "assets", "project")
			if existing {
				if err := os.Mkdir(target, 0o755); err != nil {
					t.Fatal(err)
				}
			}
			before := walkNames(t, from)
			if _, err := Init(InitOptions{Root: target, From: from}); err == nil {
				t.Error("initialized inside the import source")
			}
			after := walkNames(t, from)
			if !slices.Equal(before, after) {
				t.Errorf("source files changed: %v -> %v", before, after)
			}
			if data, err := os.ReadFile(original); err != nil || string(data) != "original source" {
				t.Fatalf("source bytes changed: %q, %v", data, err)
			}
		})
	}
}

func walkNames(t *testing.T, root string) []string {
	t.Helper()
	var names []string
	err := filepath.WalkDir(root, func(name string, _ fs.DirEntry, err error) error {
		names = append(names, name)
		return err
	})
	if err != nil {
		t.Fatal(err)
	}
	return names
}

func TestInitPreservesExistingGitignore(t *testing.T) {
	t.Parallel()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git unavailable")
	}
	root := t.TempDir()
	git := func(args ...string) string {
		t.Helper()
		result, err := exec.CommandContext(t.Context(), "git", append([]string{"-C", root}, args...)...).CombinedOutput()
		if err != nil {
			t.Fatalf("git %v: %v, %s", args, err, result)
		}
		return string(result)
	}
	git("init", "--quiet")
	existing := "vendor/\n# keep this custom rule\n!/.composer/\n!/dist/"
	put(t, filepath.Join(root, ".gitignore"), existing)
	if _, err := Init(InitOptions{Root: root}); err != nil {
		t.Fatal(err)
	}
	ignore, err := os.ReadFile(filepath.Join(root, ".gitignore"))
	if err != nil || string(ignore) != existing {
		t.Fatalf("original ignore rules changed: %q, %v", ignore, err)
	}
	for _, file := range []string{"vendor/example"} {
		git("check-ignore", "--quiet", "--no-index", "--", file)
	}
}

func TestInitRejectsTrackedRuntime(t *testing.T) {
	t.Parallel()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git unavailable")
	}
	root := t.TempDir()
	for _, args := range [][]string{{"init", "--quiet"}, {"add", "--force", "--", ".composer/tracked.txt"}} {
		if args[0] == "add" {
			put(t, filepath.Join(root, ".composer", "tracked.txt"), "tracked file")
		}
		if out, err := exec.CommandContext(t.Context(), "git", append([]string{"-C", root}, args...)...).CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v, %s", args, err, out)
		}
	}
	ignore := filepath.Join(root, ".gitignore")
	put(t, ignore, "vendor/\n")
	if _, err := Init(InitOptions{Root: root}); err == nil || !strings.Contains(err.Error(), "tracked") {
		t.Errorf("expected an explicit tracked state conflict, got %v", err)
	}
	data, err := os.ReadFile(ignore)
	if err != nil || string(data) != "vendor/\n" {
		t.Fatalf("existing ignore changed: %q, %v", data, err)
	}
	if _, err := os.Stat(filepath.Join(root, "composer.yaml")); !os.IsNotExist(err) {
		t.Errorf("failed init left a project config: %v", err)
	}
}

func TestConfiguredSource(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		name, source, want string
		dirs               []string
	}{
		{"default", "", "theme", nil},
		{"legacy implicit", "", "src", []string{"src"}},
		{"ambiguous implicit", "", "", []string{"src", "theme"}},
		{"explicit legacy", "src", "src", []string{"src", "theme"}},
		{"explicit vendor", "vendor-base", "vendor-base", []string{"theme", "src", "vendor-base"}},
		{"reserved store", "Stores", "", nil},
		{"managed files", "composer", "", nil},
		{"review evidence", "reviews", "", nil},
		{"unrelated subtree", "other/theme", "", nil},
		{"foreign output", "snapshots", "", nil},
		{"hidden", ".local", "", nil},
	} {
		t.Run(tc.name, func(t *testing.T) {
			root := t.TempDir()
			config := validConfig
			if tc.source != "" {
				config += "source: " + tc.source + "\n"
			}
			put(t, filepath.Join(root, ConfigName), config)
			for _, dir := range tc.dirs {
				put(t, filepath.Join(root, dir, "layout/theme.liquid"), dir)
			}
			p, err := Load(root)
			if tc.want == "" {
				if err == nil {
					t.Fatal("accepted ambiguous or invalid source")
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			c, err := p.ThemeContext()
			if err != nil || c.SourceRoot() != filepath.Join(p.Root, tc.want) || p.Config.Source != tc.want {
				t.Fatalf("source root %q for %q, want %q (%v)", c.SourceRoot(), p.Config.Source, tc.want, err)
			}
			if _, err := p.EvidencePath(filepath.Join(tc.want, "overwrite")); err == nil {
				t.Fatal("source accepted as output")
			}
		})
	}
}
