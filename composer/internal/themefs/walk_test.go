package themefs

import (
	"context"
	"errors"

	"io/fs"
	"os"

	"path/filepath"

	"testing"
)

func TestWalkThemeRejectsDirectoryReplacedDuringVisit(t *testing.T) {
	for _, scenario := range []string{"different directory", "symlink to original"} {
		t.Run(scenario, func(t *testing.T) {
			root := t.TempDir()
			assets := filepath.Join(root, "assets")
			for _, dir := range []string{assets, filepath.Join(root, "replacement")} {
				if err := os.Mkdir(dir, 0o755); err != nil {
					t.Fatal(err)
				}
				for _, name := range []string{"a.txt", "b.txt"} {
					if err := os.WriteFile(filepath.Join(dir, name), []byte(dir), 0o644); err != nil {
						t.Fatal(err)
					}
				}
			}
			err := WalkTheme(t.Context(), root, false, func(name string, _ fs.FileMode, data []byte) error {
				if string(data) != assets {
					t.Errorf("visited bytes from a different directory for %q", name)
				}
				if name == "assets/a.txt" {
					if err := os.Rename(assets, filepath.Join(root, "original")); err != nil {
						t.Skipf("filesystem cannot rename directory during observation: %v", err)
					}
					if scenario == "symlink to original" {
						if err := os.Symlink("original", assets); err != nil {
							t.Skipf("cannot create symlink: %v", err)
						}
						return nil
					}
					return os.Rename(filepath.Join(root, "replacement"), assets)
				}
				return nil
			})
			if err == nil {
				t.Fatal("accepted a theme directory replaced during observation")
			}
		})
	}
}

func TestWalkThemeRejectsChangedLeaf(t *testing.T) {
	for _, change := range []string{"replace", "edit", "symlink to original", "missing", "directory"} {
		t.Run(change, func(t *testing.T) {
			root := t.TempDir()
			dir := filepath.Join(root, "assets")
			if err := os.Mkdir(dir, 0o755); err != nil {
				t.Fatal(err)
			}
			for _, name := range []string{"a", "b"} {
				if err := os.WriteFile(filepath.Join(dir, name), []byte("original"), 0o644); err != nil {
					t.Fatal(err)
				}
			}
			var visits int
			err := WalkTheme(t.Context(), root, false, func(name string, _ fs.FileMode, _ []byte) error {
				visits++
				if name != "assets/a" {
					return nil
				}
				leaf, old := filepath.Join(dir, "b"), filepath.Join(dir, ".old-b")
				if change == "edit" {
					return os.WriteFile(leaf, []byte("different content"), 0o644)
				}
				if err := os.Rename(leaf, old); err != nil {
					t.Fatal(err)
				}
				switch change {
				case "replace":
					return os.WriteFile(leaf, []byte("original"), 0o644)
				case "symlink to original":
					if err := os.Symlink(filepath.Base(old), leaf); err != nil {
						t.Skipf("cannot create symlink: %v", err)
					}
				case "directory":
					return os.Mkdir(leaf, 0o755)
				}
				return nil
			})
			if err == nil || visits != 1 {
				t.Fatalf("observed changed leaf, visits=%d error=%v", visits, err)
			}
		})
	}
}

func TestWalkThemeRejectsReboundAncestorAndCancellation(t *testing.T) {
	for _, scenario := range []string{"ancestor with same leaf", "cancel last visit"} {
		t.Run(scenario, func(t *testing.T) {
			parent := filepath.Join(t.TempDir(), "parent")
			root := filepath.Join(parent, "theme")
			if err := os.MkdirAll(filepath.Join(root, "templates"), 0o755); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(root, "templates", "last.json"), []byte("{}"), 0o644); err != nil {
				t.Fatal(err)
			}
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			err := WalkTheme(ctx, root, false, func(string, fs.FileMode, []byte) error {
				if scenario == "cancel last visit" {
					cancel()
					return nil
				}
				if err := os.Rename(parent, parent+"-old"); err != nil {
					t.Skipf("cannot rename ancestor during observation: %v", err)
				}
				if err := os.Mkdir(parent, 0o755); err != nil {
					t.Fatal(err)
				}
				return os.Rename(filepath.Join(parent+"-old", "theme"), root)
			})
			if err == nil || scenario == "cancel last visit" && !errors.Is(err, context.Canceled) {
				t.Fatalf("accepted %s: %v", scenario, err)
			}
		})
	}
}

func TestWalkThemeRefusesDisappearedEnumeratedName(t *testing.T) {
	root := t.TempDir()
	dir, err := openWalkDir(nil, root)
	if err != nil {
		t.Fatal(err)
	}
	defer dir.close()
	for _, name := range []string{"a", "b"} {
		if err := os.WriteFile(filepath.Join(root, name), nil, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	names, err := dir.file.Readdirnames(-1)
	if err != nil || len(names) != 2 {
		t.Fatalf("enumerate: %v %v", names, err)
	}
	if err := os.Remove(filepath.Join(root, "b")); err != nil {
		t.Fatal(err)
	}
	entries, err := bindWalkEntries(t.Context(), dir, names)
	if !errors.Is(err, ErrObservedFileChanged) || len(entries) != 0 {
		t.Fatalf("accepted partial frame, entries=%v err=%v", entries, err)
	}
}
