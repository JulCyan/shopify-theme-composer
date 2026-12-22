package theme

import (
	"bytes"
	"encoding/json"
	"path"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
)

// UnchangedInheritedApps supplements the direct subtree comparison for
// context files. Their overrides may contain neither a type nor an order.
// Resolve from the selected theme only. Never read a path from the document.
func (tree Tree) UnchangedInheritedApps(name string, before, after []byte) bool {
	if !strings.HasSuffix(name, ".json") || (!strings.HasPrefix(name, "templates/") && !strings.HasPrefix(name, "sections/")) {
		return true
	}
	var docs [2]map[string]any
	var parents [2]string
	for i, data := range [][]byte{before, after} {
		if data == nil {
			continue
		}
		doc, ok := contextDocument(data)
		if !ok {
			return false
		}
		docs[i] = doc
		parents[i], _ = doc["parent"].(string)
	}
	if parents[0] == "" && parents[1] == "" {
		return true
	}
	for i, parent := range parents {
		// Without a regional override the page falls back to its parent.
		if docs[i] == nil {
			parent = parents[1-i]
		}
		if parent == "" {
			continue
		}
		file, ok := tree[path.Join(path.Dir(name), parent)]
		if !ok || path.Base(parent) != parent || parent == path.Base(name) {
			return false
		}
		base, ok := contextDocument(file.Bytes)
		if !ok || base["parent"] != nil && base["parent"] != "" {
			return false
		}
		docs[i] = applyContextOverrides(base, docs[i])
	}
	return shopifyjson.SameAppNodes(docs[0], docs[1])
}

func contextDocument(data []byte) (map[string]any, bool) {
	raw, err := shopifyjson.SourceBytes(data)
	if err != nil {
		return nil, false
	}
	var doc map[string]any
	d := json.NewDecoder(bytes.NewReader(raw))
	d.UseNumber()
	err = d.Decode(&doc)
	return doc, err == nil && doc != nil
}

// The parent was decoded specifically for this comparison. Merge objects
// recursively, replacing arrays and instances whose type has changed.
func applyContextOverrides(base, overrides map[string]any) map[string]any {
	if kind, ok := overrides["type"].(string); ok && kind != "" && base["type"] != nil && kind != base["type"] {
		return overrides
	}
	for key, value := range overrides {
		old, ok := base[key].(map[string]any)
		next, object := value.(map[string]any)
		if ok && object {
			value = applyContextOverrides(old, next)
		}
		base[key] = value
	}
	return base
}
