package backfillplan

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
)

func TestClassifyPathRoutesRoutineJSONToCanonicalOwners(t *testing.T) {
	cases := []struct {
		path       string
		wantStatus string
		wantBucket string
		wantTarget string
		wantReason string
	}{
		{"config/settings_data.json", statusAccepted, bucketStoreJSON, "stores/alpha/config/settings_data.json", "store json path"},
		{"sections/header-group.json", statusAccepted, bucketStoreJSON, "stores/alpha/sections/header-group.json", "store json path"},
		{"templates/product.json", statusAccepted, bucketStoreJSON, "stores/alpha/templates/product.json", "store json path"},
		{"templates/customers/order.json", statusAccepted, bucketStoreJSON, "stores/alpha/templates/customers/order.json", "store json path"},
		{"locales/en.default.json", statusAccepted, "overlay_json", "overlays/locales/en.default.json", "shared overlay locale"},
		{"locales/remoteapp-runtime.json", statusRejected, bucketNoBackfill, "", "remote_owned_preserve"},
		{"locales/external-runtime.json", statusRejected, bucketNoBackfill, "", "remote_owned_preserve"},
		{"locales/nested/en.json", statusRejected, bucketNoBackfill, "", "feature_provenance_deferred"},
		{"sections/main-product.liquid", statusRejected, bucketNoBackfill, "", "feature_provenance_deferred"},
		{"assets/theme.js", statusRejected, bucketNoBackfill, "", "feature_provenance_deferred"},
		{"config/settings_schema.json", statusRejected, bucketNoBackfill, "", "feature_provenance_deferred"},
		{"sections/external-123.liquid", statusRejected, bucketNoBackfill, "", "remote_owned_preserve"},
		{"templates/product.remoteapp-campaign.json", statusRejected, bucketNoBackfill, "", "remote_owned_preserve"},
		{"../templates/index.json", statusRejected, bucketNoBackfill, "", "rejected"},
	}
	for _, tc := range cases {
		t.Run(tc.path, func(t *testing.T) {
			got := ClassifyPath(tc.path, "stores/alpha", neutralRemotePolicy(t))
			if got.Status != tc.wantStatus || got.TargetBucket != tc.wantBucket || got.TargetPath != tc.wantTarget || got.Reason != tc.wantReason {
				t.Fatalf("ClassifyPath(%q) = %+v, want status=%q bucket=%q target=%q reason=%q", tc.path, got, tc.wantStatus, tc.wantBucket, tc.wantTarget, tc.wantReason)
			}
		})
	}
}

func TestClassifyPathUsesOneSharedOwnerAcrossStores(t *testing.T) {
	for _, storePath := range []string{"stores/alpha", "stores/example-beta"} {
		got := ClassifyPath("locales/de.json", storePath)
		if got.Status != statusAccepted || got.TargetBucket != "overlay_json" || got.TargetPath != "overlays/locales/de.json" || got.Reason != "shared overlay locale" {
			t.Fatalf("ClassifyPath with store path %q = %+v, want one shared overlay owner", storePath, got)
		}
	}
}

func TestBackfillApplyWritesRoutineJSONWithoutWritingCode(t *testing.T) {
	project := newBackfillFixture(t)
	runFixtureGit(t, project, "checkout", "-B", "source", "base")
	cursor := fixtureCommit(t, project)
	writeFile(t, filepath.Join(project, "templates", "index.json"), `{"sections":{"main":{"type":"hero","settings":{"heading":"Editor"}}},"order":["main"]}`+"\n")
	writeFile(t, filepath.Join(project, "assets", "theme.js"), "editor runtime\n")
	runFixtureGit(t, project, "add", "templates/index.json", "assets/theme.js")
	commitAsShopifyBot(t, project, "editor update")

	report, err := prepareFixture(Options{Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD", Apply: true})
	if err != nil {
		t.Fatalf("prepareFixture returned error: %v", err)
	}
	if report.RemoteWrite {
		t.Fatal("backfill apply must remain local-only")
	}
	assertDecision(t, report.AcceptedPaths, "templates/index.json", bucketStoreJSON, "stores/alpha/templates/index.json", "store json path")
	assertDecision(t, report.RejectedPaths, "assets/theme.js", bucketNoBackfill, "", "feature_provenance_deferred")
	owner := readTestFile(t, filepath.Join(project, "stores", "alpha", "templates", "index.json"))
	if !strings.Contains(owner, "Editor") {
		t.Fatalf("routine JSON owner was not updated: %s", owner)
	}
	if _, err := os.Stat(filepath.Join(project, "overlays", "assets", "theme.js")); !os.IsNotExist(err) {
		t.Fatalf("deferred code was written: %v", err)
	}
}

func TestBackfillLocaleOwnerIsSharedOverlay(t *testing.T) {
	project := newBackfillFixture(t)
	runFixtureGit(t, project, "checkout", "-B", "source", "base")
	shared := filepath.Join(project, "theme", "locales", "en.default.json")
	owner := filepath.Join(project, "overlays", "locales", "en.default.json")
	storeShadow := filepath.Join(project, "stores", "alpha", "locales", "en.default.json")
	runtimeLocale := filepath.Join(project, "locales", "en.default.json")
	sharedBody := `{"general":{"title":"Base"},"shared":"kept"}` + "\n"
	writeFile(t, shared, sharedBody)
	writeFile(t, runtimeLocale, sharedBody)
	runFixtureGit(t, project, "add", "theme/locales/en.default.json", "locales/en.default.json")
	runFixtureGit(t, project, "commit", "-m", "locale baseline")
	cursor := fixtureCommit(t, project)
	writeFile(t, runtimeLocale, `{"general":{"title":"Base"},"shared":"kept","remoteapp":{"runtime":"shared"}}`+"\n")
	runFixtureGit(t, project, "add", "locales/en.default.json")
	commitAsShopifyBot(t, project, "editor locale update")

	report, err := prepareFixture(Options{Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD", Apply: true})
	if err != nil {
		t.Fatalf("prepareFixture returned error: %v", err)
	}
	assertDecision(t, report.AcceptedPaths, "locales/en.default.json", "overlay_json", "overlays/locales/en.default.json", "shared overlay locale")
	if got := readTestFile(t, owner); !strings.Contains(got, `"shared": "kept"`) || !strings.Contains(got, `"remoteapp"`) || !strings.Contains(got, `"runtime": "shared"`) {
		t.Fatalf("shared overlay locale owner = %s", got)
	}
	if got := readTestFile(t, shared); got != sharedBody {
		t.Fatalf("vendor locale was modified: %s", got)
	}
	if _, err := os.Stat(storeShadow); !os.IsNotExist(err) {
		t.Fatalf("store locale shadow was created: %v", err)
	}
}

func TestBackfillLocaleCreatesSharedOverlayWithoutVendorBaseline(t *testing.T) {
	project := newBackfillFixture(t)
	runFixtureGit(t, project, "checkout", "-B", "source", "base")
	cursor := fixtureCommit(t, project)
	runtimeLocale := filepath.Join(project, "locales", "fr-CA.json")
	owner := filepath.Join(project, "overlays", "locales", "fr-CA.json")
	body := `{"general":{"title":"Nouveau"},"remoteapp":{"shared":true}}` + "\n"
	writeFile(t, runtimeLocale, body)
	runFixtureGit(t, project, "add", "locales/fr-CA.json")
	commitAsShopifyBot(t, project, "editor adds locale without vendor baseline")

	report, err := prepareFixture(Options{Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD", Apply: true})
	if err != nil {
		t.Fatalf("prepareFixture returned error: %v; report=%+v", err, report)
	}
	assertDecision(t, report.AcceptedPaths, "locales/fr-CA.json", bucketOverlayJSON, "overlays/locales/fr-CA.json", "shared overlay locale")
	got := readTestFile(t, owner)
	if !strings.Contains(got, `"title":"Nouveau"`) || !strings.Contains(got, `"remoteapp"`) || !strings.Contains(got, `"shared":true`) {
		t.Fatalf("new shared overlay owner = %s", got)
	}
	for _, shadow := range []string{
		filepath.Join(project, "theme", "locales", "fr-CA.json"),
		filepath.Join(project, "stores", "alpha", "locales", "fr-CA.json"),
	} {
		if _, statErr := os.Stat(shadow); !os.IsNotExist(statErr) {
			t.Fatalf("new locale created non-overlay owner %s: %v", shadow, statErr)
		}
	}
}

func TestBackfillLocaleBlocksExistingTargetMissingFrozenOwnerWithoutPartialWrites(t *testing.T) {
	project := newBackfillFixture(t)
	runFixtureGit(t, project, "checkout", "-B", "source", "base")
	owner := filepath.Join(project, "overlays", "locales", "custom.json")
	ownerBefore := `{"general":{"title":"Unselected"}}` + "\n"
	templateOwner := filepath.Join(project, "stores", "alpha", "templates", "index.json")
	templateBefore := readTestFile(t, templateOwner)
	writeFile(t, owner, ownerBefore)
	writeFile(t, filepath.Join(project, "overlays", "snippets", "selected.liquid"), "selected additive\n")
	writeFile(t, filepath.Join(project, "overlays", "manifest.json"), `{"version":2,"id":"backfill-test","includeMode":"selected","includes":["snippets/selected.liquid"],"excludes":[],"stores":["alpha"],"allStores":false}`+"\n")
	writeFile(t, filepath.Join(project, "overlays", "patches.json"), `{"version":2,"patches":[]}`+"\n")
	runFixtureGit(t, project, "add", "overlays")
	runFixtureGit(t, project, "commit", "-m", "leave locale target outside frozen materialization")
	cursor := fixtureCommit(t, project)

	writeFile(t, filepath.Join(project, "locales", "custom.json"), `{"general":{"title":"Incoming"}}`+"\n")
	writeFile(t, filepath.Join(project, "templates", "index.json"), `{"sections":{"main":{"type":"hero","settings":{"heading":"Editor"}}},"order":["main"]}`+"\n")
	runFixtureGit(t, project, "add", "locales/custom.json", "templates/index.json")
	commitAsShopifyBot(t, project, "editor locale and template update")

	report, err := prepareFixture(Options{Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD", Apply: true})
	if err == nil || !strings.Contains(err.Error(), `frozen materialized locale owner "locales/custom.json" is missing`) {
		t.Fatalf("report=%+v error=%v, want missing frozen locale owner blocker", report, err)
	}
	assertDecision(t, report.RejectedPaths, "locales/custom.json", bucketNoBackfill, "", "locale_semantic_blocked")
	assertDecision(t, report.AcceptedPaths, "templates/index.json", bucketStoreJSON, "stores/alpha/templates/index.json", "store json path")
	if got := readTestFile(t, owner); got != ownerBefore {
		t.Fatalf("blocked locale target changed: %q", got)
	}
	if got := readTestFile(t, templateOwner); got != templateBefore {
		t.Fatalf("batch preflight allowed a partial template write: %q", got)
	}
}

func TestBackfillLocaleReconcileUsesCompleteOverlayCurrent(t *testing.T) {
	project, runtimeLocale, owner, cursor := newAdditiveLocaleBackfillFixture(
		t,
		`{"general":{"title":"Base"}}`+"\n",
		`{"general":{"title":"Base"},"local":{"kept":true}}`+"\n",
	)
	writeFile(t, runtimeLocale, `{"general":{"title":"Base"},"remoteapp":{"remote":true}}`+"\n")
	runFixtureGit(t, project, "add", "locales/custom.json")
	commitAsShopifyBot(t, project, "editor locale non-overlap update")

	report, err := prepareFixture(Options{Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD", Apply: true})
	if err != nil {
		t.Fatalf("prepareFixture returned error: %v", err)
	}
	assertDecision(t, report.AcceptedPaths, "locales/custom.json", bucketOverlayJSON, "overlays/locales/custom.json", "shared overlay locale")
	got := readTestFile(t, owner)
	if !strings.Contains(got, `"local"`) || !strings.Contains(got, `"kept": true`) || !strings.Contains(got, `"remoteapp"`) || !strings.Contains(got, `"remote": true`) {
		t.Fatalf("complete overlay current was not preserved during non-overlap merge: %s", got)
	}
	if _, err := os.Stat(filepath.Join(project, "stores", "alpha", "locales", "custom.json")); !os.IsNotExist(err) {
		t.Fatalf("non-overlap merge created store locale shadow: %v", err)
	}
}

func TestBackfillLocaleReconcileNoOpDoesNotRewriteOverlay(t *testing.T) {
	current := `{"general":{"title":"Current"}}` + "\n"
	project, runtimeLocale, owner, cursor := newAdditiveLocaleBackfillFixture(
		t,
		`{"general":{"title":"Base"}}`+"\n",
		current,
	)
	writeFile(t, runtimeLocale, current)
	runFixtureGit(t, project, "add", "locales/custom.json")
	commitAsShopifyBot(t, project, "editor locale converges with overlay")

	report, err := prepareFixture(Options{Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD", Apply: true})
	if err != nil {
		t.Fatalf("prepareFixture returned error: %v", err)
	}
	if len(report.AcceptedPaths) != 1 || report.AcceptedPaths[0].Semantic == nil || report.AcceptedPaths[0].Semantic.WriteAction != "no-op" {
		t.Fatalf("accepted paths = %+v, want one locale semantic no-op", report.AcceptedPaths)
	}
	if got := readTestFile(t, owner); got != current {
		t.Fatalf("semantic no-op rewrote overlay bytes: %q", got)
	}
}

func TestBackfillLocaleReconcileBlocksSamePointerConflict(t *testing.T) {
	current := `{"general":{"title":"Local"}}` + "\n"
	project, runtimeLocale, owner, cursor := newAdditiveLocaleBackfillFixture(
		t,
		`{"general":{"title":"Base"}}`+"\n",
		current,
	)
	writeFile(t, runtimeLocale, `{"general":{"title":"Remote"}}`+"\n")
	runFixtureGit(t, project, "add", "locales/custom.json")
	commitAsShopifyBot(t, project, "editor locale conflicting update")

	report, err := prepareFixture(Options{Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD", Apply: true})
	if err == nil || !strings.Contains(err.Error(), "/general/title") {
		t.Fatalf("report=%+v error=%v, want exact same-pointer conflict", report, err)
	}
	assertDecision(t, report.RejectedPaths, "locales/custom.json", bucketNoBackfill, "", "locale_semantic_blocked")
	if got := readTestFile(t, owner); got != current {
		t.Fatalf("conflict changed overlay owner: %q", got)
	}
}

func TestBackfillLocaleReconcileBlocksInvalidIncomingJSON(t *testing.T) {
	current := `{"general":{"title":"Base"}}` + "\n"
	project, runtimeLocale, owner, cursor := newAdditiveLocaleBackfillFixture(t, current, current)
	writeFile(t, runtimeLocale, `{"general":`+"\n")
	runFixtureGit(t, project, "add", "locales/custom.json")
	commitAsShopifyBot(t, project, "editor locale invalid update")

	report, err := prepareFixture(Options{Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD", Apply: true})
	if err == nil {
		t.Fatalf("report=%+v error=%v, want invalid locale JSON blocker", report, err)
	}
	assertDecision(t, report.RejectedPaths, "locales/custom.json", bucketNoBackfill, "", "locale_semantic_blocked")
	if report.RejectedPaths[0].Semantic == nil || report.RejectedPaths[0].Semantic.Comparison != "invalid" || report.RejectedPaths[0].Semantic.WriteAction != "blocked" {
		t.Fatalf("rejected path = %+v, want structured invalid/blocked semantic result", report.RejectedPaths[0])
	}
	if got := readTestFile(t, owner); got != current {
		t.Fatalf("invalid candidate changed overlay owner: %q", got)
	}
}

func TestBackfillLocaleRenameBlocksWholeApply(t *testing.T) {
	current := `{"general":{"title":"Base"}}` + "\n"
	project, runtimeLocale, owner, cursor := newAdditiveLocaleBackfillFixture(t, current, current)
	runFixtureGit(t, project, "mv", "locales/custom.json", "locales/renamed.json")
	commitAsShopifyBot(t, project, "editor locale rename")

	report, err := prepareFixture(Options{Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD", Apply: true})
	if err == nil {
		t.Fatalf("report=%+v error=%v, want locale rename deletion blocker", report, err)
	}
	assertDecision(t, report.RejectedPaths, "locales/custom.json", bucketNoBackfill, "", "candidate_deletion_deferred")
	assertDecision(t, report.AcceptedPaths, "locales/renamed.json", bucketOverlayJSON, "overlays/locales/renamed.json", "shared overlay locale")
	if got := readTestFile(t, owner); got != current {
		t.Fatalf("rename blocker changed existing overlay owner: %q", got)
	}
	if _, err := os.Stat(filepath.Join(project, "overlays", "locales", "renamed.json")); !os.IsNotExist(err) {
		t.Fatalf("rename blocker created a new overlay owner: %v", err)
	}
	if _, err := os.Stat(runtimeLocale); !os.IsNotExist(err) {
		t.Fatalf("fixture runtime locale was not renamed as expected: %v", err)
	}
}

func newAdditiveLocaleBackfillFixture(t *testing.T, baseBody, currentBody string) (project, runtimeLocale, owner, cursor string) {
	t.Helper()
	project = newBackfillFixture(t)
	runFixtureGit(t, project, "checkout", "-B", "source", "base")
	runtimeLocale = filepath.Join(project, "locales", "custom.json")
	owner = filepath.Join(project, "overlays", "locales", "custom.json")
	writeFile(t, filepath.Join(project, "overlays", "patches.json"), `{"version":2,"patches":[]}`+"\n")
	writeFile(t, runtimeLocale, baseBody)
	writeFile(t, owner, currentBody)
	runFixtureGit(t, project, "add", "locales/custom.json", "overlays/locales/custom.json", "overlays/patches.json")
	runFixtureGit(t, project, "commit", "-m", "locale additive owner baseline")
	cursor = fixtureCommit(t, project)
	return project, runtimeLocale, owner, cursor
}

func newBackfillFixture(t *testing.T) string {
	t.Helper()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is required for backfill tests")
	}
	project := testutil.Root(t)
	runFixtureGit(t, project, "init")
	runFixtureGit(t, project, "config", "user.name", "Backfill Test")
	runFixtureGit(t, project, "config", "user.email", "backfill@example.test")
	writeFile(t, filepath.Join(project, "composer.yaml"), storeRegistryYAML())
	writeFile(t, filepath.Join(project, "theme", "config", "settings_schema.json"), `[{"name":"theme_info","theme_name":"Fixture Theme","theme_author":"Fixture Author","theme_version":"7.2.0","theme_documentation_url":"https://example.test","theme_support_url":"https://example.test/support"}]`+"\n")
	writeFile(t, filepath.Join(project, "theme", "layout", "theme.liquid"), "theme\n")
	writeFile(t, filepath.Join(project, "stores", "alpha", "config", "settings_data.json"), `{"current":{}}`+"\n")
	writeFile(t, filepath.Join(project, "stores", "alpha", "templates", "index.json"), `{"sections":{"main":{"type":"hero","settings":{"heading":"Base"}}},"order":["main"]}`+"\n")
	writeFile(t, filepath.Join(project, "config", "settings_schema.json"), `[{"name":"theme_info","theme_name":"Fixture Theme","theme_author":"Fixture Author","theme_version":"7.2.0","theme_documentation_url":"https://example.test","theme_support_url":"https://example.test/support"}]`+"\n")
	writeFile(t, filepath.Join(project, "config", "settings_data.json"), `{"current":{}}`+"\n")
	writeFile(t, filepath.Join(project, "templates", "index.json"), `{"sections":{"main":{"type":"hero","settings":{"heading":"Base"}}},"order":["main"]}`+"\n")
	writeFile(t, filepath.Join(project, "overlays", "manifest.json"), `{"version":2,"id":"backfill-test","includeMode":"all","includes":[],"excludes":[],"stores":["alpha"],"allStores":false}`+"\n")
	writeFile(t, filepath.Join(project, "overlays", "patches.json"), `{"version":1,"patches":[]}`+"\n")
	runFixtureGit(t, project, "add", ".")
	runFixtureGit(t, project, "commit", "-m", "base")
	runFixtureGit(t, project, "tag", "base")
	writeFile(t, filepath.Join(project, "assets", "theme.js"), "console.log('deploy');\n")
	writeFile(t, filepath.Join(project, "assets", "remoteapp.js"), "console.log('remoteapp');\n")
	writeFile(t, filepath.Join(project, "sections", "ops-banner.liquid"), "deploy banner\n")
	writeFile(t, filepath.Join(project, "sections", "external-campaign.liquid"), "remoteapp section\n")
	writeFile(t, filepath.Join(project, "templates", "index.json"), `{"order":["main"],"sections":{"main":{"type":"hero","settings":{"heading":"Deploy"}}}}`+"\n")
	writeFile(t, filepath.Join(project, "README.md"), "deploy branch metadata\n")
	runFixtureGit(t, project, "add", ".")
	runFixtureGit(t, project, "commit", "-m", "deploy")
	runFixtureGit(t, project, "tag", "deploy")
	return project
}

func runFixtureGit(t *testing.T, dir string, args ...string) {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = dir
	out, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("git %v failed: %v\n%s", args, err, string(out))
	}
}

func storeRegistryYAML() string {
	return `version: 2
project: fixture
remote_owned_patterns:
- assets/remote-*
- '**/remoteapp*'
- '**/external-*'
- templates/*.remoteapp*
stores:
  alpha:
    domain: alpha.myshopify.com
`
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

func readTestFile(t *testing.T, path string) string {
	t.Helper()
	body, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	return string(body)
}

func assertDecision(t *testing.T, decisions []PathDecision, sourcePath, bucket, target, reason string) {
	t.Helper()
	for _, decision := range decisions {
		if decision.Path != sourcePath {
			continue
		}
		if decision.TargetBucket != bucket || decision.TargetPath != target || decision.Reason != reason {
			t.Fatalf("decision for %s = bucket %q target %q reason %q, want %q %q %q", sourcePath, decision.TargetBucket, decision.TargetPath, decision.Reason, bucket, target, reason)
		}
		return
	}
	t.Fatalf("missing decision for %s in %+v", sourcePath, decisions)
}

func neutralRemotePolicy(t *testing.T) pathpolicy.Policy {
	t.Helper()
	p, err := pathpolicy.New([]string{"**/*remoteapp*", "**/*external-*"})
	if err != nil {
		t.Fatal(err)
	}
	return p
}
