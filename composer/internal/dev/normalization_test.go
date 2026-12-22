package dev

import (
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func TestBootstrapNormalizationRequiresExactSupportedShape(t *testing.T) {
	const name = "templates/index.json"
	const liquid = "sections/example.liquid"
	const schema = `{% schema %}{"blocks":[{"type":"row","settings":[{"id":"title","type":"text"}]}]}{% endschema %}`
	const original = `{"sections":{"a":{"type":"example","blocks":{"row":{"type":"row","settings":{"title":"Keep","old":"Removed"}}},"block_order":["row"]}},"order":["a"]}`
	const standard = `{"sections":{"a":{"type":"example","settings":{},"blocks":{"row":{"type":"row","settings":{"title":"Keep"}}},"block_order":["row"]}},"order":["a"]}`
	base := theme.Tree{
		name:   {Bytes: []byte(original), Mode: 0644},
		liquid: {Bytes: []byte(schema), Mode: 0644},
	}
	for _, tt := range []struct {
		title, path, readback, liquid string
		want                          bool
	}{
		{title: "empty settings and undeclared key", path: name, readback: standard, liquid: schema, want: true},
		{title: "declared value changed", path: name, readback: strings.Replace(standard, "Keep", "Changed", 1), liquid: schema},
		{title: "declared value removed", path: name, readback: strings.Replace(standard, `"title":"Keep"`, "", 1), liquid: schema},
		{title: "schema changed", path: name, readback: standard, liquid: schema + "\n"},
		{title: "unknown added key", path: name, readback: strings.Replace(standard, `"title":"Keep"`, `"title":"Keep","new":"value"`, 1), liquid: schema},
		{title: "template missing", path: name, liquid: schema},
		{title: "Liquid is not an editor document", path: liquid, readback: schema + "\n", liquid: schema},
	} {
		t.Run(tt.title, func(t *testing.T) {
			seen := theme.Tree{liquid: {Bytes: []byte(tt.liquid), Mode: 0644}}
			if tt.readback != "" {
				seen[tt.path] = theme.File{Bytes: []byte(tt.readback), Mode: 0644}
			}
			if got := bootstrapNormalization(tt.path, base, seen); got != tt.want {
				t.Fatalf("normalization = %v, want %v", got, tt.want)
			}
		})
	}
}

func TestAcknowledgedNormalizationPreservesDeclaredSetting(t *testing.T) {
	const name = "templates/index.json"
	const section = "sections/card.liquid"
	// Schema keys are case-sensitive. A second spelling must never mask a
	// declaration and turn its removal into an acknowledged normalization.
	const schema = `{% schema %}{"settings":[{"type":"text","id":"title"}],"Settings":[]}{% endschema %}`
	old := theme.Tree{name: {Bytes: []byte(`{"sections":{"one":{"type":"card","settings":{"title":"kept"}}}}`)}, section: {Bytes: []byte(schema)}}
	seen := theme.Tree{name: {Bytes: []byte(`{"sections":{"one":{"type":"card","settings":{}}}}`)}, section: old[section]}
	if editorNormalization(name, old, seen, true) {
		t.Fatal("declared setting removal accepted")
	}
}

func TestOmittedSectionSettingsRequireValidBlockDeclarations(t *testing.T) {
	const name = "templates/index.json"
	const liquid = "sections/card.liquid"
	for _, blocks := range []string{
		`[{"settings":[]}]`, `[{"type":"row","settings":[{"id":"title"}]}]`,
		`[{"type":"row","settings":[{"type":"text","id":"title"},{"type":"text","id":"title"}]}]`,
	} {
		schema := `{% schema %}{"name":"Card","blocks":` + blocks + `}{% endschema %}`
		input := theme.Tree{name: {Bytes: []byte(`{"sections":{"a":{"type":"card","settings":{"old":1}}}}`)}, liquid: {Bytes: []byte(schema)}}
		seen := theme.Tree{name: {Bytes: []byte(`{"sections":{"a":{"type":"card","settings":{}}}}`)}, liquid: input[liquid]}
		if editorNormalization(name, input, seen, true) {
			t.Errorf("accepted invalid blocks %s", blocks)
		}
	}
}
