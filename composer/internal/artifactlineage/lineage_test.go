package artifactlineage

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
)

const fixtureBranch = "deploy/dev/alpha/default"

func TestReadThemeFilesUsesOneObjectProcessAndPreservesOpaqueBytes(t *testing.T) {
	fixture := newFixture(t)
	fixture.git(t, "config", "core.autocrlf", "false")
	want := []overlay.FrozenFile{
		{Path: "assets/empty.js", Bytes: []byte{}, Mode: overlay.GitFileModeRegular},
		{Path: "assets/opaque raw.woff2", Bytes: []byte{0, '\n', '\r', 255, 1}, Mode: overlay.GitFileModeRegular},
		{Path: "assets/repeated.js", Bytes: []byte{}, Mode: overlay.GitFileModeExecutable},
		{Path: "config/settings_data.json", Bytes: []byte("{\r\n  \"z\": 1,\r\n  \"a\": true\r\n}\r\n"), Mode: overlay.GitFileModeRegular},
		{Path: "layout/theme.liquid", Bytes: []byte("<main>{{ content_for_layout }}</main>\n"), Mode: overlay.GitFileModeRegular},
	}
	for _, file := range want {
		fixture.writeConnected(t, file.Path, file.Bytes)
	}
	fixture.git(t, "add", ".")
	fixture.git(t, "update-index", "--chmod=+x", "assets/repeated.js")
	fixture.git(t, "commit", "-m", "test: opaque theme files")
	commit := fixture.git(t, "rev-parse", "HEAD")
	wantTree := fixture.git(t, "rev-parse", "HEAD^{tree}")
	tracePath := filepath.Join(testutil.Root(t), "git-trace.jsonl")
	t.Setenv("GIT_TRACE2_EVENT", tracePath)

	files, tree, err := readThemeFilesFromCommit(context.Background(), fixture.connected, commit)
	if err != nil {
		t.Fatal(err)
	}
	if tree != wantTree || len(files) != len(want) {
		t.Fatalf("tree=%s files=%d, want tree=%s files=%d", tree, len(files), wantTree, len(want))
	}
	for i, file := range files {
		if file.Path != want[i].Path || file.Mode != want[i].Mode || !bytes.Equal(file.Bytes, want[i].Bytes) {
			t.Fatalf("file %d = %+v, want %+v", i, file, want[i])
		}
	}
	gotHash, err := overlay.HashThemeFiles(files)
	if err != nil {
		t.Fatal(err)
	}
	wantHash, err := overlay.HashThemeFiles(want)
	if err != nil || gotHash != wantHash {
		t.Fatalf("root hash=%s, want %s: %v", gotHash, wantHash, err)
	}
	trace, err := os.ReadFile(tracePath)
	if err != nil {
		t.Fatal(err)
	}
	objectProcesses := 0
	for _, line := range bytes.Split(trace, []byte{'\n'}) {
		if len(line) == 0 {
			continue
		}
		var event struct {
			Event string   `json:"event"`
			Argv  []string `json:"argv"`
		}
		if err := json.Unmarshal(line, &event); err != nil {
			t.Fatal(err)
		}
		if event.Event == "start" && slices.Contains(event.Argv, "cat-file") {
			objectProcesses++
		}
	}
	if objectProcesses != 1 {
		t.Fatalf("object-reading processes=%d for %d files, want one", objectProcesses, len(files))
	}
}

func TestReadThemeFilesRejectsMissingGitBlob(t *testing.T) {
	fixture := newFixture(t)
	missing := strings.Repeat("0", 40)
	command := exec.Command("git", "-C", fixture.connected, "mktree", "--missing")
	command.Stdin = strings.NewReader("100644 blob " + missing + "\tmissing.js\n")
	assetTree, err := command.Output()
	if err != nil {
		t.Fatal(err)
	}
	command = exec.Command("git", "-C", fixture.connected, "mktree")
	command.Stdin = strings.NewReader("040000 tree " + strings.TrimSpace(string(assetTree)) + "\tassets\n")
	rootTree, err := command.Output()
	if err != nil {
		t.Fatal(err)
	}
	commit := fixture.git(t, "commit-tree", strings.TrimSpace(string(rootTree)), "-m", "test: missing blob")
	if _, _, err := readThemeFilesFromCommit(context.Background(), fixture.connected, commit); err == nil {
		t.Fatal("missing Git object was accepted")
	}
}

func TestInspectHistoricalBootstrapMergeAndOpaqueArtifact(t *testing.T) {
	fixture := newFixture(t)
	jsonBody := []byte("{\n  \"z\": 1,\n  \"a\": {\"enabled\": true}\n}\n")
	fixture.writeDist(t, "config/settings_data.json", jsonBody)
	inspection := fixture.inspectDist(t)
	before := fixture.git(t, "rev-parse", "HEAD")
	beforeTree := fixture.git(t, "rev-parse", "HEAD^{tree}")

	report := fixture.seedHistoricalBootstrap(t)
	if report.Outcome != OutcomeMerged || report.DeployCommit == "" || report.LineageCommit != report.DeployCommit || report.ArtifactCommit == "" {
		t.Fatalf("unexpected report: %+v", report)
	}
	if len(report.ReadbackPaths) != 1 || report.ReadbackPaths[0] != "layout/theme.liquid" {
		t.Fatalf("bootstrap readback paths = %v, want deterministic sentinel", report.ReadbackPaths)
	}
	if got := fixture.git(t, "show", report.ArtifactCommit+":config/settings_data.json"); !bytes.Equal([]byte(got+"\n"), jsonBody) {
		t.Fatalf("artifact JSON bytes changed:\n%s", got)
	}
	parents := strings.Fields(fixture.git(t, "show", "-s", "--format=%P", report.DeployCommit))
	if !slices.Equal(parents, []string{before, report.ArtifactCommit}) {
		t.Fatalf("merge parents = %v", parents)
	}
	if got := fixture.git(t, "rev-parse", report.DeployCommit+"^{tree}"); got != beforeTree {
		t.Fatalf("bootstrap tree = %s, want %s", got, beforeTree)
	}
	if got := fixture.git(t, "rev-parse", "HEAD"); got != report.DeployCommit {
		t.Fatalf("HEAD = %s, want merge %s", got, report.DeployCommit)
	}
	lineage, ok, err := InspectDeployMerge(context.Background(), fixture.connected, report.LineageCommit)
	if err != nil || !ok {
		t.Fatalf("InspectDeployMerge() ok=%t err=%v", ok, err)
	}
	if !lineage.Bootstrap || lineage.Artifact.Commit != report.ArtifactCommit || lineage.Artifact.RootSHA256 != inspection.SHA256 {
		t.Fatalf("lineage = %+v", lineage)
	}
}

func TestNormalMergeUsesPreviousArtifactAndPreservesDeployOnlyAddition(t *testing.T) {
	fixture := newFixture(t)
	fixture.writeDist(t, "config/settings_data.json", []byte("{\n  \"color\": \"black\"\n}\n"))
	bootstrap := fixture.run(t, true)

	fixture.writeConnected(t, "templates/remoteapp.composer.json", []byte("{\"app\":true}\n"))
	fixture.git(t, "add", "templates/remoteapp.composer.json")
	fixture.git(t, "commit", "-m", "chore(shopify): bot runtime")
	parent := fixture.git(t, "rev-parse", "HEAD")
	fixture.writeDist(t, "config/settings_data.json", []byte("{\n  \"color\": \"blue\"\n}\n"))

	report := fixture.run(t, false)
	if report.ParentCommit != parent {
		t.Fatalf("parent = %s, want %s", report.ParentCommit, parent)
	}
	artifactParents := strings.Fields(fixture.git(t, "show", "-s", "--format=%P", report.ArtifactCommit))
	if !slices.Equal(artifactParents, []string{bootstrap.ArtifactCommit}) {
		t.Fatalf("artifact parents = %v, want %s", artifactParents, bootstrap.ArtifactCommit)
	}
	mergeParents := strings.Fields(fixture.git(t, "show", "-s", "--format=%P", report.DeployCommit))
	if !slices.Equal(mergeParents, []string{parent, report.ArtifactCommit}) {
		t.Fatalf("merge parents = %v", mergeParents)
	}
	if got := fixture.git(t, "merge-base", bootstrap.ArtifactCommit, report.ArtifactCommit); got != bootstrap.ArtifactCommit {
		t.Fatalf("artifact merge-base = %s, want %s", got, bootstrap.ArtifactCommit)
	}
	if got := fixture.git(t, "show", report.DeployCommit+":templates/remoteapp.composer.json"); got != "{\"app\":true}" {
		t.Fatalf("deploy-only file lost: %q", got)
	}
	if got := fixture.git(t, "show", report.DeployCommit+":config/settings_data.json"); !strings.Contains(got, "blue") {
		t.Fatalf("artifact change missing: %s", got)
	}
}

func TestTreeInvariantMergeCreatesOneBoundaryThenReusesIt(t *testing.T) {
	fixture := newFixture(t)
	black := []byte("{\n  \"color\": \"black\"\n}\n")
	blue := []byte("{\n  \"color\": \"blue\"\n}\n")
	fixture.writeDist(t, "config/settings_data.json", black)
	previous := fixture.run(t, true)

	fixture.writeConnected(t, "config/settings_data.json", blue)
	fixture.git(t, "add", "config/settings_data.json")
	fixture.git(t, "commit", "-m", "chore(shopify): editor already has source result")
	parent := fixture.git(t, "rev-parse", "HEAD")
	parentTree := fixture.git(t, "rev-parse", "HEAD^{tree}")
	fixture.writeDist(t, "config/settings_data.json", blue)
	inspection := fixture.inspectDist(t)
	opts := Options{Identity: fixtureIdentity,
		Store: "alpha", SourceRoot: fixture.connected, DistRoot: fixture.dist, ConnectedRoot: fixture.connected,
		ExpectedBranch: fixtureBranch, ExpectedParent: parent, ReadbackBase: parent,
		SourceCommit: parent, ArtifactRootSHA256: inspection.SHA256,
	}
	merged, err := Run(context.Background(), opts)
	if err != nil {
		t.Fatal(err)
	}
	if merged.Outcome != OutcomeMerged || merged.DeployCommit != merged.LineageCommit {
		t.Fatalf("merged report = %+v", merged)
	}
	if got := fixture.git(t, "show", "-s", "--format=%P", merged.ArtifactCommit); got != previous.ArtifactCommit {
		t.Fatalf("artifact parent = %s, want %s", got, previous.ArtifactCommit)
	}
	if got := fixture.git(t, "rev-parse", merged.DeployCommit+"^{tree}"); got != parentTree {
		t.Fatalf("tree-invariant merge tree = %s, want %s", got, parentTree)
	}
	if !slices.Contains(merged.ReadbackPaths, "config/settings_data.json") {
		t.Fatalf("merged readback paths = %v, want artifact delta", merged.ReadbackPaths)
	}

	fixture.writeConnected(t, "sections/local-only.liquid", []byte("local pending deploy\n"))
	fixture.git(t, "add", "sections/local-only.liquid")
	fixture.git(t, "commit", "-m", "chore(deploy): local pending commit")
	current := fixture.git(t, "rev-parse", "HEAD")
	opts.ExpectedParent = current
	opts.ReadbackBase = merged.DeployCommit
	reused, err := Run(context.Background(), opts)
	if err != nil {
		t.Fatal(err)
	}
	if reused.Outcome != OutcomeReused || reused.DeployCommit != current || reused.LineageCommit != merged.LineageCommit {
		t.Fatalf("reused report = %+v", reused)
	}
	for _, path := range []string{"config/settings_data.json", "sections/local-only.liquid"} {
		if !slices.Contains(reused.ReadbackPaths, path) {
			t.Fatalf("reused readback paths = %v, want %s", reused.ReadbackPaths, path)
		}
	}
}

func TestSameArtifactBytesFromNewSourceCreateNewLineageBoundary(t *testing.T) {
	fixture := newFixture(t)
	previous := fixture.run(t, true)

	fixture.git(t, "commit", "--allow-empty", "-m", "feat(theme): freeze new shared source")
	newSource := fixture.git(t, "rev-parse", "HEAD")
	inspection := fixture.inspectDist(t)
	report, err := Run(context.Background(), Options{Identity: fixtureIdentity,
		Store: "alpha", SourceRoot: fixture.connected, DistRoot: fixture.dist, ConnectedRoot: fixture.connected,
		ExpectedBranch: fixtureBranch, ExpectedParent: newSource, ReadbackBase: newSource,
		SourceCommit: newSource, ArtifactRootSHA256: inspection.SHA256,
	})
	if err != nil {
		t.Fatal(err)
	}
	if report.Outcome != OutcomeMerged || report.ArtifactCommit == previous.ArtifactCommit {
		t.Fatalf("report = %+v, want a new lineage boundary for source %s", report, newSource)
	}
	artifact, declared, err := InspectArtifact(context.Background(), fixture.connected, report.ArtifactCommit)
	if err != nil || !declared {
		t.Fatalf("InspectArtifact() declared=%t err=%v", declared, err)
	}
	if artifact.Parent != previous.ArtifactCommit || artifact.Source != newSource || artifact.RootSHA256 != inspection.SHA256 {
		t.Fatalf("artifact = %+v, want parent=%s source=%s root=%s", artifact, previous.ArtifactCommit, newSource, inspection.SHA256)
	}
	lineage, declared, err := InspectDeployMerge(context.Background(), fixture.connected, report.LineageCommit)
	if err != nil || !declared {
		t.Fatalf("InspectDeployMerge() declared=%t err=%v", declared, err)
	}
	if lineage.Source != newSource || lineage.Artifact.Commit != report.ArtifactCommit || lineage.Bootstrap {
		t.Fatalf("lineage = %+v, want non-bootstrap source %s", lineage, newSource)
	}
}

func TestFindLatestDeployMergeAllowsInheritedBranchForSameStore(t *testing.T) {
	fixture := newFixture(t)
	bootstrap := fixture.run(t, true)

	lineage, found, err := FindLatestDeployMerge(
		context.Background(),
		fixture.connected,
		"alpha",
		bootstrap.DeployCommit,
	)
	if err != nil {
		t.Fatalf("FindLatestDeployMerge() error = %v", err)
	}
	if !found || lineage.Commit != bootstrap.LineageCommit || lineage.Artifact.Commit != bootstrap.ArtifactCommit {
		t.Fatalf("lineage = %+v found=%t, want inherited merge %s artifact %s", lineage, found, bootstrap.LineageCommit, bootstrap.ArtifactCommit)
	}
}

func TestRunRejectsMissingLineageBeforeCreatingArtifact(t *testing.T) {
	fixture := newFixture(t)
	inspection := fixture.inspectDist(t)
	parent := fixture.git(t, "rev-parse", "HEAD")
	beforeCount := fixture.git(t, "rev-list", "--all", "--count")
	_, err := Run(context.Background(), Options{Identity: fixtureIdentity,
		Store: "alpha", SourceRoot: fixture.connected, DistRoot: fixture.dist, ConnectedRoot: fixture.connected,
		ExpectedBranch: fixtureBranch, ExpectedParent: parent, SourceCommit: parent,
		ArtifactRootSHA256: inspection.SHA256,
	})
	if err == nil || !strings.Contains(err.Error(), "artifact lineage is missing") {
		t.Fatalf("Run() error = %v, want missing lineage blocker", err)
	}
	if got := fixture.git(t, "rev-list", "--all", "--count"); got != beforeCount {
		t.Fatalf("reachable commit count = %s, want unchanged %s", got, beforeCount)
	}
}

func TestRunRejectsInheritedLineageFromDifferentStore(t *testing.T) {
	fixture := newFixture(t)
	fixture.run(t, true)
	inspection := fixture.inspectDist(t)
	parent := fixture.git(t, "rev-parse", "HEAD")
	beforeCount := fixture.git(t, "rev-list", "--all", "--count")
	_, err := Run(context.Background(), Options{Identity: fixtureIdentity,
		Store: "beta", SourceRoot: fixture.connected, DistRoot: fixture.dist, ConnectedRoot: fixture.connected,
		ExpectedBranch: fixtureBranch, ExpectedParent: parent, SourceCommit: parent,
		ArtifactRootSHA256: inspection.SHA256,
	})
	if err == nil || !strings.Contains(err.Error(), "belongs to store=alpha") {
		t.Fatalf("Run() error = %v, want same-store blocker", err)
	}
	if got := fixture.git(t, "rev-list", "--all", "--count"); got != beforeCount {
		t.Fatalf("reachable commit count = %s, want unchanged %s", got, beforeCount)
	}
}

func TestRunReusesExistingLineageWhenArtifactRootIsUnchanged(t *testing.T) {
	fixture := newFixture(t)
	previous := fixture.run(t, true)
	beforeHead := fixture.git(t, "rev-parse", "HEAD")
	beforeCount := fixture.git(t, "rev-list", "--all", "--count")
	inspection := fixture.inspectDist(t)

	report, err := Run(context.Background(), Options{Identity: fixtureIdentity,
		Store: "alpha", SourceRoot: fixture.connected, DistRoot: fixture.dist, ConnectedRoot: fixture.connected,
		ExpectedBranch: fixtureBranch, ExpectedParent: beforeHead,
		SourceCommit: previous.SourceCommit, ArtifactRootSHA256: inspection.SHA256,
	})
	if err != nil {
		t.Fatal(err)
	}

	if report.Outcome != OutcomeReused || report.DeployCommit != beforeHead || report.LineageCommit != previous.LineageCommit {
		t.Fatalf("report = %+v, want reused deploy=%s lineage=%s", report, beforeHead, previous.LineageCommit)
	}
	if report.ArtifactCommit != previous.ArtifactCommit {
		t.Fatalf("artifact = %s, want reused %s", report.ArtifactCommit, previous.ArtifactCommit)
	}
	if got := fixture.git(t, "rev-parse", "HEAD"); got != beforeHead {
		t.Fatalf("HEAD = %s, want unchanged %s", got, beforeHead)
	}
	if got := fixture.git(t, "rev-list", "--all", "--count"); got != beforeCount {
		t.Fatalf("reachable commit count = %s, want unchanged %s", got, beforeCount)
	}
}

func TestInspectorCachesArtifactValidationAcrossDeployWindow(t *testing.T) {
	fixture := newFixture(t)
	reports := []Report{fixture.run(t, true)}
	for version := 2; version <= 6; version++ {
		fixture.writeDist(t, "layout/theme.liquid", []byte(fmt.Sprintf("<main>artifact v%d</main>\n", version)))
		reports = append(reports, fixture.run(t, false))
	}

	inspector := NewInspector(fixture.connected)
	for _, report := range reports {
		lineage, declared, err := inspector.InspectDeployMerge(context.Background(), report.LineageCommit)
		if err != nil || !declared || lineage.Artifact.Commit != report.ArtifactCommit {
			t.Fatalf("inspect deploy merge %s: lineage=%+v declared=%t err=%v", report.LineageCommit, lineage, declared, err)
		}
	}
	if inspector.uncachedArtifactInspections != len(reports) {
		t.Fatalf("uncached artifact inspections = %d, want one per artifact = %d", inspector.uncachedArtifactInspections, len(reports))
	}
	for _, report := range reports {
		if _, _, err := inspector.InspectDeployMerge(context.Background(), report.LineageCommit); err != nil {
			t.Fatal(err)
		}
	}
	if inspector.uncachedArtifactInspections != len(reports) {
		t.Fatalf("repeat scan revalidated artifacts: count=%d want=%d", inspector.uncachedArtifactInspections, len(reports))
	}
}

func TestRunRejectsRemoteLineageHiddenOnNativePullSecondParent(t *testing.T) {
	fixture := newFixture(t)
	localBase := fixture.git(t, "rev-parse", "HEAD")
	remoteLineage := fixture.run(t, true)
	fixture.git(t, "branch", "remote-lineage-hidden", remoteLineage.DeployCommit)

	fixture.git(t, "checkout", "-B", fixtureBranch, localBase)
	fixture.writeConnected(t, "sections/local-only.liquid", []byte("local pending deploy\n"))
	fixture.git(t, "add", "sections/local-only.liquid")
	fixture.git(t, "commit", "-m", "local pending deploy")
	fixture.git(t, "merge", "--no-ff", "--no-edit", "remote-lineage-hidden")
	pulledParent := fixture.git(t, "rev-parse", "HEAD")
	beforeCount := fixture.git(t, "rev-list", "--count", "HEAD")
	inspection := fixture.inspectDist(t)

	_, err := Run(context.Background(), Options{Identity: fixtureIdentity,
		Store: "alpha", SourceRoot: fixture.connected, DistRoot: fixture.dist, ConnectedRoot: fixture.connected,
		ExpectedBranch: fixtureBranch, ExpectedParent: pulledParent, ReadbackBase: remoteLineage.DeployCommit,
		SourceCommit: pulledParent, ArtifactRootSHA256: inspection.SHA256,
	})
	if err == nil || !strings.Contains(err.Error(), "first-parent") {
		t.Fatalf("Run() error = %v, want hidden remote lineage first-parent blocker", err)
	}
	if got := fixture.git(t, "rev-parse", "HEAD"); got != pulledParent {
		t.Fatalf("HEAD = %s, want unchanged %s", got, pulledParent)
	}
	if got := fixture.git(t, "rev-list", "--count", "HEAD"); got != beforeCount {
		t.Fatalf("commit count = %s, want unchanged %s", got, beforeCount)
	}
}

func TestSelectLatestDeployMergeRejectsDivergedArtifactLineage(t *testing.T) {
	fixture := newFixture(t)
	bootstrap := fixture.run(t, true)
	fixture.writeDist(t, "layout/theme.liquid", []byte("<main>local artifact</main>\n"))
	localReport := fixture.run(t, false)
	local, declared, err := InspectDeployMerge(context.Background(), fixture.connected, localReport.LineageCommit)
	if err != nil || !declared {
		t.Fatalf("inspect local lineage: declared=%t err=%v", declared, err)
	}

	fixture.git(t, "checkout", "-B", fixtureBranch, bootstrap.DeployCommit)
	fixture.writeDist(t, "layout/theme.liquid", []byte("<main>remote artifact</main>\n"))
	remoteReport := fixture.run(t, false)
	remote, declared, err := InspectDeployMerge(context.Background(), fixture.connected, remoteReport.LineageCommit)
	if err != nil || !declared {
		t.Fatalf("inspect remote lineage: declared=%t err=%v", declared, err)
	}

	_, _, err = selectLatestDeployMerge(context.Background(), fixture.connected, local, true, remote, true)
	if err == nil || !strings.Contains(err.Error(), "artifact lineage diverged across native pull") {
		t.Fatalf("selection error = %v, want divergent artifact lineage blocker", err)
	}
}

func TestReadbackPathsCoverLocalDeltaMergedBeforeArtifact(t *testing.T) {
	fixture := newFixture(t)
	bootstrap := fixture.run(t, true)

	fixture.writeConnected(t, "sections/local-only.liquid", []byte("local pending deploy\n"))
	fixture.git(t, "add", "sections/local-only.liquid")
	fixture.git(t, "commit", "-m", "chore(deploy): local pending commit")
	fixture.git(t, "checkout", "-b", "remote-bot", bootstrap.DeployCommit)
	fixture.writeConnected(t, "templates/remote.json", []byte("{\"sections\":{},\"order\":[]}\n"))
	fixture.git(t, "add", "templates/remote.json")
	fixture.git(t,
		"-c", "user.name=shopify[bot]",
		"-c", "user.email=79544226+shopify[bot]@users.noreply.github.com",
		"commit", "-m", "Update from Shopify for theme fixture",
	)
	remoteD0 := fixture.git(t, "rev-parse", "HEAD")
	fixture.git(t, "checkout", fixtureBranch)
	fixture.git(t, "merge", "--no-ff", "--no-edit", "remote-bot")
	mergedM0 := fixture.git(t, "rev-parse", "HEAD")

	fixture.writeDist(t, "layout/theme.liquid", []byte("<main class=\"v2\">{{ content_for_layout }}</main>\n"))
	inspection := fixture.inspectDist(t)
	report, err := Run(context.Background(), Options{Identity: fixtureIdentity,
		Store: "alpha", SourceRoot: fixture.connected, DistRoot: fixture.dist, ConnectedRoot: fixture.connected,
		ExpectedBranch: fixtureBranch, ExpectedParent: mergedM0, ReadbackBase: remoteD0,
		SourceCommit: mergedM0, ArtifactRootSHA256: inspection.SHA256,
	})
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Contains(report.ReadbackPaths, "sections/local-only.liquid") || !slices.Contains(report.ReadbackPaths, "layout/theme.liquid") {
		t.Fatalf("readback paths = %v, want frozen D0 local delta plus artifact delta", report.ReadbackPaths)
	}
}

func TestReadbackPathsIncludeBothSidesOfRename(t *testing.T) {
	fixture := newFixture(t)
	fixture.writeConnected(t, "sections/old-name.liquid", []byte("same bytes\n"))
	fixture.git(t, "add", "sections/old-name.liquid")
	fixture.git(t, "commit", "-m", "add old path")
	base := fixture.git(t, "rev-parse", "HEAD")
	fixture.git(t, "mv", "sections/old-name.liquid", "sections/new-name.liquid")
	fixture.git(t, "commit", "-m", "rename theme path")
	head := fixture.git(t, "rev-parse", "HEAD")

	paths, err := changedPathsBetween(context.Background(), fixture.connected, base, head)
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(paths, []string{"sections/new-name.liquid", "sections/old-name.liquid"}) {
		t.Fatalf("readback paths = %v, want rename target plus deleted source", paths)
	}
}

func TestNormalMergeConflictRetainsNativeIndex(t *testing.T) {
	fixture := newFixture(t)
	fixture.writeDist(t, "config/settings_data.json", []byte("{\n  \"color\": \"black\"\n}\n"))
	fixture.run(t, true)

	fixture.writeConnected(t, "config/settings_data.json", []byte("{\n  \"color\": \"red\"\n}\n"))
	fixture.git(t, "add", "config/settings_data.json")
	fixture.git(t, "commit", "-m", "chore(shopify): merchant red")
	parent := fixture.git(t, "rev-parse", "HEAD")
	fixture.writeDist(t, "config/settings_data.json", []byte("{\n  \"color\": \"blue\"\n}\n"))
	inspection := fixture.inspectDist(t)

	report, err := Run(context.Background(), Options{Identity: fixtureIdentity,
		Store:              "alpha",
		SourceRoot:         fixture.connected,
		DistRoot:           fixture.dist,
		ConnectedRoot:      fixture.connected,
		ExpectedBranch:     fixtureBranch,
		ExpectedParent:     parent,
		SourceCommit:       parent,
		ArtifactRootSHA256: inspection.SHA256,
	})
	if err == nil || !IsMergeConflict(err) {
		t.Fatalf("Run() err = %v, want native merge conflict", err)
	}
	if !slices.Contains(report.ConflictPaths, "config/settings_data.json") {
		t.Fatalf("conflict paths = %v", report.ConflictPaths)
	}
	if got := fixture.git(t, "rev-parse", "HEAD"); got != parent {
		t.Fatalf("HEAD moved on conflict: %s", got)
	}
	if got := fixture.git(t, "rev-parse", "MERGE_HEAD"); got != report.ArtifactCommit {
		t.Fatalf("MERGE_HEAD = %s, want artifact %s", got, report.ArtifactCommit)
	}
	if got := fixture.git(t, "diff", "--name-only", "--diff-filter=U"); got != "config/settings_data.json" {
		t.Fatalf("unmerged index = %q", got)
	}
}

func TestConflictUsesMergeHeadWithoutCreatingArtifactRef(t *testing.T) {
	fixture := newFixture(t)
	fixture.writeDist(t, "config/settings_data.json", []byte("{\n  \"color\": \"black\"\n}\n"))
	fixture.run(t, true)
	fixture.writeConnected(t, "config/settings_data.json", []byte("{\n  \"color\": \"red\"\n}\n"))
	fixture.git(t, "add", "config/settings_data.json")
	fixture.git(t, "commit", "-m", "chore(shopify): merchant red")
	parent := fixture.git(t, "rev-parse", "HEAD")
	fixture.writeDist(t, "config/settings_data.json", []byte("{\n  \"color\": \"blue\"\n}\n"))
	inspection := fixture.inspectDist(t)

	report, err := Run(context.Background(), Options{Identity: fixtureIdentity,
		Store: "alpha", SourceRoot: fixture.connected, DistRoot: fixture.dist, ConnectedRoot: fixture.connected,
		ExpectedBranch: fixtureBranch, ExpectedParent: parent, SourceCommit: parent,
		ArtifactRootSHA256: inspection.SHA256,
	})
	if err == nil || !IsMergeConflict(err) {
		t.Fatalf("Run() err = %v, want native merge conflict", err)
	}
	if got := fixture.git(t, "rev-parse", "MERGE_HEAD"); got != report.ArtifactCommit {
		t.Fatalf("MERGE_HEAD = %s, want artifact %s", got, report.ArtifactCommit)
	}
	artifactRef := fmt.Sprintf("refs/theme-composer/artifacts/alpha/%s", report.ArtifactCommit)
	if err := exec.Command("git", "-C", fixture.connected, "show-ref", "--verify", artifactRef).Run(); err == nil {
		t.Fatalf("artifact ref %s exists; MERGE_HEAD must be the only conflict pin", artifactRef)
	}
}

func TestAbortRetryRecreatesSameArtifactAcrossProcessIdentity(t *testing.T) {
	fixture := newFixture(t)
	fixture.writeDist(t, "config/settings_data.json", []byte("{\n  \"color\": \"black\"\n}\n"))
	fixture.run(t, true)
	fixture.writeConnected(t, "config/settings_data.json", []byte("{\n  \"color\": \"red\"\n}\n"))
	fixture.git(t, "add", "config/settings_data.json")
	fixture.git(t, "commit", "-m", "chore(shopify): merchant red")
	parent := fixture.git(t, "rev-parse", "HEAD")
	fixture.writeDist(t, "config/settings_data.json", []byte("{\n  \"color\": \"blue\"\n}\n"))
	inspection := fixture.inspectDist(t)
	opts := Options{Identity: fixtureIdentity,
		Store: "alpha", SourceRoot: fixture.connected, DistRoot: fixture.dist, ConnectedRoot: fixture.connected,
		ExpectedBranch: fixtureBranch, ExpectedParent: parent, SourceCommit: parent,
		ArtifactRootSHA256: inspection.SHA256,
	}

	t.Setenv("GIT_AUTHOR_NAME", "First Runner")
	t.Setenv("GIT_AUTHOR_EMAIL", "first@example.test")
	t.Setenv("GIT_COMMITTER_NAME", "First Runner")
	t.Setenv("GIT_COMMITTER_EMAIL", "first@example.test")
	t.Setenv("GIT_AUTHOR_DATE", "@1000000000 +0000")
	t.Setenv("GIT_COMMITTER_DATE", "@1000000000 +0000")
	first, err := Run(context.Background(), opts)
	if err == nil || !IsMergeConflict(err) {
		t.Fatalf("first Run() err = %v, want conflict", err)
	}
	fixture.git(t, "merge", "--abort")

	t.Setenv("GIT_AUTHOR_NAME", "Second Runner")
	t.Setenv("GIT_AUTHOR_EMAIL", "second@example.test")
	t.Setenv("GIT_COMMITTER_NAME", "Second Runner")
	t.Setenv("GIT_COMMITTER_EMAIL", "second@example.test")
	t.Setenv("GIT_AUTHOR_DATE", "@1100000000 +0000")
	t.Setenv("GIT_COMMITTER_DATE", "@1100000000 +0000")
	second, err := Run(context.Background(), opts)
	if err == nil || !IsMergeConflict(err) {
		t.Fatalf("second Run() err = %v, want conflict", err)
	}
	if second.ArtifactCommit != first.ArtifactCommit {
		t.Fatalf("retry artifact = %s, want stable %s", second.ArtifactCommit, first.ArtifactCommit)
	}
}

func TestConflictContinueBecomesReusableGovernedLineage(t *testing.T) {
	fixture := newFixture(t)
	fixture.writeDist(t, "config/settings_data.json", []byte("{\n  \"color\": \"black\"\n}\n"))
	fixture.run(t, true)
	fixture.writeConnected(t, "config/settings_data.json", []byte("{\n  \"color\": \"red\"\n}\n"))
	fixture.git(t, "add", "config/settings_data.json")
	fixture.git(t, "commit", "-m", "chore(shopify): merchant red")
	parent := fixture.git(t, "rev-parse", "HEAD")
	fixture.writeDist(t, "config/settings_data.json", []byte("{\n  \"color\": \"blue\"\n}\n"))
	inspection := fixture.inspectDist(t)
	opts := Options{Identity: fixtureIdentity,
		Store: "alpha", SourceRoot: fixture.connected, DistRoot: fixture.dist, ConnectedRoot: fixture.connected,
		ExpectedBranch: fixtureBranch, ExpectedParent: parent, SourceCommit: parent,
		ArtifactRootSHA256: inspection.SHA256,
	}
	conflict, err := Run(context.Background(), opts)
	if err == nil || !IsMergeConflict(err) {
		t.Fatalf("Run() err = %v, want conflict", err)
	}
	fixture.writeConnected(t, "config/settings_data.json", []byte("{\n  \"color\": \"blue\"\n}\n"))
	fixture.git(t, "add", "config/settings_data.json")
	fixture.git(t, "-c", "core.editor=true", "merge", "--continue")
	continued := fixture.git(t, "rev-parse", "HEAD")
	lineage, declared, inspectErr := InspectDeployMerge(context.Background(), fixture.connected, continued)
	if inspectErr != nil || !declared || lineage.Artifact.Commit != conflict.ArtifactCommit {
		t.Fatalf("continued lineage = %+v declared=%t err=%v", lineage, declared, inspectErr)
	}
	beforeCount := fixture.git(t, "rev-list", "--all", "--count")
	opts.ExpectedParent = continued
	opts.ReadbackBase = continued
	reused, err := Run(context.Background(), opts)
	if err != nil {
		t.Fatal(err)
	}
	if reused.Outcome != OutcomeReused || reused.ArtifactCommit != conflict.ArtifactCommit || reused.LineageCommit != continued || reused.DeployCommit != continued {
		t.Fatalf("reused report = %+v", reused)
	}
	if got := fixture.git(t, "rev-list", "--all", "--count"); got != beforeCount {
		t.Fatalf("retry commit count = %s, want %s", got, beforeCount)
	}
}

func TestArtifactCommitIsStableAcrossIndependentClone(t *testing.T) {
	fixture := newFixture(t)
	previous := fixture.run(t, true)
	cloneParent := testutil.Root(t)
	cloneRoot := filepath.Join(cloneParent, "connected-clone")
	gitAt(t, cloneParent, "clone", "--no-local", fixture.connected, cloneRoot)
	gitAt(t, cloneRoot, "config", "user.name", "Independent Runner")
	gitAt(t, cloneRoot, "config", "user.email", "independent@example.test")

	fixture.writeDist(t, "layout/theme.liquid", []byte("<main>deterministic artifact</main>\n"))
	inspection := fixture.inspectDist(t)
	base := Options{Identity: fixtureIdentity,
		Store: "alpha", SourceRoot: fixture.connected, DistRoot: fixture.dist,
		ExpectedBranch: fixtureBranch, ExpectedParent: previous.DeployCommit,
		SourceCommit: previous.DeployCommit, ArtifactRootSHA256: inspection.SHA256,
	}
	firstOpts := base
	firstOpts.ConnectedRoot = fixture.connected
	first, err := Run(context.Background(), firstOpts)
	if err != nil {
		t.Fatal(err)
	}
	secondOpts := base
	secondOpts.ConnectedRoot = cloneRoot
	second, err := Run(context.Background(), secondOpts)
	if err != nil {
		t.Fatal(err)
	}
	if first.ArtifactCommit != second.ArtifactCommit {
		t.Fatalf("artifact commits differ across clones: first=%s second=%s", first.ArtifactCommit, second.ArtifactCommit)
	}
}

func TestArtifactIdentityReadsTimestampFromSourceWorktree(t *testing.T) {
	fixture := newFixture(t)
	fixture.run(t, true)

	sourceRoot := filepath.Join(testutil.Root(t), "source")
	gitAt(t, sourceRoot, "init", "-b", "release/source-timestamp")
	gitAt(t, sourceRoot, "config", "user.name", "Source Author")
	gitAt(t, sourceRoot, "config", "user.email", "source@example.test")
	writeFixtureFile(t, sourceRoot, "README.md", []byte("source timestamp\n"))
	gitAt(t, sourceRoot, "add", "README.md")
	gitAt(t, sourceRoot, "commit", "-m", "feat(theme): source timestamp fixture")
	sourceCommit := gitAt(t, sourceRoot, "rev-parse", "HEAD")
	if err := exec.Command("git", "-C", fixture.connected, "cat-file", "-e", sourceCommit+"^{commit}").Run(); err == nil {
		t.Fatalf("source commit %s unexpectedly exists in connected object database", sourceCommit)
	}

	fixture.writeDist(t, "layout/theme.liquid", []byte("<main>source timestamp</main>\n"))
	inspection := fixture.inspectDist(t)
	parent := fixture.git(t, "rev-parse", "HEAD")
	report, err := Run(context.Background(), Options{Identity: fixtureIdentity,
		Store: "alpha", SourceRoot: sourceRoot, DistRoot: fixture.dist, ConnectedRoot: fixture.connected,
		ExpectedBranch: fixtureBranch, ExpectedParent: parent, SourceCommit: sourceCommit,
		ArtifactRootSHA256: inspection.SHA256,
	})
	if err != nil {
		t.Fatalf("Run() error = %v", err)
	}
	if report.ArtifactCommit == "" {
		t.Fatalf("report = %+v, want artifact commit", report)
	}
}

func TestNormalMergeRejectsDuplicateJSONKeyBeforeCreatingCommit(t *testing.T) {
	fixture := newFixture(t)
	base := []byte("{\n  \"alpha\": 1,\n  \"middle_a\": true,\n  \"middle_b\": true,\n  \"omega\": 2\n}\n")
	fixture.writeConnected(t, "config/settings_data.json", base)
	fixture.writeDist(t, "config/settings_data.json", base)
	fixture.git(t, "add", "config/settings_data.json")
	fixture.git(t, "commit", "-m", "chore(deploy): add duplicate-key fixture")
	fixture.run(t, true)

	fixture.writeConnected(t, "config/settings_data.json", []byte("{\n  \"shared\": 1,\n  \"middle_a\": true,\n  \"middle_b\": true,\n  \"omega\": 2\n}\n"))
	fixture.git(t, "add", "config/settings_data.json")
	fixture.git(t, "commit", "-m", "chore(shopify): rename first key")
	parent := fixture.git(t, "rev-parse", "HEAD")
	fixture.writeDist(t, "config/settings_data.json", []byte("{\n  \"alpha\": 1,\n  \"middle_a\": true,\n  \"middle_b\": true,\n  \"shared\": 2\n}\n"))
	inspection := fixture.inspectDist(t)

	report, err := Run(context.Background(), Options{Identity: fixtureIdentity,
		Store: "alpha", SourceRoot: fixture.connected, DistRoot: fixture.dist, ConnectedRoot: fixture.connected,
		ExpectedBranch: fixtureBranch, ExpectedParent: parent, SourceCommit: parent,
		ArtifactRootSHA256: inspection.SHA256,
	})
	if err == nil || !strings.Contains(err.Error(), `duplicate object key "shared"`) {
		t.Fatalf("Run() error=%v report=%+v, want duplicate-key validation failure", err, report)
	}
	if report.Outcome != "" || fixture.git(t, "rev-parse", "HEAD") != parent {
		t.Fatalf("invalid merge was committed: report=%+v HEAD=%s parent=%s", report, fixture.git(t, "rev-parse", "HEAD"), parent)
	}
	if got := fixture.git(t, "rev-parse", "MERGE_HEAD"); got != report.ArtifactCommit {
		t.Fatalf("MERGE_HEAD=%s, want artifact %s", got, report.ArtifactCommit)
	}
	if !slices.Equal(report.ContinueCommand, []string{"git", "--no-replace-objects", "-C", fixture.connected, "merge", "--continue"}) ||
		!slices.Equal(report.AbortCommand, []string{"git", "--no-replace-objects", "-C", fixture.connected, "merge", "--abort"}) {
		t.Fatalf("recovery commands = continue:%v abort:%v", report.ContinueCommand, report.AbortCommand)
	}
	merged := fixture.git(t, "show", ":config/settings_data.json")
	if strings.Count(merged, `"shared"`) != 2 {
		t.Fatalf("merge reproduction did not contain duplicate keys:\n%s", merged)
	}
}

func TestNativeGitMergeJSONMatrix(t *testing.T) {
	tests := []struct {
		name          string
		path          string
		base          string
		deploy        *string
		artifact      *string
		wantConflict  bool
		wantFragments []string
	}{
		{
			name: "different object fields", path: "templates/product.json",
			base:          "{\n  \"sections\": {\n    \"main\": {\"type\": \"main-product\"}\n  },\n  \"order\": [\"main\"]\n}\n",
			deploy:        stringPointer("{\n  \"sections\": {\n    \"main\": {\"type\": \"main-product\"},\n    \"reviews\": {\"type\": \"reviews\"}\n  },\n  \"order\": [\"main\"]\n}\n"),
			artifact:      stringPointer("{\n  \"sections\": {\n    \"main\": {\"type\": \"main-product\"}\n  },\n  \"order\": [\"main\"],\n  \"layout\": \"theme\"\n}\n"),
			wantFragments: []string{"reviews", "layout"},
		},
		{
			name: "same field same value", path: "config/settings_data.json",
			base:          "{\n  \"current\": {\n    \"color\": \"black\"\n  }\n}\n",
			deploy:        stringPointer("{\n  \"current\": {\n    \"color\": \"blue\"\n  }\n}\n"),
			artifact:      stringPointer("{\n  \"current\": {\n    \"color\": \"blue\"\n  }\n}\n"),
			wantFragments: []string{"blue"},
		},
		{
			name: "same field different value", path: "config/settings_data.json",
			base:         "{\n  \"current\": {\n    \"color\": \"black\"\n  }\n}\n",
			deploy:       stringPointer("{\n  \"current\": {\n    \"color\": \"red\"\n  }\n}\n"),
			artifact:     stringPointer("{\n  \"current\": {\n    \"color\": \"blue\"\n  }\n}\n"),
			wantConflict: true,
		},
		{
			name: "format versus content", path: "sections/footer-group.json",
			base:         "{\n  \"name\": \"Footer\",\n  \"type\": \"footer\"\n}\n",
			deploy:       stringPointer("{\"name\":\"Footer\",\"type\":\"footer\"}\n"),
			artifact:     stringPointer("{\n  \"name\": \"Footer updated\",\n  \"type\": \"footer\"\n}\n"),
			wantConflict: true,
		},
		{
			name: "shopify generated header", path: "templates/index.json",
			base:          "{\n  \"sections\": {},\n  \"order\": []\n}\n",
			deploy:        stringPointer("/*\n * ------------------------------------------------------------\n * IMPORTANT: The contents of this file are auto-generated.\n * ------------------------------------------------------------\n */\n{\n  \"sections\": {},\n  \"order\": []\n}\n"),
			artifact:      stringPointer("{\n  \"sections\": {},\n  \"order\": [],\n  \"layout\": \"theme\"\n}\n"),
			wantFragments: []string{"auto-generated", "layout"},
		},
		{
			name: "order arrays overlap", path: "templates/page.json",
			base:         "{\n  \"order\": [\"main\", \"footer\"]\n}\n",
			deploy:       stringPointer("{\n  \"order\": [\"main\", \"reviews\", \"footer\"]\n}\n"),
			artifact:     stringPointer("{\n  \"order\": [\"hero\", \"main\", \"footer\"]\n}\n"),
			wantConflict: true,
		},
		{
			name: "remoteapp locale independent keys", path: "locales/en.default.json",
			base:         "{\n  \"general\": {\"title\": \"Title\"},\n  \"remoteapp\": {\"old\": \"Old\"}\n}\n",
			deploy:       stringPointer("{\n  \"general\": {\"title\": \"Title\"},\n  \"remoteapp\": {\"old\": \"Old\", \"runtime\": \"Runtime\"}\n}\n"),
			artifact:     stringPointer("{\n  \"general\": {\"title\": \"New title\"},\n  \"remoteapp\": {\"old\": \"Old\"}\n}\n"),
			wantConflict: true,
		},
		{
			name: "settings data independent lines", path: "config/settings_data.json",
			base:         "{\n  \"current\": {\n    \"announcement\": true,\n    \"color\": \"black\"\n  }\n}\n",
			deploy:       stringPointer("{\n  \"current\": {\n    \"announcement\": false,\n    \"color\": \"black\"\n  }\n}\n"),
			artifact:     stringPointer("{\n  \"current\": {\n    \"announcement\": true,\n    \"color\": \"blue\"\n  }\n}\n"),
			wantConflict: true,
		},
		{
			name: "delete versus modify", path: "sections/custom.json",
			base:         "{\n  \"enabled\": true\n}\n",
			deploy:       nil,
			artifact:     stringPointer("{\n  \"enabled\": false\n}\n"),
			wantConflict: true,
		},
	}

	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			fixture := newFixture(t)
			fixture.writeConnected(t, test.path, []byte(test.base))
			fixture.writeDist(t, test.path, []byte(test.base))
			fixture.git(t, "add", test.path)
			fixture.git(t, "commit", "-m", "chore(deploy): add matrix fixture")
			fixture.run(t, true)

			if test.deploy == nil {
				if err := os.Remove(filepath.Join(fixture.connected, filepath.FromSlash(test.path))); err != nil {
					t.Fatal(err)
				}
				fixture.git(t, "add", "-A", test.path)
			} else {
				fixture.writeConnected(t, test.path, []byte(*test.deploy))
				fixture.git(t, "add", test.path)
			}
			fixture.git(t, "commit", "-m", "chore(shopify): matrix deploy change")
			if test.artifact == nil {
				if err := os.Remove(filepath.Join(fixture.dist, filepath.FromSlash(test.path))); err != nil {
					t.Fatal(err)
				}
			} else {
				fixture.writeDist(t, test.path, []byte(*test.artifact))
			}
			inspection := fixture.inspectDist(t)
			parent := fixture.git(t, "rev-parse", "HEAD")
			report, err := Run(context.Background(), Options{Identity: fixtureIdentity,
				Store: "alpha", SourceRoot: fixture.connected, DistRoot: fixture.dist, ConnectedRoot: fixture.connected,
				ExpectedBranch: fixtureBranch, ExpectedParent: parent, SourceCommit: parent,
				ArtifactRootSHA256: inspection.SHA256,
			})
			if test.wantConflict {
				if err == nil || !IsMergeConflict(err) {
					t.Fatalf("Run() err=%v report=%+v, want conflict", err, report)
				}
				return
			}
			if err != nil {
				t.Fatalf("Run() error=%v report=%+v", err, report)
			}
			body := fixture.git(t, "show", report.DeployCommit+":"+test.path)
			for _, fragment := range test.wantFragments {
				if !strings.Contains(body, fragment) {
					t.Fatalf("merged body missing %q:\n%s", fragment, body)
				}
			}
		})
	}
}

func stringPointer(value string) *string { return &value }

type fixture struct {
	connected string
	dist      string
}

func newFixture(t *testing.T) fixture {
	t.Helper()
	root := testutil.Root(t)
	connected := filepath.Join(root, "connected")
	dist := filepath.Join(root, "dist")
	if err := os.MkdirAll(connected, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(dist, 0o755); err != nil {
		t.Fatal(err)
	}
	fixture := fixture{connected: connected, dist: dist}
	fixture.git(t, "init", "-b", fixtureBranch)
	fixture.git(t, "config", "user.name", "Artifact Fixture")
	fixture.git(t, "config", "user.email", "artifact@example.com")
	fixture.writeConnected(t, "layout/theme.liquid", []byte("<main>{{ content_for_layout }}</main>\n"))
	fixture.writeConnected(t, "config/settings_data.json", []byte("{\n  \"color\": \"black\"\n}\n"))
	fixture.writeDist(t, "layout/theme.liquid", []byte("<main>{{ content_for_layout }}</main>\n"))
	fixture.git(t, "add", ".")
	fixture.git(t, "commit", "-m", "chore(deploy): fixture base")
	return fixture
}

func (fixture fixture) run(t *testing.T, bootstrap bool) Report {
	t.Helper()
	if bootstrap {
		return fixture.seedHistoricalBootstrap(t)
	}
	inspection := fixture.inspectDist(t)
	parent := fixture.git(t, "rev-parse", "HEAD")
	report, err := Run(context.Background(), Options{Identity: fixtureIdentity,
		Store:              "alpha",
		SourceRoot:         fixture.connected,
		DistRoot:           fixture.dist,
		ConnectedRoot:      fixture.connected,
		ExpectedBranch:     fixtureBranch,
		ExpectedParent:     parent,
		SourceCommit:       parent,
		ArtifactRootSHA256: inspection.SHA256,
	})
	if err != nil {
		t.Fatalf("Run() error = %v", err)
	}
	return report
}

func (fixture fixture) seedHistoricalBootstrap(t *testing.T) Report {
	t.Helper()
	inspection := fixture.inspectDist(t)
	parent := fixture.git(t, "rev-parse", "HEAD")
	artifactCommit, err := createArtifactCommit(
		context.Background(), fixture.connected, fixture.connected, inspection.Files, "",
		"alpha", parent, inspection.SHA256, fixtureIdentity,
	)
	if err != nil {
		t.Fatal(err)
	}
	message := fmt.Sprintf("chore(deploy): merge alpha artifact lineage\n\nComposer-Deploy-Lineage-Version: %s\nComposer-Deploy-Lineage-Store: alpha\nComposer-Deploy-Lineage-Branch: %s\nComposer-Deploy-Lineage-Artifact: %s\nComposer-Deploy-Lineage-Artifact-Root-SHA256: %s\nComposer-Deploy-Lineage-Source: %s\nComposer-Deploy-Lineage-Bootstrap: true\n", Version, fixtureBranch, artifactCommit, inspection.SHA256, parent) + identityTrailers("Composer-Deploy-Lineage-", fixtureIdentity)
	fixture.git(t, "merge", "--no-ff", "--no-edit", "--allow-unrelated-histories", "-s", "ours", "-m", message, artifactCommit)
	mergeCommit := fixture.git(t, "rev-parse", "HEAD")
	lineage, declared, err := InspectDeployMerge(context.Background(), fixture.connected, mergeCommit)
	if err != nil || !declared {
		t.Fatalf("inspect historical bootstrap: declared=%t err=%v", declared, err)
	}
	paths, err := readbackPaths(context.Background(), fixture.connected, parent, mergeCommit, lineage)
	if err != nil {
		t.Fatal(err)
	}
	return Report{
		Stage: Stage, Store: "alpha", DistRoot: fixture.dist, ConnectedRoot: fixture.connected,
		ExpectedBranch: fixtureBranch, CurrentBranch: fixtureBranch, ParentCommit: parent, ReadbackBase: parent,
		ArtifactCommit: artifactCommit, ArtifactRootSHA256: inspection.SHA256, SourceCommit: parent,
		Outcome: OutcomeMerged, LineageCommit: mergeCommit, DeployCommit: mergeCommit,
		ReadbackPaths: paths, RemoteWrite: false,
	}
}

func (fixture fixture) inspectDist(t *testing.T) overlay.ThemeTreeInspection {
	t.Helper()
	inspection, err := overlay.InspectThemeTree(fixture.dist)
	if err != nil {
		t.Fatal(err)
	}
	return inspection
}

func (fixture fixture) writeConnected(t *testing.T, relative string, body []byte) {
	t.Helper()
	writeFixtureFile(t, fixture.connected, relative, body)
}

func (fixture fixture) writeDist(t *testing.T, relative string, body []byte) {
	t.Helper()
	writeFixtureFile(t, fixture.dist, relative, body)
}

func writeFixtureFile(t *testing.T, root, relative string, body []byte) {
	t.Helper()
	target := filepath.Join(root, filepath.FromSlash(relative))
	if err := os.MkdirAll(filepath.Dir(target), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(target, body, 0o644); err != nil {
		t.Fatal(err)
	}
}

func (fixture fixture) git(t *testing.T, args ...string) string {
	t.Helper()
	command := exec.Command("git", append([]string{"-C", fixture.connected}, args...)...)
	out, err := command.CombinedOutput()
	if err != nil {
		t.Fatalf("git %s: %v\n%s", strings.Join(args, " "), err, out)
	}
	return strings.TrimSpace(string(out))
}

func gitAt(t *testing.T, root string, args ...string) string {
	t.Helper()
	if err := os.MkdirAll(root, 0o755); err != nil {
		t.Fatal(err)
	}
	command := exec.Command("git", append([]string{"-C", root}, args...)...)
	out, err := command.CombinedOutput()
	if err != nil {
		t.Fatalf("git -C %s %s: %v\n%s", root, strings.Join(args, " "), err, out)
	}
	return strings.TrimSpace(string(out))
}

var fixtureIdentity = Identity{Project: "fixture", ThemeKey: "default", ThemeRoot: "."}
