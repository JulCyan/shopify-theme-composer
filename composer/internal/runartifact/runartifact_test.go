package runartifact

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
)

const testCommit = "0123456789abcdef0123456789abcdef01234567"

func TestNewRunUsesCanonicalRootAndWritesTerminalManifest(t *testing.T) {
	project := newRunProject(t)
	now := time.Date(2026, 7, 15, 8, 40, 0, 0, time.UTC)
	run, err := New(Options{
		Root: project, Capability: "deploy-plan", StoreID: "alpha", RunID: "run-1",
		SourceCommit: testCommit, Now: func() time.Time { return now },
	})
	if err != nil {
		t.Fatalf("New returned error: %v", err)
	}
	if got, want := run.RelativePath, ".composer/deploy-plan/alpha/run-1"; got != want {
		t.Fatalf("relative path = %q, want %q", got, want)
	}
	artifact, err := run.WriteArtifact("reports/deploy-plan.json", ArtifactOptions{
		Role: RoleReport, EvidenceEligibility: EligibilityFeatureEvidence,
		Sensitivity: SensitivityPassed, ContentType: "application/json",
	}, []byte("{\"status\":\"passed\"}\n"))
	if err != nil {
		t.Fatalf("WriteArtifact returned error: %v", err)
	}
	if artifact.SHA256 == "" || artifact.SizeBytes == 0 {
		t.Fatalf("artifact = %+v, want hash and size", artifact)
	}
	if err := run.Finish(StatusSucceeded, []string{"no remote readback"}, ""); err != nil {
		t.Fatalf("Finish returned error: %v", err)
	}
	loaded, err := Load(project, "deploy-plan", "alpha", "run-1")
	if err != nil {
		t.Fatalf("Load returned error: %v", err)
	}
	if loaded.Manifest.Status != StatusSucceeded || loaded.Manifest.CompletedAt == nil || len(loaded.Manifest.Artifacts) != 1 {
		t.Fatalf("manifest = %+v, want terminal manifest with one artifact", loaded.Manifest)
	}
}

func TestNewRejectsUnsafeIdentityCollisionAndLegacyRoots(t *testing.T) {
	project := newRunProject(t)
	base := Options{Root: project, Capability: "pull", StoreID: "alpha", RunID: "run-1", SourceCommit: testCommit}
	if _, err := New(base); err != nil {
		t.Fatalf("first New returned error: %v", err)
	}
	if _, err := New(base); err == nil || !strings.Contains(err.Error(), "collision") {
		t.Fatalf("second New error = %v, want collision", err)
	}
	for _, tc := range []Options{
		{Root: project, Capability: "unknown", StoreID: "alpha", RunID: "x", SourceCommit: testCommit},
		{Root: project, Capability: "pull", StoreID: "../alpha", RunID: "x", SourceCommit: testCommit},
		{Root: project, Capability: "pull", StoreID: "alpha", RunID: ".hidden", SourceCommit: testCommit},
		{Root: project, Capability: "pull", StoreID: "alpha", RunID: "run @1", SourceCommit: testCommit},
	} {
		if _, err := New(tc); err == nil {
			t.Fatalf("New(%+v) returned nil error", tc)
		}
	}
	for _, legacy := range []string{
		filepath.Join(project, "ops", "deploy", "alpha", "latest.json"),
		filepath.Join(project, "ops", "shopify-backfill", "alpha", "report.json"),
		filepath.Join(project, ".composer", "shopify-ops", "pull", "alpha", "x"),
	} {
		if err := ValidateOutput(project, legacy); err == nil || !strings.Contains(err.Error(), ".composer/<capability>/<store>/<run-id>") {
			t.Fatalf("ValidateOutput(%q) error = %v, want canonical guidance", legacy, err)
		}
	}
}

func TestRemovedDeployCompatibilityCapabilitiesAreRejected(t *testing.T) {
	project := newRunProject(t)
	for _, capability := range []string{"deploy-preflight", "deploy-branch-update", "deploy-validation"} {
		if _, err := New(Options{Root: project, Capability: capability, StoreID: "alpha", RunID: "removed-compatibility", SourceCommit: testCommit}); err == nil || !strings.Contains(err.Error(), "unsupported runtime capability") {
			t.Fatalf("New(%q) error = %v, want unsupported capability", capability, err)
		}
	}
}

func TestNewRetriesGeneratedRunIDCollisionAtTheSameClockTick(t *testing.T) {
	project := newRunProject(t)
	fixed := time.Date(2026, 7, 15, 8, 40, 0, 123, time.UTC)
	now := func() time.Time { return fixed }
	first, err := New(Options{Root: project, Capability: "pull", StoreID: "alpha", SourceCommit: testCommit, Now: now})
	if err != nil {
		t.Fatal(err)
	}
	second, err := New(Options{Root: project, Capability: "pull", StoreID: "alpha", SourceCommit: testCommit, Now: now})
	if err != nil {
		t.Fatal(err)
	}
	if first.RunID == second.RunID {
		t.Fatalf("generated run ids collide: %q", first.RunID)
	}
}

func TestInspectSourceReportsDirtyAndDetachedState(t *testing.T) {
	project := testutil.Root(t)
	runGit(t, project, "init")
	runGit(t, project, "config", "user.email", "test@example.com")
	runGit(t, project, "config", "user.name", "Test User")
	if err := os.WriteFile(filepath.Join(project, "tracked.txt"), []byte("clean\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	runGit(t, project, "add", "tracked.txt")
	runGit(t, project, "commit", "-m", "fixture")

	clean, err := InspectSource(project)
	if err != nil {
		t.Fatal(err)
	}
	if clean.WorktreeDirty || clean.Detached || clean.Commit == "" {
		t.Fatalf("clean state = %+v", clean)
	}
	if err := os.WriteFile(filepath.Join(project, "tracked.txt"), []byte("dirty\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	dirty, err := InspectSource(project)
	if err != nil {
		t.Fatal(err)
	}
	if !dirty.WorktreeDirty || dirty.Detached {
		t.Fatalf("dirty state = %+v", dirty)
	}
	runGit(t, project, "checkout", "--detach")
	detached, err := InspectSource(project)
	if err != nil {
		t.Fatal(err)
	}
	if !detached.Detached {
		t.Fatalf("detached state = %+v", detached)
	}
}

func TestWriteArtifactRejectsTraversalSymlinkAndTerminalMutation(t *testing.T) {
	project := newRunProject(t)
	run, err := New(Options{Root: project, Capability: "pull", StoreID: "alpha", RunID: "safe", SourceCommit: testCommit})
	if err != nil {
		t.Fatal(err)
	}
	opts := ArtifactOptions{Role: RoleReport, EvidenceEligibility: EligibilityFeatureEvidence, Sensitivity: SensitivityPassed, ContentType: "application/json"}
	if _, err := run.WriteArtifact("../escape.json", opts, []byte("{}")); err == nil {
		t.Fatal("WriteArtifact allowed traversal")
	}
	outside := testutil.Root(t)
	if err := os.Symlink(outside, filepath.Join(run.Path, "linked")); err == nil {
		if _, err := run.WriteArtifact("linked/report.json", opts, []byte("{}")); err == nil {
			t.Fatal("WriteArtifact allowed symlink escape")
		}
	}
	if err := run.Finish(StatusFailed, []string{"local only"}, "fixture failed"); err != nil {
		t.Fatal(err)
	}
	if _, err := run.WriteArtifact("reports/late.json", opts, []byte("{}")); err == nil {
		t.Fatal("WriteArtifact allowed terminal mutation")
	}
}

func TestRegisterArtifactHashesExistingRuntimeFile(t *testing.T) {
	project := newRunProject(t)
	run, err := New(Options{Root: project, Capability: "pull", StoreID: "alpha", RunID: "snapshot", SourceCommit: testCommit})
	if err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(run.Path, "theme", "layout", "theme.liquid")
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte("theme\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	artifact, err := run.RegisterArtifact("theme/layout/theme.liquid", ArtifactOptions{Role: RoleSnapshot, EvidenceEligibility: EligibilityRuntimeOnly, Sensitivity: SensitivityPassed, ContentType: "text/plain"})
	if err != nil {
		t.Fatal(err)
	}
	if artifact.SizeBytes != 6 || artifact.SHA256 == "" {
		t.Fatalf("artifact = %+v", artifact)
	}
}

func TestRegisterArtifactAllowsObservedShopifyFilenameCharacters(t *testing.T) {
	project := newRunProject(t)
	run, err := New(Options{Root: project, Capability: "pull", StoreID: "alpha", RunID: "shopify-filenames", SourceCommit: testCommit})
	if err != nil {
		t.Fatal(err)
	}
	tests := map[string][]byte{
		"theme/assets/swiper@10-bundle.min.css": []byte("swiper\n"),
		"theme/snippets/icon-alert copy.liquid": []byte("icon\n"),
	}
	for relative, body := range tests {
		t.Run(relative, func(t *testing.T) {
			path := filepath.Join(run.Path, filepath.FromSlash(relative))
			if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(path, body, 0o644); err != nil {
				t.Fatal(err)
			}
			artifact, err := run.RegisterArtifact(relative, ArtifactOptions{
				Role: RoleSnapshot, EvidenceEligibility: EligibilityRuntimeOnly,
				Sensitivity: SensitivityPassed, ContentType: "text/plain",
			})
			if err != nil {
				t.Fatalf("RegisterArtifact(%q) returned error: %v", relative, err)
			}
			if artifact.Path != relative || artifact.SizeBytes != int64(len(body)) || artifact.SHA256 == "" {
				t.Fatalf("artifact = %+v, want path %q, size %d, and hash", artifact, relative, len(body))
			}
		})
	}
}

func TestRegisterArtifactRejectsUnsafeRelativePaths(t *testing.T) {
	project := newRunProject(t)
	run, err := New(Options{Root: project, Capability: "pull", StoreID: "alpha", RunID: "unsafe-artifact-paths", SourceCommit: testCommit})
	if err != nil {
		t.Fatal(err)
	}
	opts := ArtifactOptions{Role: RoleSnapshot, EvidenceEligibility: EligibilityRuntimeOnly, Sensitivity: SensitivityPassed, ContentType: "text/plain"}
	for _, relative := range []string{
		"/absolute/theme.css",
		"../escape.css",
		"theme/.hidden/secret.css",
		"theme//assets/theme.css",
		`theme\assets\theme.css`,
	} {
		t.Run(relative, func(t *testing.T) {
			if _, err := run.RegisterArtifact(relative, opts); err == nil {
				t.Fatalf("RegisterArtifact(%q) allowed unsafe path", relative)
			}
		})
	}
}

func TestSnapshotContentTypeUsesStableClosedValues(t *testing.T) {
	tests := map[string]string{
		"assets/theme.css":  "text/plain",
		"assets/theme.js":   "text/plain",
		"templates/a.json":  "application/json",
		"assets/icon.svg":   "text/plain",
		"assets/font.woff2": "application/octet-stream",
	}
	for path, want := range tests {
		if got := SnapshotContentType(path); got != want {
			t.Errorf("SnapshotContentType(%q) = %q, want %q", path, got, want)
		}
	}
}

func TestFeatureEvidenceRejectsOpaqueBinaryContent(t *testing.T) {
	project := newRunProject(t)
	run, err := New(Options{Root: project, Capability: "pull", StoreID: "alpha", RunID: "binary", SourceCommit: testCommit})
	if err != nil {
		t.Fatal(err)
	}
	_, err = run.WriteArtifact("reports/font.woff2", ArtifactOptions{
		Role: RoleSnapshot, EvidenceEligibility: EligibilityFeatureEvidence,
		Sensitivity: SensitivityPassed, ContentType: "application/octet-stream",
	}, []byte("font"))
	if err == nil || !strings.Contains(err.Error(), "cannot be finalized") {
		t.Fatalf("WriteArtifact error = %v, want opaque binary evidence rejection", err)
	}
}

func newRunProject(t *testing.T) string {
	t.Helper()
	project := testutil.Root(t)
	body := "version: 2\nproject: fixture\nstores:\n  alpha:\n    domain: alpha.myshopify.com\n"
	if err := os.WriteFile(filepath.Join(project, "composer.yaml"), []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
	return project
}

func runGit(t *testing.T, root string, args ...string) {
	t.Helper()
	command := append([]string{"-C", root}, args...)
	if output, err := exec.Command("git", command...).CombinedOutput(); err != nil {
		t.Fatalf("git %v: %v\n%s", args, err, output)
	}
}

func TestLoadRejectsChangedThemeIdentity(t *testing.T) {
	root := newRunProject(t)
	run, err := New(Options{Root: root, Capability: "pull", StoreID: "alpha", RunID: "bound", SourceCommit: testCommit})
	if err != nil {
		t.Fatal(err)
	}
	config := filepath.Join(root, "composer.yaml")
	body, err := os.ReadFile(config)
	if err != nil {
		t.Fatal(err)
	}
	body = []byte(strings.Replace(string(body), "project: fixture", "project: another-project", 1))
	if err := os.WriteFile(config, body, 0644); err != nil {
		t.Fatal(err)
	}
	if _, err := Load(root, "pull", "alpha", run.RunID); err == nil {
		t.Fatal("different project executed local run")
	}
}

func TestSourceStatusIgnoresOnlyGeneratedOutputsWithoutGitignore(t *testing.T) {
	root := newRunProject(t)
	runGit(t, root, "init", "-b", "source")
	runGit(t, root, "config", "user.name", "Fixture")
	runGit(t, root, "config", "user.email", "fixture@example.test")
	runGit(t, root, "add", "composer.yaml")
	runGit(t, root, "commit", "-m", "fixture")
	for _, relative := range []string{".composer/state.json", "dist/alpha/assets/generated.js"} {
		target := filepath.Join(root, relative)
		if err := os.MkdirAll(filepath.Dir(target), 0755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(target, []byte("generated"), 0644); err != nil {
			t.Fatal(err)
		}
	}
	source, err := InspectSource(root)
	if err != nil || source.WorktreeDirty {
		t.Fatalf("generated output dirtied source: %+v %v", source, err)
	}
	if _, err := os.Stat(filepath.Join(root, ".gitignore")); !os.IsNotExist(err) {
		t.Fatal("tool created consumer gitignore")
	}
	if err := os.WriteFile(filepath.Join(root, "actual.txt"), []byte("new source"), 0644); err != nil {
		t.Fatal(err)
	}
	source, err = InspectSource(root)
	if err != nil || !source.WorktreeDirty {
		t.Fatalf("source change hidden: %+v %v", source, err)
	}
}
