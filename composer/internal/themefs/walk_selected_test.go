package themefs

import (
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestWalkThemeSelectedVerifiesSkippedEntries(t *testing.T) {
	for _, change := range []string{"none", "edit", "missing", "symlink", "directory"} {
		t.Run(change, func(t *testing.T) {
			root := t.TempDir()
			dir := filepath.Join(root, "assets")
			if err := os.Mkdir(dir, 0o755); err != nil {
				t.Fatal(err)
			}
			for _, name := range []string{"a.json", "b.css"} {
				if err := os.WriteFile(filepath.Join(dir, name), []byte("original"), 0o644); err != nil {
					t.Fatal(err)
				}
			}
			visits := 0
			err := WalkThemeSelected(t.Context(), root, false, func(name string) bool {
				return strings.HasSuffix(name, ".json")
			}, func(name string, _ fs.FileMode, data []byte) error {
				visits++
				if name == "assets/b.css" {
					if data != nil {
						t.Fatal("read excluded asset contents")
					}
					return nil
				}
				if string(data) != "original" {
					t.Fatal("selected contents missing")
				}
				leaf := filepath.Join(dir, "b.css")
				switch change {
				case "none":
					return nil
				case "edit":
					return os.WriteFile(leaf, []byte("changed"), 0o644)
				}
				if err := os.Remove(leaf); err != nil {
					return err
				}
				switch change {
				case "symlink":
					if err := os.Symlink("a.json", leaf); err != nil {
						t.Skipf("cannot create symlink: %v", err)
					}
				case "directory":
					return os.Mkdir(leaf, 0o755)
				}
				return nil
			})
			if change == "none" {
				if err != nil || visits != 2 {
					t.Fatalf("excluded entry was not checked: visits=%d err=%v", visits, err)
				}
			} else if err == nil || visits != 1 {
				t.Fatalf("accepted excluded entry replacement: visits=%d err=%v", visits, err)
			}
		})
	}
}
