package artifactlineage

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestRunBlocksNativeRenameIntoRemoteOwnedPath(t *testing.T) {
	f := newFixture(t)
	baseline, err := os.ReadFile(filepath.Join(f.connected, "config/settings_data.json"))
	if err != nil {
		t.Fatal(err)
	}
	f.writeDist(t, "config/settings_data.json", baseline)
	original := []byte("const a = 1;\nconst b = 2;\nconst c = 3;\nconst d = 4;\nconst e = 5;\n")
	f.writeConnected(t, "assets/vendor.js", original)
	f.writeDist(t, "assets/vendor.js", original)
	f.git(t, "add", ".")
	f.git(t, "commit", "-m", "fixture baseline")
	source := f.git(t, "rev-parse", "HEAD")
	opts := Options{Identity: fixtureIdentity, Store: "alpha", SourceRoot: f.connected, DistRoot: f.dist, ConnectedRoot: f.connected, ExpectedBranch: fixtureBranch, ExpectedParent: source, SourceCommit: source, ArtifactRootSHA256: f.inspectDist(t).SHA256, RemoteOwnedPatterns: []string{"assets/app*.js"}}
	if _, err := Bootstrap(context.Background(), opts); err != nil {
		t.Fatal(err)
	}
	f.git(t, "mv", "assets/vendor.js", "assets/app.js")
	f.git(t, "commit", "-m", "fixture receiver rename")
	parent := f.git(t, "rev-parse", "HEAD")
	f.writeDist(t, "assets/vendor.js", []byte(strings.Replace(string(original), "a = 1", "a = 9", 1)))
	opts.ExpectedParent = parent
	opts.ArtifactRootSHA256 = f.inspectDist(t).SHA256
	report, err := Run(context.Background(), opts)
	if err == nil || !strings.Contains(err.Error(), "remote-owned") {
		t.Fatalf("protected rename accepted: report=%+v err=%v", report, err)
	}
	if got := f.git(t, "rev-parse", "HEAD"); got != parent {
		t.Fatalf("blocked merge committed: %s", got)
	}
	if len(report.AbortCommand) == 0 || len(report.ConflictPaths) != 1 || report.ConflictPaths[0] != "assets/app.js" {
		t.Fatalf("missing protected path recovery: %+v", report)
	}
	if got := f.git(t, "rev-parse", "MERGE_HEAD"); got != report.ArtifactCommit {
		t.Fatalf("merge state lost: %s", got)
	}
}
