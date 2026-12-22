package testutil

import (
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
	"gopkg.in/yaml.v3"
)

// ConfirmFixtureSource is for reviewed synthetic multi-store inputs only.
func ConfirmFixtureSource(t testing.TB, root string) project.Project {
	t.Helper()
	p, err := project.Load(root)
	if err != nil {
		t.Fatal(err)
	}
	p.Config.Theme.SharedData, _, err = theme.InspectSource(t.Context(), p)
	if err != nil {
		t.Fatal(err)
	}
	data, err := yaml.Marshal(p.Config)
	if err != nil {
		t.Fatal(err)
	}
	if err := fsutil.AtomicWrite(p.ConfigRoot, project.ConfigName, data, 0644); err != nil {
		t.Fatal(err)
	}
	return p
}
