package overlaymanifest

import (
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
)

func TestLoadManifestV2AndStoreScope(t *testing.T) {
	root := t.TempDir()
	path := writeManifest(t, root, `{
  "version": 2,
  "id": "selected-overlays",
  "includeMode": "selected",
  "includes": ["sections/main-product.liquid"],
  "excludes": [],
  "stores": ["alpha"],
  "allStores": false
}`)

	manifest, err := Load(path)
	if err != nil {
		t.Fatalf("Load returned error: %v", err)
	}
	if manifest.ID != "selected-overlays" || manifest.IncludeMode != IncludeModeSelected {
		t.Fatalf("manifest = %+v, want loaded v2 fields", manifest)
	}
	if !manifest.EnabledForStore("alpha") {
		t.Fatal("manifest should enable alpha")
	}
	if manifest.EnabledForStore("beta") {
		t.Fatal("manifest should not enable beta")
	}

	allStores, err := Load(writeManifest(t, root, `{
  "version": 2,
  "id": "all-overlays",
  "includeMode": "all",
  "includes": [],
  "excludes": [],
  "stores": [],
  "allStores": true
}`))
	if err != nil {
		t.Fatalf("Load all-stores manifest returned error: %v", err)
	}
	if !allStores.EnabledForStore("gamma") {
		t.Fatal("allStores manifest should enable any store")
	}
}

func TestSelectAllAndSelectedUsesExactPathsExcludeWinsAndByteSort(t *testing.T) {
	root := t.TempDir()
	writePayload(t, root, "sections/z-last.liquid", "z")
	writePayload(t, root, "assets/a-first.js", "a")
	writePayload(t, root, "sections/middle.liquid", "m")

	tests := []struct {
		name     string
		body     string
		selected []string
		excluded []string
	}{
		{
			name: "all with exact exclude",
			body: `{
  "version": 2,
  "id": "all-overlays",
  "includeMode": "all",
  "includes": [],
  "excludes": ["sections/middle.liquid"],
  "stores": [],
  "allStores": true
}`,
			selected: []string{"assets/a-first.js", "sections/z-last.liquid"},
			excluded: []string{"sections/middle.liquid"},
		},
		{
			name: "selected with exclude wins",
			body: `{
  "version": 2,
  "id": "selected-overlays",
  "includeMode": "selected",
  "includes": ["sections/z-last.liquid", "assets/a-first.js"],
  "excludes": ["sections/z-last.liquid"],
  "stores": ["alpha"],
  "allStores": false
}`,
			selected: []string{"assets/a-first.js"},
			excluded: []string{"sections/middle.liquid", "sections/z-last.liquid"},
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			manifest, err := Load(writeManifest(t, root, tt.body))
			if err != nil {
				t.Fatalf("Load returned error: %v", err)
			}
			selection, err := manifest.Select(root, "alpha")
			if err != nil {
				t.Fatalf("Select returned error: %v", err)
			}
			if !reflect.DeepEqual(selection.Selected, tt.selected) {
				t.Fatalf("selected = %#v, want %#v", selection.Selected, tt.selected)
			}
			if !reflect.DeepEqual(selection.Excluded, tt.excluded) {
				t.Fatalf("excluded = %#v, want %#v", selection.Excluded, tt.excluded)
			}
			if len(selection.ScopeExcluded) != 0 {
				t.Fatalf("scope excluded = %#v, want empty", selection.ScopeExcluded)
			}
		})
	}
}

func TestSelectOutOfScopeReportsEveryPayloadAsScopeExcluded(t *testing.T) {
	root := t.TempDir()
	writePayload(t, root, "sections/z.liquid", "z")
	writePayload(t, root, "assets/a.js", "a")
	manifest, err := Load(writeManifest(t, root, `{
  "version": 2,
  "id": "alpha-overlays",
  "includeMode": "selected",
  "includes": ["sections/z.liquid"],
  "excludes": [],
  "stores": ["alpha"],
  "allStores": false
}`))
	if err != nil {
		t.Fatalf("Load returned error: %v", err)
	}

	selection, err := manifest.Select(root, "beta")
	if err != nil {
		t.Fatalf("Select returned error: %v", err)
	}
	if len(selection.Selected) != 0 || len(selection.Excluded) != 0 {
		t.Fatalf("out-of-scope selected/excluded = %#v/%#v, want empty", selection.Selected, selection.Excluded)
	}
	want := []string{"assets/a.js", "sections/z.liquid"}
	if !reflect.DeepEqual(selection.ScopeExcluded, want) {
		t.Fatalf("scope excluded = %#v, want %#v", selection.ScopeExcluded, want)
	}
}

func TestLoadRejectsInvalidManifestV2Wire(t *testing.T) {
	tests := []struct {
		name string
		body string
		want string
	}{
		{
			name: "v1",
			body: `{"version":1,"id":"all-overlays","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}`,
			want: "version must be 2",
		},
		{
			name: "old lifecycle field",
			body: `{"version":2,"id":"all-overlays","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true,"mode":"runtime-preview"}`,
			want: "unknown field",
		},
		{
			name: "wrong key capitalization",
			body: `{"Version":2,"id":"all-overlays","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}`,
			want: "unknown field",
		},
		{
			name: "duplicate key",
			body: `{"version":2,"version":2,"id":"all-overlays","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}`,
			want: "duplicate field",
		},
		{
			name: "invalid id",
			body: `{"version":2,"id":"All Overlays","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}`,
			want: "kebab-case",
		},
		{
			name: "all with includes",
			body: `{"version":2,"id":"all-overlays","includeMode":"all","includes":["sections/a.liquid"],"excludes":[],"stores":[],"allStores":true}`,
			want: "all mode requires empty includes",
		},
		{
			name: "selected without includes",
			body: `{"version":2,"id":"selected-overlays","includeMode":"selected","includes":[],"excludes":[],"stores":[],"allStores":true}`,
			want: "selected mode requires includes",
		},
		{
			name: "ambiguous store scope",
			body: `{"version":2,"id":"all-overlays","includeMode":"all","includes":[],"excludes":[],"stores":["alpha"],"allStores":true}`,
			want: "store scope is ambiguous",
		},
		{
			name: "missing store scope",
			body: `{"version":2,"id":"all-overlays","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":false}`,
			want: "store scope is required",
		},
		{
			name: "duplicate store",
			body: `{"version":2,"id":"all-overlays","includeMode":"all","includes":[],"excludes":[],"stores":["alpha","alpha"],"allStores":false}`,
			want: "duplicate store",
		},
		{
			name: "glob",
			body: `{"version":2,"id":"selected-overlays","includeMode":"selected","includes":["sections/*.liquid"],"excludes":[],"stores":[],"allStores":true}`,
			want: "canonical exact Shopify path",
		},
		{
			name: "absolute path",
			body: `{"version":2,"id":"selected-overlays","includeMode":"selected","includes":["/sections/a.liquid"],"excludes":[],"stores":[],"allStores":true}`,
			want: "canonical exact Shopify path",
		},
		{
			name: "traversal",
			body: `{"version":2,"id":"selected-overlays","includeMode":"selected","includes":["sections/../layout/theme.liquid"],"excludes":[],"stores":[],"allStores":true}`,
			want: "canonical exact Shopify path",
		},
		{
			name: "control file",
			body: `{"version":2,"id":"selected-overlays","includeMode":"selected","includes":["manifest.json"],"excludes":[],"stores":[],"allStores":true}`,
			want: "control file",
		},
		{
			name: "patch registry control file",
			body: `{"version":2,"id":"selected-overlays","includeMode":"selected","includes":["patches.json"],"excludes":[],"stores":[],"allStores":true}`,
			want: "control file",
		},
		{
			name: "duplicate include",
			body: `{"version":2,"id":"selected-overlays","includeMode":"selected","includes":["sections/a.liquid","sections/a.liquid"],"excludes":[],"stores":[],"allStores":true}`,
			want: "duplicate includes path",
		},
		{
			name: "duplicate exclude",
			body: `{"version":2,"id":"all-overlays","includeMode":"all","includes":[],"excludes":["sections/a.liquid","sections/a.liquid"],"stores":[],"allStores":true}`,
			want: "duplicate excludes path",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			_, err := Load(writeManifest(t, t.TempDir(), tt.body))
			if err == nil {
				t.Fatal("Load accepted invalid manifest")
			}
			if !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("error = %v, want %q", err, tt.want)
			}
		})
	}
}

func TestSelectRejectsDirectoryMissingAndSymlinkPaths(t *testing.T) {
	tests := []struct {
		name  string
		setup func(t *testing.T, root string)
		path  string
		want  string
	}{
		{
			name: "directory",
			setup: func(t *testing.T, root string) {
				t.Helper()
				if err := os.MkdirAll(filepath.Join(root, "sections", "catalog"), 0o755); err != nil {
					t.Fatal(err)
				}
			},
			path: "sections/catalog",
			want: "regular file",
		},
		{
			name:  "missing",
			setup: func(*testing.T, string) {},
			path:  "sections/missing.liquid",
			want:  "does not exist",
		},
		{
			name: "symlink",
			setup: func(t *testing.T, root string) {
				t.Helper()
				writePayload(t, root, "sections/target.liquid", "target")
				if err := os.Symlink("target.liquid", filepath.Join(root, "sections", "linked.liquid")); err != nil {
					t.Skipf("symlink unsupported: %v", err)
				}
			},
			path: "sections/linked.liquid",
			want: "symlink",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			root := t.TempDir()
			tt.setup(t, root)
			manifest, err := Load(writeManifest(t, root, `{
  "version": 2,
  "id": "selected-overlays",
  "includeMode": "selected",
  "includes": ["`+tt.path+`"],
  "excludes": [],
  "stores": [],
  "allStores": true
}`))
			if err != nil {
				t.Fatalf("Load returned error before filesystem validation: %v", err)
			}
			_, err = manifest.Select(root, "alpha")
			if err == nil {
				t.Fatal("Select accepted invalid payload path")
			}
			if !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("error = %v, want %q", err, tt.want)
			}
		})
	}
}

func TestSelectRejectsSymlinkControlFile(t *testing.T) {
	root := t.TempDir()
	writePayload(t, root, "sections/a.liquid", "a")
	if err := os.Symlink(filepath.Join("sections", "a.liquid"), filepath.Join(root, "patches.json")); err != nil {
		t.Skipf("symlink unsupported: %v", err)
	}
	manifest, err := Load(writeManifest(t, root, `{
  "version": 2,
  "id": "all-overlays",
  "includeMode": "all",
  "includes": [],
  "excludes": [],
  "stores": [],
  "allStores": true
}`))
	if err != nil {
		t.Fatalf("Load returned error: %v", err)
	}
	_, err = manifest.Select(root, "alpha")
	if err == nil || !strings.Contains(err.Error(), "control path") || !strings.Contains(err.Error(), "symlink") {
		t.Fatalf("Select error = %v, want control symlink rejection", err)
	}
}

func TestLoadRejectsSymlinkAndNonRegularManifest(t *testing.T) {
	valid := `{"version":2,"id":"all-overlays","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}`
	t.Run("symlink", func(t *testing.T) {
		root := t.TempDir()
		outside := filepath.Join(t.TempDir(), "outside.json")
		if err := os.WriteFile(outside, []byte(valid), 0o644); err != nil {
			t.Fatal(err)
		}
		path := filepath.Join(root, "manifest.json")
		if err := os.Symlink(outside, path); err != nil {
			t.Skipf("symlink unsupported: %v", err)
		}
		_, err := Load(path)
		if err == nil || !strings.Contains(err.Error(), "symlink") {
			t.Fatalf("Load error = %v, want manifest symlink rejection", err)
		}
	})

	t.Run("directory", func(t *testing.T) {
		path := filepath.Join(t.TempDir(), "manifest.json")
		if err := os.Mkdir(path, 0o755); err != nil {
			t.Fatal(err)
		}
		_, err := Load(path)
		if err == nil || !strings.Contains(err.Error(), "regular file") {
			t.Fatalf("Load error = %v, want non-regular manifest rejection", err)
		}
	})
}

func TestLoadRejectsTrailingJSONValue(t *testing.T) {
	_, err := Load(writeManifest(t, t.TempDir(), `{
  "version": 2,
  "id": "all-overlays",
  "includeMode": "all",
  "includes": [],
  "excludes": [],
  "stores": [],
  "allStores": true
}
1`))
	if err == nil {
		t.Fatal("Load accepted trailing JSON value")
	}
	if !strings.Contains(err.Error(), "trailing JSON") {
		t.Fatalf("error = %v, want trailing JSON", err)
	}
}

func writeManifest(t *testing.T, root string, body string) string {
	t.Helper()
	path := filepath.Join(root, "manifest.json")
	if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
	return path
}

func writePayload(t *testing.T, root string, relativePath string, body string) {
	t.Helper()
	path := filepath.Join(root, filepath.FromSlash(relativePath))
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
}
