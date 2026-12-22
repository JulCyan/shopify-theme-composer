package overlay

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlaymanifest"
)

func TestOverlappingOutputUsesPortablePathIdentity(t *testing.T) {
	root := t.TempDir()
	input := filepath.Join(root, "themes", "café", "stores")
	for _, out := range []string{
		filepath.Join(root, "themes", "cafe\u0301", "STORES", "archive"),
		filepath.Join(root, "THEMES", "CAFÉ"),
	} {
		if err := rejectOverlappingOutput(out, "stores root", input); err == nil {
			t.Fatalf("portable overlap accepted: %s", out)
		}
	}
	if err := rejectOverlappingOutput(filepath.Join(root, "baseline"), "stores root", input); err != nil {
		t.Fatalf("independent output rejected: %v", err)
	}
}

func TestBuildCopiesSourceAndOverlaysStoreFiles(t *testing.T) {
	tmp := t.TempDir()
	source := filepath.Join(tmp, "theme")
	store := filepath.Join(tmp, "stores", "alpha")
	out := filepath.Join(tmp, "out")

	writeFile(t, filepath.Join(source, "sections", "main-product.liquid"), "source")
	writeFile(t, filepath.Join(source, "templates", "product.json"), `{"source":true}`)
	writeFile(t, filepath.Join(store, "templates", "product.json"), `{"store":true}`)

	if err := buildTransactional(BuildOptions{SourceRoot: source, StoreRoot: store, OutRoot: out}); err != nil {
		t.Fatalf("Build returned error: %v", err)
	}

	assertFile(t, filepath.Join(out, "sections", "main-product.liquid"), "source")
	assertFile(t, filepath.Join(out, "templates", "product.json"), `{"store":true}`)
}

func TestBuildTransactionalUpdatesRuntimeInPlaceAndRemovesStaleFiles(t *testing.T) {
	tmp := t.TempDir()
	source := filepath.Join(tmp, "theme")
	store := filepath.Join(tmp, "stores", "alpha")
	out := filepath.Join(tmp, "out")

	writeFile(t, filepath.Join(source, "layout", "theme.liquid"), "v1")
	writeFile(t, filepath.Join(store, "templates", "index.json"), "{}")
	if err := buildTransactional(BuildOptions{SourceRoot: source, StoreRoot: store, OutRoot: out}); err != nil {
		t.Fatalf("initial buildTransactional returned error: %v", err)
	}
	writeFile(t, filepath.Join(out, "assets", "stale.js"), "stale")
	writeFile(t, filepath.Join(source, "layout", "theme.liquid"), "v2")

	if err := buildTransactional(BuildOptions{SourceRoot: source, StoreRoot: store, OutRoot: out}); err != nil {
		t.Fatalf("second buildTransactional returned error: %v", err)
	}

	assertFile(t, filepath.Join(out, "layout", "theme.liquid"), "v2")
	if _, err := os.Stat(filepath.Join(out, "assets", "stale.js")); !os.IsNotExist(err) {
		t.Fatalf("stale file still exists or stat failed: %v", err)
	}
}

func TestBuildTransactionalPreservesUnsupportedRootDirectory(t *testing.T) {
	tmp := t.TempDir()
	source := filepath.Join(tmp, "theme")
	store := filepath.Join(tmp, "stores", "alpha")
	out := filepath.Join(tmp, "out")

	writeFile(t, filepath.Join(source, "layout", "theme.liquid"), "theme")
	writeFile(t, filepath.Join(store, "templates", "index.json"), "{}")
	if err := buildTransactional(BuildOptions{SourceRoot: source, StoreRoot: store, OutRoot: out}); err != nil {
		t.Fatalf("initial buildTransactional returned error: %v", err)
	}
	writeFile(t, filepath.Join(out, "docs", "nested", "notes.md"), "stale")

	if err := buildTransactional(BuildOptions{SourceRoot: source, StoreRoot: store, OutRoot: out}); err == nil || !strings.Contains(err.Error(), "unsupported theme artifact root") {
		t.Fatalf("second buildTransactional error = %v, want unknown file protection", err)
	}
	assertFile(t, filepath.Join(out, "docs", "nested", "notes.md"), "stale")
	assertFile(t, filepath.Join(out, "layout", "theme.liquid"), "theme")
}

func TestBuildTransactionalRejectsOutputSymlinkAncestor(t *testing.T) {
	tmp := t.TempDir()
	source := filepath.Join(tmp, "theme")
	store := filepath.Join(tmp, "stores", "alpha")
	outside := t.TempDir()
	outBase := filepath.Join(tmp, ".composer", "runtime")
	writeFile(t, filepath.Join(source, "layout", "theme.liquid"), "theme")
	writeFile(t, filepath.Join(store, "templates", "index.json"), "{}")
	if err := os.MkdirAll(filepath.Dir(outBase), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, outBase); err != nil {
		t.Skipf("symlink unsupported in test environment: %v", err)
	}

	err := buildTransactional(BuildOptions{SourceRoot: source, StoreRoot: store, OutRoot: filepath.Join(outBase, "alpha")})
	if err == nil {
		t.Fatal("buildTransactional returned nil error, want symlink rejection")
	}
	if !strings.Contains(err.Error(), "symlink") {
		t.Fatalf("error = %v, want symlink rejection", err)
	}
	if _, err := os.Stat(filepath.Join(outside, "alpha", "layout", "theme.liquid")); !os.IsNotExist(err) {
		t.Fatalf("output escaped through symlink, stat err=%v", err)
	}
}

func TestBuildRejectsMissingStoreOverlay(t *testing.T) {
	tmp := t.TempDir()
	source := filepath.Join(tmp, "theme")
	store := filepath.Join(tmp, "stores", "alpha")
	out := filepath.Join(tmp, "out")
	writeFile(t, filepath.Join(source, "layout", "theme.liquid"), "theme")

	if err := buildTransactional(BuildOptions{SourceRoot: source, StoreRoot: store, OutRoot: out}); err == nil {
		t.Fatal("Build accepted missing store overlay")
	}
}

func TestBuildWithOverlaysCopiesBetweenSourceAndStore(t *testing.T) {
	tmp := t.TempDir()
	source := filepath.Join(tmp, "theme")
	store := filepath.Join(tmp, "stores", "alpha")
	overlayRoot := filepath.Join(tmp, "overlays")
	out := filepath.Join(tmp, "out")
	manifest := testOverlayManifest()

	writeFile(t, filepath.Join(source, "layout", "theme.liquid"), "theme")
	writeFile(t, filepath.Join(source, "sections", "header.liquid"), "source")
	writeFile(t, filepath.Join(overlayRoot, "sections", "header.liquid"), "overlays")
	writeFile(t, filepath.Join(overlayRoot, "snippets", "demo-overlay.liquid"), "snippet")
	writeFile(t, filepath.Join(store, "templates", "product.json"), "{}")

	err := buildTransactional(BuildOptions{
		SourceRoot:      source,
		StoreRoot:       store,
		OutRoot:         out,
		StoreID:         "alpha",
		OverlayRoot:     overlayRoot,
		OverlayManifest: &manifest,
	})
	if err != nil {
		t.Fatalf("buildTransactional returned error: %v", err)
	}

	assertFile(t, filepath.Join(out, "sections", "header.liquid"), "overlays")
	assertFile(t, filepath.Join(out, "snippets", "demo-overlay.liquid"), "snippet")
	assertFile(t, filepath.Join(out, "templates", "product.json"), "{}")
}

func TestBuildWithOverlaysAllowsStoreJSONPriority(t *testing.T) {
	tmp := t.TempDir()
	source := filepath.Join(tmp, "theme")
	store := filepath.Join(tmp, "stores", "alpha")
	overlayRoot := filepath.Join(tmp, "overlays")
	out := filepath.Join(tmp, "out")
	manifest := testOverlayManifest()

	writeFile(t, filepath.Join(source, "layout", "theme.liquid"), "theme")
	writeFile(t, filepath.Join(overlayRoot, "templates", "product.json"), `{"overlays":true}`)
	writeFile(t, filepath.Join(store, "templates", "product.json"), "{}")

	err := buildTransactional(BuildOptions{
		SourceRoot:      source,
		StoreRoot:       store,
		OutRoot:         out,
		StoreID:         "alpha",
		OverlayRoot:     overlayRoot,
		OverlayManifest: &manifest,
	})
	if err != nil {
		t.Fatalf("buildTransactional returned error: %v", err)
	}
	assertFile(t, filepath.Join(out, "templates", "product.json"), "{}")
}

func TestBuildWithOverlaysRejectsUnsupportedRoot(t *testing.T) {
	tmp := t.TempDir()
	source := filepath.Join(tmp, "theme")
	store := filepath.Join(tmp, "stores", "alpha")
	overlayRoot := filepath.Join(tmp, "overlays")
	out := filepath.Join(tmp, "out")
	manifest := testOverlayManifest()

	writeFile(t, filepath.Join(source, "layout", "theme.liquid"), "theme")
	writeFile(t, filepath.Join(store, "templates", "product.json"), "{}")
	writeFile(t, filepath.Join(overlayRoot, "evidence", "raw.html"), "raw")

	err := buildTransactional(BuildOptions{
		SourceRoot:      source,
		StoreRoot:       store,
		OutRoot:         out,
		StoreID:         "alpha",
		OverlayRoot:     overlayRoot,
		OverlayManifest: &manifest,
	})
	if err == nil {
		t.Fatal("buildTransactional accepted unsupported overlays root")
	}
	if !strings.Contains(err.Error(), "unsupported overlays root") {
		t.Fatalf("error = %v, want unsupported overlays root", err)
	}
}

func TestBuildWithOverlaysRejectsInvalidJSON(t *testing.T) {
	tmp := t.TempDir()
	source := filepath.Join(tmp, "theme")
	store := filepath.Join(tmp, "stores", "alpha")
	overlayRoot := filepath.Join(tmp, "overlays")
	out := filepath.Join(tmp, "out")
	manifest := testOverlayManifest()

	writeFile(t, filepath.Join(source, "layout", "theme.liquid"), "theme")
	writeFile(t, filepath.Join(store, "templates", "product.json"), "{}")
	writeFile(t, filepath.Join(overlayRoot, "templates", "page.json"), "{")

	err := buildTransactional(BuildOptions{
		SourceRoot:      source,
		StoreRoot:       store,
		OutRoot:         out,
		StoreID:         "alpha",
		OverlayRoot:     overlayRoot,
		OverlayManifest: &manifest,
	})
	if err == nil {
		t.Fatal("buildTransactional accepted invalid overlay JSON")
	}
	if !strings.Contains(err.Error(), "parse overlay json") {
		t.Fatalf("error = %v, want parse overlay json", err)
	}
}

func TestBuildWithOverlaysRejectsSymlink(t *testing.T) {
	tmp := t.TempDir()
	source := filepath.Join(tmp, "theme")
	store := filepath.Join(tmp, "stores", "alpha")
	overlayRoot := filepath.Join(tmp, "overlays")
	out := filepath.Join(tmp, "out")
	manifest := testOverlayManifest()

	writeFile(t, filepath.Join(source, "layout", "theme.liquid"), "theme")
	writeFile(t, filepath.Join(store, "templates", "product.json"), "{}")
	writeFile(t, filepath.Join(tmp, "secret.txt"), "secret")
	if err := os.MkdirAll(filepath.Join(overlayRoot, "assets"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(filepath.Join(tmp, "secret.txt"), filepath.Join(overlayRoot, "assets", "linked-file.txt")); err != nil {
		t.Skipf("symlink unsupported in test environment: %v", err)
	}

	err := buildTransactional(BuildOptions{
		SourceRoot:      source,
		StoreRoot:       store,
		OutRoot:         out,
		StoreID:         "alpha",
		OverlayRoot:     overlayRoot,
		OverlayManifest: &manifest,
	})
	if err == nil {
		t.Fatal("buildTransactional accepted overlay symlink")
	}
	if !strings.Contains(err.Error(), "symlink") {
		t.Fatalf("error = %v, want symlink", err)
	}
}

func TestBuildWithOverlaysRejectsSensitiveNestedPaths(t *testing.T) {
	cases := []struct {
		name string
		path string
		want string
	}{
		{name: "hidden-env", path: filepath.Join("assets", ".env"), want: "canonical exact Shopify path"},
		{name: "dependency-directory", path: filepath.Join("assets", "node_modules", "legacy.js"), want: "forbidden overlay path"},
		{name: "credential-like-file", path: filepath.Join("snippets", "private-token.liquid"), want: "forbidden overlay path"},
	}

	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			tmp := t.TempDir()
			source := filepath.Join(tmp, "theme")
			store := filepath.Join(tmp, "stores", "alpha")
			overlayRoot := filepath.Join(tmp, "overlays")
			out := filepath.Join(tmp, "out")
			manifest := testOverlayManifest()

			writeFile(t, filepath.Join(source, "layout", "theme.liquid"), "theme")
			writeFile(t, filepath.Join(store, "templates", "product.json"), "{}")
			writeFile(t, filepath.Join(overlayRoot, tc.path), "SECRET=1")

			err := buildTransactional(BuildOptions{
				SourceRoot:      source,
				StoreRoot:       store,
				OutRoot:         out,
				StoreID:         "alpha",
				OverlayRoot:     overlayRoot,
				OverlayManifest: &manifest,
			})
			if err == nil {
				t.Fatal("buildTransactional accepted sensitive nested path")
			}
			if !strings.Contains(err.Error(), tc.want) {
				t.Fatalf("error = %v, want %q", err, tc.want)
			}
		})
	}
}

func TestBuildWithSelectedOverlaysStillValidatesExcludedPayloads(t *testing.T) {
	tests := []struct {
		name string
		path string
		body string
		want string
	}{
		{
			name: "credential-like excluded path",
			path: filepath.Join("snippets", "private-token.liquid"),
			body: "SECRET=1",
			want: "forbidden overlay path",
		},
		{
			name: "invalid excluded json",
			path: filepath.Join("templates", "invalid.json"),
			body: "{",
			want: "parse overlay json",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			tmp := t.TempDir()
			source := filepath.Join(tmp, "theme")
			store := filepath.Join(tmp, "stores", "alpha")
			overlayRoot := filepath.Join(tmp, "overlays")
			out := filepath.Join(tmp, "out")
			manifest := overlaymanifest.Manifest{
				Version:     2,
				ID:          "selected-overlays",
				IncludeMode: overlaymanifest.IncludeModeSelected,
				Includes:    []string{"sections/safe.liquid"},
				Excludes:    []string{},
				Stores:      []string{"alpha"},
			}

			writeFile(t, filepath.Join(source, "layout", "theme.liquid"), "theme")
			writeFile(t, filepath.Join(store, "templates", "product.json"), "{}")
			writeFile(t, filepath.Join(overlayRoot, "sections", "safe.liquid"), "safe")
			writeFile(t, filepath.Join(overlayRoot, tt.path), tt.body)

			err := buildTransactional(BuildOptions{
				SourceRoot:      source,
				StoreRoot:       store,
				OutRoot:         out,
				StoreID:         "alpha",
				OverlayRoot:     overlayRoot,
				OverlayManifest: &manifest,
			})
			if err == nil {
				t.Fatal("buildTransactional accepted unsafe excluded payload")
			}
			if !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("error = %v, want %q", err, tt.want)
			}
		})
	}
}

func TestBuildWithSelectedOverlaysRejectsExcludedStoreRuntimeConflict(t *testing.T) {
	tmp := t.TempDir()
	source := filepath.Join(tmp, "theme")
	store := filepath.Join(tmp, "stores", "alpha")
	overlayRoot := filepath.Join(tmp, "overlays")
	out := filepath.Join(tmp, "out")
	manifest := overlaymanifest.Manifest{
		Version:     2,
		ID:          "vendor-clean",
		IncludeMode: overlaymanifest.IncludeModeAll,
		Includes:    []string{},
		Excludes:    []string{"sections/main-product.liquid"},
		Stores:      []string{"alpha"},
	}

	writeFile(t, filepath.Join(source, "layout", "theme.liquid"), "theme")
	writeFile(t, filepath.Join(source, "sections", "main-product.liquid"), "vendor")
	writeFile(t, filepath.Join(overlayRoot, "sections", "main-product.liquid"), "overlay")
	writeFile(t, filepath.Join(store, "templates", "product.json"), "{}")
	writeFile(t, filepath.Join(store, "sections", "main-product.liquid"), "store bypass")

	err := buildTransactional(BuildOptions{
		SourceRoot:      source,
		StoreRoot:       store,
		OutRoot:         out,
		StoreID:         "alpha",
		OverlayRoot:     overlayRoot,
		OverlayManifest: &manifest,
	})
	if err == nil {
		t.Fatal("buildTransactional accepted excluded overlay store runtime conflict")
	}
	if !strings.Contains(err.Error(), "store conflict") {
		t.Fatalf("error = %v, want store conflict", err)
	}
}

func writeFile(t *testing.T, path string, content string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(content), 0o644); err != nil {
		t.Fatal(err)
	}
}

func testOverlayManifest() overlaymanifest.Manifest {
	return overlaymanifest.Manifest{
		Version:     2,
		ID:          "overlay-runtime-alpha",
		IncludeMode: overlaymanifest.IncludeModeAll,
		Includes:    []string{},
		Excludes:    []string{},
		Stores:      []string{"alpha"},
	}
}

func assertFile(t *testing.T, path string, want string) {
	t.Helper()
	got, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if string(got) != want {
		t.Fatalf("%s = %q, want %q", path, string(got), want)
	}
}
