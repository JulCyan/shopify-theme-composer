package devsync

import (
	"crypto/sha256"
	"encoding/hex"
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
)

func TestApplyPreservesExecutableOwnerMode(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("requires POSIX executable mode")
	}
	root := testutil.Root(t)
	relative := "templates/index.json"
	target := filepath.Join(root, "stores/alpha", relative)
	before := []byte(`{"value":1}`)
	writeTestFile(t, target, before)
	if err := os.Chmod(target, 0755); err != nil {
		t.Fatal(err)
	}
	owner := testOwner(relative, "stores/alpha/"+relative, before, true, "")
	owner.SourceMode = overlay.GitFileModeExecutable
	decision := Apply(testContext(t, root, root), Change{Kind: ChangeModify, Path: relative, After: testRuntimeFile(relative, []byte(`{"value":2}`))}, &owner)
	if decision.Status != StatusApplied {
		t.Fatalf("decision=%+v", decision)
	}
	info, err := os.Stat(target)
	if err != nil || info.Mode().Perm() != 0755 {
		t.Fatalf("mode=%v err=%v", info, err)
	}
}

func TestApplyRejectsOwnerModeDrift(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("requires POSIX executable mode")
	}
	for _, kind := range []ChangeKind{ChangeModify, ChangeDelete} {
		t.Run(string(kind), func(t *testing.T) {
			root := testutil.Root(t)
			relative := "templates/index.json"
			target := filepath.Join(root, "stores/alpha", relative)
			before := []byte(`{"value":1}`)
			writeTestFile(t, target, before)
			owner := testOwner(relative, "stores/alpha/"+relative, before, true, "")
			owner.SourceMode = overlay.GitFileModeRegular
			if err := os.Chmod(target, 0755); err != nil {
				t.Fatal(err)
			}
			change := Change{Kind: kind, Path: relative}
			if kind == ChangeModify {
				change.After = testRuntimeFile(relative, []byte(`{"value":2}`))
			}
			decision := Apply(testContext(t, root, root), change, &owner)
			if decision.Status != StatusBlocked || decision.Reason != "source_changed_since_materialization" {
				t.Fatalf("decision=%+v", decision)
			}
			if got := readTestFile(t, target); !reflect.DeepEqual(got, before) {
				t.Fatalf("changed source=%q", got)
			}
			info, err := os.Stat(target)
			if err != nil || info.Mode().Perm() != 0755 {
				t.Fatalf("mode=%v err=%v", info, err)
			}
		})
	}
}

func TestCaptureAndDiffRuntimeJSONChanges(t *testing.T) {
	runtimeRoot := testutil.Root(t)
	writeTestFile(t, filepath.Join(runtimeRoot, "templates", "index.json"), []byte(`{"value":1}`))
	writeTestFile(t, filepath.Join(runtimeRoot, "sections", "header.json"), []byte(`{"value":"old"}`))
	writeTestFile(t, filepath.Join(runtimeRoot, "assets", "theme.js"), []byte("ignored"))

	before, err := Capture(runtimeRoot)
	if err != nil {
		t.Fatalf("Capture(before) error = %v", err)
	}
	if len(before) != 2 {
		t.Fatalf("before = %+v, want two JSON files", before)
	}

	writeTestFile(t, filepath.Join(runtimeRoot, "templates", "index.json"), []byte(`{"value":2}`))
	writeTestFile(t, filepath.Join(runtimeRoot, "config", "settings_data.json"), []byte(`{"current":true}`))
	if err := os.Remove(filepath.Join(runtimeRoot, "sections", "header.json")); err != nil {
		t.Fatal(err)
	}
	after, err := Capture(runtimeRoot)
	if err != nil {
		t.Fatalf("Capture(after) error = %v", err)
	}

	changes := Diff(before, after)
	got := make([]string, 0, len(changes))
	for _, change := range changes {
		got = append(got, string(change.Kind)+":"+change.Path)
	}
	want := []string{
		"create:config/settings_data.json",
		"delete:sections/header.json",
		"modify:templates/index.json",
	}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("changes = %#v, want %#v", got, want)
	}
	if changes[0].After == nil || string(changes[0].After.Bytes) != `{"current":true}` {
		t.Fatalf("create change = %+v", changes[0])
	}
	if changes[1].BeforeSHA256 == "" || changes[1].After != nil {
		t.Fatalf("delete change = %+v", changes[1])
	}
}

func TestCaptureRejectsRuntimeSymlink(t *testing.T) {
	runtimeRoot := testutil.Root(t)
	outside := filepath.Join(testutil.Root(t), "outside.json")
	writeTestFile(t, outside, []byte(`{"outside":true}`))
	if err := os.MkdirAll(filepath.Join(runtimeRoot, "templates"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, filepath.Join(runtimeRoot, "templates", "linked.json")); err != nil {
		t.Skipf("symlink unsupported: %v", err)
	}
	if _, err := Capture(runtimeRoot); err == nil {
		t.Fatal("Capture returned nil error for runtime symlink")
	}
}

func TestApplyWritesRuntimeJSONToWritableOwner(t *testing.T) {
	project := testutil.Root(t)
	path := "templates/index.json"
	target := filepath.Join(project, "stores", "alpha", filepath.FromSlash(path))
	before := []byte(`{"value":1}`)
	after := []byte("{\n  \"value\": 2\n}\n")
	writeTestFile(t, target, before)
	owner := testOwner(path, "stores/alpha/"+path, before, true, "")

	decision := Apply(testContext(t, project, project), Change{Kind: ChangeModify, Path: path, BeforeSHA256: hashTestBytes(before), After: testRuntimeFile(path, after)}, &owner)
	if decision.Status != StatusApplied || decision.Reason != "source_updated" || decision.SourceSHA256 != hashTestBytes(after) {
		t.Fatalf("decision = %+v", decision)
	}
	if got := readTestFile(t, target); !reflect.DeepEqual(got, after) {
		t.Fatalf("target = %q, want exact runtime bytes %q", got, after)
	}
}

func TestApplyWritesShopifyCommentedRuntimeJSONAsStrictSource(t *testing.T) {
	project := testutil.Root(t)
	path := "config/settings_data.json"
	target := filepath.Join(project, "stores", "alpha", filepath.FromSlash(path))
	before := []byte(`{"current":{"heading":"Before"}}`)
	after := []byte(`/*
 * ------------------------------------------------------------
 * IMPORTANT: The contents of this file are auto-generated.
 * ------------------------------------------------------------
 */
{"current":{"heading":"From Editor"},"preserve_order":true}
`)
	want := []byte("{\"current\":{\"heading\":\"From Editor\"},\"preserve_order\":true}\n")
	writeTestFile(t, target, before)
	owner := testOwner(path, "stores/alpha/"+path, before, true, "")

	decision := Apply(testContext(t, project, project), Change{Kind: ChangeModify, Path: path, BeforeSHA256: hashTestBytes(before), After: testRuntimeFile(path, after)}, &owner)
	if decision.Status != StatusApplied || decision.Reason != "source_updated" || decision.SourceSHA256 != hashTestBytes(want) {
		t.Fatalf("decision = %+v", decision)
	}
	if got := readTestFile(t, target); !reflect.DeepEqual(got, want) {
		t.Fatalf("target = %q, want exact comment-free runtime body %q", got, want)
	}
}

func TestApplySemanticEqualIsNoopWithoutRewriting(t *testing.T) {
	project := testutil.Root(t)
	path := "templates/index.json"
	target := filepath.Join(project, "stores", "alpha", filepath.FromSlash(path))
	before := []byte("{\n  \"value\": 1\n}\n")
	writeTestFile(t, target, before)
	old := time.Unix(1_700_000_000, 0)
	if err := os.Chtimes(target, old, old); err != nil {
		t.Fatal(err)
	}
	owner := testOwner(path, "stores/alpha/"+path, before, true, "")

	decision := Apply(testContext(t, project, project), Change{Kind: ChangeModify, Path: path, After: testRuntimeFile(path, []byte(`{"value":1}`))}, &owner)
	if decision.Status != StatusNoop || decision.Reason != "json_semantic_equal" {
		t.Fatalf("decision = %+v", decision)
	}
	info, err := os.Stat(target)
	if err != nil {
		t.Fatal(err)
	}
	if !info.ModTime().Equal(old) {
		t.Fatalf("semantic no-op rewrote target: modtime=%s want=%s", info.ModTime(), old)
	}
}

func TestApplyBlocksInvalidJSONSourceDriftAndGovernedOwner(t *testing.T) {
	tests := []struct {
		name       string
		owner      func(path string, before []byte) overlay.MaterializedOwner
		mutate     func(t *testing.T, target string)
		after      []byte
		wantReason string
	}{
		{
			name: "invalid runtime json",
			owner: func(path string, before []byte) overlay.MaterializedOwner {
				return testOwner(path, "stores/alpha/"+path, before, true, "")
			},
			after:      []byte(`{"broken":`),
			wantReason: "runtime_json_invalid",
		},
		{
			name: "source drift",
			owner: func(path string, before []byte) overlay.MaterializedOwner {
				return testOwner(path, "stores/alpha/"+path, before, true, "")
			},
			mutate: func(t *testing.T, target string) {
				writeTestFile(t, target, []byte(`{"local":true}`))
			},
			after:      []byte(`{"remote":true}`),
			wantReason: "source_changed_since_materialization",
		},
		{
			name: "registered overlay owner",
			owner: func(path string, before []byte) overlay.MaterializedOwner {
				return testOwner(path, "overlays/"+path, before, false, "registered_overlay_requires_review")
			},
			after:      []byte(`{"remote":true}`),
			wantReason: "registered_overlay_requires_review",
		},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			project := testutil.Root(t)
			path := "templates/index.json"
			before := []byte(`{"value":1}`)
			owner := test.owner(path, before)
			target := filepath.Join(project, filepath.FromSlash(owner.SourcePath))
			writeTestFile(t, target, before)
			if test.mutate != nil {
				test.mutate(t, target)
			}
			targetBefore := append([]byte(nil), readTestFile(t, target)...)

			decision := Apply(testContext(t, project, project), Change{Kind: ChangeModify, Path: path, After: testRuntimeFile(path, test.after)}, &owner)
			if decision.Status != StatusBlocked || decision.Reason != test.wantReason {
				t.Fatalf("decision = %+v", decision)
			}
			if got := readTestFile(t, target); !reflect.DeepEqual(got, targetBefore) {
				t.Fatalf("blocked apply changed target: got=%q want=%q", got, targetBefore)
			}
		})
	}
}

func TestApplyDeletesWritableOwnerAndNoopsMissingSource(t *testing.T) {
	project := testutil.Root(t)
	path := "templates/index.json"
	target := filepath.Join(project, "stores", "alpha", filepath.FromSlash(path))
	before := []byte(`{"value":1}`)
	writeTestFile(t, target, before)
	owner := testOwner(path, "stores/alpha/"+path, before, true, "")
	change := Change{Kind: ChangeDelete, Path: path, BeforeSHA256: hashTestBytes(before)}

	decision := Apply(testContext(t, project, project), change, &owner)
	if decision.Status != StatusApplied || decision.Reason != "source_deleted" {
		t.Fatalf("delete decision = %+v", decision)
	}
	if _, err := os.Stat(target); !os.IsNotExist(err) {
		t.Fatalf("target still exists: %v", err)
	}
	decision = Apply(testContext(t, project, project), change, &owner)
	if decision.Status != StatusNoop || decision.Reason != "source_already_absent" {
		t.Fatalf("second delete decision = %+v", decision)
	}
}

func TestApplyBlocksMissingOrMismatchedOwner(t *testing.T) {
	project := testutil.Root(t)
	change := Change{Kind: ChangeModify, Path: "templates/index.json", After: testRuntimeFile("templates/index.json", []byte(`{}`))}
	if decision := Apply(testContext(t, project, project), change, nil); decision.Status != StatusBlocked || decision.Reason != "owner_not_found" {
		t.Fatalf("missing owner decision = %+v", decision)
	}
	owner := testOwner("templates/other.json", "stores/alpha/templates/other.json", []byte(`{}`), true, "")
	if decision := Apply(testContext(t, project, project), change, &owner); decision.Status != StatusBlocked || decision.Reason != "owner_path_mismatch" {
		t.Fatalf("mismatched owner decision = %+v", decision)
	}
}

func TestApplyOwnerlessStoreJSONCreatesCanonicalSource(t *testing.T) {
	project := testutil.Root(t)
	path := "templates/page.editor-created.json"
	runtimeBody := []byte("/*\n * ------------------------------------------------------------\n * IMPORTANT: The contents of this file are auto-generated.\n * ------------------------------------------------------------\n */\n{\"sections\":{},\"order\":[]}\n")
	change := Change{Kind: ChangeCreate, Path: path, After: testRuntimeFile(path, runtimeBody)}

	decision := ApplyOwnerlessStoreJSON(testContext(t, project, project), change, "stores/alpha/"+path)
	if decision.Status != StatusApplied || decision.Reason != "source_created" {
		t.Fatalf("ownerless store decision = %+v", decision)
	}
	if decision.SourcePath != "stores/alpha/"+path || decision.SourceSHA256 == "" || decision.Owner == nil {
		t.Fatalf("ownerless store decision missing owner metadata: %+v", decision)
	}
	if decision.Owner.Layer != overlay.MaterializedLayerStore || !decision.Owner.RuntimeSyncWritable || decision.Owner.SourceSHA256 != decision.SourceSHA256 {
		t.Fatalf("created owner = %+v", decision.Owner)
	}
	if got := string(readTestFile(t, filepath.Join(project, filepath.FromSlash(decision.SourcePath)))); got != "{\"sections\":{},\"order\":[]}\n" {
		t.Fatalf("canonical source = %q", got)
	}
}

func TestApplyOwnerlessStoreJSONRejectsExistingOrInvalidTarget(t *testing.T) {
	project := testutil.Root(t)
	path := "templates/page.editor-created.json"
	target := "stores/alpha/" + path
	writeTestFile(t, filepath.Join(project, filepath.FromSlash(target)), []byte(`{"local":true}`))

	change := Change{Kind: ChangeModify, Path: path, After: testRuntimeFile(path, []byte(`{"remote":true}`))}
	if decision := ApplyOwnerlessStoreJSON(testContext(t, project, project), change, target); decision.Status != StatusBlocked || decision.Reason != "source_changed_since_materialization" {
		t.Fatalf("existing target decision = %+v", decision)
	}
	if decision := ApplyOwnerlessStoreJSON(testContext(t, project, project), change, "theme/"+path); decision.Status != StatusBlocked || decision.Reason != "owner_source_path_invalid" {
		t.Fatalf("invalid target decision = %+v", decision)
	}
}

func testOwner(runtimePath string, sourcePath string, body []byte, writable bool, blockedReason string) overlay.MaterializedOwner {
	layer := overlay.MaterializedLayerStore
	if strings.HasPrefix(sourcePath, "overlays/") {
		layer = overlay.MaterializedLayerOverlay
	} else if strings.HasPrefix(sourcePath, "theme/") {
		layer = overlay.MaterializedLayerSource
	}
	return overlay.MaterializedOwner{ThemeKey: "default",
		RuntimePath: runtimePath, Layer: layer, SourcePath: sourcePath,
		SourceSHA256: hashTestBytes(body), SourceMode: overlay.GitFileModeRegular, RuntimeSyncWritable: writable, BlockedReason: blockedReason,
	}
}

func testRuntimeFile(path string, body []byte) *RuntimeJSONFile {
	return &RuntimeJSONFile{Path: path, SHA256: hashTestBytes(body), Bytes: append([]byte(nil), body...)}
}

func hashTestBytes(body []byte) string {
	digest := sha256.Sum256(body)
	return hex.EncodeToString(digest[:])
}

func writeTestFile(t *testing.T, path string, body []byte) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, body, 0o644); err != nil {
		t.Fatal(err)
	}
}

func readTestFile(t *testing.T, path string) []byte {
	t.Helper()
	body, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return body
}

func TestApplyNestedThemeOwner(t *testing.T) {
	repo := testutil.Root(t)
	root := filepath.Join(repo, "themes", "primary")
	before := []byte(`{"name":"before"}`)
	after := []byte(`{"name":"after"}`)
	source := "themes/primary/stores/alpha/templates/index.json"
	writeTestFile(t, filepath.Join(repo, source), before)
	owner := testOwner("templates/index.json", source, before, true, "")
	decision := Apply(testContext(t, repo, root), Change{Kind: ChangeModify, Path: "templates/index.json", After: testRuntimeFile("templates/index.json", after)}, &owner)
	if decision.Status != StatusApplied {
		t.Fatalf("nested owner: %+v; root=%s", decision, root)
	}
}

func testContext(t *testing.T, repo, root string) themecontext.Context {
	t.Helper()
	c, err := themecontext.New(repo, root, "default")
	if err != nil {
		t.Fatal(err)
	}
	return c
}

func TestAppOwnedRuntimeChanges(t *testing.T) {
	const path = "templates/index.json"
	initial := []byte(`{"copy":"a","hero":{"child":{"type":"shopify://apps/demo","value":1}}}`)
	for _, test := range []struct {
		kind    ChangeKind
		body    string
		allowed bool
	}{
		{ChangeDelete, "", false},
		{ChangeModify, `{"copy":"b"}`, false},
		{ChangeModify, `{"copy":"b","hero":{"child":{"type":"shopify://apps/demo","value":1}}}`, true},
		{ChangeModify, `{"hero":{"child":{"type":"shopify://apps/demo","value":2}}}`, false},
		{ChangeCreate, `{"block":{"type":"@app"}}`, false},
	} {
		root := testutil.Root(t)
		ctx := testContext(t, root, root)
		target := "stores/alpha/" + path
		change := Change{Kind: test.kind, Path: path}
		if test.body != "" {
			change.After = testRuntimeFile(path, []byte(test.body))
		}
		var got Decision
		if test.kind == ChangeCreate {
			got = ApplyOwnerlessStoreJSON(ctx, change, target)
		} else {
			writeTestFile(t, filepath.Join(root, target), initial)
			owner := testOwner(path, target, initial, true, "")
			got = Apply(ctx, change, &owner)
		}
		if test.allowed != (got.Status == StatusApplied) || !test.allowed && got.Reason != "app_owned_change" {
			t.Errorf("%v: %+v", test, got)
		}
	}
}
