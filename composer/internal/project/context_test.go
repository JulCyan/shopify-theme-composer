package project

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestInitUsesSourceLayoutWithoutTouchingIgnore(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	original := "# user-owned\n!dist/\n"
	put(t, filepath.Join(root, ".gitignore"), original)
	p, err := Init(InitOptions{Root: root})
	if err != nil {
		t.Fatal(err)
	}
	if p.Config.Version != 2 || p.Config.Source != "theme" {
		t.Errorf("initialized configuration = %#v; want version 2 and theme", p.Config)
	}
	for _, directory := range []string{"theme", "overlays", "stores/alpha"} {
		info, err := os.Stat(filepath.Join(root, directory))
		if err != nil || !info.IsDir() {
			t.Errorf("missing source layout %s: %v", directory, err)
		}
	}
	for _, file := range []string{"overlays/manifest.json", "overlays/patches.json"} {
		data, err := os.ReadFile(filepath.Join(root, file))
		if err != nil || !json.Valid(data) {
			t.Errorf("missing valid governance file %s: %v", file, err)
		}
	}
	data, err := os.ReadFile(filepath.Join(root, ".gitignore"))
	if err != nil || string(data) != original {
		t.Errorf("user ignore changed: %q, %v", data, err)
	}
}

func TestRemoteOwnershipUnionAndInvalidPatterns(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	config := "version: 2\nproject: rules\nremote_owned_patterns: ['assets/app-*']\nstores:\n" +
		"  alpha: {domain: example.myshopify.com, remote_owned_patterns: ['templates/app.*.json']}\n"
	put(t, filepath.Join(root, ConfigName), config)
	if err := os.MkdirAll(filepath.Join(root, "themes", "shop"), 0o755); err != nil {
		t.Fatal(err)
	}
	p, err := Load(root)
	if err != nil {
		t.Fatal(err)
	}
	policy, err := p.RemotePolicy("alpha")
	if err != nil || !policy.Match("assets/app-a.js") || !policy.Match("templates/app.home.json") {
		t.Fatalf("remote ownership union failed: %v", err)
	}
	for _, invalid := range []string{"../assets/*", "assets/**.js", "/assets/*"} {
		put(t, filepath.Join(root, ConfigName), strings.Replace(config, "assets/app-*", invalid, 1))
		if _, err := Load(root); err == nil {
			t.Errorf("accepted invalid remote pattern %q", invalid)
		}
	}
}

func TestNestedThemeProtectsActualControlPaths(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	for _, name := range []string{".git", "themes/shop"} {
		if err := os.MkdirAll(filepath.Join(root, name), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	config := "version: 2\nproject: nested\ntheme: {key: shop, root: themes/shop}\n" +
		"stores:\n  alpha: {domain: example.myshopify.com}\n"
	put(t, filepath.Join(root, ConfigName), config)
	p, err := Load(root)
	if err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{".git/archive", ConfigName, ".composer/archive", "dist/archive"} {
		if _, err := p.EvidencePath(filepath.Join(root, name)); err == nil {
			t.Errorf("accepted export over actual project control path %s", name)
		}
	}
	for _, name := range []string{".git/theme", ".composer/theme", "dist/theme"} {
		put(t, filepath.Join(root, ConfigName), strings.Replace(config, "themes/shop", name, 1))
		if _, err := Load(root); err == nil {
			t.Errorf("accepted reserved theme root %s", name)
		}
	}
}

func TestMissingThemeRootIsRejected(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	put(t, filepath.Join(root, ConfigName), "version: 2\nproject: missing\ntheme: {root: missing}\nstores:\n  alpha: {domain: example.myshopify.com}\n")
	if _, err := Load(root); err == nil {
		t.Fatal("loaded a missing theme root")
	}
}

func TestInitRejectsProjectInsideGitControlAreasBeforeWriting(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	if out, err := exec.CommandContext(t.Context(), "git", "init", "--quiet", repo).CombinedOutput(); err != nil {
		t.Fatalf("init test repository: %v: %s", err, out)
	}
	for _, area := range []string{".git", ".composer", "dist"} {
		root := filepath.Join(repo, area, "shop")
		if _, err := Init(InitOptions{Root: root}); err == nil || !strings.Contains(err.Error(), "protected") {
			t.Errorf("accepted protected project root %s: %v", area, err)
		}
		if _, err := os.Stat(root); !os.IsNotExist(err) {
			t.Errorf("invalid root was created: %s: %v", root, err)
		}
	}
}

func TestLegacyFieldsStillGiveMigrationDiagnostic(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	for _, extra := range []string{"overlays: [custom]\n", "patches: {assets/a.css: hash}\n", "stores:\n  alpha: {domain: example.myshopify.com, remote_owned: [assets/app.js]}\n"} {
		put(t, filepath.Join(root, ConfigName), "version: 1\nproject: legacy\n"+extra)
		if _, err := Load(root); err == nil || !strings.Contains(err.Error(), "migrat") {
			t.Errorf("legacy fields need migration diagnostic, got %v", err)
		}
	}
}

func TestLayoutFailurePreservesCreatedInputs(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	put(t, filepath.Join(root, "stores"), "user conflict")
	err := initializeProjectLayout(t.Context(), root, Config{}, []byte("unused"))
	if err == nil {
		t.Fatal("accepted conflicting user file")
	}
	if _, err := os.Stat(filepath.Join(root, "overlays")); err != nil {
		t.Fatalf("failure removed an already published input directory: %v", err)
	}
}

type cancelAfterFirstInput struct {
	context.Context
	root   string
	cancel context.CancelFunc
}

func (c cancelAfterFirstInput) Err() error {
	if _, err := os.Stat(filepath.Join(c.root, "overlays")); err == nil {
		c.cancel()
	}
	return c.Context.Err()
}

func TestLayoutCancellationStopsBeforeConfiguration(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	err := initializeProjectLayout(cancelAfterFirstInput{ctx, root, cancel}, root, Config{}, []byte("unused"))
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("initialization after cancellation = %v", err)
	}
	if _, err := os.Stat(filepath.Join(root, ConfigName)); !os.IsNotExist(err) {
		t.Fatalf("published config after cancellation: %v", err)
	}
}

func TestInitDoesNotCreateGitignore(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	if _, err := Init(InitOptions{Root: root}); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Lstat(filepath.Join(root, ".gitignore")); !os.IsNotExist(err) {
		t.Fatalf("initialization created user ignore file: %v", err)
	}
}

func TestImportNormalizesShopifyHeaderWithoutReorderingJSON(t *testing.T) {
	t.Parallel()
	from := t.TempDir()
	body := "{\"z\":1,\"a\":2}\n"
	header := "/*\n * ------------------------------------------------------------\n * IMPORTANT: The contents of this file are auto-generated.\n *\n * This file may be updated by the Shopify admin theme editor\n * or related systems. Please exercise caution as any changes\n * made to this file may be overwritten.\n * ------------------------------------------------------------\n */\n"
	put(t, filepath.Join(from, "layout/theme.liquid"), "layout")
	put(t, filepath.Join(from, "templates/index.json"), header+body)
	p, err := Init(InitOptions{Root: t.TempDir(), From: from})
	if err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(filepath.Join(p.Root, "theme/templates/index.json"))
	if err != nil || string(data) != body {
		t.Fatalf("canonical imported source lost bytes/order: %q, %v", data, err)
	}
}

func TestImportRejectsDuplicateJSONKeys(t *testing.T) {
	t.Parallel()
	from := t.TempDir()
	put(t, filepath.Join(from, "templates/index.json"), `{"x":1,"x":2}`)
	root := t.TempDir()
	if _, err := Init(InitOptions{Root: root, From: from}); err == nil {
		t.Fatal("imported ambiguous JSON")
	}
	if _, err := os.Stat(filepath.Join(root, ConfigName)); !os.IsNotExist(err) {
		t.Fatalf("invalid import published configuration: %v", err)
	}
}

func TestLoadLegacyConfigurationRequiresMigration(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	put(t, filepath.Join(root, ConfigName), "version: 1\nproject: old\nstores:\n  alpha: {domain: example.myshopify.com}\n")
	if _, err := Load(root); err == nil || !strings.Contains(err.Error(), "migrat") {
		t.Fatalf("legacy config needs explicit migration, got %v", err)
	}
}

func TestLoadNestedThemeAndBinding(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	config := "version: 2\nproject: nested\ntheme: {key: shop, root: themes/shop}\n" +
		"remote_owned_patterns: ['assets/app-*']\nstores:\n" +
		"  alpha: {domain: example.myshopify.com, theme: shop, remote_owned_patterns: ['templates/app.*.json']}\n"
	put(t, filepath.Join(root, ConfigName), config)
	if err := os.MkdirAll(filepath.Join(root, "themes", "shop"), 0o755); err != nil {
		t.Fatal(err)
	}
	p, err := Load(root)
	if err != nil {
		t.Fatal(err)
	}
	canonical, err := filepath.EvalSymlinks(root)
	if err != nil {
		t.Fatal(err)
	}
	if p.Root != filepath.Join(canonical, "themes", "shop") {
		t.Fatalf("theme root = %q", p.Root)
	}
	_, s, err := p.SelectStore("alpha")
	if err != nil || s.Data != "stores/alpha" {
		t.Fatalf("store binding = %#v, %v", s, err)
	}
	put(t, filepath.Join(root, ConfigName), strings.Replace(config, "theme: shop,", "theme: another,", 1))
	if _, err := Load(root); err == nil {
		t.Fatal("accepted store binding to another theme")
	}
}

func TestOutputsProtectWholeStoreContainer(t *testing.T) {
	p, err := Init(InitOptions{Root: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	for _, out := range []string{"stores/archive", "STORES/archive", "Stores/archive", "CoMposer/b", "docs/rewrite", "tests", "Makefile", "reviews/1"} {
		if _, err := p.OutputPath("alpha", out); err == nil {
			t.Errorf("accepted output over unconfigured store container: %s", out)
		}
		if _, err := p.EvidencePath(out); err == nil {
			t.Errorf("accepted evidence over store container: %s", out)
		}
	}
	if _, err := p.OutputPath("alpha", "snapshots/alpha/baseline/theme"); err != nil {
		t.Fatal(err)
	}
}
