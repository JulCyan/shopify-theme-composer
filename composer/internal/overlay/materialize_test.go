package overlay

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlaymanifest"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/patchregistry"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
)

func TestMaterializationOutputPolicyUsesComposerStateAndFrozenStore(t *testing.T) {
	for _, tt := range []struct {
		purpose Purpose
		path    string
		allowed bool
	}{
		{PurposeDev, ".composer/dev/alpha/context/sessions/run1/theme", true},
		{PurposeDev, ".composer/runtime/alpha", true},
		{PurposeDev, ".runtime/shopify/alpha", false},
		{PurposeDev, ".composer/dev/beta/context/sessions/run1/theme", false},
		{PurposeCheck, ".composer/check/alpha/run1", true},
		{PurposeBuild, "dist/alpha", true},
		{PurposeBuild, "snapshots/alpha/pass1/theme", true},
		{PurposeBuild, "snapshots/beta/pass1/theme", false},
		{PurposeBuild, "themes/cedar/theme", false},
		{PurposeBuild, "baseline", false},
		{PurposeBuild, "candidate", false},
		{PurposeBuild, "dist/custom-build", false},
		{PurposeBuild, ".git/alpha", false},
		{PurposeBuild, "dist", false},
		{PurposeBuild, "Composer/tmp", false},
		{PurposeBuild, "scripts", false},
		{PurposeBuild, "SRC/archive", false},
		{PurposeBuild, "Overlays/archive", false},
		{PurposeBuild, "STORES/archive", false},
		{PurposeBuild, "DIST", false},
		{PurposeBuild, "COMPOSER.YAML/archive", false},
		{PurposeDeploy, "dist/custom-build", false},
		{PurposeDeploy, ".composer/runtime/alpha", false},
	} {
		t.Run(string(tt.purpose)+"/"+tt.path, func(t *testing.T) {
			err := validateMaterializationOutputTarget(EvaluationReport{Purpose: tt.purpose, Store: "alpha"}, tt.path)
			if (err == nil) != tt.allowed {
				t.Fatalf("output policy allowed=%t, error=%v", tt.allowed, err)
			}
		})
	}
}

func TestMaterializeRejectsPortableStoreRootAliasAndPreservesUnconfiguredStore(t *testing.T) {
	fixture := newMaterializerFixture(t)
	archivePath := filepath.Join(fixture.root, "stores", "archive", "templates", "index.json")
	writeFile(t, archivePath, `{"sections":{"saved":{}}}`)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := Materialize(context.Background(), inspection, filepath.Join(fixture.root, "STORES", "archive")); err == nil {
		t.Fatal("accepted portable alias of the entire store data root")
	}
	assertFile(t, archivePath, `{"sections":{"saved":{}}}`)
	for _, directory := range []string{"snapshots/alpha/base/theme", "snapshots/alpha/edited/theme"} {
		if _, err := Materialize(context.Background(), inspection, filepath.Join(fixture.root, directory)); err != nil {
			t.Fatalf("explicit output %s: %v", directory, err)
		}
	}
}

func TestMaterializeRollbackRetainsPublishedUserChanges(t *testing.T) {
	for _, hadPrior := range []bool{false, true} {
		for _, unreadable := range []bool{false, true} {
			t.Run(fmt.Sprintf("prior=%t/unverifiable=%t", hadPrior, unreadable), func(t *testing.T) {
				fixture := newMaterializerFixture(t)
				writeFile(t, filepath.Join(fixture.root, "theme", "assets", "custom.js"), "reviewed bytes")
				inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
				if err != nil {
					t.Fatal(err)
				}
				if hadPrior {
					writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
				}
				outside := filepath.Join(t.TempDir(), "user-file")
				writeFile(t, outside, "user saved bytes")
				inspection.publishHooks = &publishTestHooks{afterStagePublish: func() error {
					path := filepath.Join(fixture.outRoot, "assets", "custom.js")
					if unreadable {
						if err := os.Remove(path); err != nil {
							return err
						}
						return os.Symlink(outside, path)
					}
					return os.WriteFile(path, []byte("user saved bytes"), 0o644)
				}}
				report, err := Materialize(context.Background(), inspection, fixture.outRoot)
				var recovery *RollbackFailedError
				if !errors.As(err, &recovery) {
					t.Fatalf("rollback error = %v, want retained recovery paths", err)
				}
				assertNotPublishedReport(t, report)
				found := false
				for _, path := range recovery.RecoveryPaths {
					if strings.Contains(filepath.Base(path), ".quarantine-") {
						found = true
						if unreadable {
							if target, err := os.Readlink(filepath.Join(path, "assets", "custom.js")); err != nil || target != outside {
								t.Fatalf("quarantined link = %q, %v", target, err)
							}
						} else {
							assertFile(t, filepath.Join(path, "assets", "custom.js"), "user saved bytes")
						}
					}
				}
				if !found {
					t.Fatalf("missing quarantine recovery path: %+v", recovery.RecoveryPaths)
				}
				if hadPrior {
					assertFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
				}
				assertFile(t, outside, "user saved bytes")
			})
		}
	}
}

func TestRegistrySHA256MatchesFrozenGovernanceIdentity(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	registry, err := patchregistry.Load(filepath.Join(fixture.root, "overlays", "patches.json"))
	if err != nil {
		t.Fatal(err)
	}
	digest, err := RegistrySHA256(registry)
	if err != nil || digest != inspection.Report().RegistrySHA256 {
		t.Fatalf("registry digest = %q, %v; frozen = %q", digest, err, inspection.Report().RegistrySHA256)
	}
}

func TestMaterializeTransactionPreservesUnexpectedExistingFiles(t *testing.T) {
	for _, injected := range []bool{false, true} {
		t.Run(fmt.Sprintf("injected=%t", injected), func(t *testing.T) {
			fixture := newMaterializerFixture(t)
			inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
			if err != nil {
				t.Fatal(err)
			}
			writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
			path := filepath.Join(fixture.outRoot, "user-notes.txt")
			writeNotes := func() error { return os.WriteFile(path, []byte("keep my notes"), 0o644) }
			if injected {
				inspection.publishHooks = &publishTestHooks{beforePriorBackup: writeNotes}
			} else if err := writeNotes(); err != nil {
				t.Fatal(err)
			}
			report, err := Materialize(context.Background(), inspection, fixture.outRoot)
			if err == nil {
				t.Fatal("materialization accepted unrelated existing files")
			}
			assertNotPublishedReport(t, report)
			assertFile(t, path, "keep my notes")
			assertFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
			assertNoPublishResidue(t, filepath.Dir(fixture.outRoot), filepath.Base(fixture.outRoot))
		})
	}
}

func TestMaterializeRetainsBackupEditedBeforeCleanup(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(fixture.outRoot, "assets", "note.txt"), "before")
	var backupPath string
	inspection.publishHooks = &publishTestHooks{beforeBackupCleanup: func() error {
		entries, err := os.ReadDir(filepath.Dir(fixture.outRoot))
		if err != nil {
			return err
		}
		for _, entry := range entries {
			if strings.HasPrefix(entry.Name(), "."+filepath.Base(fixture.outRoot)+".backup-") {
				backupPath = filepath.Join(filepath.Dir(fixture.outRoot), entry.Name())
				return os.WriteFile(filepath.Join(backupPath, "assets", "note.txt"), []byte("after"), 0o644)
			}
		}
		return errors.New("expected backup is missing")
	}}
	report, err := Materialize(context.Background(), inspection, fixture.outRoot)
	var cleanupErr *PublishedCleanupError
	if !errors.As(err, &cleanupErr) || !report.Deliverable {
		t.Fatalf("publication = %+v, %v", report, err)
	}
	assertFile(t, filepath.Join(backupPath, "assets", "note.txt"), "after")
}

func TestInspectMaterializeReadyReplacementFromFrozenPayload(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	report := inspection.Report()
	if report.Deliverable || report.MaterializedRootSHA256 != nil || len(report.Findings) != 0 {
		t.Fatalf("ready preflight report = %+v", report)
	}
	if len(report.Patches) != 1 || report.Patches[0].Materialized || !report.Patches[0].Selected || !report.Patches[0].Applicable ||
		report.Patches[0].EffectiveState == nil || *report.Patches[0].EffectiveState != patchregistry.StateReady {
		t.Fatalf("ready patch = %+v", report.Patches)
	}
	if !reflect.DeepEqual(report.SelectedFiles, []string{fixture.payloadPath}) || len(report.ExcludedFiles) != 0 || len(report.ScopeExcludedFiles) != 0 {
		t.Fatalf("selection = %#v/%#v/%#v", report.SelectedFiles, report.ExcludedFiles, report.ScopeExcludedFiles)
	}

	canonical, err := inspection.CanonicalJSON()
	if err != nil {
		t.Fatal(err)
	}
	if len(canonical) == 0 || canonical[len(canonical)-1] != '\n' || bytesCount(canonical, '\n') != 1 {
		t.Fatalf("canonical JSON must be compact with one trailing LF: %q", canonical)
	}
	report.SelectedFiles[0] = "sections/tampered.liquid"
	report.Patches[0].CurrentPayloadHashes[fixture.payloadPath] = strings.Repeat("f", 64)
	again, err := inspection.CanonicalJSON()
	if err != nil {
		t.Fatal(err)
	}
	if string(canonical) != string(again) {
		t.Fatal("caller mutation changed immutable inspection JSON")
	}

	writeBinary(t, fixture.overlayFile, []byte("unreviewed overlay after inspect\n"))
	writeBinary(t, fixture.vendorFile, []byte("changed source after inspect\n"))
	writeBinary(t, fixture.storeFile, []byte(`{"changed":true}`))
	writeFile(t, filepath.Join(fixture.root, "theme", "config", "settings_schema.json"), `[{"name":"theme_info","theme_name":"Changed","theme_author":"Changed","theme_version":"9.9.9"}]`)
	result, err := Materialize(context.Background(), inspection, fixture.outRoot)
	if err != nil {
		t.Fatal(err)
	}
	if !result.Deliverable || result.MaterializedRootSHA256 == nil || !result.Patches[0].Materialized {
		t.Fatalf("ready materialization report = %+v", result)
	}
	assertBinaryFile(t, filepath.Join(fixture.outRoot, filepath.FromSlash(fixture.payloadPath)), fixture.payloadBody)
	assertBinaryFile(t, filepath.Join(fixture.outRoot, "templates", "index.json"), fixture.storeBody)
	if _, err := os.Lstat(filepath.Join(fixture.outRoot, "manifest.json")); !os.IsNotExist(err) {
		t.Fatalf("manifest control leaked into artifact: %v", err)
	}
	if _, err := os.Lstat(filepath.Join(fixture.outRoot, "patches.json")); !os.IsNotExist(err) {
		t.Fatalf("patch registry control leaked into artifact: %v", err)
	}
	recomputed, err := ThemeTreeSHA256(fixture.outRoot)
	if err != nil {
		t.Fatal(err)
	}
	if result.MaterializedRootSHA256 == nil || *result.MaterializedRootSHA256 != recomputed {
		t.Fatalf("report root = %v, recomputed = %s", result.MaterializedRootSHA256, recomputed)
	}
	frozenSettings, err := os.ReadFile(filepath.Join(fixture.outRoot, "config", "settings_schema.json"))
	if err != nil {
		t.Fatal(err)
	}
	if string(frozenSettings) != string(fixture.settingsBody) || result.ThemeIdentity.SourceSHA256 != sha256HexBytes(frozenSettings) {
		t.Fatalf("theme identity/source snapshot diverged: identity=%+v", result.ThemeIdentity)
	}
}

func TestMaterializePreservingKeepsUnmanagedRuntimeAndOverwritesManagedPaths(t *testing.T) {
	fixture := newMaterializerFixture(t)
	writeFile(t, filepath.Join(fixture.outRoot, "assets", "external.js"), "external remote")
	writeFile(t, filepath.Join(fixture.outRoot, "sections", "external-section.liquid"), "external section")
	writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "stale runtime")
	writeFile(t, filepath.Join(fixture.outRoot, "templates", "index.json"), `{"stale":true}`)

	inspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatalf("Inspect returned error: %v", err)
	}
	result, err := MaterializePreserving(context.Background(), inspection, fixture.outRoot)
	if err != nil {
		t.Fatalf("MaterializePreserving returned error: %v", err)
	}

	assertFile(t, filepath.Join(fixture.outRoot, "assets", "external.js"), "external remote")
	assertFile(t, filepath.Join(fixture.outRoot, "sections", "external-section.liquid"), "external section")
	assertFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "theme")
	assertFile(t, filepath.Join(fixture.outRoot, "templates", "index.json"), string(fixture.storeBody))
	recomputed, err := ThemeTreeSHA256(fixture.outRoot)
	if err != nil {
		t.Fatalf("ThemeTreeSHA256 returned error: %v", err)
	}
	if result.MaterializedRootSHA256 == nil || *result.MaterializedRootSHA256 != recomputed {
		t.Fatalf("result hash = %v, recomputed = %s", result.MaterializedRootSHA256, recomputed)
	}
}

func TestMaterializePreservingDoesNotDurablySyncTemporaryStageFiles(t *testing.T) {
	fixture := newMaterializerFixture(t)
	seedInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := MaterializePreserving(context.Background(), seedInspection, fixture.outRoot); err != nil {
		t.Fatalf("seed MaterializePreserving returned error: %v", err)
	}
	writeFile(t, filepath.Join(fixture.outRoot, "assets", "external.js"), "runtime-only")

	devInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	var devSynced []string
	devInspection.publishHooks = &publishTestHooks{
		beforeStageFileSync: func(path string) {
			devSynced = append(devSynced, path)
		},
	}
	if _, err := MaterializePreserving(context.Background(), devInspection, fixture.outRoot); err != nil {
		t.Fatalf("MaterializePreserving returned error: %v", err)
	}
	if len(devSynced) != 0 {
		t.Fatalf("Development stage durably synced %d temporary files, want 0: %v", len(devSynced), devSynced)
	}

	buildInspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	var buildSynced []string
	buildInspection.publishHooks = &publishTestHooks{
		beforeStageFileSync: func(path string) {
			buildSynced = append(buildSynced, path)
		},
	}
	buildRoot := filepath.Join(fixture.root, "dist", fixture.store)
	if _, err := Materialize(context.Background(), buildInspection, buildRoot); err != nil {
		t.Fatalf("Materialize returned error: %v", err)
	}
	if len(buildSynced) != len(buildInspection.files) {
		t.Fatalf("build stage durably synced %d files, want %d", len(buildSynced), len(buildInspection.files))
	}
}

func TestMaterializePreservingMergesLatestUnmanagedRuntimeAtPublish(t *testing.T) {
	fixture := newMaterializerFixture(t)
	externalPath := filepath.Join(fixture.outRoot, "assets", "external.js")
	newExternalPath := filepath.Join(fixture.outRoot, "sections", "external-latest.liquid")
	writeFile(t, externalPath, "external initial")
	writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "stale runtime")

	inspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatalf("Inspect returned error: %v", err)
	}
	inspection.publishHooks = &publishTestHooks{beforePriorBackup: func() error {
		writeFile(t, externalPath, "external latest")
		writeFile(t, newExternalPath, "external latest section")
		return nil
	}}
	result, err := MaterializePreserving(context.Background(), inspection, fixture.outRoot)
	if err != nil {
		t.Fatalf("MaterializePreserving returned error: %v", err)
	}

	assertFile(t, externalPath, "external latest")
	assertFile(t, newExternalPath, "external latest section")
	assertFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "theme")
	recomputed, err := ThemeTreeSHA256(fixture.outRoot)
	if err != nil {
		t.Fatalf("ThemeTreeSHA256 returned error: %v", err)
	}
	if result.MaterializedRootSHA256 == nil || *result.MaterializedRootSHA256 != recomputed {
		t.Fatalf("result hash = %v, recomputed = %s", result.MaterializedRootSHA256, recomputed)
	}
}

func TestMaterializePreservingKeepsRuntimeDirectoryIdentityAcrossRebuilds(t *testing.T) {
	fixture := newMaterializerFixture(t)
	firstInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatalf("first Inspect returned error: %v", err)
	}
	if _, err := MaterializePreserving(context.Background(), firstInspection, fixture.outRoot); err != nil {
		t.Fatalf("first MaterializePreserving returned error: %v", err)
	}

	rootBefore := mustLstat(t, fixture.outRoot)
	layoutBefore := mustLstat(t, filepath.Join(fixture.outRoot, "layout"))
	templatesBefore := mustLstat(t, filepath.Join(fixture.outRoot, "templates"))
	unchangedBefore := mustLstat(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"))
	changedBody := []byte(`{"sections":{"probe":"second-rebuild"}}`)
	writeBinary(t, fixture.storeFile, changedBody)

	secondInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatalf("second Inspect returned error: %v", err)
	}
	if _, err := MaterializePreserving(context.Background(), secondInspection, fixture.outRoot); err != nil {
		t.Fatalf("second MaterializePreserving returned error: %v", err)
	}

	if rootAfter := mustLstat(t, fixture.outRoot); !os.SameFile(rootBefore, rootAfter) {
		t.Fatal("runtime root identity changed across preserving rebuild")
	}
	if layoutAfter := mustLstat(t, filepath.Join(fixture.outRoot, "layout")); !os.SameFile(layoutBefore, layoutAfter) {
		t.Fatal("existing layout directory identity changed across preserving rebuild")
	}
	if templatesAfter := mustLstat(t, filepath.Join(fixture.outRoot, "templates")); !os.SameFile(templatesBefore, templatesAfter) {
		t.Fatal("existing templates directory identity changed across preserving rebuild")
	}
	if unchangedAfter := mustLstat(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid")); !os.SameFile(unchangedBefore, unchangedAfter) {
		t.Fatal("byte-equal managed file was rewritten")
	}
	assertBinaryFile(t, filepath.Join(fixture.outRoot, "templates", "index.json"), changedBody)
}

func TestMaterializePreservingRenamesChangedStageFileDirectlyToFinalPath(t *testing.T) {
	fixture := newMaterializerFixture(t)
	firstInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := MaterializePreserving(context.Background(), firstInspection, fixture.outRoot); err != nil {
		t.Fatal(err)
	}

	changedBody := []byte(`{"sections":{"publish":"stage-to-final"}}`)
	writeBinary(t, fixture.storeFile, changedBody)
	secondInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	var stagedFile os.FileInfo
	parent := filepath.Dir(fixture.outRoot)
	stagePrefix := "." + filepath.Base(fixture.outRoot) + ".stage-"
	secondInspection.publishHooks = &publishTestHooks{
		beforeStagePublish: func() error {
			entries, err := os.ReadDir(parent)
			if err != nil {
				return err
			}
			for _, entry := range entries {
				if strings.HasPrefix(entry.Name(), stagePrefix) {
					stagedFile, err = os.Lstat(filepath.Join(parent, entry.Name(), "templates", "index.json"))
					return err
				}
			}
			return errors.New("stable publication stage not found")
		},
		afterStagePublish: func() error {
			finalFile, err := os.Lstat(filepath.Join(fixture.outRoot, "templates", "index.json"))
			if err != nil {
				return err
			}
			if stagedFile == nil || !os.SameFile(stagedFile, finalFile) {
				return errors.New("changed file was copied through a runtime temp instead of renamed from the sibling stage")
			}
			return nil
		},
	}
	if _, err := MaterializePreserving(context.Background(), secondInspection, fixture.outRoot); err != nil {
		t.Fatalf("MaterializePreserving returned error: %v", err)
	}
	assertNoPublishResidue(t, filepath.Dir(fixture.outRoot), filepath.Base(fixture.outRoot))
	assertBinaryFile(t, filepath.Join(fixture.outRoot, "templates", "index.json"), changedBody)
}

func TestMaterializePreservingRejectsConcurrentRuntimeChangeBeforeRename(t *testing.T) {
	fixture := newMaterializerFixture(t)
	firstInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := MaterializePreserving(context.Background(), firstInspection, fixture.outRoot); err != nil {
		t.Fatal(err)
	}

	writeBinary(t, fixture.storeFile, []byte(`{"sections":{"publish":"managed-candidate"}}`))
	secondInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	runtimePath := filepath.Join(fixture.outRoot, "templates", "index.json")
	concurrentBody := []byte(`{"sections":{"theme-editor":"concurrent-runtime-change"}}`)
	secondInspection.publishHooks = &publishTestHooks{
		beforeStagePublish: func() error {
			writeBinary(t, runtimePath, concurrentBody)
			return nil
		},
	}
	report, err := MaterializePreserving(context.Background(), secondInspection, fixture.outRoot)
	if err == nil || !strings.Contains(err.Error(), "changed after snapshot") {
		t.Fatalf("MaterializePreserving error = %v, want concurrent runtime change rejection", err)
	}
	assertNotPublishedReport(t, report)
	assertBinaryFile(t, runtimePath, concurrentBody)
}

func TestMaterializePreservingPublishesOpaqueChangesAndKeepsUnknownRuntimePaths(t *testing.T) {
	fixture := newMaterializerFixture(t)
	configureV2ManagedAdditiveFixture(t, fixture)
	firstInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatalf("first Inspect returned error: %v", err)
	}
	if _, err := MaterializePreserving(context.Background(), firstInspection, fixture.outRoot); err != nil {
		t.Fatalf("first MaterializePreserving returned error: %v", err)
	}

	runtimeOnlyPath := filepath.Join(fixture.outRoot, "assets", "external-runtime.bin")
	runtimeOnlyBody := []byte{0x00, 0xff, 0x10, '\r', '\n'}
	writeBinary(t, runtimeOnlyPath, runtimeOnlyBody)
	runtimeOnlyBefore := mustLstat(t, runtimeOnlyPath)

	additivePath := "assets/probe.bin"
	additiveBodies := [][]byte{
		{0xde, 0xad, 0x00, 0xbe, 0xef, '\n'},
		{0xde, 0xad, 0x01, 0xbe, 0xef, '\n'},
		{0xde, 0xad, 0x02, 0xbe, 0xef, '\n'},
	}
	storeBodies := [][]byte{
		[]byte(`{"sections":{"opaque":"round-1"}}`),
		[]byte(`{"sections":{"opaque":"round-2"}}`),
		[]byte(`{"sections":{"opaque":"round-3"}}`),
	}
	for index := range additiveBodies {
		writeBinary(t, filepath.Join(fixture.root, "overlays", filepath.FromSlash(additivePath)), additiveBodies[index])
		writeBinary(t, fixture.storeFile, storeBodies[index])

		inspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
		if err != nil {
			t.Fatalf("round %d Inspect returned error: %v", index+1, err)
		}
		if _, err := MaterializePreserving(context.Background(), inspection, fixture.outRoot); err != nil {
			t.Fatalf("round %d MaterializePreserving returned error: %v", index+1, err)
		}

		assertBinaryFile(t, filepath.Join(fixture.outRoot, filepath.FromSlash(additivePath)), additiveBodies[index])
		assertBinaryFile(t, filepath.Join(fixture.outRoot, "templates", "index.json"), storeBodies[index])
		assertBinaryFile(t, runtimeOnlyPath, runtimeOnlyBody)
		if runtimeOnlyAfter := mustLstat(t, runtimeOnlyPath); !os.SameFile(runtimeOnlyBefore, runtimeOnlyAfter) {
			t.Fatalf("round %d rewrote byte-equal runtime-only file", index+1)
		}
	}
}

func TestMaterializePreservingInPlaceFailureRestoresPriorRuntime(t *testing.T) {
	fixture := newMaterializerFixture(t)
	firstInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := MaterializePreserving(context.Background(), firstInspection, fixture.outRoot); err != nil {
		t.Fatal(err)
	}
	rootBefore := mustLstat(t, fixture.outRoot)
	priorHash, err := ThemeTreeSHA256(fixture.outRoot)
	if err != nil {
		t.Fatal(err)
	}
	priorBody := append([]byte(nil), fixture.storeBody...)

	writeBinary(t, fixture.storeFile, []byte(`{"sections":{"rollback":"candidate"}}`))
	secondInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	secondInspection.publishHooks = &publishTestHooks{
		afterStagePublish: func() error { return errors.New("force in-place rollback") },
	}
	report, err := MaterializePreserving(context.Background(), secondInspection, fixture.outRoot)
	if err == nil || !strings.Contains(err.Error(), "force in-place rollback") {
		t.Fatalf("MaterializePreserving error = %v, want injected rollback", err)
	}
	assertNotPublishedReport(t, report)
	if rootAfter := mustLstat(t, fixture.outRoot); !os.SameFile(rootBefore, rootAfter) {
		t.Fatal("runtime root identity changed while restoring failed preserving publication")
	}
	assertBinaryFile(t, filepath.Join(fixture.outRoot, "templates", "index.json"), priorBody)
	restoredHash, err := ThemeTreeSHA256(fixture.outRoot)
	if err != nil {
		t.Fatal(err)
	}
	if restoredHash != priorHash {
		t.Fatalf("restored root hash = %s, want %s", restoredHash, priorHash)
	}
	assertNoPublishResidue(t, filepath.Dir(fixture.outRoot), filepath.Base(fixture.outRoot))
}

func TestMaterializePreservingRollbackPreservesConcurrentPostPublishChange(t *testing.T) {
	fixture := newMaterializerFixture(t)
	firstInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := MaterializePreserving(context.Background(), firstInspection, fixture.outRoot); err != nil {
		t.Fatal(err)
	}

	writeBinary(t, fixture.storeFile, []byte(`{"sections":{"publish":"managed-candidate"}}`))
	secondInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	runtimePath := filepath.Join(fixture.outRoot, "templates", "index.json")
	concurrentBody := []byte(`{"sections":{"theme-editor":"post-publish-change"}}`)
	secondInspection.publishHooks = &publishTestHooks{
		afterStagePublish: func() error {
			writeBinary(t, runtimePath, concurrentBody)
			return nil
		},
	}
	report, err := MaterializePreserving(context.Background(), secondInspection, fixture.outRoot)
	var rollbackErr *RollbackFailedError
	if !errors.As(err, &rollbackErr) {
		t.Fatalf("MaterializePreserving error = %v, want RollbackFailedError", err)
	}
	assertNotPublishedReport(t, report)
	assertBinaryFile(t, runtimePath, concurrentBody)
}

func TestMaterializePreservingRollbackAllowsUnrelatedConcurrentRuntimeChange(t *testing.T) {
	fixture := newMaterializerFixture(t)
	firstInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := MaterializePreserving(context.Background(), firstInspection, fixture.outRoot); err != nil {
		t.Fatal(err)
	}

	runtimeOnlyPath := filepath.Join(fixture.outRoot, "assets", "external-runtime.js")
	writeBinary(t, runtimeOnlyPath, []byte("prior runtime-only bytes"))
	writeBinary(t, fixture.storeFile, []byte(`{"sections":{"publish":"managed-candidate"}}`))
	secondInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	concurrentBody := []byte("concurrent runtime-only bytes")
	secondInspection.publishHooks = &publishTestHooks{
		afterStagePublish: func() error {
			writeBinary(t, runtimeOnlyPath, concurrentBody)
			return nil
		},
	}
	report, err := MaterializePreserving(context.Background(), secondInspection, fixture.outRoot)
	if err == nil || !strings.Contains(err.Error(), "published output root hash mismatch") {
		t.Fatalf("MaterializePreserving error = %v, want published hash mismatch", err)
	}
	var rollbackErr *RollbackFailedError
	if errors.As(err, &rollbackErr) {
		t.Fatalf("unrelated concurrent runtime change returned rollback-failed: %v", err)
	}
	assertNotPublishedReport(t, report)
	assertBinaryFile(t, filepath.Join(fixture.outRoot, "templates", "index.json"), fixture.storeBody)
	assertBinaryFile(t, runtimeOnlyPath, concurrentBody)
}

func TestMaterializePreservingInPlaceRollbackFailureReportsRuntimeRoot(t *testing.T) {
	fixture := newMaterializerFixture(t)
	firstInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := MaterializePreserving(context.Background(), firstInspection, fixture.outRoot); err != nil {
		t.Fatal(err)
	}
	priorBody := append([]byte(nil), fixture.storeBody...)

	writeBinary(t, fixture.storeFile, []byte(`{"sections":{"rollback":"unrecoverable"}}`))
	secondInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	secondInspection.publishHooks = &publishTestHooks{
		afterStagePublish: func() error { return errors.New("force in-place rollback") },
		beforeRestore:     func() error { return errors.New("force in-place restore failure") },
	}
	report, err := MaterializePreserving(context.Background(), secondInspection, fixture.outRoot)
	var rollbackErr *RollbackFailedError
	if !errors.As(err, &rollbackErr) {
		t.Fatalf("MaterializePreserving error = %v, want RollbackFailedError", err)
	}
	assertNotPublishedReport(t, report)
	if !slices.Contains(rollbackErr.RecoveryPaths, fixture.outRoot) {
		t.Fatalf("recovery paths = %#v, want runtime root %q", rollbackErr.RecoveryPaths, fixture.outRoot)
	}
	for _, recoveryPath := range rollbackErr.RecoveryPaths {
		if _, err := os.Lstat(recoveryPath); err != nil {
			t.Fatalf("reported recovery path %q is unavailable after return: %v", recoveryPath, err)
		}
	}
	recoverablePrior := false
	for _, recoveryPath := range rollbackErr.RecoveryPaths {
		body, readErr := os.ReadFile(filepath.Join(recoveryPath, "templates", "index.json"))
		if readErr == nil && bytes.Equal(body, priorBody) {
			recoverablePrior = true
			break
		}
	}
	if !recoverablePrior {
		t.Fatalf("recovery paths = %#v, want prior templates/index.json bytes retained outside memory", rollbackErr.RecoveryPaths)
	}
}

func TestMaterializePreservingCancellationAfterApplyRestoresPriorRuntime(t *testing.T) {
	fixture := newMaterializerFixture(t)
	firstInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := MaterializePreserving(context.Background(), firstInspection, fixture.outRoot); err != nil {
		t.Fatal(err)
	}
	priorHash, err := ThemeTreeSHA256(fixture.outRoot)
	if err != nil {
		t.Fatal(err)
	}

	writeBinary(t, fixture.storeFile, []byte(`{"sections":{"cancel":"candidate"}}`))
	secondInspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	secondInspection.publishHooks = &publishTestHooks{
		afterStagePublish: func() error {
			cancel()
			return nil
		},
	}
	report, err := MaterializePreserving(ctx, secondInspection, fixture.outRoot)
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("MaterializePreserving error = %v, want context.Canceled", err)
	}
	var rollbackErr *RollbackFailedError
	if errors.As(err, &rollbackErr) {
		t.Fatalf("cancellation returned rollback-failed: %v", err)
	}
	assertNotPublishedReport(t, report)
	restoredHash, hashErr := ThemeTreeSHA256(fixture.outRoot)
	if hashErr != nil {
		t.Fatal(hashErr)
	}
	if restoredHash != priorHash {
		t.Fatalf("restored root hash = %s, want %s", restoredHash, priorHash)
	}
}

func TestMaterializePreservingIsDevOnlyAndRejectsUnsafeExistingRuntime(t *testing.T) {
	t.Run("purpose", func(t *testing.T) {
		fixture := newMaterializerFixture(t)
		inspection, err := Inspect(context.Background(), fixture.options(PurposeDeploy, ""))
		if err != nil {
			t.Fatalf("Inspect returned error: %v", err)
		}
		if _, err := MaterializePreserving(context.Background(), inspection, filepath.Join(fixture.root, "dist", fixture.store)); err == nil || !strings.Contains(err.Error(), "dev") {
			t.Fatalf("MaterializePreserving error = %v, want dev-only rejection", err)
		}
	})

	t.Run("symlink", func(t *testing.T) {
		fixture := newMaterializerFixture(t)
		writeFile(t, filepath.Join(fixture.outRoot, "assets", "external.js"), "external remote")
		if err := os.Symlink(filepath.Join(fixture.outRoot, "assets", "external.js"), filepath.Join(fixture.outRoot, "assets", "external-link.js")); err != nil {
			t.Skipf("symlink unavailable: %v", err)
		}
		inspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
		if err != nil {
			t.Fatalf("Inspect returned error: %v", err)
		}
		if _, err := MaterializePreserving(context.Background(), inspection, fixture.outRoot); err == nil || !strings.Contains(err.Error(), "symlink") {
			t.Fatalf("MaterializePreserving error = %v, want symlink rejection", err)
		}
		assertFile(t, filepath.Join(fixture.outRoot, "assets", "external.js"), "external remote")
	})
}

func TestMaterializeReplacementStillRemovesUnmanagedRuntimeFiles(t *testing.T) {
	fixture := newMaterializerFixture(t)
	writeFile(t, filepath.Join(fixture.outRoot, "assets", "external.js"), "external remote")
	inspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatalf("Inspect returned error: %v", err)
	}
	if _, err := Materialize(context.Background(), inspection, fixture.outRoot); err != nil {
		t.Fatalf("Materialize returned error: %v", err)
	}
	if _, err := os.Lstat(filepath.Join(fixture.outRoot, "assets", "external.js")); !os.IsNotExist(err) {
		t.Fatalf("replacement materialization retained unmanaged file: %v", err)
	}
}

func TestInspectExposesFinalMaterializedOwnersWithGovernanceGates(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatalf("Inspect() error = %v", err)
	}

	owners := map[string]MaterializedOwner{}
	for _, owner := range inspection.MaterializedOwners() {
		owners[owner.RuntimePath] = owner
	}

	source := owners["layout/theme.liquid"]
	if source.Layer != MaterializedLayerSource || source.SourcePath != "theme/layout/theme.liquid" || source.RuntimeSyncWritable || source.BlockedReason != "source_owner_requires_review" {
		t.Fatalf("source owner = %+v", source)
	}
	overlayOwner := owners[fixture.payloadPath]
	if overlayOwner.Layer != MaterializedLayerOverlay || overlayOwner.SourcePath != "overlays/"+fixture.payloadPath || overlayOwner.RuntimeSyncWritable || overlayOwner.BlockedReason != "registered_overlay_requires_review" {
		t.Fatalf("overlay replacement owner = %+v", overlayOwner)
	}
	store := owners["templates/index.json"]
	if store.Layer != MaterializedLayerStore || store.SourcePath != "stores/alpha/templates/index.json" || !store.RuntimeSyncWritable || store.BlockedReason != "" || store.SourceSHA256 != sha256HexBytes(fixture.storeBody) {
		t.Fatalf("store owner = %+v", store)
	}

	first := inspection.MaterializedOwners()
	first[0].SourcePath = "tampered"
	if inspection.MaterializedOwners()[0].SourcePath == "tampered" {
		t.Fatal("MaterializedOwners exposed mutable inspection state")
	}
}

func TestInspectAcceptsDirectStoreLocaleJSONAsWritableOwner(t *testing.T) {
	fixture := newMaterializerFixture(t)
	localeBody := []byte(`{"general":{"title":"Alpha"},"external":{"runtime":"kept"}}`)
	writeBinary(t, filepath.Join(fixture.root, "theme", "locales", "en.default.json"), []byte(`{"general":{"title":"Vendor"}}`))
	writeBinary(t, filepath.Join(fixture.root, "stores", fixture.store, "locales", "en.default.json"), localeBody)

	inspection, err := Inspect(context.Background(), fixture.options(PurposeBackfill, ""))
	if err != nil {
		t.Fatalf("Inspect() error = %v", err)
	}
	if inspection.PreflightStatus() == PreflightBlocked {
		t.Fatalf("inspection blocked: %+v", inspection.Report().Findings)
	}
	owners := inspection.MaterializedOwners()
	index := slices.IndexFunc(owners, func(owner MaterializedOwner) bool { return owner.RuntimePath == "locales/en.default.json" })
	if index < 0 {
		t.Fatalf("owners = %+v, want locales/en.default.json", owners)
	}
	owner := owners[index]
	if owner.Layer != MaterializedLayerStore || owner.SourcePath != "stores/alpha/locales/en.default.json" || !owner.RuntimeSyncWritable || owner.BlockedReason != "" || owner.SourceSHA256 != sha256HexBytes(localeBody) {
		t.Fatalf("locale owner = %+v", owner)
	}
}

func TestInspectMarksManifestManagedAdditiveJSONWritable(t *testing.T) {
	fixture := newMaterializerFixture(t)
	configureV2ManagedAdditiveFixture(t, fixture)
	const runtimePath = "templates/managed-editor.json"
	body := []byte(`{"sections":{"main":{"type":"hero"}},"order":["main"]}`)
	writeBinary(t, filepath.Join(fixture.root, "overlays", filepath.FromSlash(runtimePath)), body)

	inspection, err := Inspect(context.Background(), fixture.options(PurposeDev, ""))
	if err != nil {
		t.Fatalf("Inspect() error = %v", err)
	}
	owners := inspection.MaterializedOwners()
	index := slices.IndexFunc(owners, func(owner MaterializedOwner) bool { return owner.RuntimePath == runtimePath })
	if index < 0 {
		t.Fatalf("owners = %+v, want %s", owners, runtimePath)
	}
	owner := owners[index]
	if owner.Layer != MaterializedLayerOverlay || owner.SourcePath != "overlays/"+runtimePath || !owner.RuntimeSyncWritable || owner.BlockedReason != "" || owner.SourceSHA256 != sha256HexBytes(body) {
		t.Fatalf("managed additive owner = %+v", owner)
	}
}

func TestInspectVendorCleanExcludeRestoresSourceWithoutLifecycleMutation(t *testing.T) {
	fixture := newMaterializerFixture(t)
	fixture.writeManifest(t, overlaymanifest.Manifest{
		Version: 2, ID: "vendor-clean", IncludeMode: overlaymanifest.IncludeModeAll,
		Includes: []string{}, Excludes: []string{fixture.payloadPath}, Stores: []string{fixture.store}, AllStores: false,
	})
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	report := inspection.Report()
	if report.Deliverable || report.MaterializedRootSHA256 != nil || report.Patches[0].Selected || report.Patches[0].Materialized ||
		report.Patches[0].EffectiveState == nil || *report.Patches[0].EffectiveState != patchregistry.StateReady {
		t.Fatalf("vendor-clean report = %+v", report)
	}
	if !reflect.DeepEqual(report.ExcludedFiles, []string{fixture.payloadPath}) {
		t.Fatalf("excluded = %#v", report.ExcludedFiles)
	}
	result, err := Materialize(context.Background(), inspection, fixture.outRoot)
	if err != nil {
		t.Fatal(err)
	}
	if !result.Deliverable || result.MaterializedRootSHA256 == nil || result.Patches[0].Materialized {
		t.Fatalf("vendor-clean result = %+v", result)
	}
	assertBinaryFile(t, filepath.Join(fixture.outRoot, filepath.FromSlash(fixture.payloadPath)), fixture.vendorBody)
}

func TestInspectReviewRequiredRequiresLocalIntentAndPreservesLastGood(t *testing.T) {
	fixture := newMaterializerFixture(t)
	writeBinary(t, fixture.vendorFile, []byte("vendor drift\n"))
	writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")

	blocked, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	report := blocked.Report()
	if report.Deliverable || report.MaterializedRootSHA256 != nil || report.Patches[0].EffectiveState == nil ||
		*report.Patches[0].EffectiveState != patchregistry.StateReviewRequired || report.Patches[0].Materialized {
		t.Fatalf("blocked review report = %+v", report)
	}
	if _, err := Materialize(context.Background(), blocked, fixture.outRoot); !errors.Is(err, ErrMaterializationBlocked) {
		t.Fatalf("Materialize error = %v, want blocked", err)
	}
	assertFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")

	local, err := Inspect(context.Background(), fixture.options(PurposeBuild, "review vendor drift locally"))
	if err != nil {
		t.Fatal(err)
	}
	localReport := local.Report()
	if localReport.Deliverable || localReport.MaterializedRootSHA256 != nil || localReport.Patches[0].Materialized || localReport.ReviewIntent == nil {
		t.Fatalf("local intent report = %+v", localReport)
	}
	if local.PreflightStatus() != PreflightReviewOnly {
		t.Fatalf("local intent status = %q", local.PreflightStatus())
	}
	localResult, err := Materialize(context.Background(), local, fixture.outRoot)
	if err != nil {
		t.Fatal(err)
	}
	if localResult.Deliverable || localResult.MaterializedRootSHA256 == nil || !localResult.Patches[0].Materialized {
		t.Fatalf("local intent materialization result = %+v", localResult)
	}
	assertBinaryFile(t, filepath.Join(fixture.outRoot, filepath.FromSlash(fixture.payloadPath)), fixture.payloadBody)
	if report, err := Materialize(context.Background(), local, filepath.Join(fixture.root, "dist", fixture.store)); err == nil ||
		!strings.Contains(err.Error(), "review-only output") {
		t.Fatalf("review-only dist error = %v, want runtime-only rejection", err)
	} else {
		assertNotPublishedReport(t, report)
	}

	if _, err := Inspect(context.Background(), fixture.options(PurposeDeploy, "forbidden")); err == nil || !strings.Contains(err.Error(), "forbidden") {
		t.Fatalf("deploy intent error = %v", err)
	}
}

func TestInspectRejectsReviewIntentWithoutApplicableReviewRequiredPatch(t *testing.T) {
	fixture := newMaterializerFixture(t)
	if _, err := Inspect(context.Background(), fixture.options(PurposeBuild, "unneeded intent")); err == nil || !strings.Contains(err.Error(), "requires an applicable review-required patch") {
		t.Fatalf("Inspect error = %v, want no-op intent rejection", err)
	}
}

func TestInspectExposesStablePreflightStatusAndTypedRegistryError(t *testing.T) {
	fixture := newMaterializerFixture(t)
	ready, err := Inspect(context.Background(), fixture.options(PurposeCheck, ""))
	if err != nil {
		t.Fatal(err)
	}
	if ready.PreflightStatus() != PreflightReady {
		t.Fatalf("ready status = %q", ready.PreflightStatus())
	}
	if err := os.Remove(fixture.reviewFile); err != nil {
		t.Fatal(err)
	}
	blocked, err := Inspect(context.Background(), fixture.options(PurposeCheck, ""))
	if err != nil {
		t.Fatal(err)
	}
	if blocked.PreflightStatus() != PreflightBlocked {
		t.Fatalf("blocked status = %q", blocked.PreflightStatus())
	}

	if err := os.Remove(filepath.Join(fixture.root, "overlays", "patches.json")); err != nil {
		t.Fatal(err)
	}
	_, err = Inspect(context.Background(), fixture.options(PurposeCheck, ""))
	var inspectErr *InspectError
	if !errors.As(err, &inspectErr) || inspectErr.Code != InspectErrorRegistryInvalid {
		t.Fatalf("Inspect error = %#v, want %s", err, InspectErrorRegistryInvalid)
	}
}

func TestInspectReviewIntentCannotHideInvalidStructuredEvidence(t *testing.T) {
	fixture := newMaterializerFixture(t)
	if err := os.Remove(fixture.reviewFile); err != nil {
		t.Fatal(err)
	}
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, "inspect invalid evidence locally"))
	if err != nil {
		t.Fatalf("Inspect returned unstructured error: %v", err)
	}
	report := inspection.Report()
	if report.Deliverable || report.MaterializedRootSHA256 != nil || !containsFinding(report.Findings, patchregistry.FindingReviewEvidenceMissing) {
		t.Fatalf("blocked report = %+v", report)
	}
	if _, err := Materialize(context.Background(), inspection, fixture.outRoot); !errors.Is(err, ErrMaterializationBlocked) {
		t.Fatalf("Materialize error = %v, want blocked", err)
	}
}

func TestInspectReadyAdditiveAllowsStoreJSONPriority(t *testing.T) {
	fixture := newMaterializerFixture(t)
	path := "templates/product.custom.json"
	fixture.addAdditivePatch(t, "custom-template", path, []byte(`{"sections":{"overlay":{}}}`))
	storeBody := []byte(`{"sections":{"store":{}}}`)
	writeBinary(t, filepath.Join(fixture.root, "stores", fixture.store, filepath.FromSlash(path)), storeBody)

	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	report := inspection.Report()
	patch := findReportPatch(t, report, "custom-template")
	if patch.Materialized || patch.EffectiveState == nil || *patch.EffectiveState != patchregistry.StateReady || report.Deliverable {
		t.Fatalf("additive/store-priority report = %+v", report)
	}
	result, err := Materialize(context.Background(), inspection, fixture.outRoot)
	if err != nil {
		t.Fatal(err)
	}
	if resultPatch := findReportPatch(t, result, "custom-template"); !resultPatch.Materialized || !result.Deliverable {
		t.Fatalf("additive/store-priority result = %+v", result)
	}
	assertBinaryFile(t, filepath.Join(fixture.outRoot, filepath.FromSlash(path)), storeBody)
}

func TestInspectNonApplicableReviewRequiredDoesNotBlockDeliverable(t *testing.T) {
	fixture := newMaterializerFixture(t)
	fixture.registry.Patches[0].Scope = patchregistry.StoreScope{Stores: []string{"beta"}}
	fixture.rewriteRegistry(t)
	fixture.writeManifest(t, overlaymanifest.Manifest{
		Version: 2, ID: "global-overlays", IncludeMode: overlaymanifest.IncludeModeAll,
		Includes: []string{}, Excludes: []string{}, Stores: []string{}, AllStores: true,
	})
	drift := []byte("vendor drift outside patch scope\n")
	writeBinary(t, fixture.vendorFile, drift)

	inspection, err := Inspect(context.Background(), fixture.options(PurposeDeploy, ""))
	if err != nil {
		t.Fatal(err)
	}
	report := inspection.Report()
	patch := findReportPatch(t, report, "main-product-b2")
	if patch.Applicable || patch.Materialized || !patch.Selected || patch.EffectiveState == nil ||
		*patch.EffectiveState != patchregistry.StateReviewRequired || report.Deliverable {
		t.Fatalf("non-applicable review report = %+v", report)
	}
	deployOutRoot := filepath.Join(fixture.root, "dist", fixture.store)
	result, err := Materialize(context.Background(), inspection, deployOutRoot)
	if err != nil {
		t.Fatal(err)
	}
	if !result.Deliverable || findReportPatch(t, result, "main-product-b2").Materialized {
		t.Fatalf("non-applicable review result = %+v", result)
	}
	assertBinaryFile(t, filepath.Join(deployOutRoot, filepath.FromSlash(fixture.payloadPath)), drift)
}

func TestInspectScopeExcludedPayloadNeverMaterializes(t *testing.T) {
	fixture := newMaterializerFixture(t)
	fixture.registry.Patches[0].Scope = patchregistry.StoreScope{Stores: []string{"beta"}}
	fixture.rewriteRegistry(t)
	fixture.writeManifest(t, overlaymanifest.Manifest{
		Version: 2, ID: "beta-overlays", IncludeMode: overlaymanifest.IncludeModeAll,
		Includes: []string{}, Excludes: []string{}, Stores: []string{"beta"}, AllStores: false,
	})
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	report := inspection.Report()
	patch := findReportPatch(t, report, "main-product-b2")
	if patch.Applicable || patch.Selected || patch.Materialized || report.Deliverable ||
		!reflect.DeepEqual(report.ScopeExcludedFiles, []string{fixture.payloadPath}) {
		t.Fatalf("scope-excluded report = %+v", report)
	}
	result, err := Materialize(context.Background(), inspection, fixture.outRoot)
	if err != nil {
		t.Fatal(err)
	}
	if !result.Deliverable || findReportPatch(t, result, "main-product-b2").Materialized {
		t.Fatalf("scope-excluded result = %+v", result)
	}
	assertBinaryFile(t, filepath.Join(fixture.outRoot, filepath.FromSlash(fixture.payloadPath)), fixture.vendorBody)
}

func TestInspectInvalidGovernanceAndStoreDataBlockWholeRun(t *testing.T) {
	tests := []struct {
		name   string
		mutate func(t *testing.T, fixture *materializerFixture)
		code   string
	}{
		{
			name: "invalid evidence",
			mutate: func(t *testing.T, fixture *materializerFixture) {
				if err := os.Remove(fixture.reviewFile); err != nil {
					t.Fatal(err)
				}
			},
			code: patchregistry.FindingReviewEvidenceMissing,
		},
		{
			name: "store runtime code",
			mutate: func(t *testing.T, fixture *materializerFixture) {
				writeFile(t, filepath.Join(fixture.root, "stores", fixture.store, "snippets", "bypass.liquid"), "unsafe")
			},
			code: "store_runtime_code",
		},
		{
			name: "nested section data",
			mutate: func(t *testing.T, fixture *materializerFixture) {
				writeFile(t, filepath.Join(fixture.root, "stores", fixture.store, "sections", "nested", "bad.json"), "{}")
			},
			code: "store_runtime_code",
		},
		{
			name: "invalid store json",
			mutate: func(t *testing.T, fixture *materializerFixture) {
				writeFile(t, filepath.Join(fixture.root, "stores", fixture.store, "templates", "bad.json"), "{")
			},
			code: "store_json_invalid",
		},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newMaterializerFixture(t)
			tt.mutate(t, fixture)
			writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
			inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
			if err != nil {
				t.Fatal(err)
			}
			report := inspection.Report()
			if report.Deliverable || report.MaterializedRootSHA256 != nil || !containsFinding(report.Findings, tt.code) {
				t.Fatalf("blocked report = %+v, want %s", report, tt.code)
			}
			for _, patch := range report.Patches {
				if patch.Materialized {
					t.Fatalf("blocked run materialized patch: %+v", patch)
				}
			}
			if _, err := Materialize(context.Background(), inspection, fixture.outRoot); !errors.Is(err, ErrMaterializationBlocked) {
				t.Fatalf("Materialize error = %v", err)
			}
			assertFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
		})
	}
}

func TestInspectPartialSelectionBlocksWholeRun(t *testing.T) {
	fixture := newMaterializerFixture(t)
	secondPath := "snippets/atomic-second.liquid"
	secondBody := []byte("second payload\n")
	writeBinary(t, filepath.Join(fixture.root, "overlays", filepath.FromSlash(secondPath)), secondBody)
	oid := strings.TrimSpace(runMaterializerGit(t, fixture.root, "hash-object", "-w", "overlays/"+secondPath))
	fixture.registry.Patches[0].Payloads = append(fixture.registry.Patches[0].Payloads, patchregistry.PayloadReview{
		Path: secondPath, Locator: patchregistry.GitBlobLocator{Kind: "git-blob", ObjectID: oid}, ReviewedSHA256: sha256HexBytes(secondBody),
	})
	fixture.registry.Patches[0].UpgradeStrategy = "additive-review"
	fixture.rewritePatchReview(t, 0, "specs/materializer/review.json")
	fixture.rewriteRegistry(t)
	fixture.writeManifest(t, overlaymanifest.Manifest{
		Version: 2, ID: "partial-selection", IncludeMode: overlaymanifest.IncludeModeSelected,
		Includes: []string{fixture.payloadPath}, Excludes: []string{}, Stores: []string{fixture.store}, AllStores: false,
	})
	writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	report := inspection.Report()
	if !containsFinding(report.Findings, patchregistry.FindingPartialSelection) || report.MaterializedRootSHA256 != nil {
		t.Fatalf("partial selection report = %+v", report)
	}
	if _, err := Materialize(context.Background(), inspection, fixture.outRoot); !errors.Is(err, ErrMaterializationBlocked) {
		t.Fatalf("Materialize error = %v", err)
	}
	assertFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
}

func TestInspectRetiredHistoricalAndResidueSemantics(t *testing.T) {
	t.Run("historical", func(t *testing.T) {
		fixture := newMaterializerFixture(t)
		fixture.registry.Patches[0].DeclaredState = "retired"
		fixture.rewriteRegistry(t)
		if err := os.Remove(fixture.overlayFile); err != nil {
			t.Fatal(err)
		}
		inspection, err := Inspect(context.Background(), fixture.options(PurposeDeploy, ""))
		if err != nil {
			t.Fatal(err)
		}
		report := inspection.Report()
		patch := findReportPatch(t, report, "main-product-b2")
		if patch.EffectiveState != nil || patch.Applicable || patch.Selected || patch.Materialized || report.Deliverable {
			t.Fatalf("retired historical report = %+v", report)
		}
		deployOutRoot := filepath.Join(fixture.root, "dist", fixture.store)
		result, err := Materialize(context.Background(), inspection, deployOutRoot)
		if err != nil {
			t.Fatal(err)
		}
		if !result.Deliverable || result.MaterializedRootSHA256 == nil {
			t.Fatalf("retired historical result = %+v", result)
		}
		assertBinaryFile(t, filepath.Join(deployOutRoot, filepath.FromSlash(fixture.payloadPath)), fixture.vendorBody)
	})

	t.Run("residue and selection", func(t *testing.T) {
		fixture := newMaterializerFixture(t)
		fixture.registry.Patches[0].DeclaredState = "retired"
		fixture.rewriteRegistry(t)
		inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
		if err != nil {
			t.Fatal(err)
		}
		report := inspection.Report()
		patch := findReportPatch(t, report, "main-product-b2")
		if patch.EffectiveState == nil || *patch.EffectiveState != patchregistry.StateInvalid || report.MaterializedRootSHA256 != nil ||
			!containsFinding(report.Findings, patchregistry.FindingRetiredPayloadSelected) || !containsFinding(report.Findings, patchregistry.FindingRetiredPayloadResidue) {
			t.Fatalf("retired residue report = %+v", report)
		}
	})
}

func TestInspectRejectsDuplicatePayloadOwnerBeforePlan(t *testing.T) {
	fixture := newMaterializerFixture(t)
	duplicate := fixture.registry.Patches[0]
	duplicate.ID = "duplicate-owner"
	duplicate.ValidationEvidence = nil
	fixture.registry.Patches = append(fixture.registry.Patches, duplicate)
	fixture.rewritePatchReview(t, 1, "specs/materializer/review-duplicate-owner.json")
	fixture.rewriteRegistry(t)
	if _, err := Inspect(context.Background(), fixture.options(PurposeBuild, "")); err == nil || !strings.Contains(err.Error(), "duplicate owner") {
		t.Fatalf("Inspect error = %v, want duplicate owner", err)
	}
}

func TestInspectionCanonicalJSONIgnoresRegistryOrder(t *testing.T) {
	fixture := newMaterializerFixture(t)
	fixture.addAdditivePatch(t, "second-patch", "snippets/second.liquid", []byte("second\n"))
	first, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	firstJSON, err := first.CanonicalJSON()
	if err != nil {
		t.Fatal(err)
	}
	unsorted := first.Report()
	unsorted.Patches[0], unsorted.Patches[1] = unsorted.Patches[1], unsorted.Patches[0]
	unsorted.SelectedFiles[0], unsorted.SelectedFiles[1] = unsorted.SelectedFiles[1], unsorted.SelectedFiles[0]
	unsortedJSON, err := MarshalEvaluationJSON(unsorted)
	if err != nil {
		t.Fatal(err)
	}
	if string(firstJSON) != string(unsortedJSON) {
		t.Fatalf("MarshalEvaluationJSON did not canonicalize caller order\nfirst=%s\nunsorted=%s", firstJSON, unsortedJSON)
	}
	fixture.registry.Patches[0], fixture.registry.Patches[1] = fixture.registry.Patches[1], fixture.registry.Patches[0]
	fixture.rewriteRegistry(t)
	second, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	secondJSON, err := second.CanonicalJSON()
	if err != nil {
		t.Fatal(err)
	}
	if string(firstJSON) != string(secondJSON) {
		t.Fatalf("registry order changed canonical JSON\nfirst=%s\nsecond=%s", firstJSON, secondJSON)
	}
}

func TestMarshalEvaluationJSONDeterministicallyKeepsDistinctFindingTuples(t *testing.T) {
	report := EvaluationReport{
		SelectedFiles: []string{}, ExcludedFiles: []string{}, ScopeExcludedFiles: []string{}, Patches: []PatchEvaluation{},
		Findings: []patchregistry.Finding{
			{Severity: "warning", Code: "same-code", Path: "sections/a.liquid", Message: "warning message"},
			{Severity: "error", Code: "same-code", Path: "sections/a.liquid", Message: "error message"},
		},
	}
	first, err := MarshalEvaluationJSON(report)
	if err != nil {
		t.Fatal(err)
	}
	for index := 0; index < 50; index++ {
		report.Findings[0], report.Findings[1] = report.Findings[1], report.Findings[0]
		body, err := MarshalEvaluationJSON(report)
		if err != nil {
			t.Fatal(err)
		}
		if string(body) != string(first) {
			t.Fatalf("iteration %d canonical JSON drifted\nfirst=%s\nbody=%s", index, first, body)
		}
	}
	var decoded map[string]any
	if err := json.Unmarshal(first, &decoded); err != nil {
		t.Fatal(err)
	}
	if findings, ok := decoded["findings"].([]any); !ok || len(findings) != 2 {
		t.Fatalf("distinct finding tuples were collapsed: %s", first)
	}
}

func TestMaterializeRejectsConcurrentLockAndKeepsOutput(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
	lockPath := filepath.Join(filepath.Dir(fixture.outRoot), "."+filepath.Base(fixture.outRoot)+".materialize.lock")
	writeFile(t, lockPath, "busy")
	failedReport, err := Materialize(context.Background(), inspection, fixture.outRoot)
	if err == nil || !strings.Contains(err.Error(), "already in progress") {
		t.Fatalf("Materialize error = %v, want lock rejection", err)
	}
	assertNotPublishedReport(t, failedReport)
	assertFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
}

func TestMaterializePublishFailuresRestoreCompleteLastGood(t *testing.T) {
	tests := []struct {
		name  string
		hooks *publishTestHooks
	}{
		{
			name: "before stage publish",
			hooks: &publishTestHooks{beforeStagePublish: func() error {
				return errors.New("injected stage publish failure")
			}},
		},
		{
			name: "after stage publish",
			hooks: &publishTestHooks{afterStagePublish: func() error {
				return errors.New("injected post-publish failure")
			}},
		},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newMaterializerFixture(t)
			inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
			if err != nil {
				t.Fatal(err)
			}
			inspection.publishHooks = tt.hooks
			writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
			writeFile(t, filepath.Join(fixture.outRoot, "assets", "old.js"), "old")
			failedReport, err := Materialize(context.Background(), inspection, fixture.outRoot)
			if err == nil {
				t.Fatal("Materialize returned nil error for injected publish failure")
			}
			assertNotPublishedReport(t, failedReport)
			assertFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
			assertFile(t, filepath.Join(fixture.outRoot, "assets", "old.js"), "old")
			assertNoPublishResidue(t, filepath.Dir(fixture.outRoot), filepath.Base(fixture.outRoot))
		})
	}
}

func TestMaterializeRollbackFailureRetainsRecoveryTrees(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	inspection.publishHooks = &publishTestHooks{
		afterStagePublish: func() error { return errors.New("force rollback") },
		beforeRestore:     func() error { return errors.New("force restore failure") },
	}
	writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
	failedReport, err := Materialize(context.Background(), inspection, fixture.outRoot)
	if err == nil || !strings.Contains(err.Error(), "rollback-failed") {
		t.Fatalf("Materialize error = %v, want rollback-failed", err)
	}
	assertNotPublishedReport(t, failedReport)
	entries, err := os.ReadDir(filepath.Dir(fixture.outRoot))
	if err != nil {
		t.Fatal(err)
	}
	foundBackup, foundQuarantine := false, false
	for _, entry := range entries {
		foundBackup = foundBackup || strings.HasPrefix(entry.Name(), "."+filepath.Base(fixture.outRoot)+".backup-")
		foundQuarantine = foundQuarantine || strings.HasPrefix(entry.Name(), "."+filepath.Base(fixture.outRoot)+".quarantine-")
	}
	if !foundBackup || !foundQuarantine {
		t.Fatalf("rollback failure did not retain recovery trees: backup=%t quarantine=%t", foundBackup, foundQuarantine)
	}
}

func TestMaterializeBackupIdentityFailureReturnsTypedRecoveryPaths(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
	parent := filepath.Dir(fixture.outRoot)
	base := filepath.Base(fixture.outRoot)
	var backupPath string
	inspection.publishHooks = &publishTestHooks{afterPriorBackup: func() {
		entries, readErr := os.ReadDir(parent)
		if readErr != nil {
			return
		}
		for _, entry := range entries {
			if strings.HasPrefix(entry.Name(), "."+base+".backup-") {
				backupPath = filepath.Join(parent, entry.Name())
				_ = os.WriteFile(filepath.Join(backupPath, "identity-change"), []byte("x"), 0o600)
				return
			}
		}
	}}
	report, err := Materialize(context.Background(), inspection, fixture.outRoot)
	var rollbackErr *RollbackFailedError
	if !errors.As(err, &rollbackErr) {
		t.Fatalf("Materialize error = %v, want RollbackFailedError", err)
	}
	assertNotPublishedReport(t, report)
	if backupPath == "" || !slices.Contains(rollbackErr.RecoveryPaths, backupPath) {
		t.Fatalf("recovery paths = %#v, want %q", rollbackErr.RecoveryPaths, backupPath)
	}
	if _, statErr := os.Lstat(backupPath); statErr != nil {
		t.Fatalf("reported backup is missing: %v", statErr)
	}
}

func TestMaterializeRejectsOutputParentReplacementDuringPublishedValidation(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
	parent := filepath.Dir(fixture.outRoot)
	movedParent := parent + "-moved"
	swapped := false
	inspection.publishHooks = &publishTestHooks{duringPublishedValidation: func() {
		if swapped {
			return
		}
		swapped = true
		if renameErr := os.Rename(parent, movedParent); renameErr != nil {
			return
		}
		_ = os.MkdirAll(parent, 0o755)
	}}
	report, err := Materialize(context.Background(), inspection, fixture.outRoot)
	if err == nil || !strings.Contains(err.Error(), "output parent") {
		t.Fatalf("Materialize error = %v, want parent identity rejection", err)
	}
	assertNotPublishedReport(t, report)
	if !swapped {
		t.Fatal("published validation hook did not run")
	}
	assertFile(t, filepath.Join(movedParent, fixture.store, "layout", "theme.liquid"), "last-good")
}

func TestMaterializePostCommitCleanupFailureReturnsPublishedReportAndTypedError(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	inspection.publishHooks = &publishTestHooks{beforeBackupCleanup: func() error {
		return errors.New("injected backup cleanup failure")
	}}
	writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
	result, err := Materialize(context.Background(), inspection, fixture.outRoot)
	var cleanupErr *PublishedCleanupError
	if !errors.As(err, &cleanupErr) {
		t.Fatalf("Materialize error = %v, want PublishedCleanupError", err)
	}
	if !result.Deliverable || result.MaterializedRootSHA256 == nil || !result.Patches[0].Materialized {
		t.Fatalf("post-commit cleanup failure lost published evidence: %+v", result)
	}
	assertBinaryFile(t, filepath.Join(fixture.outRoot, filepath.FromSlash(fixture.payloadPath)), fixture.payloadBody)
	foundBackup := false
	entries, readErr := os.ReadDir(filepath.Dir(fixture.outRoot))
	if readErr != nil {
		t.Fatal(readErr)
	}
	for _, entry := range entries {
		foundBackup = foundBackup || strings.HasPrefix(entry.Name(), "."+filepath.Base(fixture.outRoot)+".backup-")
	}
	if !foundBackup {
		t.Fatal("post-commit cleanup failure did not retain reported backup")
	}
}

func TestMaterializeRejectsReplacedStageWithoutDeletingReplacement(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	parent := filepath.Dir(fixture.outRoot)
	base := filepath.Base(fixture.outRoot)
	var replacement string
	inspection.publishHooks = &publishTestHooks{beforeStagePublish: func() error {
		entries, err := os.ReadDir(parent)
		if err != nil {
			return err
		}
		for _, entry := range entries {
			if strings.HasPrefix(entry.Name(), "."+base+".stage-") {
				stage := filepath.Join(parent, entry.Name())
				if err := os.Rename(stage, stage+".moved"); err != nil {
					return err
				}
				replacement = stage
				return os.Mkdir(stage, 0o700)
			}
		}
		return errors.New("stage not found")
	}}
	writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
	failedReport, err := Materialize(context.Background(), inspection, fixture.outRoot)
	if err == nil || !strings.Contains(err.Error(), "stage changed") {
		t.Fatalf("Materialize error = %v, want stage identity rejection", err)
	}
	assertNotPublishedReport(t, failedReport)
	assertFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
	if info, statErr := os.Lstat(replacement); statErr != nil || !info.IsDir() {
		t.Fatalf("replacement stage was deleted or changed: %v", statErr)
	}
}

func TestMaterializeDoesNotDeleteReplacedLockAfterCommit(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	lockPath := filepath.Join(filepath.Dir(fixture.outRoot), "."+filepath.Base(fixture.outRoot)+".materialize.lock")
	inspection.publishHooks = &publishTestHooks{afterStagePublish: func() error {
		if err := os.Rename(lockPath, lockPath+".moved"); err != nil {
			return err
		}
		return os.WriteFile(lockPath, []byte("replacement lock\n"), 0o600)
	}}
	writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
	result, err := Materialize(context.Background(), inspection, fixture.outRoot)
	var cleanupErr *PublishedCleanupError
	if !errors.As(err, &cleanupErr) {
		t.Fatalf("Materialize error = %v, want published cleanup error", err)
	}
	if !result.Deliverable || result.MaterializedRootSHA256 == nil {
		t.Fatalf("committed result lost success evidence: %+v", result)
	}
	assertFile(t, lockPath, "replacement lock\n")
}

func TestMaterializePreservesExistingTreeContainingSymlink(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	outside := t.TempDir()
	sentinel := filepath.Join(outside, "sentinel")
	writeFile(t, sentinel, "safe")
	if err := os.MkdirAll(filepath.Join(fixture.outRoot, "assets"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, filepath.Join(fixture.outRoot, "assets", "linked")); err != nil {
		t.Skipf("symlink unsupported: %v", err)
	}
	writeFile(t, filepath.Join(fixture.outRoot, "layout", "stale.liquid"), "stale")
	if _, err := Materialize(context.Background(), inspection, fixture.outRoot); err == nil || !strings.Contains(err.Error(), "symlink") {
		t.Fatalf("Materialize error = %v, want existing symlink rejection", err)
	}
	assertFile(t, sentinel, "safe")
	assertFile(t, filepath.Join(fixture.outRoot, "layout", "stale.liquid"), "stale")
	if info, err := os.Lstat(filepath.Join(fixture.outRoot, "assets", "linked")); err != nil || info.Mode()&os.ModeSymlink == 0 {
		t.Fatalf("prior symlink changed: %v", err)
	}
	assertNoPublishResidue(t, filepath.Dir(fixture.outRoot), filepath.Base(fixture.outRoot))
}

func TestMaterializeCancelledContextPreservesLastGood(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	failedReport, err := Materialize(ctx, inspection, fixture.outRoot)
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("Materialize error = %v, want context canceled", err)
	}
	assertNotPublishedReport(t, failedReport)
	assertFile(t, filepath.Join(fixture.outRoot, "layout", "theme.liquid"), "last-good")
}

func TestMaterializeRejectsOutsideProjectAndSymlinkedRuntimeOutput(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	outside := t.TempDir()
	if report, err := Materialize(context.Background(), inspection, filepath.Join(outside, "theme")); err == nil || !strings.Contains(err.Error(), "inside the theme root") {
		t.Fatalf("outside Materialize error = %v", err)
	} else {
		assertNotPublishedReport(t, report)
	}
	symlinkParent := filepath.Join(fixture.root, ".composer", "runtime")
	if err := os.MkdirAll(filepath.Dir(symlinkParent), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, symlinkParent); err != nil {
		t.Skipf("symlink unsupported: %v", err)
	}
	if report, err := Materialize(context.Background(), inspection, filepath.Join(symlinkParent, fixture.store)); err == nil || !strings.Contains(err.Error(), "symlink") {
		t.Fatalf("symlinked Materialize error = %v", err)
	} else {
		assertNotPublishedReport(t, report)
	}
	if entries, err := os.ReadDir(outside); err != nil || len(entries) != 0 {
		t.Fatalf("outside output was written: entries=%v err=%v", entries, err)
	}
}

func TestMaterializeRejectsContainerRootsAndPreservesSiblingStore(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	for _, outRoot := range []string{filepath.Join(fixture.root, ".composer"), filepath.Join(fixture.root, "dist")} {
		writeFile(t, filepath.Join(outRoot, "sibling", "sentinel"), "safe")
		report, err := Materialize(context.Background(), inspection, outRoot)
		if err == nil || !strings.Contains(err.Error(), "store-scoped") {
			t.Fatalf("Materialize(%q) error = %v, want store-scoped rejection", outRoot, err)
		}
		assertNotPublishedReport(t, report)
		assertFile(t, filepath.Join(outRoot, "sibling", "sentinel"), "safe")
	}

	sibling := filepath.Join(fixture.root, ".composer", "runtime", "beta", "sentinel")
	writeFile(t, sibling, "safe")
	if _, err := Materialize(context.Background(), inspection, fixture.outRoot); err != nil {
		t.Fatal(err)
	}
	assertFile(t, sibling, "safe")
}

func TestMaterializeRejectsOutputAncestorSwapWithoutWritingOutsideProject(t *testing.T) {
	fixture := newMaterializerFixture(t)
	inspection, err := Inspect(context.Background(), fixture.options(PurposeBuild, ""))
	if err != nil {
		t.Fatal(err)
	}
	outside := t.TempDir()
	runtimeRoot := filepath.Join(fixture.root, ".composer")
	writeFile(t, filepath.Join(runtimeRoot, "sibling", "sentinel"), "safe")
	inspection.publishHooks = &publishTestHooks{beforeOutputTransaction: func() error {
		if err := os.Rename(runtimeRoot, runtimeRoot+"-original"); err != nil {
			return err
		}
		return os.Symlink(outside, runtimeRoot)
	}}
	report, err := Materialize(context.Background(), inspection, fixture.outRoot)
	if err == nil || !strings.Contains(err.Error(), "real directory") {
		t.Fatalf("Materialize error = %v, want swapped ancestor rejection", err)
	}
	assertNotPublishedReport(t, report)
	if entries, readErr := os.ReadDir(outside); readErr != nil || len(entries) != 0 {
		t.Fatalf("outside output was written: entries=%v err=%v", entries, readErr)
	}
	assertFile(t, filepath.Join(runtimeRoot+"-original", "sibling", "sentinel"), "safe")
}

type materializerFixture struct {
	root           string
	store          string
	outRoot        string
	payloadPath    string
	vendorFile     string
	overlayFile    string
	storeFile      string
	reviewFile     string
	vendorBody     []byte
	payloadBody    []byte
	storeBody      []byte
	settingsBody   []byte
	registry       patchregistry.Registry
	validationPath string
}

func newMaterializerFixture(t *testing.T) *materializerFixture {
	t.Helper()
	root := filepath.Join(t.TempDir(), "project")
	store := "alpha"
	payloadPath := "sections/main-product.liquid"
	vendorBody := []byte("vendor main product\r\n")
	payloadBody := []byte{'o', 'v', 'e', 'r', 'l', 'a', 'y', '\r', '\n', 0x00, 0xff, '\n'}
	storeBody := []byte(`{"sections":{}}`)
	vendorFile := filepath.Join(root, "theme", filepath.FromSlash(payloadPath))
	overlayFile := filepath.Join(root, "overlays", filepath.FromSlash(payloadPath))
	storeFile := filepath.Join(root, "stores", store, "templates", "index.json")
	writeBinary(t, vendorFile, vendorBody)
	writeFile(t, filepath.Join(root, "theme", "layout", "theme.liquid"), "theme")
	settingsBody := []byte(`[{
  "name": "theme_info",
  "theme_name": "Fixture Theme",
  "theme_author": "Fixture Author",
  "theme_version": "7.2.0"
}]`)
	writeBinary(t, filepath.Join(root, "theme", "config", "settings_schema.json"), settingsBody)
	writeBinary(t, storeFile, storeBody)
	writeBinary(t, overlayFile, payloadBody)
	runMaterializerGit(t, root, "init")
	runMaterializerGit(t, root, "config", "user.email", "fixture@example.com")
	runMaterializerGit(t, root, "config", "user.name", "Fixture")
	runMaterializerGit(t, root, "add", "theme")
	runMaterializerGit(t, root, "commit", "-m", "vendor baseline")
	vendorCommit := strings.TrimSpace(runMaterializerGit(t, root, "rev-parse", "HEAD"))
	payloadOID := strings.TrimSpace(runMaterializerGit(t, root, "hash-object", "-w", "overlays/"+payloadPath))
	validationPath := "specs/materializer/validation.json"
	validationBody := []byte("{\"status\":\"pass\"}\n")
	writeBinary(t, filepath.Join(root, filepath.FromSlash(validationPath)), validationBody)

	registry := patchregistry.Registry{Version: 1, Patches: []patchregistry.PatchEntry{{
		ID: "main-product-b2", DeclaredState: "active",
		Scope: patchregistry.StoreScope{Stores: []string{store}}, Reason: "materializer fixture", Risk: "critical",
		Payloads: []patchregistry.PayloadReview{{
			Path: payloadPath, Locator: patchregistry.GitBlobLocator{Kind: "git-blob", ObjectID: payloadOID}, ReviewedSHA256: sha256HexBytes(payloadBody),
		}},
		VendorBases: []patchregistry.VendorBase{{
			Path:           payloadPath,
			Locator:        patchregistry.GitObjectLocator{Kind: "git-object", Revision: vendorCommit, TreePath: "theme/" + payloadPath},
			ReviewedSHA256: sha256HexBytes(vendorBody),
		}},
		UpgradeStrategy: "three-way-rebase", ExitCondition: "vendor replaces customization",
	}}}
	reviewPath := "specs/materializer/review.json"
	review := patchregistry.PatchReviewEvidence{
		SchemaVersion: 1, PatchID: "main-product-b2", Result: "approved",
		ReviewedVendorHashes: map[string]string{payloadPath: sha256HexBytes(vendorBody)},
		ReviewedPayloadLocators: map[string]patchregistry.GitBlobLocator{
			payloadPath: {Kind: "git-blob", ObjectID: payloadOID},
		},
		ReviewedPayloadHashes: map[string]string{payloadPath: sha256HexBytes(payloadBody)},
		Validations: []patchregistry.ValidationRef{{
			Kind: "test", Evidence: patchregistry.EvidenceRef{Path: validationPath, SHA256: sha256HexBytes(validationBody)}, Result: "pass",
		}},
		Reviewer: "materializer fixture", ReviewedAt: "2026-01-11T06:00:00Z",
	}
	reviewBody := marshalMaterializerJSON(t, review)
	reviewFile := filepath.Join(root, filepath.FromSlash(reviewPath))
	writeBinary(t, reviewFile, reviewBody)
	registry.Patches[0].ValidationEvidence = []patchregistry.EvidenceRef{{Path: reviewPath, SHA256: sha256HexBytes(reviewBody)}}
	fixture := &materializerFixture{
		root: root, store: store, outRoot: filepath.Join(root, ".composer", "runtime", store), payloadPath: payloadPath,
		vendorFile: vendorFile, overlayFile: overlayFile, storeFile: storeFile, reviewFile: reviewFile,
		vendorBody: vendorBody, payloadBody: payloadBody, storeBody: storeBody, settingsBody: settingsBody, registry: registry, validationPath: validationPath,
	}
	fixture.writeManifest(t, overlaymanifest.Manifest{
		Version: 2, ID: "all-overlays", IncludeMode: overlaymanifest.IncludeModeAll,
		Includes: []string{}, Excludes: []string{}, Stores: []string{store}, AllStores: false,
	})
	writeBinary(t, filepath.Join(root, "overlays", "patches.json"), marshalMaterializerJSON(t, registry))
	return fixture
}

func (fixture *materializerFixture) options(purpose Purpose, intent string) InspectOptions {
	theme, err := themecontext.New(fixture.root, fixture.root, "default")
	if err != nil {
		panic(err)
	}
	return InspectOptions{Context: theme, Store: fixture.store, Purpose: purpose, ReviewIntent: intent}
}

func (fixture *materializerFixture) writeManifest(t *testing.T, manifest overlaymanifest.Manifest) {
	t.Helper()
	writeBinary(t, filepath.Join(fixture.root, "overlays", "manifest.json"), marshalMaterializerJSON(t, manifest))
}

func (fixture *materializerFixture) rewriteRegistry(t *testing.T) {
	t.Helper()
	writeBinary(t, filepath.Join(fixture.root, "overlays", "patches.json"), marshalMaterializerJSON(t, fixture.registry))
}

func (fixture *materializerFixture) addAdditivePatch(t *testing.T, id, path string, body []byte) {
	t.Helper()
	file := filepath.Join(fixture.root, "overlays", filepath.FromSlash(path))
	writeBinary(t, file, body)
	oid := strings.TrimSpace(runMaterializerGit(t, fixture.root, "hash-object", "-w", "overlays/"+path))
	patch := patchregistry.PatchEntry{
		ID: id, DeclaredState: "active", Scope: patchregistry.StoreScope{Stores: []string{fixture.store}},
		Reason: "additive materializer fixture", Risk: "low",
		Payloads: []patchregistry.PayloadReview{{
			Path: path, Locator: patchregistry.GitBlobLocator{Kind: "git-blob", ObjectID: oid}, ReviewedSHA256: sha256HexBytes(body),
		}},
		VendorBases: []patchregistry.VendorBase{}, UpgradeStrategy: "additive-review", ExitCondition: "remove additive fixture",
	}
	validationBody, err := os.ReadFile(filepath.Join(fixture.root, filepath.FromSlash(fixture.validationPath)))
	if err != nil {
		t.Fatal(err)
	}
	review := patchregistry.PatchReviewEvidence{
		SchemaVersion: 1, PatchID: id, Result: "approved",
		ReviewedVendorHashes: map[string]string{},
		ReviewedPayloadLocators: map[string]patchregistry.GitBlobLocator{
			path: {Kind: "git-blob", ObjectID: oid},
		},
		ReviewedPayloadHashes: map[string]string{path: sha256HexBytes(body)},
		Validations: []patchregistry.ValidationRef{{
			Kind: "test", Evidence: patchregistry.EvidenceRef{Path: fixture.validationPath, SHA256: sha256HexBytes(validationBody)}, Result: "pass",
		}},
		Reviewer: "materializer fixture", ReviewedAt: "2026-01-11T06:00:00Z",
	}
	reviewPath := "specs/materializer/review-" + id + ".json"
	reviewBody := marshalMaterializerJSON(t, review)
	writeBinary(t, filepath.Join(fixture.root, filepath.FromSlash(reviewPath)), reviewBody)
	patch.ValidationEvidence = []patchregistry.EvidenceRef{{Path: reviewPath, SHA256: sha256HexBytes(reviewBody)}}
	fixture.registry.Patches = append(fixture.registry.Patches, patch)
	fixture.rewriteRegistry(t)
}

func TestInspectMaterializesManifestManagedAdditiveWithoutPatchOwner(t *testing.T) {
	fixture := newMaterializerFixture(t)
	configureV2ManagedAdditiveFixture(t, fixture)
	path := "sections/managed-additive.liquid"
	body := []byte("<section>managed additive</section>\n")
	writeBinary(t, filepath.Join(fixture.root, "overlays", filepath.FromSlash(path)), body)

	inspection, err := Inspect(context.Background(), fixture.options(PurposeCheck, ""))
	if err != nil {
		t.Fatalf("Inspect() error = %v", err)
	}
	if inspection.PreflightStatus() != PreflightReady {
		t.Fatalf("preflight = %s, findings = %+v", inspection.PreflightStatus(), inspection.Report().Findings)
	}
	files := frozenFilesByPath(inspection.files)
	if got, ok := files[path]; !ok || !bytes.Equal(got.Bytes, body) {
		t.Fatalf("managed additive bytes = %q, present = %v", got.Bytes, ok)
	}
}

func TestInspectDoesNotMaterializeExcludedOrScopeExcludedManagedAdditive(t *testing.T) {
	for _, tt := range []struct {
		name      string
		configure func(t *testing.T, fixture *materializerFixture, path string)
	}{
		{
			name: "exact excluded",
			configure: func(t *testing.T, fixture *materializerFixture, path string) {
				fixture.writeManifest(t, overlaymanifest.Manifest{
					Version: 2, ID: "exclude-additive", IncludeMode: overlaymanifest.IncludeModeAll,
					Includes: []string{}, Excludes: []string{path}, Stores: []string{fixture.store}, AllStores: false,
				})
			},
		},
		{
			name: "scope excluded",
			configure: func(t *testing.T, fixture *materializerFixture, _ string) {
				fixture.writeManifest(t, overlaymanifest.Manifest{
					Version: 2, ID: "beta-only-additive", IncludeMode: overlaymanifest.IncludeModeAll,
					Includes: []string{}, Excludes: []string{}, Stores: []string{"beta"}, AllStores: false,
				})
			},
		},
	} {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newMaterializerFixture(t)
			configureV2ManagedAdditiveFixture(t, fixture)
			path := "sections/managed-additive.liquid"
			writeBinary(t, filepath.Join(fixture.root, "overlays", filepath.FromSlash(path)), []byte("<section>excluded</section>\n"))
			tt.configure(t, fixture, path)

			inspection, err := Inspect(context.Background(), fixture.options(PurposeCheck, ""))
			if err != nil {
				t.Fatalf("Inspect() error = %v", err)
			}
			if inspection.PreflightStatus() != PreflightReady {
				t.Fatalf("preflight = %s, findings = %+v", inspection.PreflightStatus(), inspection.Report().Findings)
			}
			if _, exists := frozenFilesByPath(inspection.files)[path]; exists {
				t.Fatalf("excluded managed additive %q was materialized", path)
			}
		})
	}
}

func configureV2ManagedAdditiveFixture(t *testing.T, fixture *materializerFixture) {
	t.Helper()
	if err := os.Remove(fixture.overlayFile); err != nil {
		t.Fatal(err)
	}
	writeFile(t, filepath.Join(fixture.root, "overlays", "patches.json"), `{"version":2,"patches":[]}`)
}

func (fixture *materializerFixture) rewritePatchReview(t *testing.T, patchIndex int, reviewPath string) {
	t.Helper()
	patch := &fixture.registry.Patches[patchIndex]
	validationBody, err := os.ReadFile(filepath.Join(fixture.root, filepath.FromSlash(fixture.validationPath)))
	if err != nil {
		t.Fatal(err)
	}
	vendorHashes := map[string]string{}
	for _, base := range patch.VendorBases {
		vendorHashes[base.Path] = base.ReviewedSHA256
	}
	payloadLocators := map[string]patchregistry.GitBlobLocator{}
	payloadHashes := map[string]string{}
	for _, payload := range patch.Payloads {
		payloadLocators[payload.Path] = payload.Locator
		payloadHashes[payload.Path] = payload.ReviewedSHA256
	}
	review := patchregistry.PatchReviewEvidence{
		SchemaVersion: fixture.registry.Version, PatchID: patch.ID, Result: "approved",
		ReviewedVendorHashes: vendorHashes, ReviewedPayloadLocators: payloadLocators, ReviewedPayloadHashes: payloadHashes,
		Validations: []patchregistry.ValidationRef{{
			Kind: "test", Evidence: patchregistry.EvidenceRef{Path: fixture.validationPath, SHA256: sha256HexBytes(validationBody)}, Result: "pass",
		}},
		Reviewer: "materializer fixture", ReviewedAt: "2026-01-11T06:00:00Z",
	}
	body := marshalMaterializerJSON(t, review)
	writeBinary(t, filepath.Join(fixture.root, filepath.FromSlash(reviewPath)), body)
	patch.ValidationEvidence = []patchregistry.EvidenceRef{{Path: reviewPath, SHA256: sha256HexBytes(body)}}
}

func marshalMaterializerJSON(t *testing.T, value any) []byte {
	t.Helper()
	body, err := json.Marshal(value)
	if err != nil {
		t.Fatal(err)
	}
	return append(body, '\n')
}

func runMaterializerGit(t *testing.T, root string, args ...string) string {
	t.Helper()
	command := exec.Command("git", args...)
	command.Dir = root
	command.Env = append(os.Environ(), "GIT_CONFIG_NOSYSTEM=1")
	body, err := command.CombinedOutput()
	if err != nil {
		t.Fatalf("git %v: %v\n%s", args, err, body)
	}
	return string(body)
}

func writeBinary(t *testing.T, path string, body []byte) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, body, 0o644); err != nil {
		t.Fatal(err)
	}
}

func mustLstat(t *testing.T, path string) os.FileInfo {
	t.Helper()
	info, err := os.Lstat(path)
	if err != nil {
		t.Fatal(err)
	}
	return info
}

func assertBinaryFile(t *testing.T, path string, want []byte) {
	t.Helper()
	body, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if string(body) != string(want) {
		t.Fatalf("%s bytes = %v, want %v", path, body, want)
	}
}

func containsFinding(findings []patchregistry.Finding, code string) bool {
	for _, finding := range findings {
		if finding.Code == code {
			return true
		}
	}
	return false
}

func findReportPatch(t *testing.T, report EvaluationReport, id string) PatchEvaluation {
	t.Helper()
	for _, patch := range report.Patches {
		if patch.PatchID == id {
			return patch
		}
	}
	t.Fatalf("report missing patch %q: %+v", id, report.Patches)
	return PatchEvaluation{}
}

func assertNotPublishedReport(t *testing.T, report EvaluationReport) {
	t.Helper()
	if report.Deliverable || report.MaterializedRootSHA256 != nil {
		t.Fatalf("failed materialization returned success-looking report: %+v", report)
	}
	for _, patch := range report.Patches {
		if patch.Materialized {
			t.Fatalf("failed materialization marked patch materialized: %+v", patch)
		}
	}
}

func bytesCount(body []byte, needle byte) int {
	count := 0
	for _, value := range body {
		if value == needle {
			count++
		}
	}
	return count
}

func TestGeneratedHeaderKeepsRawOwner(t *testing.T) {
	fixture := newMaterializerFixture(t)
	const name = "templates/index.json"
	raw := []byte("/*\n * ------------------------------------------------------------\n * IMPORTANT: The contents of this file are auto-generated.\n * ------------------------------------------------------------\n */\n{}\n")
	writeBinary(t, filepath.Join(fixture.root, "stores", fixture.store, name), raw)
	i, e := Inspect(t.Context(), fixture.options(PurposeBuild, ""))
	if e != nil || i.PreflightStatus() == PreflightBlocked {
		t.Fatalf("header rejected %v %v", e, i.Report().Findings)
	}
	var found bool
	for _, o := range i.MaterializedOwners() {
		if o.RuntimePath == name && o.SourceSHA256 == sha256HexBytes(raw) {
			found = true
		}
	}
	for _, f := range i.FrozenFiles() {
		if f.Path == name && string(f.Bytes) == "{}\n" && found {
			return
		}
	}
	t.Fatal("raw owner or normalized tree missing")
}
