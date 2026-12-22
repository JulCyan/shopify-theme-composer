package theme

import (
	"strings"
	"testing"
)

func TestTemplateReferences(t *testing.T) {
	for _, tc := range []struct{ path, body, reason string }{
		{"templates/index.json", `{"sections":{"a":{"type":"hero"}},"order":["a"]}`, "sections/hero.liquid"},
		{"templates/index.json", `{"sections":{},"order":["missing"]}`, "order"},
		{"templates/index.json", `{"sections":{"a":{"type":"hero"}},"order":["a","a"]}`, "order"},
		{"templates/foo/index.json", `{}`, "directory"},
		{"sections/sub/item.liquid", "", "directory"},
		{"templates/product.liquid", "", "conflict"},
		{"templates/customers/login.json", `{"sections":{"a":{"type":"welcome"}},"order":["a"]}`, ""},
	} {
		tree := Tree{"layout/theme.liquid": {}, "templates/product.json": {Bytes: []byte(`{"sections":{},"order":[]}`)}, "sections/welcome.liquid": {}, tc.path: {Bytes: []byte(tc.body)}}
		err := ValidateReferences(tree)
		if tc.reason == "" && err != nil || tc.reason != "" && (err == nil || !strings.Contains(err.Error(), tc.reason)) {
			t.Errorf("%s expected %s got %v", tc.path, tc.reason, err)
		}
	}
}

func TestBlockReferences(t *testing.T) {
	for _, tc := range []struct{ name, attrs, want string }{
		{"null", `"block_order":null`, "block_order"},
		{"unknown", `"block_order":["missing"]`, "missing"},
		{"duplicate", `"blocks":{"a":{"type":"text"}},"block_order":["a","a"]`, "a"},
		{"nested", `"blocks":{"row":{"type":"group","blocks":{},"block_order":["lost"]}},"block_order":["row"]`, "lost"},
		{"static", `"blocks":{"logo":{"type":"icon","static":true}},"block_order":[]`, ""},
		{"mixed", `"blocks":{"logo":{"type":"icon","static":true},"ad":{"type":"shopify://apps/demo/blocks/ad/id"}},"block_order":["ad"]`, ""},
		{"static order", `"blocks":{"logo":{"type":"icon","static":true}},"block_order":["logo"]`, "logo"},
		{"omission", `"blocks":{"a":{"type":"text"}},"block_order":[]`, "a"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			const name = "sections/header-group.json"
			body := `{"sections":{"main":{"type":"hero",` + tc.attrs + `}},"order":["main"]}`
			err := ValidateReferences(Tree{"layout/theme.liquid": {}, "sections/hero.liquid": {}, name: {Bytes: []byte(body)}})
			if tc.want == "" {
				if err != nil {
					t.Fatal(err)
				}
				return
			}
			if err == nil || !strings.Contains(err.Error(), tc.want) || !strings.Contains(err.Error(), name) || !strings.Contains(err.Error(), "block_order") {
				t.Fatalf("expected %q, got %v", tc.want, err)
			}
		})
	}
}

func TestContextReferencesUseParentInstances(t *testing.T) {
	tree := Tree{"layout/theme.liquid": {}, "sections/hero.liquid": {},
		"templates/index.json": {Bytes: []byte(`{"sections":{"hero":{"type":"hero","blocks":{"copy":{"type":"text"}},"block_order":["copy"]}},"order":["hero"]}`)},
	}
	const name = "templates/index.context.ca.json"
	for _, tc := range []struct{ body, want string }{
		{`{"parent":"index.json","sections":{"hero":{"block_order":["copy"]}},"order":["hero"]}`, ""},
		{`{"parent":"index.json","sections":{"hero":{"block_order":["missing"]}}}`, "missing"},
		{`{"parent":"index.json","sections":{},"order":["unknown"]}`, "unknown"},
	} {
		tree[name] = File{Bytes: []byte(tc.body)}
		err := ValidateReferences(tree)
		if tc.want == "" && err != nil || tc.want != "" && (err == nil || !strings.Contains(err.Error(), tc.want)) {
			t.Fatalf("%s: %v", tc.body, err)
		}
	}
}

func TestSavedSectionOrders(t *testing.T) {
	for _, body := range []string{`{"current":{"sections":{"header":{"block_order":["absent"]}}}}`, `{"current":"blue","presets":{"blue":{"sections":{"header":{"block_order":["absent"]}}}}}`} {
		if err := ValidateReferences(Tree{"layout/theme.liquid": {}, "config/settings_data.json": {Bytes: []byte(body)}}); err == nil || !strings.Contains(err.Error(), "absent") {
			t.Fatalf("missing setting reference: %v", err)
		}
	}
}

func TestReferenceKeysAreCaseSensitive(t *testing.T) {
	for _, tc := range []struct{ path, body, key string }{
		{"templates/index.json", `{"sections":{"a":{"type":"missing","Type":"cover"}},"order":["a"]}`, "type"},
		{"templates/index.json", `{"sections":{},"Order":[]}`, "order"},
		{"sections/header-group.json", `{"sections":{"a":{"type":"cover","blocks":{"b":{}},"block_order":["lost"],"Block_Order":["b"]}},"order":["a"]}`, "block_order"},
		{"config/settings_data.json", `{"current":{"sections":{"a":{"blocks":{"b":{"Static":true}}}}}}`, "static"},
		{"config/settings_data.json", `{"presets":{"blue":{"Sections":{}}}}`, "sections"},
		{"config/settings_data.json", `{"current":{},"Current":{}}`, "current"},
		{"templates/index.json", `{"sections":{"Type":{"type":"cover","settings":{"Type":42,"Order":1}}},"order":["Type"]}`, ""},
	} {
		err := ValidateReferences(Tree{"layout/theme.liquid": {}, "sections/cover.liquid": {}, tc.path: {Bytes: []byte(tc.body)}})
		if tc.key == "" && err != nil || tc.key != "" && (err == nil || !strings.Contains(err.Error(), tc.key) || !strings.Contains(err.Error(), tc.path)) {
			t.Errorf("%s: expected %q, got %v", tc.body, tc.key, err)
		}
	}
}
