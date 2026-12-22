package backfillplan

import (
	"context"
	"os"
	"path/filepath"
	"testing"
)

func TestBackfillGitApplyIgnoresAmbientRepositoryRouting(t *testing.T) {
	local := newBackfillFixture(t)
	foreign := newBackfillFixture(t)
	relative := "stores/alpha/config/settings_data.json"
	before, err := os.ReadFile(filepath.Join(foreign, relative))
	if err != nil {
		t.Fatal(err)
	}
	patch := []byte("diff --git a/stores/alpha/config/settings_data.json b/stores/alpha/config/settings_data.json\n--- a/stores/alpha/config/settings_data.json\n+++ b/stores/alpha/config/settings_data.json\n@@ -1 +1 @@\n-{\"current\":{}}\n+{\"current\":{\"color\":\"selected\"}}\n")
	t.Run("ambient foreign worktree", func(t *testing.T) {
		t.Setenv("GIT_DIR", filepath.Join(foreign, ".git"))
		t.Setenv("GIT_WORK_TREE", foreign)
		t.Setenv("GIT_INDEX_FILE", filepath.Join(foreign, ".git/index"))
		t.Setenv("GIT_COMMON_DIR", filepath.Join(foreign, ".git"))
		t.Setenv("GIT_OBJECT_DIRECTORY", filepath.Join(foreign, ".git/objects"))
		if _, err := runGitBytesInputContext(context.Background(), local, patch, "apply", "--binary", "--whitespace=nowarn", "-"); err != nil {
			t.Fatal(err)
		}
	})
	after, err := os.ReadFile(filepath.Join(foreign, relative))
	if err != nil || string(after) != string(before) {
		t.Fatal("backfill changed foreign repository")
	}
	selected, err := os.ReadFile(filepath.Join(local, relative))
	if err != nil || string(selected) != "{\"current\":{\"color\":\"selected\"}}\n" {
		t.Fatalf("backfill missed selected repository: %q %v", selected, err)
	}
}
