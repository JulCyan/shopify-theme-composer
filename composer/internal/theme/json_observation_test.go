package theme

import (
	"os"
	"path/filepath"
	"testing"
)

func TestReadObservedJSONValidatesExcludedPathCollisions(t *testing.T) {
	root := t.TempDir()
	put(t, filepath.Join(root, "assets", "one.css"), "first")
	put(t, filepath.Join(root, "assets", "ONE.css"), "second")
	entries, err := os.ReadDir(filepath.Join(root, "assets"))
	if err != nil {
		t.Fatal(err)
	}
	if len(entries) != 2 {
		t.Skip("filesystem already treats names as the same path")
	}
	if _, err := ReadObservedJSON(t.Context(), root); err == nil {
		t.Fatal("accepted excluded paths that collide on a supported filesystem")
	}
}
