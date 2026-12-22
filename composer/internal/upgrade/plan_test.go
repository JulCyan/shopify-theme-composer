package upgrade

import (
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func TestUpgradeDoesNotLoseLocalWork(t *testing.T) {
	f := func(s string) theme.File { return theme.File{Bytes: []byte(s), Mode: 0644} }
	base := theme.Tree{"assets/a.js": f("a"), "assets/b.js": f("b"), "assets/c.js": f("c")}
	local := theme.Tree{"assets/a.js": f("local"), "assets/b.js": f("b"), "assets/c.js": f("local")}
	next := theme.Tree{"assets/a.js": f("new"), "assets/c.js": f("c"), "assets/d.js": f("new")}
	p := compare(base, local, next)
	if len(p.Conflicts) != 1 || p.Conflicts[0] != "assets/a.js" || len(p.Deleted) != 1 || len(p.Added) != 1 || string(p.files["assets/c.js"].Bytes) != "local" {
		t.Fatal(p)
	}
}

func TestUpgradeUsesGitModeForChanges(t *testing.T) {
	const name = "layout/theme.liquid"
	base := theme.Tree{name: {Bytes: []byte("base"), Mode: 0644}}
	next := theme.Tree{name: {Bytes: []byte("next"), Mode: 0644}}
	local := theme.Tree{name: {Bytes: []byte("base"), Mode: 0600}}
	if p := compare(base, local, next); len(p.Conflicts) != 0 || len(p.Changed) != 1 {
		t.Fatalf("read permissions should not cause a content conflict: %+v", p)
	}
	local[name] = theme.File{Bytes: []byte("base"), Mode: 0700}
	if p := compare(base, local, next); len(p.Conflicts) != 1 {
		t.Fatal("owner execute change must be reviewed")
	}
}

func TestUpgradeComparesImportedJSONWithoutTransportHeader(t *testing.T) {
	const name = "templates/index.json"
	const header = "/*\n * ------------------------------------------------------------\n * IMPORTANT: The contents of this file are auto-generated.\n * ------------------------------------------------------------\n */\n"
	tree := func(body string) theme.Tree { return theme.Tree{name: {Bytes: []byte(body), Mode: 0644}} }
	base := tree(header + `{"caption":"before"}`)
	next := tree(header + `{"caption":"after"}`)
	p := compare(base, tree(`{"caption":"before"}`), next)
	if len(p.Conflicts) != 0 || len(p.Changed) != 1 || string(p.files[name].Bytes) != string(next[name].Bytes) {
		t.Fatalf("untouched import must accept next without altering bytes: %+v", p)
	}
	for _, edited := range []string{`{"caption":"local"}`, `/* custom */{"caption":"before"}`} {
		if len(compare(base, tree(edited), next).Conflicts) != 1 {
			t.Errorf("lost local edit %s", edited)
		}
	}
}
