// Package testutil provides shared filesystem fixtures for tests.
package testutil

import (
	"path/filepath"
	"testing"
)

// Root resolves symlinked temporary directories before testing path containment.
func Root(t testing.TB) string {
	t.Helper()
	p, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	return p
}
