package runartifact

import (
	"os"
	"path/filepath"
	"testing"
)

func TestInspectSourceIgnoresAmbientRepositoryRouting(t *testing.T) {
	roots := []string{newRunProject(t), newRunProject(t)}
	for i, root := range roots {
		runGit(t, root, "init", "-b", "source")
		runGit(t, root, "config", "user.name", "Fixture")
		runGit(t, root, "config", "user.email", "fixture@example.test")
		if err := os.WriteFile(filepath.Join(root, "marker.txt"), []byte{byte('a' + i)}, 0644); err != nil {
			t.Fatal(err)
		}
		runGit(t, root, "add", ".")
		runGit(t, root, "commit", "-m", "fixture")
	}
	expected, err := InspectSource(roots[0])
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("GIT_DIR", filepath.Join(roots[1], ".git"))
	t.Setenv("GIT_WORK_TREE", roots[1])
	t.Setenv("GIT_INDEX_FILE", filepath.Join(roots[1], ".git/index"))
	t.Setenv("GIT_COMMON_DIR", filepath.Join(roots[1], ".git"))
	t.Setenv("GIT_OBJECT_DIRECTORY", filepath.Join(roots[1], ".git/objects"))
	got, err := InspectSource(roots[0])
	if err != nil {
		t.Fatal(err)
	}
	if got != expected {
		t.Fatalf("source state came from foreign repository: got=%+v want=%+v", got, expected)
	}
}
