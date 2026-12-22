//go:build unix

package themefs

import (
	"io/fs"
	"os"
	"path/filepath"
	"testing"

	"golang.org/x/sys/unix"
)

func TestWalkThemeRejectsReplacedFIFO(t *testing.T) {
	root := t.TempDir()
	dir := filepath.Join(root, "assets")
	if err := os.Mkdir(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"a", "b"} {
		if err := os.WriteFile(filepath.Join(dir, name), nil, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	var visits int
	err := WalkTheme(t.Context(), root, false, func(name string, _ fs.FileMode, _ []byte) error {
		visits++
		if name == "assets/a" {
			leaf := filepath.Join(dir, "b")
			if err := os.Remove(leaf); err != nil {
				t.Fatal(err)
			}
			if err := unix.Mkfifo(leaf, 0o600); err != nil {
				t.Fatal(err)
			}
		}
		return nil
	})
	if err == nil || visits != 1 {
		t.Fatalf("visits=%d error=%v, want stopped before FIFO", visits, err)
	}
}
