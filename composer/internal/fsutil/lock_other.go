//go:build !darwin && !linux

package fsutil

import (
	"os"
	"path/filepath"
)

// Keep the previous exclusive-mkdir capability on hosts without the supported
// kernel lock implementation. Interrupted lock recovery is unverified there.
func lockDirectory(root, relative string) (func() error, error) {
	name := filepath.Join(relative, ".composer-operation-lock")
	if _, err := Resolve(root, filepath.ToSlash(name)); err != nil {
		return nil, err
	}
	confined, err := os.OpenRoot(root)
	if err != nil {
		return nil, err
	}
	if err := confined.Mkdir(name, 0700); err != nil {
		confined.Close()
		return nil, err
	}
	return func() error { defer confined.Close(); return confined.Remove(name) }, nil
}
