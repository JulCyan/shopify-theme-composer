package backfillplan

import (
	"bytes"
	"context"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/artifactlineage"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runartifact"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
)

func TestCursorWindowAccumulatesOperationalJSONAndDefersCode(t *testing.T) {
	project := newBackfillFixture(t)
	runFixtureGit(t, project, "checkout", "-B", "source", "base")
	sourceCommit := fixtureCommit(t, project)
	dist := filepath.Join(testutil.Root(t), "dist")
	writeFile(t, filepath.Join(dist, "layout", "theme.liquid"), "artifact v1\n")
	writeFile(t, filepath.Join(dist, "config", "settings_schema.json"), `[{"name":"theme_info","theme_name":"Fixture Theme","theme_author":"Fixture Author","theme_version":"7.2.0"}]`+"\n")
	writeFile(t, filepath.Join(dist, "config", "settings_data.json"), `{"current":{}}`+"\n")
	writeFile(t, filepath.Join(dist, "templates", "index.json"), `{"sections":{"main":{"type":"hero"}},"order":["main"]}`+"\n")
	connected := filepath.Join(testutil.Root(t), "connected")
	runFixtureGit(t, filepath.Dir(connected), "init", connected)
	runFixtureGit(t, connected, "config", "user.name", "Deploy Test")
	runFixtureGit(t, connected, "config", "user.email", "deploy@example.test")
	runFixtureGit(t, connected, "checkout", "-b", "deploy/dev/alpha/default")
	copyThemeFixture(t, dist, connected)
	runFixtureGit(t, connected, "add", ".")
	runFixtureGit(t, connected, "commit", "-m", "initial deploy tree")
	rootHash := fixtureThemeHash(t, dist)
	bootstrap := seedHistoricalBootstrap(t, connected, "alpha", "deploy/dev/alpha/default", sourceCommit, rootHash)
	cursor := bootstrap.MergeCommit

	writeFile(t, filepath.Join(connected, "templates", "index.json"), `{"sections":{"main":{"type":"hero","settings":{"heading":"Editor"}}},"order":["main"]}`+"\n")
	writeFile(t, filepath.Join(connected, "assets", "theme.js"), "console.log('editor');\n")
	runFixtureGit(t, connected, "add", "templates/index.json", "assets/theme.js")
	commitAsShopifyBot(t, connected, "Shopify Bot: editor template change")
	writeFile(t, filepath.Join(connected, "templates", "index.json"), `{"sections":{"main":{"type":"hero","settings":{"heading":"Editor","subheading":"Second bot"}}},"order":["main"]}`+"\n")
	writeFile(t, filepath.Join(connected, "config", "settings_data.json"), `{"current":{"color":"blue"}}`+"\n")
	runFixtureGit(t, connected, "add", "templates/index.json", "config/settings_data.json")
	commitAsShopifyBot(t, connected, "Shopify Bot: accumulated settings change")

	writeFile(t, filepath.Join(dist, "layout", "theme.liquid"), "artifact v2\n")
	rootHash = fixtureThemeHash(t, dist)
	_, err := artifactlineage.Run(context.Background(), artifactlineage.Options{Identity: artifactlineage.Identity{Project: "fixture", ThemeKey: "default", ThemeRoot: "."},
		Store: "alpha", SourceRoot: project, DistRoot: dist, ConnectedRoot: connected,
		ExpectedBranch: "deploy/dev/alpha/default", ExpectedParent: fixtureCommit(t, connected),
		SourceCommit: sourceCommit, ArtifactRootSHA256: rootHash,
	})
	if err != nil {
		t.Fatal(err)
	}

	runFixtureGit(t, project, "fetch", connected, "refs/heads/deploy/dev/alpha/default:refs/remotes/fixture/deploy")
	report, err := prepareFixture(Options{
		Root: project, Store: "alpha", Cursor: cursor, DeployRef: "refs/remotes/fixture/deploy",
	})
	if err != nil {
		t.Fatal(err)
	}
	if report.SourceBranch != "source" || report.SourceCommit != sourceCommit {
		t.Fatalf("source owner = %s@%s, want source@%s", report.SourceBranch, report.SourceCommit, sourceCommit)
	}
	assertDecision(t, report.AcceptedPaths, "templates/index.json", bucketStoreJSON, "stores/alpha/templates/index.json", "store json path")
	assertDecision(t, report.AcceptedPaths, "config/settings_data.json", bucketStoreJSON, "stores/alpha/config/settings_data.json", "store json path")
	assertDecision(t, report.RejectedPaths, "assets/theme.js", bucketNoBackfill, "", "feature_provenance_deferred")
	if !slices.Contains(report.ArtifactExcludedPaths, "layout/theme.liquid") {
		t.Fatalf("artifact excluded paths = %v, want layout/theme.liquid", report.ArtifactExcludedPaths)
	}
	provenance := provenanceForPath(t, report, "templates/index.json")
	if provenance.FirstOperationalBase != cursor || provenance.LatestKind != ChangeKindOperational || len(provenance.Changes) != 2 {
		t.Fatalf("template provenance = %+v", provenance)
	}
}

func TestCursorWindowKeepsBotJSONRetainedByLaterArtifactMerge(t *testing.T) {
	project := newBackfillFixture(t)
	runFixtureGit(t, project, "checkout", "-B", "source", "base")
	sourceCommit := fixtureCommit(t, project)
	dist := filepath.Join(testutil.Root(t), "dist")
	writeFile(t, filepath.Join(dist, "layout", "theme.liquid"), "artifact v1\n")
	writeFile(t, filepath.Join(dist, "config", "settings_schema.json"), `[{"name":"theme_info","theme_name":"Fixture Theme","theme_author":"Fixture Author","theme_version":"7.2.0"}]`+"\n")
	writeFile(t, filepath.Join(dist, "config", "settings_data.json"), `{"current":{}}`+"\n")
	writeFile(t, filepath.Join(dist, "templates", "index.json"), `{
  "sections": {
    "main": {
      "type": "hero",
      "settings": {
        "heading": "Base"
      }
    }
  },
  "order": ["main"]
}`+"\n")
	connected := filepath.Join(testutil.Root(t), "connected")
	runFixtureGit(t, filepath.Dir(connected), "init", connected)
	runFixtureGit(t, connected, "config", "user.name", "Deploy Test")
	runFixtureGit(t, connected, "config", "user.email", "deploy@example.test")
	runFixtureGit(t, connected, "checkout", "-b", "deploy/dev/alpha/default")
	copyThemeFixture(t, dist, connected)
	runFixtureGit(t, connected, "add", ".")
	runFixtureGit(t, connected, "commit", "-m", "initial deploy tree")
	bootstrap := seedHistoricalBootstrap(t, connected, "alpha", "deploy/dev/alpha/default", sourceCommit, fixtureThemeHash(t, dist))

	writeFile(t, filepath.Join(connected, "templates", "index.json"), `{
  "sections": {
    "main": {
      "type": "hero",
      "settings": {
        "heading": "Editor"
      }
    }
  },
  "order": ["main"]
}`+"\n")
	runFixtureGit(t, connected, "add", "templates/index.json")
	commitAsShopifyBot(t, connected, "Update from Shopify for theme fixture")
	writeFile(t, filepath.Join(dist, "templates", "index.json"), `{
  "name": "Source v2",
  "sections": {
    "main": {
      "type": "hero",
      "settings": {
        "heading": "Base"
      }
    }
  },
  "order": ["main"]
}`+"\n")
	merged, err := artifactlineage.Run(context.Background(), artifactlineage.Options{Identity: artifactlineage.Identity{Project: "fixture", ThemeKey: "default", ThemeRoot: "."},
		Store: "alpha", SourceRoot: project, DistRoot: dist, ConnectedRoot: connected,
		ExpectedBranch: "deploy/dev/alpha/default", ExpectedParent: fixtureCommit(t, connected),
		SourceCommit: sourceCommit, ArtifactRootSHA256: fixtureThemeHash(t, dist),
	})
	if err != nil {
		t.Fatal(err)
	}

	window, err := analyzeCursorWindow(context.Background(), connected, "alpha", bootstrap.MergeCommit, merged.DeployCommit)
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Contains(window.OperationalPaths, "templates/index.json") || slices.Contains(window.ArtifactExcludedPaths, "templates/index.json") {
		t.Fatalf("window = %+v, want retained Shopify JSON candidate", window)
	}
	if window.BaseByPath["templates/index.json"] != merged.ArtifactCommit {
		t.Fatalf("semantic base = %s, want artifact %s", window.BaseByPath["templates/index.json"], merged.ArtifactCommit)
	}
	provenance := provenanceForWindowPath(t, window, "templates/index.json")
	if !provenance.RetainedOperational || provenance.SemanticBase != merged.ArtifactCommit {
		t.Fatalf("provenance = %+v, want retained deploy-side delta against artifact", provenance)
	}

	writeFile(t, filepath.Join(connected, "templates", "index.json"), `{
  "name": "Source v2",
  "sections": {
    "main": {
      "type": "hero",
      "settings": {
        "heading": "Editor",
        "subheading": "Second bot"
      }
    }
  },
  "order": ["main"]
}`+"\n")
	runFixtureGit(t, connected, "add", "templates/index.json")
	commitAsShopifyBot(t, connected, "Update from Shopify after artifact merge")
	latestDeploy := fixtureCommit(t, connected)

	window, err = analyzeCursorWindow(context.Background(), connected, "alpha", bootstrap.MergeCommit, latestDeploy)
	if err != nil {
		t.Fatal(err)
	}
	if window.BaseByPath["templates/index.json"] != merged.ArtifactCommit {
		t.Fatalf("semantic base after second bot = %s, want artifact %s", window.BaseByPath["templates/index.json"], merged.ArtifactCommit)
	}
	provenance = provenanceForWindowPath(t, window, "templates/index.json")
	if !provenance.RetainedOperational || provenance.SemanticBase != merged.ArtifactCommit || provenance.LatestKind != ChangeKindOperational {
		t.Fatalf("provenance after second bot = %+v, want accumulated bot delta against artifact", provenance)
	}
}

func TestCursorWindowResetsBotJSONAbsorbedByTreeInvariantArtifactMerge(t *testing.T) {
	project := newBackfillFixture(t)
	runFixtureGit(t, project, "checkout", "-B", "source", "base")
	sourceCommit := fixtureCommit(t, project)
	dist := filepath.Join(testutil.Root(t), "dist")
	writeFile(t, filepath.Join(dist, "layout", "theme.liquid"), "artifact v1\n")
	writeFile(t, filepath.Join(dist, "config", "settings_schema.json"), `[{"name":"theme_info","theme_name":"Fixture Theme","theme_author":"Fixture Author","theme_version":"7.2.0"}]`+"\n")
	writeFile(t, filepath.Join(dist, "config", "settings_data.json"), `{"current":{}}`+"\n")
	baseTemplate := `{"sections":{"main":{"type":"hero","settings":{"heading":"Base"}}},"order":["main"]}` + "\n"
	editorTemplate := `{"sections":{"main":{"type":"hero","settings":{"heading":"Editor"}}},"order":["main"]}` + "\n"
	writeFile(t, filepath.Join(dist, "templates", "index.json"), baseTemplate)
	connected := filepath.Join(testutil.Root(t), "connected")
	runFixtureGit(t, filepath.Dir(connected), "init", connected)
	runFixtureGit(t, connected, "config", "user.name", "Deploy Test")
	runFixtureGit(t, connected, "config", "user.email", "deploy@example.test")
	runFixtureGit(t, connected, "checkout", "-b", "deploy/dev/alpha/default")
	copyThemeFixture(t, dist, connected)
	runFixtureGit(t, connected, "add", ".")
	runFixtureGit(t, connected, "commit", "-m", "initial deploy tree")
	bootstrap := seedHistoricalBootstrap(t, connected, "alpha", "deploy/dev/alpha/default", sourceCommit, fixtureThemeHash(t, dist))

	writeFile(t, filepath.Join(connected, "templates", "index.json"), editorTemplate)
	runFixtureGit(t, connected, "add", "templates/index.json")
	commitAsShopifyBot(t, connected, "Update from Shopify before source absorption")
	botTree := strings.TrimSpace(mustRunGit(t, connected, "rev-parse", "HEAD^{tree}"))
	writeFile(t, filepath.Join(dist, "templates", "index.json"), editorTemplate)
	merged, err := artifactlineage.Run(context.Background(), artifactlineage.Options{Identity: artifactlineage.Identity{Project: "fixture", ThemeKey: "default", ThemeRoot: "."},
		Store: "alpha", SourceRoot: project, DistRoot: dist, ConnectedRoot: connected,
		ExpectedBranch: "deploy/dev/alpha/default", ExpectedParent: fixtureCommit(t, connected),
		SourceCommit: sourceCommit, ArtifactRootSHA256: fixtureThemeHash(t, dist),
	})
	if err != nil {
		t.Fatal(err)
	}
	if got := strings.TrimSpace(mustRunGit(t, connected, "rev-parse", merged.DeployCommit+"^{tree}")); got != botTree {
		t.Fatalf("merge tree = %s, want tree-invariant %s", got, botTree)
	}

	window, err := analyzeCursorWindow(context.Background(), connected, "alpha", bootstrap.MergeCommit, merged.DeployCommit)
	if err != nil {
		t.Fatal(err)
	}
	if slices.Contains(window.OperationalPaths, "templates/index.json") || !slices.Contains(window.ArtifactExcludedPaths, "templates/index.json") {
		t.Fatalf("window = %+v, want absorbed Bot JSON reset by artifact boundary", window)
	}
	provenance := provenanceForWindowPath(t, window, "templates/index.json")
	if provenance.LatestKind != ChangeKindArtifact || provenance.RetainedOperational {
		t.Fatalf("provenance = %+v, want final artifact reset", provenance)
	}
}

func TestCursorWindowDefersUnknownRoutineJSONCommit(t *testing.T) {
	project := newBackfillFixture(t)
	runFixtureGit(t, project, "checkout", "-B", "source", "base")
	cursor := fixtureCommit(t, project)
	writeFile(t, filepath.Join(project, "templates", "index.json"), `{"sections":{"main":{"type":"hero","settings":{"heading":"Human"}}},"order":["main"]}`+"\n")
	runFixtureGit(t, project, "add", "templates/index.json")
	runFixtureGit(t, project, "commit", "-m", "human deploy edit")

	report, err := prepareFixture(Options{Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD"})
	if err != nil {
		t.Fatal(err)
	}
	assertDecision(t, report.RejectedPaths, "templates/index.json", bucketNoBackfill, "", "unknown_provenance_deferred")
	provenance := provenanceForPath(t, report, "templates/index.json")
	if provenance.LatestKind != ChangeKindUnknown {
		t.Fatalf("provenance = %+v, want unknown commit identity", provenance)
	}
}

func TestCursorWindowPreservesMultipleBotCommitDeltasFromNativePullMergeSecondParent(t *testing.T) {
	project := newBackfillFixture(t)
	runFixtureGit(t, project, "checkout", "-B", "source", "base")
	cursor := fixtureCommit(t, project)

	runFixtureGit(t, project, "checkout", "-b", "remote-shopify", cursor)
	writeFile(t, filepath.Join(project, "templates", "index.json"), `{"sections":{"main":{"type":"hero","settings":{"heading":"Remote bot"}}},"order":["main"]}`+"\n")
	runFixtureGit(t, project, "add", "templates/index.json")
	commitAsShopifyBot(t, project, "Update template from Shopify for theme pull merge")
	firstBot := fixtureCommit(t, project)
	writeFile(t, filepath.Join(project, "config", "settings_data.json"), `{"current":{"color":"remote bot"}}`+"\n")
	runFixtureGit(t, project, "add", "config/settings_data.json")
	commitAsShopifyBot(t, project, "Update settings from Shopify for theme pull merge")
	secondBot := fixtureCommit(t, project)
	runFixtureGit(t, project, "checkout", "source")
	writeFile(t, filepath.Join(project, "layout", "local-only.liquid"), "local pending deploy\n")
	runFixtureGit(t, project, "add", "layout/local-only.liquid")
	runFixtureGit(t, project, "commit", "-m", "local pending deploy commit")
	runFixtureGit(t, project, "merge", "--no-ff", "--no-edit", "remote-shopify")
	pullMerge := fixtureCommit(t, project)

	report, err := prepareFixture(Options{Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD"})
	if err != nil {
		t.Fatal(err)
	}
	assertDecision(t, report.AcceptedPaths, "templates/index.json", bucketStoreJSON, "stores/alpha/templates/index.json", "store json path")
	assertDecision(t, report.AcceptedPaths, "config/settings_data.json", bucketStoreJSON, "stores/alpha/config/settings_data.json", "store json path")
	assertDecision(t, report.RejectedPaths, "layout/local-only.liquid", bucketNoBackfill, "", "unknown_provenance_deferred")
	templateProvenance := provenanceForPath(t, report, "templates/index.json")
	if templateProvenance.LatestKind != ChangeKindOperational || !slices.Equal(templateProvenance.Changes, []CommitChange{{
		Commit: firstBot, Parent: cursor, Kind: ChangeKindOperational,
	}}) {
		t.Fatalf("template pull-merge provenance = %+v, want exact first bot delta and no outer merge %s", templateProvenance, pullMerge)
	}
	settingsProvenance := provenanceForPath(t, report, "config/settings_data.json")
	if settingsProvenance.LatestKind != ChangeKindOperational || !slices.Equal(settingsProvenance.Changes, []CommitChange{{
		Commit: secondBot, Parent: firstBot, Kind: ChangeKindOperational,
	}}) {
		t.Fatalf("settings pull-merge provenance = %+v, want exact second bot delta and no outer merge %s", settingsProvenance, pullMerge)
	}
}

func TestCursorWindowDefersBotMergeWithManualTreeChange(t *testing.T) {
	project := newBackfillFixture(t)
	runFixtureGit(t, project, "checkout", "-B", "source", "base")
	cursor := fixtureCommit(t, project)

	runFixtureGit(t, project, "checkout", "-b", "remote-shopify", cursor)
	writeFile(t, filepath.Join(project, "templates", "index.json"), `{"sections":{"main":{"type":"hero","settings":{"heading":"Remote bot"}}},"order":["main"]}`+"\n")
	runFixtureGit(t, project, "add", "templates/index.json")
	commitAsShopifyBot(t, project, "Update from Shopify for manually changed merge")
	runFixtureGit(t, project, "checkout", "source")
	writeFile(t, filepath.Join(project, "layout", "local-only.liquid"), "local pending deploy\n")
	runFixtureGit(t, project, "add", "layout/local-only.liquid")
	runFixtureGit(t, project, "commit", "-m", "local pending deploy commit")
	runFixtureGit(t, project, "merge", "--no-ff", "--no-commit", "remote-shopify")
	writeFile(t, filepath.Join(project, "templates", "index.json"), `{"sections":{"main":{"type":"hero","settings":{"heading":"Manual merge tree"}}},"order":["main"]}`+"\n")
	runFixtureGit(t, project, "add", "templates/index.json")
	commitAsShopifyBot(t, project, "manual merge result with bot identity")

	report, err := prepareFixture(Options{Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD"})
	if err != nil {
		t.Fatal(err)
	}
	assertDecision(t, report.RejectedPaths, "templates/index.json", bucketNoBackfill, "", "unknown_provenance_deferred")
}

func TestCursorWindowRejectsCursorOutsideDeployFirstParentChain(t *testing.T) {
	project := newBackfillFixture(t)
	runFixtureGit(t, project, "checkout", "-B", "source", "base")
	sourceCommit := fixtureCommit(t, project)

	dist := filepath.Join(testutil.Root(t), "dist")
	writeFile(t, filepath.Join(dist, "layout", "theme.liquid"), "artifact v1\n")
	writeFile(t, filepath.Join(dist, "config", "settings_schema.json"), `[{"name":"theme_info","theme_name":"Fixture Theme","theme_author":"Fixture Author","theme_version":"7.2.0"}]`+"\n")
	writeFile(t, filepath.Join(dist, "config", "settings_data.json"), `{"current":{}}`+"\n")
	writeFile(t, filepath.Join(dist, "templates", "index.json"), `{"sections":{"main":{"type":"hero"}},"order":["main"]}`+"\n")
	connected := filepath.Join(testutil.Root(t), "connected")
	runFixtureGit(t, filepath.Dir(connected), "init", connected)
	runFixtureGit(t, connected, "config", "user.name", "Deploy Test")
	runFixtureGit(t, connected, "config", "user.email", "deploy@example.test")
	runFixtureGit(t, connected, "checkout", "-b", "deploy/dev/alpha/default")
	copyThemeFixture(t, dist, connected)
	runFixtureGit(t, connected, "add", ".")
	runFixtureGit(t, connected, "commit", "-m", "initial deploy tree")
	bootstrap := seedHistoricalBootstrap(t, connected, "alpha", "deploy/dev/alpha/default", sourceCommit, fixtureThemeHash(t, dist))

	t.Run("artifact second parent", func(t *testing.T) {
		_, err := analyzeCursorWindow(context.Background(), connected, "alpha", bootstrap.ArtifactCommit, bootstrap.MergeCommit)
		if err == nil || !strings.Contains(err.Error(), "first-parent chain") {
			t.Fatalf("error = %v, want cursor first-parent rejection", err)
		}
	})

	runFixtureGit(t, connected, "checkout", "-b", "remote-shopify", bootstrap.MergeCommit)
	writeFile(t, filepath.Join(connected, "templates", "index.json"), `{"sections":{"main":{"type":"hero","settings":{"heading":"Remote bot"}}},"order":["main"]}`+"\n")
	runFixtureGit(t, connected, "add", "templates/index.json")
	commitAsShopifyBot(t, connected, "Update from Shopify for cursor validation")
	remoteBot := fixtureCommit(t, connected)
	runFixtureGit(t, connected, "checkout", "deploy/dev/alpha/default")
	runFixtureGit(t, connected, "merge", "--no-ff", "--no-edit", "remote-shopify")
	deployMerge := fixtureCommit(t, connected)

	t.Run("native pull second parent", func(t *testing.T) {
		_, err := analyzeCursorWindow(context.Background(), connected, "alpha", remoteBot, deployMerge)
		if err == nil || !strings.Contains(err.Error(), "first-parent chain") {
			t.Fatalf("error = %v, want cursor first-parent rejection", err)
		}
	})
}

func TestCursorBackfillRenameReportsDeletionAndBlocksWholeApply(t *testing.T) {
	project := newBackfillFixture(t)
	runFixtureGit(t, project, "checkout", "-B", "source", "base")
	oldDeployPath := filepath.Join(project, "templates", "old.json")
	oldOwnerPath := filepath.Join(project, "stores", "alpha", "templates", "old.json")
	newOwnerPath := filepath.Join(project, "stores", "alpha", "templates", "new.json")
	body := `{"sections":{"main":{"type":"hero"}},"order":["main"]}` + "\n"
	writeFile(t, oldDeployPath, body)
	writeFile(t, oldOwnerPath, body)
	runFixtureGit(t, project, "add", "templates/old.json", "stores/alpha/templates/old.json")
	runFixtureGit(t, project, "commit", "-m", "source owner before Shopify rename")
	cursor := fixtureCommit(t, project)

	runFixtureGit(t, project, "mv", "templates/old.json", "templates/new.json")
	commitAsShopifyBot(t, project, "Rename template in Shopify")

	report, err := prepareFixture(Options{
		Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD",
	})
	if err != nil {
		t.Fatal(err)
	}
	assertDecision(t, report.RejectedPaths, "templates/old.json", bucketNoBackfill, "", "candidate_deletion_deferred")
	assertDecision(t, report.AcceptedPaths, "templates/new.json", bucketStoreJSON, "stores/alpha/templates/new.json", "store json path")

	report, err = prepareFixture(Options{
		Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD", Apply: true,
	})
	if err == nil || !strings.Contains(err.Error(), "cannot apply candidate deletion") {
		t.Fatalf("report=%+v error=%v, want candidate deletion apply blocker", report, err)
	}
	if got, readErr := os.ReadFile(oldOwnerPath); readErr != nil || string(got) != body {
		t.Fatalf("old source owner changed: body=%q error=%v", got, readErr)
	}
	if _, statErr := os.Stat(newOwnerPath); !os.IsNotExist(statErr) {
		t.Fatalf("rename blocker wrote new source owner path, stat error=%v", statErr)
	}
}

func TestCursorBackfillDeferredLocaleDoesNotRequireCleanSourceGovernance(t *testing.T) {
	project := newBackfillFixture(t)
	runFixtureGit(t, project, "checkout", "-B", "source", "base")
	cursor := fixtureCommit(t, project)
	writeFile(t, filepath.Join(project, "locales", "en.default.json"), `{"general":{"title":"Unknown provenance"}}`+"\n")
	runFixtureGit(t, project, "add", "locales/en.default.json")
	runFixtureGit(t, project, "commit", "-m", "human locale edit")
	writeFile(t, filepath.Join(project, "theme", "layout", "theme.liquid"), "unrelated dirty source change\n")
	runtimeRun, err := runartifact.New(runartifact.Options{
		Root: project, Capability: "backfill-plan", StoreID: "alpha", RunID: "deferred-locale-dirty-source", SourceCommit: fixtureCommit(t, project),
	})
	if err != nil {
		t.Fatal(err)
	}

	report, err := prepareFixture(Options{
		Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD", Runtime: runtimeRun,
	})
	if err != nil {
		t.Fatalf("deferred locale should remain reportable with dirty source: %v", err)
	}
	assertDecision(t, report.RejectedPaths, "locales/en.default.json", bucketNoBackfill, "", "unknown_provenance_deferred")
	if len(report.AcceptedPaths) != 0 {
		t.Fatalf("accepted paths = %+v, want deferred locale only", report.AcceptedPaths)
	}
}

func TestCursorBackfillUnknownRoutineJSONBlocksWholeApply(t *testing.T) {
	project := newBackfillFixture(t)
	runFixtureGit(t, project, "checkout", "-B", "source", "base")
	cursor := fixtureCommit(t, project)
	templateOwner := filepath.Join(project, "stores", "alpha", "templates", "index.json")
	settingsOwner := filepath.Join(project, "stores", "alpha", "config", "settings_data.json")
	templateBefore, err := os.ReadFile(templateOwner)
	if err != nil {
		t.Fatal(err)
	}
	settingsBefore, err := os.ReadFile(settingsOwner)
	if err != nil {
		t.Fatal(err)
	}

	writeFile(t, filepath.Join(project, "templates", "index.json"), `{"sections":{"main":{"type":"hero","settings":{"heading":"Trusted bot"}}},"order":["main"]}`+"\n")
	runFixtureGit(t, project, "add", "templates/index.json")
	commitAsShopifyBot(t, project, "trusted template update")
	writeFile(t, filepath.Join(project, "config", "settings_data.json"), `{"current":{"color":"unknown"}}`+"\n")
	runFixtureGit(t, project, "add", "config/settings_data.json")
	runFixtureGit(t, project, "commit", "-m", "unknown settings update")

	report, err := prepareFixture(Options{
		Root: project, Store: "alpha", Cursor: cursor, DeployRef: "HEAD", Apply: true,
	})
	if err == nil || !strings.Contains(err.Error(), "unknown provenance routine JSON") {
		t.Fatalf("report=%+v error=%v, want unknown routine JSON batch blocker", report, err)
	}
	assertDecision(t, report.RejectedPaths, "config/settings_data.json", bucketNoBackfill, "", "unknown_provenance_deferred")
	if got, readErr := os.ReadFile(templateOwner); readErr != nil || !bytes.Equal(got, templateBefore) {
		t.Fatalf("trusted candidate was partially applied: body=%q error=%v", got, readErr)
	}
	if got, readErr := os.ReadFile(settingsOwner); readErr != nil || !bytes.Equal(got, settingsBefore) {
		t.Fatalf("unknown owner changed: body=%q error=%v", got, readErr)
	}
}

func TestCursorBackfillClassificationKeepsOnlyRoutineStoreJSON(t *testing.T) {
	cases := []struct {
		path, status, bucket, target, reason string
	}{
		{"config/settings_data.json", statusAccepted, bucketStoreJSON, "stores/alpha/config/settings_data.json", "store json path"},
		{"sections/header-group.json", statusAccepted, bucketStoreJSON, "stores/alpha/sections/header-group.json", "store json path"},
		{"templates/product.json", statusAccepted, bucketStoreJSON, "stores/alpha/templates/product.json", "store json path"},
		{"locales/en.default.json", statusAccepted, "overlay_json", "overlays/locales/en.default.json", "shared overlay locale"},
		{"locales/remoteapp-runtime.json", statusRejected, bucketNoBackfill, "", "remote_owned_preserve"},
		{"locales/external-runtime.json", statusRejected, bucketNoBackfill, "", "remote_owned_preserve"},
		{"sections/main-product.liquid", statusRejected, bucketNoBackfill, "", "feature_provenance_deferred"},
		{"assets/theme.js", statusRejected, bucketNoBackfill, "", "feature_provenance_deferred"},
		{"config/settings_schema.json", statusRejected, bucketNoBackfill, "", "feature_provenance_deferred"},
		{"templates/product.external-runtime.json", statusRejected, bucketNoBackfill, "", "remote_owned_preserve"},
	}
	for _, test := range cases {
		t.Run(test.path, func(t *testing.T) {
			got := ClassifyPath(test.path, "stores/alpha", neutralRemotePolicy(t))
			if got.Status != test.status || got.TargetBucket != test.bucket || got.TargetPath != test.target || got.Reason != test.reason {
				t.Fatalf("classification = %+v, want status=%s bucket=%s target=%s reason=%s", got, test.status, test.bucket, test.target, test.reason)
			}
		})
	}
}

func copyThemeFixture(t *testing.T, source, target string) {
	t.Helper()
	for _, relative := range []string{"layout/theme.liquid", "config/settings_schema.json", "config/settings_data.json", "templates/index.json"} {
		body, err := os.ReadFile(filepath.Join(source, filepath.FromSlash(relative)))
		if err != nil {
			t.Fatal(err)
		}
		writeFile(t, filepath.Join(target, filepath.FromSlash(relative)), string(body))
	}
}

func fixtureCommit(t *testing.T, root string) string {
	t.Helper()
	out, err := runGit(root, "rev-parse", "HEAD")
	if err != nil {
		t.Fatal(err)
	}
	return strings.TrimSpace(out)
}

func mustRunGit(t *testing.T, root string, args ...string) string {
	t.Helper()
	out, err := runGit(root, args...)
	if err != nil {
		t.Fatal(err)
	}
	return out
}

func fixtureThemeHash(t *testing.T, root string) string {
	t.Helper()
	inspection, err := overlay.InspectThemeTree(root)
	if err != nil {
		t.Fatal(err)
	}
	return inspection.SHA256
}

type historicalBootstrap struct {
	ArtifactCommit string
	MergeCommit    string
}

// seedHistoricalBootstrap creates an immutable v1 fixture only. Production no longer
// exposes a bootstrap path; existing Bootstrap:true history must remain readable.
func seedHistoricalBootstrap(t *testing.T, connectedRoot, store, branch, sourceCommit, rootSHA string) historicalBootstrap {
	t.Helper()
	tree, err := runGit(connectedRoot, "rev-parse", "HEAD^{tree}")
	if err != nil {
		t.Fatal(err)
	}
	artifactMessage := fmt.Sprintf("build(artifact): materialize %s theme\n\nComposer-Artifact-Lineage-Version: 2\nComposer-Artifact-Project: fixture\nComposer-Artifact-Theme: default\nComposer-Artifact-Theme-Root: .\nComposer-Artifact-Store: %s\nComposer-Artifact-Source: %s\nComposer-Artifact-Root-SHA256: %s\n", store, store, sourceCommit, rootSHA)
	artifactCommit, err := runGit(connectedRoot, "commit-tree", strings.TrimSpace(tree), "-m", artifactMessage)
	if err != nil {
		t.Fatal(err)
	}
	artifactCommit = strings.TrimSpace(artifactCommit)
	mergeMessage := fmt.Sprintf("chore(deploy): merge %s artifact lineage\n\nComposer-Deploy-Lineage-Version: 2\nComposer-Deploy-Lineage-Project: fixture\nComposer-Deploy-Lineage-Theme: default\nComposer-Deploy-Lineage-Theme-Root: .\nComposer-Deploy-Lineage-Store: %s\nComposer-Deploy-Lineage-Branch: %s\nComposer-Deploy-Lineage-Artifact: %s\nComposer-Deploy-Lineage-Artifact-Root-SHA256: %s\nComposer-Deploy-Lineage-Source: %s\nComposer-Deploy-Lineage-Bootstrap: true\n", store, store, branch, artifactCommit, rootSHA, sourceCommit)
	runFixtureGit(t, connectedRoot, "merge", "--allow-unrelated-histories", "-s", "ours", "--no-ff", "--no-edit", "-m", mergeMessage, artifactCommit)
	return historicalBootstrap{ArtifactCommit: artifactCommit, MergeCommit: fixtureCommit(t, connectedRoot)}
}

func provenanceForPath(t *testing.T, report Report, target string) PathProvenance {
	t.Helper()
	for _, item := range report.PathProvenance {
		if item.Path == target {
			return item
		}
	}
	t.Fatalf("path provenance missing for %s: %+v", target, report.PathProvenance)
	return PathProvenance{}
}

func provenanceForWindowPath(t *testing.T, window cursorWindow, target string) PathProvenance {
	t.Helper()
	for _, item := range window.Provenance {
		if item.Path == target {
			return item
		}
	}
	t.Fatalf("path provenance missing for %s: %+v", target, window.Provenance)
	return PathProvenance{}
}

func commitAsShopifyBot(t *testing.T, root, message string) {
	t.Helper()
	runFixtureGit(t, root,
		"-c", "user.name=shopify[bot]",
		"-c", "user.email=79544226+shopify[bot]@users.noreply.github.com",
		"commit", "-m", message,
	)
}
