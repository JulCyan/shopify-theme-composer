package themecontext

import (
	"os"
	"path/filepath"
	"testing"
)

func TestNestedThemePathsRemainBoundToSelectedTheme(t *testing.T) {
	repo := t.TempDir()
	root := filepath.Join(repo, "themes", "alpha")
	if err := os.MkdirAll(root, 0o755); err != nil {
		t.Fatal(err)
	}
	c, err := New(repo, root, "alpha")
	if err != nil {
		t.Fatal(err)
	}
	got, err := c.RepoPath("theme/layout/theme.liquid")
	if err != nil || got != "themes/alpha/theme/layout/theme.liquid" {
		t.Fatalf("RepoPath = %q, %v", got, err)
	}
	got, err = c.ThemePath("themes/alpha/stores/beta/templates/index.json")
	if err != nil || got != "stores/beta/templates/index.json" {
		t.Fatalf("ThemePath = %q, %v", got, err)
	}
	for _, path := range []string{"themes/beta/theme/a", "themes/alpha/../beta/a", "/theme/a", "themes\\alpha\\theme\\a"} {
		if _, err := c.ThemePath(path); err == nil {
			t.Errorf("accepted outside/ambiguous path %q", path)
		}
	}
	if _, err := c.StoreRoot("../beta"); err == nil {
		t.Fatal("accepted unsafe store")
	}
}

func TestContextRejectsRootEscapeSymlinkAndIdentityReplacement(t *testing.T) {
	repo := t.TempDir()
	outside := t.TempDir()
	if _, err := New(repo, outside, "alpha"); err == nil {
		t.Fatal("accepted outside theme")
	}
	link := filepath.Join(repo, "linked")
	if err := os.Symlink(outside, link); err != nil {
		t.Fatal(err)
	}
	if _, err := New(repo, link, "alpha"); err == nil {
		t.Fatal("accepted symlink theme")
	}
	root := filepath.Join(repo, "theme")
	if err := os.Mkdir(root, 0o755); err != nil {
		t.Fatal(err)
	}
	c, err := New(repo, root, "alpha")
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(root, root+"-old"); err != nil {
		t.Fatal(err)
	}
	if err := os.Mkdir(root, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := c.Validate(); err == nil {
		t.Fatal("accepted replaced theme identity")
	}
}

func TestContextAllowsPlainProjectWithoutGitAndDefaultsThemeKey(t *testing.T) {
	repo := t.TempDir()
	c, err := New(repo, ".", "")
	if err != nil {
		t.Fatal(err)
	}
	if c.ThemeKey != "default" || c.SourceRoot() != filepath.Join(c.ThemeRoot, "theme") {
		t.Fatalf("context = %#v", c)
	}
	if _, err := New(repo, ".", "../alpha"); err == nil {
		t.Fatal("accepted unsafe theme key")
	}
}

func TestContextIdentityDistinguishesProjectsAndThemes(t *testing.T) {
	repo := t.TempDir()
	other := t.TempDir()
	a, err := New(repo, ".", "default")
	if err != nil {
		t.Fatal(err)
	}
	b, err := New(other, ".", "default")
	if err != nil {
		t.Fatal(err)
	}
	if a.Identity() == b.Identity() {
		t.Fatal("different projects share local state identity")
	}
	if err := os.Mkdir(filepath.Join(repo, "nested"), 0o755); err != nil {
		t.Fatal(err)
	}
	c, err := New(repo, "nested", "default")
	if err != nil {
		t.Fatal(err)
	}
	if c.Identity() == a.Identity() {
		t.Fatal("different theme roots share local state identity")
	}
	if c.RelativeRoot() != "nested" {
		t.Fatalf("portable root=%q", c.RelativeRoot())
	}
}
