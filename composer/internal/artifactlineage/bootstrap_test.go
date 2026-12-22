package artifactlineage

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
)

func TestBootstrapNativeLineagePreservesExistingReceiver(t *testing.T) {
	f := newFixture(t)
	body, err := os.ReadFile(filepath.Join(f.connected, "config/settings_data.json"))
	if err != nil {
		t.Fatal(err)
	}
	f.writeDist(t, "config/settings_data.json", body)
	before := f.git(t, "rev-parse", "HEAD")
	tree := f.git(t, "rev-parse", "HEAD^{tree}")
	opts := Options{Identity: fixtureIdentity, Store: "alpha", SourceRoot: f.connected, DistRoot: f.dist, ConnectedRoot: f.connected, ExpectedBranch: fixtureBranch, ExpectedParent: before, SourceCommit: before, ArtifactRootSHA256: f.inspectDist(t).SHA256}
	result, err := Bootstrap(context.Background(), opts)
	if err != nil {
		t.Fatal(err)
	}
	if !result.Bootstrap || f.git(t, "rev-parse", "HEAD^{tree}") != tree {
		t.Fatalf("bootstrap changed receiver: %+v", result)
	}
	parents, err := commitParents(context.Background(), f.connected, result.DeployCommit)
	if err != nil {
		t.Fatal(err)
	}
	if len(parents) != 2 || parents[0] != before || parents[1] != result.ArtifactCommit {
		t.Fatalf("native parents: %v", parents)
	}
	opts.ExpectedParent = result.DeployCommit
	if _, err := Bootstrap(context.Background(), opts); err == nil {
		t.Fatal("duplicate bootstrap succeeded")
	}
	f.writeDist(t, "layout/theme.liquid", []byte("<main>changed</main>\n"))
	opts.ArtifactRootSHA256 = f.inspectDist(t).SHA256
	if _, err := Run(context.Background(), opts); err != nil {
		t.Fatalf("first normal deployment after bootstrap: %v", err)
	}
}

func TestBootstrapFirstConsumerOnUnbornBranch(t *testing.T) {
	source := newFixture(t)
	receiver := filepath.Join(testutil.Root(t), "receiver")
	if err := os.Mkdir(receiver, 0755); err != nil {
		t.Fatal(err)
	}
	f := fixture{connected: receiver, dist: source.dist}
	f.git(t, "init", "-b", fixtureBranch)
	f.git(t, "config", "user.name", "Fixture Consumer")
	f.git(t, "config", "user.email", "consumer@example.test")
	result, err := Bootstrap(context.Background(), Options{Identity: fixtureIdentity, Store: "alpha", SourceRoot: source.connected, DistRoot: source.dist, ConnectedRoot: receiver, ExpectedBranch: fixtureBranch, SourceCommit: source.git(t, "rev-parse", "HEAD"), ArtifactRootSHA256: source.inspectDist(t).SHA256})
	if err != nil {
		t.Fatal(err)
	}
	if result.InitialCommit == "" || result.ParentCommit != result.InitialCommit {
		t.Fatalf("missing initial receiver commit: %+v", result)
	}
	parents, err := commitParents(context.Background(), receiver, result.InitialCommit)
	if err != nil || len(parents) != 0 {
		t.Fatalf("receiver root unexpectedly inherited source: %v %v", parents, err)
	}
	lineage, ok, err := InspectDeployMerge(context.Background(), receiver, result.DeployCommit)
	if err != nil || !ok || !lineage.Bootstrap {
		t.Fatalf("bootstrap lineage: %+v %v", lineage, err)
	}
	if got := f.git(t, "status", "--porcelain"); got != "" {
		t.Fatalf("receiver dirty: %s", got)
	}
}

func TestBootstrapRejectsMismatchedBaselineBeforeMutation(t *testing.T) {
	f := newFixture(t)
	before := f.git(t, "rev-parse", "HEAD")
	_, err := Bootstrap(context.Background(), Options{Identity: fixtureIdentity, Store: "alpha", SourceRoot: f.connected, DistRoot: f.dist, ConnectedRoot: f.connected, ExpectedBranch: fixtureBranch, ExpectedParent: before, SourceCommit: before, ArtifactRootSHA256: f.inspectDist(t).SHA256})
	if err == nil {
		t.Fatal("mismatched baseline bootstrapped")
	}
	if f.git(t, "rev-parse", "HEAD") != before || f.git(t, "status", "--porcelain") != "" {
		t.Fatal("mismatch mutated receiver")
	}
}

func TestBootstrapPreservesRemoteOwnedFiles(t *testing.T) {
	f := newFixture(t)
	body, err := os.ReadFile(filepath.Join(f.connected, "config/settings_data.json"))
	if err != nil {
		t.Fatal(err)
	}
	f.writeDist(t, "config/settings_data.json", body)
	f.writeConnected(t, "assets/remote-data.js", []byte("remote owned bytes\n"))
	f.git(t, "add", ".")
	f.git(t, "commit", "-m", "remote fixture")
	before := f.git(t, "rev-parse", "HEAD")
	opts := Options{Identity: fixtureIdentity, Store: "alpha", SourceRoot: f.connected, DistRoot: f.dist, ConnectedRoot: f.connected, ExpectedBranch: fixtureBranch, ExpectedParent: before, SourceCommit: before, ArtifactRootSHA256: f.inspectDist(t).SHA256, RemoteOwnedPatterns: []string{"assets/remote-*"}}
	report, err := Bootstrap(context.Background(), opts)
	if err != nil {
		t.Fatal(err)
	}
	opts.ExpectedParent = report.DeployCommit
	f.writeDist(t, "layout/theme.liquid", []byte("<main>update</main>"))
	opts.ArtifactRootSHA256 = f.inspectDist(t).SHA256
	if _, err := Run(context.Background(), opts); err != nil {
		t.Fatal(err)
	}
	if body, err := os.ReadFile(filepath.Join(f.connected, "assets/remote-data.js")); err != nil || string(body) != "remote owned bytes\n" {
		t.Fatalf("remote owner changed: %q %v", body, err)
	}
}

func TestBootstrapPreservesFailedHookRecovery(t *testing.T) {
	f := newFixture(t)
	body, err := os.ReadFile(filepath.Join(f.connected, "config/settings_data.json"))
	if err != nil {
		t.Fatal(err)
	}
	f.writeDist(t, "config/settings_data.json", body)
	hook := filepath.Join(f.connected, ".git/hooks/pre-commit")
	if err := os.WriteFile(hook, []byte("#!/bin/sh\nexit 1\n"), 0755); err != nil {
		t.Fatal(err)
	}
	before := f.git(t, "rev-parse", "HEAD")
	report, err := Bootstrap(context.Background(), Options{Identity: fixtureIdentity, Store: "alpha", SourceRoot: f.connected, DistRoot: f.dist, ConnectedRoot: f.connected, ExpectedBranch: fixtureBranch, ExpectedParent: before, SourceCommit: before, ArtifactRootSHA256: f.inspectDist(t).SHA256})
	if err == nil {
		t.Fatal("hook rejection was bypassed")
	}
	if f.git(t, "rev-parse", "HEAD") != before || len(report.ContinueCommand) == 0 || len(report.AbortCommand) == 0 {
		t.Fatalf("recovery missing: %+v", report)
	}
	if f.git(t, "rev-parse", "MERGE_HEAD") != report.ArtifactCommit {
		t.Fatal("merge recovery state was removed")
	}
}

func TestImmutableLineageIgnoresGitReplaceObjects(t *testing.T) {
	f := newFixture(t)
	body, err := os.ReadFile(filepath.Join(f.connected, "config/settings_data.json"))
	if err != nil {
		t.Fatal(err)
	}
	f.writeDist(t, "config/settings_data.json", body)
	before := f.git(t, "rev-parse", "HEAD")
	result, err := Bootstrap(context.Background(), Options{Identity: fixtureIdentity, Store: "alpha", SourceRoot: f.connected, DistRoot: f.dist, ConnectedRoot: f.connected, ExpectedBranch: fixtureBranch, ExpectedParent: before, SourceCommit: before, ArtifactRootSHA256: f.inspectDist(t).SHA256})
	if err != nil {
		t.Fatal(err)
	}
	f.git(t, "replace", result.ArtifactCommit, before)
	if _, ok, err := InspectArtifact(context.Background(), f.connected, result.ArtifactCommit); err != nil || !ok {
		t.Fatalf("replace changed immutable artifact: declared=%t err=%v", ok, err)
	}
	f.git(t, "replace", "--graft", result.DeployCommit, before)
	lineage, ok, err := InspectDeployMerge(context.Background(), f.connected, result.DeployCommit)
	if err != nil || !ok || lineage.Artifact.Commit != result.ArtifactCommit {
		t.Fatalf("replace changed immutable parents: %+v declared=%t err=%v", lineage, ok, err)
	}
}

func TestBootstrapUnbornRejectsStagedModeMismatch(t *testing.T) {
	source := newFixture(t)
	if err := os.Chmod(filepath.Join(source.dist, "layout/theme.liquid"), 0755); err != nil {
		t.Fatal(err)
	}
	receiver := filepath.Join(testutil.Root(t), "receiver")
	if err := os.Mkdir(receiver, 0755); err != nil {
		t.Fatal(err)
	}
	f := fixture{connected: receiver, dist: source.dist}
	f.git(t, "init", "-b", fixtureBranch)
	f.git(t, "config", "user.name", "Fixture")
	f.git(t, "config", "user.email", "fixture@example.test")
	f.git(t, "config", "core.fileMode", "false")
	_, err := Bootstrap(context.Background(), Options{Identity: fixtureIdentity, Store: "alpha", SourceRoot: source.connected, DistRoot: source.dist, ConnectedRoot: receiver, ExpectedBranch: fixtureBranch, SourceCommit: source.git(t, "rev-parse", "HEAD"), ArtifactRootSHA256: source.inspectDist(t).SHA256})
	if err == nil || !strings.Contains(err.Error(), "staged Git mode") {
		t.Fatalf("mode mismatch committed: %v", err)
	}
	if _, err := gitOutput(context.Background(), receiver, "rev-parse", "--verify", "HEAD"); err == nil {
		t.Fatal("mode mismatch produced initial commit")
	}
}
