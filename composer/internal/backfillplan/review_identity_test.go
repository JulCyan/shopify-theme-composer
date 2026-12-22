package backfillplan

import (
	"context"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/artifactlineage"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
)

func TestCursorRejectsForeignLineageAtOrBeforeCursor(t *testing.T) {
	for _, kind := range []string{"store", "theme"} {
		for _, atCursor := range []bool{true, false} {
			name := kind + "/ancestor"
			if atCursor {
				name = kind + "/cursor"
			}
			t.Run(name, func(t *testing.T) {
				connected, dist := testutil.Root(t), testutil.Root(t)
				for _, root := range []string{connected, dist} {
					writeFile(t, filepath.Join(root, "templates/index.json"), `{"value":1}`)
				}
				runFixtureGit(t, connected, "init", "-b", "receiver")
				runFixtureGit(t, connected, "config", "user.name", "Fixture")
				runFixtureGit(t, connected, "config", "user.email", "fixture@example.test")
				runFixtureGit(t, connected, "add", ".")
				runFixtureGit(t, connected, "commit", "-m", "baseline")
				initial := fixtureCommit(t, connected)
				identity := artifactlineage.Identity{Project: "fixture", ThemeKey: "default", ThemeRoot: "."}
				wanted := identity
				store := "alpha"
				if kind == "store" {
					store = "beta"
				} else {
					identity.ThemeKey = "secondary"
				}
				report, err := artifactlineage.Bootstrap(context.Background(), artifactlineage.Options{Identity: identity, Store: store, SourceRoot: connected, DistRoot: dist, ConnectedRoot: connected, ExpectedBranch: "receiver", ExpectedParent: initial, SourceCommit: initial, ArtifactRootSHA256: fixtureThemeHash(t, dist)})
				if err != nil {
					t.Fatal(err)
				}
				cursor := report.DeployCommit
				if !atCursor {
					writeFile(t, filepath.Join(connected, "templates/index.json"), `{"value":2}`)
					runFixtureGit(t, connected, "add", ".")
					commitAsShopifyBot(t, connected, "editor intermediate")
					cursor = fixtureCommit(t, connected)
				}
				writeFile(t, filepath.Join(connected, "templates/index.json"), `{"value":3}`)
				runFixtureGit(t, connected, "add", ".")
				commitAsShopifyBot(t, connected, "editor update")
				_, err = analyzeCursorWindow(context.Background(), connected, "alpha", cursor, fixtureCommit(t, connected), wanted)
				if err == nil || (!strings.Contains(err.Error(), "lineage") && !strings.Contains(err.Error(), "another")) {
					t.Fatalf("foreign %s accepted: %v", kind, err)
				}
			})
		}
	}
}

func TestPrepareRejectsInspectionFromAnotherLocalProject(t *testing.T) {
	local, foreign := newBackfillFixture(t), newBackfillFixture(t)
	cfg, err := project.LoadView(foreign)
	if err != nil {
		t.Fatal(err)
	}
	store, _ := cfg.Store("alpha")
	inspection, err := overlay.Inspect(context.Background(), overlay.InspectOptions{Context: cfg.Context, Store: "alpha", Purpose: overlay.PurposeBuild, RemoteOwnedPatterns: store.RemotePolicy.Patterns()})
	if err != nil {
		t.Fatal(err)
	}
	if inspection.PreflightStatus() != overlay.PreflightReady {
		t.Fatalf("inspection=%+v", inspection.Report())
	}
	_, err = Prepare(Options{Root: local, Store: "alpha", Cursor: "HEAD", DeployRef: "HEAD", CurrentInspection: &inspection})
	if err == nil || !strings.Contains(err.Error(), "materialization") {
		t.Fatalf("foreign local inspection accepted: %v", err)
	}
}
