package devworkflow

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/patchregistry"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themeenv"
)

func TestBuildRuntimePreservesUnmanagedFilesWithoutCreatingOwners(t *testing.T) {
	project := newFixture(t)
	runtimeRoot, err := BuildRuntime(Options{Root: project, Store: "alpha"})
	if err != nil {
		t.Fatalf("first BuildRuntime returned error: %v", err)
	}
	remoteOwnedPath := filepath.Join(runtimeRoot, "assets", "remoteapp.js")
	writeFile(t, remoteOwnedPath, "remoteapp cached")
	writeFile(t, filepath.Join(project, "theme", "layout", "theme.liquid"), "source updated")

	if _, err := BuildRuntime(Options{Root: project, Store: "alpha"}); err != nil {
		t.Fatalf("second BuildRuntime returned error: %v", err)
	}
	assertFile(t, remoteOwnedPath, "remoteapp cached")
	assertFile(t, filepath.Join(runtimeRoot, "layout", "theme.liquid"), "source updated")

	owners, err := ResolveRuntimeOwners(Options{Root: project, Store: "alpha"})
	if err != nil {
		t.Fatalf("ResolveRuntimeOwners returned error: %v", err)
	}
	for _, owner := range owners {
		if owner.RuntimePath == "assets/remoteapp.js" {
			t.Fatalf("unmanaged RemoteApp file received owner: %+v", owner)
		}
	}
}

func TestPlanRejectsRuntimeOutsideRuntimeRoot(t *testing.T) {
	project := newFixture(t)
	_, err := resolveRuntimeRoot(Options{
		Root:  project,
		Store: "alpha",
		Out:   filepath.Join(project, "theme"),
	})
	if err == nil {
		t.Fatal("runtime resolution returned nil error, want unsafe runtime path")
	}
	if !strings.Contains(err.Error(), "runtime output must stay inside") {
		t.Fatalf("error = %v, want runtime output guard", err)
	}
}

func TestPlanRejectsRuntimeSymlinkEscape(t *testing.T) {
	project := newFixture(t)
	outside := testutil.Root(t)
	runtimeBase := filepath.Join(project, ".composer", "runtime")
	if err := os.RemoveAll(runtimeBase); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Dir(runtimeBase), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, runtimeBase); err != nil {
		t.Skipf("symlink unsupported in test environment: %v", err)
	}

	_, err := resolveRuntimeRoot(Options{
		Root:  project,
		Store: "alpha",
	})
	if err == nil {
		t.Fatal("runtime resolution returned nil error, want runtime symlink rejection")
	}
	if !strings.Contains(err.Error(), "symlink") {
		t.Fatalf("error = %v, want symlink rejection", err)
	}
	if _, err := os.Stat(filepath.Join(outside, "alpha", "layout", "theme.liquid")); !os.IsNotExist(err) {
		t.Fatalf("runtime escaped through symlink, stat err=%v", err)
	}
}

func TestReviewRequiredIntentIsDryRunOnlyAndNonDeliverable(t *testing.T) {
	project := newFixture(t)
	_, payloadBody := configureReviewedPatchFixture(t, project)
	buildInitialRuntime(t, project)
	writeFile(t, filepath.Join(project, "theme", "sections", "main-product.liquid"), "vendor drift that requires review\n")

	_, status, _, err := materializeRuntime(t.Context(), Options{
		Root: project, Store: "alpha", OverlayReviewIntent: "inspect main-product drift locally",
	}, "", true, true)
	if err != nil || status != overlay.PreflightReviewOnly {
		t.Fatalf("review inspection %v: %v", status, err)
	}
	assertFile(t, filepath.Join(project, ".composer", "runtime", "alpha", "sections", "main-product.liquid"), string(payloadBody))
	_, _, _, err = materializeRuntime(t.Context(), Options{Root: project, Store: "alpha", OverlayReviewIntent: "must not start Shopify CLI"}, "", false, true)
	if err == nil || !strings.Contains(err.Error(), "requires --dry-run") {
		t.Fatal(err)
	}
}

func TestPlanRejectsUnknownStore(t *testing.T) {
	project := newFixture(t)
	_, err := resolveRuntimeRoot(Options{Root: project, Store: "missing"})
	if err == nil {
		t.Fatal("runtime resolution returned nil error, want unknown store")
	}
	if !strings.Contains(err.Error(), "not defined") {
		t.Fatalf("error = %v, want not defined", err)
	}
}

func inspectWatchFixture(project string) (runtimeBuildResult, error) {
	opts := Options{Root: project, Store: "alpha"}
	root, err := resolveRuntimeRoot(opts)
	if err != nil {
		return runtimeBuildResult{}, err
	}
	owners, err := resolveRuntimeOwners(context.Background(), opts)
	return runtimeBuildResult{RuntimeRoot: root, RuntimeOwners: owners}, err
}

func newFixture(t *testing.T) string {
	t.Helper()
	project := testutil.Root(t)
	writeFile(t, filepath.Join(project, "composer.yaml"), `version: 2
project: fixture
remote_owned_patterns:
- assets/remote-*
- '**/*remoteapp*'
- '**/*external-*'
- templates/*.remoteapp*
stores:
  alpha:
    domain: alpha.myshopify.com
`)
	writeFile(t, filepath.Join(project, "theme", "layout", "theme.liquid"), "source")
	writeFile(t, filepath.Join(project, "theme", "config", "settings_schema.json"), `[{"name":"theme_info","theme_name":"Fixture Theme","theme_author":"Fixture Author","theme_version":"3.4.5"}]`)
	writeFile(t, filepath.Join(project, "theme", "sections", "hero.liquid"), "hero")
	writeFile(t, filepath.Join(project, "theme", "sections", "announcement-bar.liquid"), "announcement")
	writeFile(t, filepath.Join(project, "stores", "alpha", "templates", "index.json"), `{"sections":{},"order":[]}`)
	writeFile(t, filepath.Join(project, "overlays", "manifest.json"), `{"version":2,"id":"overlay-runtime-alpha","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}`)
	writeFile(t, filepath.Join(project, "overlays", "patches.json"), `{"version":1,"patches":[]}`)
	command := themeenv.GitCommandContext(t.Context(), "init", "-q")
	command.Dir = project
	if output, err := command.CombinedOutput(); err != nil {
		t.Fatalf("git init: %v: %s", err, output)
	}
	return project
}

func buildInitialRuntime(t *testing.T, project string) {
	t.Helper()
	if _, err := BuildRuntime(Options{Root: project, Store: "alpha"}); err != nil {
		t.Fatalf("BuildRuntime returned error: %v", err)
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

func readFile(t *testing.T, path string) []byte {
	t.Helper()
	body, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return body
}

func assertFile(t *testing.T, path string, want string) {
	t.Helper()
	got := string(readFile(t, path))
	if got != want {
		t.Fatalf("%s = %q, want %q", path, got, want)
	}
}

func configureReviewedPatchFixture(t *testing.T, project string) ([]byte, []byte) {
	t.Helper()
	const payloadPath = "sections/main-product.liquid"
	vendorBody := []byte("vendor main product\n")
	payloadBody := []byte("reviewed overlay main product\n")
	writeFile(t, filepath.Join(project, "theme", filepath.FromSlash(payloadPath)), string(vendorBody))
	writeFile(t, filepath.Join(project, "overlays", filepath.FromSlash(payloadPath)), string(payloadBody))
	runDevGit(t, project, "config", "user.email", "fixture@example.com")
	runDevGit(t, project, "config", "user.name", "Fixture")
	runDevGit(t, project, "add", "theme")
	runDevGit(t, project, "commit", "-m", "vendor baseline")
	vendorCommit := strings.TrimSpace(runDevGit(t, project, "rev-parse", "HEAD"))
	payloadOID := strings.TrimSpace(runDevGit(t, project, "hash-object", "-w", "overlays/"+payloadPath))

	validationPath := "specs/devworkflow/validation.json"
	validationBody := []byte("{\"status\":\"pass\"}\n")
	writeFile(t, filepath.Join(project, filepath.FromSlash(validationPath)), string(validationBody))
	reviewPath := "specs/devworkflow/review.json"
	review := patchregistry.PatchReviewEvidence{
		SchemaVersion: 1,
		PatchID:       "main-product-dev-fixture",
		Result:        "approved",
		ReviewedVendorHashes: map[string]string{
			payloadPath: testSHA256(vendorBody),
		},
		ReviewedPayloadLocators: map[string]patchregistry.GitBlobLocator{
			payloadPath: {Kind: "git-blob", ObjectID: payloadOID},
		},
		ReviewedPayloadHashes: map[string]string{
			payloadPath: testSHA256(payloadBody),
		},
		Validations: []patchregistry.ValidationRef{{
			Kind: "test",
			Evidence: patchregistry.EvidenceRef{
				Path: validationPath, SHA256: testSHA256(validationBody),
			},
			Result: "pass",
		}},
		Reviewer:   "devworkflow fixture",
		ReviewedAt: "2026-07-11T06:00:00Z",
	}
	reviewBody := marshalDevJSON(t, review)
	writeFile(t, filepath.Join(project, filepath.FromSlash(reviewPath)), string(reviewBody))
	registry := patchregistry.Registry{Version: 1, Patches: []patchregistry.PatchEntry{{
		ID:            "main-product-dev-fixture",
		DeclaredState: "active",
		Scope:         patchregistry.StoreScope{Stores: []string{"alpha"}},
		Reason:        "Exercise dev review and last-good behavior.",
		Risk:          "critical",
		Payloads: []patchregistry.PayloadReview{{
			Path: payloadPath,
			Locator: patchregistry.GitBlobLocator{
				Kind: "git-blob", ObjectID: payloadOID,
			},
			ReviewedSHA256: testSHA256(payloadBody),
		}},
		VendorBases: []patchregistry.VendorBase{{
			Path: payloadPath,
			Locator: patchregistry.GitObjectLocator{
				Kind: "git-object", Revision: vendorCommit, TreePath: "theme/" + payloadPath,
			},
			ReviewedSHA256: testSHA256(vendorBody),
		}},
		UpgradeStrategy: "three-way-rebase",
		ValidationEvidence: []patchregistry.EvidenceRef{{
			Path: reviewPath, SHA256: testSHA256(reviewBody),
		}},
		ExitCondition: "Vendor capability replaces the customization.",
	}}}
	writeFile(t, filepath.Join(project, "overlays", "patches.json"), string(marshalDevJSON(t, registry)))
	return vendorBody, payloadBody
}

func runDevGit(t *testing.T, root string, args ...string) string {
	t.Helper()
	command := themeenv.GitCommandContext(t.Context(), args...)
	command.Dir = root
	command.Env = append(os.Environ(), "GIT_CONFIG_NOSYSTEM=1")
	body, err := command.CombinedOutput()
	if err != nil {
		t.Fatalf("git %v: %v\n%s", args, err, body)
	}
	return string(body)
}

func marshalDevJSON(t *testing.T, value any) []byte {
	t.Helper()
	body, err := json.MarshalIndent(value, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	return append(body, '\n')
}

func testSHA256(body []byte) string {
	return fmt.Sprintf("%x", sha256.Sum256(body))
}

func escapeJSONPath(path string) string {
	return strings.ReplaceAll(path, `\`, `\\`)
}
