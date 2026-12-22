package backfill

import (
	"bytes"
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

const settings = "config/settings_data.json"

const themeIdentity = `[{"name":"theme_info","theme_name":"Example","theme_author":"Example","theme_version":"1.0.0"}]`

func fixture(t *testing.T) project.Project {
	t.Helper()
	p, err := project.Init(project.InitOptions{Root: t.TempDir(), Project: "alpha", Stores: map[string]project.Store{
		"alpha": {Domain: "example.myshopify.com", RemoteOwnedPatterns: []string{"templates/app.json"}},
		"beta":  {Domain: "example.myshopify.com"},
	}})
	if err != nil {
		t.Fatal(err)
	}
	write(t, p, "theme/layout/theme.liquid", "theme")
	write(t, p, "theme/config/settings_schema.json", themeIdentity)
	return p
}

func write(t *testing.T, p project.Project, name, content string) {
	t.Helper()
	destination := filepath.Join(p.Root, name)
	if err := os.MkdirAll(filepath.Dir(destination), 0755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(destination, []byte(content), 0644); err != nil {
		t.Fatal(err)
	}
}

func tree(name, data string) theme.Tree {
	if data == "" {
		return theme.Tree{}
	}
	return theme.Tree{name: {Bytes: []byte(data), Mode: 0644}}
}

func inputs(base, candidate theme.Tree) Inputs {
	return Inputs{
		Origin: Origin{Kind: ActiveDev, BaseRef: "dev-start", Cursor: "dev-read",
			Target: &runstate.Target{Store: "alpha", Domain: "example.myshopify.com", ID: "91", Context: "alpha", Role: "development"}},
		Base: base, Candidate: candidate,
	}
}

func TestPlan(t *testing.T) {
	const app = `"ad":{"type":"shopify://apps/example/blocks/banner/alpha","enabled":true}`
	const header = `/*
 * ------------------------------------------------------------
 * IMPORTANT: The contents of this file are auto-generated.
 * ------------------------------------------------------------
 */
`
	const before = `{"sections":{` + app + `},"text":1}`
	for _, tc := range []struct{ name, path, base, current, candidate, status, result string }{
		{"remote", settings, `{"a":1}`, `{"a":1}`, `{"a":2}`, "accepted", `{"a":2}`},
		{"local only", settings, `{"a":1}`, `{"a":2}`, `{"a":1}`, "unchanged", ""},
		{"disjoint nested changes", settings, `{"x":{"a":1,"b":2}}`, `{"x":{"a":3,"b":2}}`, `{"x":{"a":1,"b":4}}`, "accepted", `{"x":{"a":3,"b":4}}`},
		{"same key conflict", settings, `{"a":1}`, `{"a":2}`, `{"a":3}`, "conflict", ""},
		{"array atomic", settings, `{"x":[0,0]}`, `{"x":[1,0]}`, `{"x":[0,1]}`, "conflict", ""},
		{"delete and add keys", settings, `{"a":1,"b":2}`, `{"a":1,"b":3}`, `{"b":2,"n":null}`, "accepted", `{"b":3,"n":null}`},
		{"delete vs edit", settings, `{"a":{"x":1}}`, `{"a":{"x":2}}`, `{}`, "conflict", ""},
		{"JSONC and large number", settings, `{"n":1}`, `{"n":1}`, header + `{"n":9007199254740993123}`, "accepted", `{"n":9007199254740993123}`},
		{"same semantics", settings, `{"n":1}`, `{"n":1}`, header + `{ "n": 1 }`, "unchanged", ""},
		{"unchanged duplicate key", settings, `{"a":1,"a":2}`, `{}`, `{"a":1,"a":2}`, "rejected", ""},
		{"duplicate key", settings, `{}`, `{}`, `{"n":1,"n":2}`, "rejected", ""},
		{"new template", "templates/index.json", "", "", `{"sections":{},"order":[]}`, "accepted", `{"sections":{},"order":[]}`},
		{"section group", "sections/header-group.json", "", "", `{"type":"header","sections":{},"order":[]}`, "accepted", `{"type":"header","sections":{},"order":[]}`},
		{"other section JSON", "sections/misc.json", "", "", `{"x":1}`, "rejected", ""},
		{"runtime code", "assets/script.js", "a", "a", "b", "rejected", ""},
		{"config schema", "config/settings_schema.json", themeIdentity, themeIdentity, "[{}]", "rejected", ""},
		{"declared remote owned", "templates/app.json", `{}`, `{}`, `{"x":1}`, "rejected", ""},
		{"file deletion", settings, `{"a":1}`, `{"a":1}`, "", "rejected", ""},
		{"unchanged app node", settings, before, before, `{"sections":{` + app + `},"text":2}`, "accepted", `{"sections":{"ad":{"type":"shopify://apps/example/blocks/banner/alpha","enabled":true}},"text":2}`},
		{"app changes", settings, before, before, `{"sections":{"ad":{"type":"shopify://apps/example/blocks/banner/alpha","enabled":false}},"text":1}`, "rejected", ""},
		{"parent removal includes app", settings, before, before, `{"text":2}`, "rejected", ""},
	} {
		t.Run(tc.name, func(t *testing.T) {
			p := fixture(t)
			if tc.current != "" {
				write(t, p, "theme/"+tc.path, tc.current)
			}
			p = testutil.ConfirmFixtureSource(t, p.ConfigRoot)
			plan, err := Plan(context.Background(), p, "alpha", inputs(tree(tc.path, tc.base), tree(tc.path, tc.candidate)))
			if err != nil {
				t.Fatal(err)
			}
			if len(plan.Entries) != 1 {
				t.Fatalf("entries = %+v", plan.Entries)
			}
			e := plan.Entries[0]
			if e.Path != tc.path || e.Status != tc.status || e.Reason == "" {
				t.Fatalf("entry = %+v", e)
			}
			if tc.status != "accepted" {
				if e.Destination != "" || len(e.Content) > 0 {
					t.Fatalf("unexpected write %+v", e)
				}
				return
			}
			var buf bytes.Buffer
			if err := json.Compact(&buf, e.Content); err != nil {
				t.Fatal(err)
			}
			if e.Destination != "stores/alpha/"+tc.path || buf.String() != tc.result {
				t.Fatalf("destination %q, merge %s", e.Destination, buf.String())
			}
		})
	}
}

func TestPlanDeleteStoreOnlyFile(t *testing.T) {
	p := fixture(t)
	write(t, p, "stores/alpha/"+settings, `{"a":1}`)
	plan, err := Plan(context.Background(), p, "alpha", inputs(tree(settings, `{"a":1}`), theme.Tree{}))
	if err != nil {
		t.Fatal(err)
	}
	if len(plan.Entries) != 1 || plan.Entries[0].Status != "accepted" || !plan.Entries[0].Delete || plan.Entries[0].Destination != "stores/alpha/"+settings {
		t.Fatalf("store deletion: %+v", plan.Entries)
	}
}

func TestFreezeOutputRejectsInheritedAppChange(t *testing.T) {
	p := fixture(t)
	write(t, p, "theme/sections/banner.liquid", "<header></header>")
	write(t, p, "stores/alpha/templates/index.json", `{"sections":{"hero":{"type":"banner","blocks":{"badge":{"type":"@app"}},"block_order":["badge"]}},"order":["hero"]}`)
	const name = "templates/index.context.ca.json"
	write(t, p, "stores/alpha/"+name, `{"parent":"index.json","sections":{}}`)
	build, err := theme.Compose(p, "alpha")
	if err != nil {
		t.Fatal(err)
	}
	owner := buildOwners(build)[name]
	plan := BackfillPlan{Entries: []Entry{{Path: name, Status: "accepted", Owner: &owner, Mode: 0644, Content: []byte(`{"parent":"index.json","sections":{"hero":{"blocks":{"badge":{"settings":{"label":"change"}}}}}}`)}}}
	if err := plan.freezeOutput(build); err != nil {
		t.Fatal(err)
	}
	if entry := plan.Entries[0]; entry.Status != "rejected" || entry.Content != nil || entry.Owner != nil || plan.ArtifactAfter != build.Digest {
		t.Fatalf("protected app entered output: %+v", entry)
	}
}
