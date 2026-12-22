package theme

import (
	"context"
	"os"
	"path/filepath"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
)

func put(t *testing.T, path, value string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(value), 0o644); err != nil {
		t.Fatal(err)
	}
}

func fixture(t *testing.T) project.Project {
	t.Helper()
	p := governedProject(t)
	put(t, filepath.Join(p.Root, "theme/assets/base.css"), "base")
	put(t, filepath.Join(p.Root, "overlays/assets/shared.css"), "shared additive")
	put(t, filepath.Join(p.Root, "stores/alpha/config/settings_data.json"), `{"current":{"origin":"alpha"}}`)
	put(t, filepath.Join(p.Root, "stores/beta/config/settings_data.json"), `{"current":{"origin":"beta"}}`)
	return p
}

func TestComposeAndMaterialize(t *testing.T) {
	t.Parallel()
	p := fixture(t)
	a, err := Compose(p, "alpha")
	if err != nil {
		t.Fatal(err)
	}
	b, err := Compose(p, "beta")
	if err != nil {
		t.Fatal(err)
	}
	const settings = "config/settings_data.json"
	if _, exists := a.Tree["assets/shared.css"]; !exists || string(a.Tree["assets/shared.css"].Bytes) != "shared additive" {
		t.Fatalf("shared overlay result = %#v", a.Tree["assets/shared.css"])
	}
	if string(a.Tree["assets/base.css"].Bytes) != "base" || string(b.Tree["assets/base.css"].Bytes) != "base" || a.Tree["assets/base.css"].Owner != OwnerSource {
		t.Fatalf("store overlays = %#v / %#v", a.Tree["assets/base.css"], b.Tree["assets/base.css"])
	}
	if string(a.Tree[settings].Bytes) != `{"current":{"origin":"alpha"}}` || string(b.Tree[settings].Bytes) != `{"current":{"origin":"beta"}}` || a.Tree[settings].Owner != OwnerStore || a.Digest == b.Digest {
		t.Fatalf("store output was mixed: %#v %#v", a.Tree[settings], b.Tree[settings])
	}
	copy := make(Tree)
	for name, file := range a.Tree {
		copy[name] = File{Bytes: file.Bytes, Mode: file.Mode}
	}
	if RawDigest(copy) != a.Digest {
		t.Fatal("digest depended on owner, ordering, or source path")
	}
	out := filepath.Join(p.Root, "dist", "alpha")
	put(t, filepath.Join(out, "assets", "removed.css"), "old artifact")
	if err := Materialize(a, out); err != nil {
		t.Fatal(err)
	}
	read, err := Read(out)
	if err != nil || len(read) != len(a.Tree) || RawDigest(read) != a.Digest {
		t.Fatalf("output digest/files missing: %#v, %v", read, err)
	}
	if entries, err := os.ReadDir(out); err != nil || len(entries) != 3 {
		t.Fatalf("non-theme control data in output: %v, %v", entries, err)
	}
	a.Tree["../escape"] = File{Bytes: []byte("bad"), Mode: 0o644}
	if err := Materialize(a, out); err == nil {
		t.Fatal("materialized invalid path")
	}
	after, err := Read(out)
	if err != nil || RawDigest(after) != RawDigest(read) {
		t.Fatalf("failed output changed previous directory: %v, %v", after, err)
	}
}

func TestComposeRefusesInvalidLayer(t *testing.T) {
	t.Parallel()
	for _, tt := range []struct{ name, path, data string }{
		{"unregistered source replacement", "overlays/assets/base.css", "changed without review"},
		{"duplicate JSON key", "stores/alpha/config/settings_data.json", `{"a":{"k":1,"k":2}}`},
		{"non-JSON store data", "stores/alpha/assets/override.css", "body{}"},
	} {
		t.Run(tt.name, func(t *testing.T) {
			p := fixture(t)
			put(t, filepath.Join(p.Root, tt.path), tt.data)
			if _, err := Compose(p, "alpha"); err == nil {
				t.Fatal("accepted invalid layer")
			}
		})
	}
}

func TestSemanticDigestJSONC(t *testing.T) {
	t.Parallel()
	header := "/*\n * ------------------------------------------------------------\n * IMPORTANT: The contents of this file are auto-generated.\n *\n * This file may be updated by the Shopify admin theme editor\n * or related systems. Please exercise caution as any changes\n * made to this file may be overwritten.\n * ------------------------------------------------------------\n */\n"
	a := Tree{"templates/index.json": {Mode: 0o644, Bytes: []byte(header + `{"z":"https://example.test/x//y","a":"quoted \" /* keep */"}`)}}
	b := Tree{"templates/index.json": {Mode: 0o644, Bytes: []byte(`{"a":"quoted \" /* keep */", "z":"https://example.test/x//y"}`)}}
	x, err := SemanticDigest(a)
	if err != nil {
		t.Fatal(err)
	}
	y, err := SemanticDigest(b)
	if err != nil || x != y || RawDigest(a) == RawDigest(b) {
		t.Fatalf("JSONC semantic digest = %q / %q, %v", x, y, err)
	}
	for _, input := range []string{`{"a":1, "a":2}`, `{"a":1/* unfinished}`, `{"a":1 2}`, `{}{}`} {
		if _, err := ParseJSONC([]byte(input)); err == nil {
			t.Errorf("accepted invalid JSONC %q", input)
		}
	}
}

func TestMinimalThemeImport(t *testing.T) {
	t.Parallel()
	root := filepath.Join(t.TempDir(), "new-project")
	p, err := project.Init(project.InitOptions{Root: root, From: filepath.Join("..", "..", "tests", "testdata", "minimal-theme")})
	if err != nil {
		t.Fatal(err)
	}
	build, err := Compose(p, "")
	if err != nil {
		t.Fatal(err)
	}
	for _, tt := range []struct {
		name       string
		owner      Owner
		sourcePath string
	}{
		{"layout/theme.liquid", OwnerSource, "theme/layout/theme.liquid"},
		{"config/settings_schema.json", OwnerSource, "theme/config/settings_schema.json"},
		{"config/settings_data.json", OwnerStore, "stores/alpha/config/settings_data.json"},
		{"sections/welcome.liquid", OwnerSource, "theme/sections/welcome.liquid"},
		{"templates/index.json", OwnerStore, "stores/alpha/templates/index.json"},
	} {
		t.Run(tt.name, func(t *testing.T) {
			file, ok := build.Tree[tt.name]
			if !ok || len(file.Bytes) == 0 || file.Owner != tt.owner || file.SourcePath != tt.sourcePath {
				t.Fatalf("minimal theme ownership = %q / %q, want %q / %q", file.Owner, file.SourcePath, tt.owner, tt.sourcePath)
			}
			// Store data is seeded from the import; the complete shared source
			// remains present even when the composed file has a writable owner.
			original, err := os.ReadFile(filepath.Join(p.Root, "theme", tt.name))
			if err != nil || string(original) != string(file.Bytes) {
				t.Fatalf("imported source content was lost or changed: %v", err)
			}
		})
	}
	if err := Materialize(build, ""); err != nil {
		t.Fatal(err)
	}
	output, err := p.OutputPath("", "")
	if err != nil {
		t.Fatal(err)
	}
	actual, err := ReadStrict(t.Context(), output)
	if err != nil || RawDigest(actual) != build.Digest {
		t.Fatalf("minimal build digest = %s, %v", RawDigest(actual), err)
	}
}

func TestMaterializeTreeKeepsExistingSnapshotWithImplicitStore(t *testing.T) {
	p := fixture(t)
	delete(p.Config.Stores, "beta")
	build, err := Compose(p, "alpha")
	if err != nil {
		t.Fatal(err)
	}
	const target = "snapshots/alpha/one/theme"
	if err := MaterializeTree(t.Context(), p, "", build.Tree, target); err != nil {
		t.Fatal(err)
	}
	if err := MaterializeTree(t.Context(), p, "", build.Tree, target); err == nil {
		t.Fatal("overwrote a snapshot when defaulting to the sole store")
	}
}

func TestOutputFailurePreservesExistingDirectory(t *testing.T) {
	t.Parallel()
	p := fixture(t)
	build, err := Compose(p, "alpha")
	if err != nil {
		t.Fatal(err)
	}
	out := filepath.Join(p.Root, "dist", "alpha")
	if err := Materialize(build, out); err != nil {
		t.Fatal(err)
	}
	build.Tree["templates/index.json"] = File{Bytes: []byte(`{"x":1,"x":2}`), Mode: 0o644}
	if err := MaterializeTree(t.Context(), p, "alpha", build.Tree, out); err == nil {
		t.Fatal("published an invalid staged artifact")
	}
	after, err := ReadStrict(t.Context(), out)
	if err != nil || RawDigest(after) != build.Digest {
		t.Fatalf("existing artifact digest = %s, %v", RawDigest(after), err)
	}
	if err := MaterializeTree(t.Context(), p, "alpha", after, "theme/output"); err == nil {
		t.Fatal("published into source tree")
	}
	external := t.TempDir()
	if err := os.Symlink(external, filepath.Join(p.Root, "linked")); err != nil {
		t.Fatal(err)
	}
	if err := MaterializeTree(t.Context(), p, "alpha", after, "linked/output"); err == nil {
		t.Fatal("published through a symbolic link")
	}
}

func TestMaterializeProtectsDiskEquivalentSource(t *testing.T) {
	t.Parallel()
	parent := t.TempDir()
	source := filepath.Join(parent, "caf\u00e9")
	alias := filepath.Join(parent, "cafe\u0301")
	p, err := project.Init(project.InitOptions{Root: source, From: filepath.Join("..", "..", "tests", "testdata", "minimal-theme")})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(alias); os.IsNotExist(err) {
		t.Skip("filesystem distinguishes Unicode spellings")
	} else if err != nil {
		t.Fatal(err)
	}
	before, err := Read(filepath.Join(source, "theme"))
	if err != nil {
		t.Fatal(err)
	}
	build, err := Compose(p, "alpha")
	if err != nil {
		t.Fatal(err)
	}
	for _, out := range []string{filepath.Join(alias, "theme"), filepath.Join(alias, "theme/nested")} {
		if err := Materialize(build, out); err == nil {
			t.Errorf("materialized over equivalent source path %q", out)
		}
	}
	after, err := Read(filepath.Join(source, "theme"))
	if err != nil || RawDigest(after) != RawDigest(before) {
		t.Fatalf("source changed: %v", err)
	}
}

func TestComposeRejectsEquivalentNamesAcrossLayers(t *testing.T) {
	t.Parallel()
	p := governedProject(t)
	root := p.Root
	put(t, filepath.Join(root, "theme/assets/caf\u00e9.css"), "source")
	put(t, filepath.Join(root, "overlays/assets/cafe\u0301.css"), "overlay")
	if _, err := Compose(p, "alpha"); err == nil {
		t.Error("accepted two layer files with equivalent output names")
	}
	tree := Tree{
		"assets/caf\u00e9.css":  {Bytes: []byte("first"), Mode: 0o644},
		"assets/cafe\u0301.css": {Bytes: []byte("second"), Mode: 0o644},
	}
	if err := MaterializeTree(t.Context(), p, "alpha", tree, ""); err == nil {
		t.Error("published a tree with equivalent output names")
	}
	actual, err := os.ReadFile(filepath.Join(root, "theme", "assets", "caf\u00e9.css"))
	if err != nil || string(actual) != "source" {
		t.Fatalf("source changed: %q, %v", actual, err)
	}
}

func TestTemporaryToolInputIsPrivateAndDisposable(t *testing.T) {
	parent := t.TempDir()
	t.Setenv("TMPDIR", parent)
	input := Tree{"assets/a.txt": {Bytes: []byte("payload"), Mode: 0600}, "assets/tool": {Bytes: []byte("run"), Mode: 0755}}
	dir, clean, err := TemporaryToolInput(t.Context(), input)
	if err != nil {
		t.Fatal(err)
	}
	defer clean()
	info, err := os.Stat(dir)
	if err != nil || info.Mode().Perm() != 0700 {
		t.Fatalf("temporary root permissions: %v %v", info, err)
	}
	actual, err := ReadStrict(t.Context(), dir)
	if err != nil || RawDigest(actual) != RawDigest(input) {
		t.Fatal(actual, err)
	}
	clean()
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	for _, c := range []struct {
		ctx  context.Context
		tree Tree
	}{{ctx, input}, {t.Context(), Tree{"../escape": {Bytes: []byte("x"), Mode: 0644}}}, {t.Context(), Tree{"templates/page.json": {Bytes: []byte("{"), Mode: 0644}}}} {
		if name, cleanup, err := TemporaryToolInput(c.ctx, c.tree); err == nil || name != "" || cleanup != nil {
			t.Fatalf("invalid stage result %q %v", name, err)
		}
	}
	entries, err := os.ReadDir(parent)
	if err != nil || len(entries) != 0 {
		t.Fatalf("leftover temporary inputs: %v %v", entries, err)
	}
}
