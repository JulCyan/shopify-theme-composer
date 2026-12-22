//go:build aix || darwin || dragonfly || freebsd || linux || netbsd || openbsd || solaris

package overlay

import (
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
)

func TestThemeTreeSHA256RejectsFIFOWithoutOpeningIt(t *testing.T) {
	root := t.TempDir()
	path := filepath.Join(root, "assets", "blocked.fifo")
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := syscall.Mkfifo(path, 0o600); err != nil {
		t.Skipf("mkfifo unsupported: %v", err)
	}
	if _, err := ThemeTreeSHA256(root); err == nil || !strings.Contains(err.Error(), "regular") {
		t.Fatalf("ThemeTreeSHA256 error = %v, want FIFO rejection", err)
	}
}
