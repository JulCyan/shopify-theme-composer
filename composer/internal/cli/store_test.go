package cli

import (
	"bytes"
	"os"
	"path"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/devsync"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func secondStore(t *testing.T) project.Project {
	t.Helper()
	t.Setenv("PATH", t.TempDir())
	p, err := project.Init(project.InitOptions{Root: t.TempDir(), From: "../../tests/testdata/minimal-theme"})
	if err != nil {
		t.Fatal(err)
	}
	config, err := fsutil.ReadFile(p.Root, project.ConfigName)
	if err != nil {
		t.Fatal(err)
	}
	config = append(config, []byte(`    second:
        domain: second.myshopify.com
        remote_owned_patterns: ["templates/app-*"]
remote_owned_patterns: ["sections/external-*"]
`)...)
	if err := fsutil.AtomicWrite(p.Root, project.ConfigName, config, 0644); err != nil {
		t.Fatal(err)
	}
	return testutil.ConfirmFixtureSource(t, p.Root)
}

func TestStoreInitSecondEditorSave(t *testing.T) {
	p := secondStore(t)
	const template = "templates/index.json"
	const target = "stores/second/" + template
	vendor, err := fsutil.ReadFile(p.Root, "theme/"+template)
	if err != nil {
		t.Fatal(err)
	}
	c, err := p.ThemeContext()
	if err != nil {
		t.Fatal(err)
	}
	edit := []byte(`{"sections":{},"order":[]}`)
	save := func() devsync.Decision {
		t.Helper()
		build, err := theme.ComposeContext(t.Context(), p, "second")
		if err != nil {
			t.Fatal(err)
		}
		for _, owner := range build.MaterializedOwners() {
			if owner.RuntimePath == template {
				return devsync.Apply(c, devsync.Change{
					Kind: devsync.ChangeModify, Path: template, BeforeSHA256: owner.SourceSHA256,
					After: &devsync.RuntimeJSONFile{Path: template, Bytes: edit, SHA256: fsutil.Hash(edit)},
				}, &owner)
			}
		}
		t.Fatal("missing template owner")
		return devsync.Decision{}
	}
	if d := save(); d.Status != devsync.StatusBlocked || d.Reason != "source_owner_requires_review" {
		t.Fatalf("a new store must never write through to the source: %+v", d)
	}
	paths := []any{"stores/second/config/settings_data.json", target}
	code, preview := initCommand(t, p.Root, "store", "init", "--store", "second")
	if code != 0 || preview["execute"] != false || preview["remote_write"] != false || !reflect.DeepEqual(preview["proposed_paths"], paths) {
		t.Fatalf("preview exit %d: %v", code, preview)
	}
	for _, dir := range []string{"stores/second", project.StateDir} {
		if _, err := os.Stat(filepath.Join(p.Root, dir)); !os.IsNotExist(err) {
			t.Fatalf("preview created %s: %v", dir, err)
		}
	}
	code, applied := initCommand(t, p.Root, "store", "init", "--store", "second", "--execute")
	if code != 0 || !reflect.DeepEqual(applied["created_paths"], paths) {
		t.Fatalf("execute exit %d: %v", code, applied)
	}
	if d := save(); d.Status != devsync.StatusApplied || d.SourcePath != target {
		t.Fatalf("Editor change did not go to the new store: %+v", d)
	}
	code, again := initCommand(t, p.Root, "store", "init", "--store", "second", "--execute")
	if code != 0 || !reflect.DeepEqual(again["created_paths"], []any{}) {
		t.Fatalf("repeat exit %d: %v", code, again)
	}
	for store, want := range map[string][]byte{"alpha": vendor, "second": edit} {
		build, err := theme.ComposeContext(t.Context(), p, store)
		if err != nil {
			t.Fatal(err)
		}
		file := build.Tree[template]
		if file.SourcePath != "stores/"+store+"/"+template || !bytes.Equal(file.Bytes, want) {
			t.Fatalf("unexpected template for %s: %+v", store, file)
		}
	}
	if source, err := fsutil.ReadFile(p.Root, "theme/"+template); err != nil || !bytes.Equal(source, vendor) {
		t.Fatalf("vendor changed after Editor save: %v", err)
	}
}

func TestStoreInitProtectsOtherOwners(t *testing.T) {
	p := secondStore(t)
	for _, name := range []string{
		"theme/sections/header-group.json", "theme/sections/header.context.market.json",
		"theme/sections/external-group.json", "theme/templates/app-page.json",
		"theme/templates/customers/account.json", "theme/locales/en.default.json",
		"overlays/templates/page.shared.json", "stores/second/config/settings_data.json",
	} {
		if err := fsutil.MkdirAll(p.Root, path.Dir(name), 0755); err != nil {
			t.Fatal(err)
		}
		body := `{"custom":true}`
		if strings.Contains(name, "/templates/") || strings.Contains(name, "/sections/") {
			body = `{"sections":{},"order":[]}`
		}
		if err := fsutil.AtomicCreate(p.Root, name, []byte(body), 0644); err != nil {
			t.Fatal(err)
		}
	}
	p = testutil.ConfirmFixtureSource(t, p.ConfigRoot)
	code, result := initCommand(t, p.Root, "store", "init", "--store", "second", "--execute")
	want := []any{
		"stores/second/sections/header-group.json",
		"stores/second/templates/customers/account.json",
		"stores/second/templates/index.json",
	}
	if code != 0 || !reflect.DeepEqual(result["created_paths"], want) {
		t.Fatalf("unexpected seeds, exit %d: %v", code, result)
	}
	skipped := map[string]any{
		"stores/second/config/settings_data.json":    "existing_store",
		"stores/second/templates/page.shared.json":   "shared_overlay",
		"stores/second/templates/app-page.json":      "remote_owned",
		"stores/second/sections/external-group.json": "remote_owned",
	}
	if !reflect.DeepEqual(result["skipped"], skipped) {
		t.Fatalf("skipped = %v, want %v", result["skipped"], skipped)
	}
	if data, err := fsutil.ReadFile(p.Root, "stores/second/config/settings_data.json"); err != nil || string(data) != `{"custom":true}` {
		t.Fatalf("store customizations lost: %s, %v", data, err)
	}
}

func TestStoreInitRejectsInvalidTargets(t *testing.T) {
	p := secondStore(t)
	for _, tc := range []struct {
		name string
		args []string
	}{
		{"missing alias", nil},
		{"unknown alias", []string{"--store", "unknown"}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			code, result := initCommand(t, p.Root, append([]string{"store", "init", "--execute"}, tc.args...)...)
			if code != 2 {
				t.Fatalf("invalid target %v, exit %d: %v", tc.args, code, result)
			}
		})
	}
	outside := t.TempDir()
	if err := os.Symlink(outside, filepath.Join(p.Root, "stores/second")); err != nil {
		t.Fatal(err)
	}
	if code, result := initCommand(t, p.Root, "store", "init", "--store", "second", "--execute"); code == 0 {
		t.Fatalf("symlink target accepted: %v", result)
	}
	if entries, err := os.ReadDir(outside); err != nil || len(entries) > 0 {
		t.Fatalf("unexpected outside files: %v, %v", entries, err)
	}
}

func TestStoreInitUsesConfiguredThemeRoot(t *testing.T) {
	p := secondStore(t)
	const nested = "themes/winter"
	if err := fsutil.MkdirAll(p.Root, nested, 0755); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"theme", "overlays", "stores"} {
		if err := os.Rename(filepath.Join(p.Root, name), filepath.Join(p.Root, nested, name)); err != nil {
			t.Fatal(err)
		}
	}
	const config = "version: 2\nproject: independent\ntheme: {key: winter, root: themes/winter}\nstores:\n  second: {domain: second.myshopify.com}\n"
	if err := fsutil.AtomicWrite(p.Root, project.ConfigName, []byte(config), 0644); err != nil {
		t.Fatal(err)
	}
	if code, result := initCommand(t, p.Root, "store", "init", "--execute"); code != 2 {
		t.Fatalf("implicit single-store target accepted, exit %d: %v", code, result)
	}
	if code, result := initCommand(t, p.Root, "store", "init", "--store", "second", "--execute"); code != 0 || result["theme"] != "winter" || result["theme_root"] != nested {
		t.Fatalf("nested store init exit %d: %v", code, result)
	}
	if _, err := fsutil.ReadFile(p.Root, nested+"/stores/second/templates/index.json"); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(p.Root, "stores")); !os.IsNotExist(err) {
		t.Fatalf("store data escaped theme root: %v", err)
	}
}

func TestStoreInitRequiresIdleWriters(t *testing.T) {
	p := secondStore(t)
	lease, err := runstate.DevelopmentConfigLease(p, true)
	if err != nil {
		t.Fatal(err)
	}
	code, result := initCommand(t, p.Root, "store", "init", "--store", "second", "--execute")
	if err := lease.Close(); err != nil {
		t.Fatal(err)
	}
	if code == 0 || result["code"] != "locked" {
		t.Fatalf("running development session ignored, exit %d: %v", code, result)
	}
	const pending = ".composer/backfill/alpha/pending.json"
	if err := fsutil.MkdirAll(p.Root, path.Dir(pending), 0700); err != nil {
		t.Fatal(err)
	}
	if err := fsutil.AtomicCreate(p.Root, pending, []byte("{}"), 0600); err != nil {
		t.Fatal(err)
	}
	if code, result := initCommand(t, p.Root, "store", "init", "--store", "second"); code == 0 {
		t.Fatalf("preview ignored a pending backfill: %v", result)
	}
	if code, result := initCommand(t, p.Root, "store", "init", "--store", "second", "--execute"); code == 0 {
		t.Fatalf("pending backfill ignored: %v", result)
	}
	if _, err := os.Stat(filepath.Join(p.Root, "stores/second")); !os.IsNotExist(err) {
		t.Fatalf("data written during development or recovery: %v", err)
	}
}

func TestStoreInitPreservesPatchPaths(t *testing.T) {
	const direct = "templates/index.json"
	const replaced = "sections/header-group.json"
	build := theme.Build{
		Tree: theme.Tree{
			direct: {Owner: theme.OwnerSource}, replaced: {Owner: theme.OwnerOverlay},
		},
		Evaluation: overlay.EvaluationReport{Patches: []overlay.PatchEvaluation{
			{Applicable: true, Placement: "direct-src", ReviewedPayloadHashes: map[string]string{direct: "direct"}},
			{Applicable: true, Placement: "overlay-replacement", ReviewedPayloadHashes: map[string]string{replaced: "overlay"}},
		}},
	}
	files, skipped := storeSeedFiles(build, "stores/second")
	if len(files) != 0 || skipped["stores/second/"+direct] != "patch" || skipped["stores/second/"+replaced] != "patch" {
		t.Fatalf("store would mask a patch: %#v, %#v", files, skipped)
	}
}

func TestStoreInitReportsUnlinkedAttemptInPreviewAndExecution(t *testing.T) {
	p := secondStore(t)
	const dir = ".composer/backfill/alpha/attempts/interrupted"
	if err := fsutil.MkdirAll(p.Root, dir, 0700); err != nil {
		t.Fatal(err)
	}
	progress := []byte(`{"version":1,"attempt":"interrupted","started":0}`)
	if err := fsutil.AtomicCreate(p.Root, dir+"/progress.json", progress, 0600); err != nil {
		t.Fatal(err)
	}
	for _, extra := range [][]string{nil, {"--execute"}} {
		args := append([]string{"store", "init", "--store", "second"}, extra...)
		code, result := initCommand(t, p.Root, args...)
		message, _ := result["message"].(string)
		if code == 0 || !strings.Contains(message, "alpha") {
			t.Errorf("unlinked attempt missed by %v: %v", args, result)
		}
	}
	if got, err := fsutil.ReadFile(p.Root, dir+"/progress.json"); err != nil || !bytes.Equal(got, progress) {
		t.Fatalf("attempt changed: %q, %v", got, err)
	}
	if _, err := os.Stat(filepath.Join(p.Root, "stores/second")); !os.IsNotExist(err) {
		t.Fatalf("store created before review: %v", err)
	}
}
