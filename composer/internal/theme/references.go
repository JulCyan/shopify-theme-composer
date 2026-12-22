package theme

import (
	"encoding/json"
	"fmt"
	"path"
	"slices"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
)

type page struct {
	Sections map[string]Instance `json:"sections"`
	Order    []string            `json:"order"`
	Parent   string              `json:"parent"`
}

// SectionReferences reports static references only. Dynamic Liquid is resolved by Shopify.
func (b Build) SectionReferences(name string) []string {
	var names []string
	for _, s := range b.sections[name] {
		if s.Type != "" {
			names = append(names, "sections/"+s.Type+".liquid")
		}
	}
	slices.Sort(names)
	return slices.Compact(names)
}

type blockOrder []string

// Missing block_order is allowed. An explicit value must be an array.
func (order *blockOrder) UnmarshalJSON(raw []byte) error {
	if string(raw) == "null" {
		return fmt.Errorf("block_order must be an array")
	}
	return json.Unmarshal(raw, (*[]string)(order))
}

// Instance exposes static identifiers without forwarding merchant settings.
type Instance struct {
	Type       string              `json:"type"`
	Blocks     map[string]Instance `json:"blocks,omitempty"`
	BlockOrder blockOrder          `json:"block_order,omitempty"`
	Static     bool                `json:"static,omitempty"`
}

// encoding/json matches struct tags case-insensitively. Only check structural
// fields here. Instance IDs and merchant settings may use arbitrary casing.
func decodeReferenceObject(raw []byte, target any, fields ...string) error {
	var members map[string]json.RawMessage
	if err := json.Unmarshal(raw, &members); err != nil {
		return err
	}
	for _, name := range sortedKeys(members) {
		for _, key := range fields {
			if name != key && strings.EqualFold(name, key) {
				return fmt.Errorf("invalid key %q, use %q", name, key)
			}
		}
	}
	return json.Unmarshal(raw, target)
}

func (node *Instance) UnmarshalJSON(raw []byte) error {
	type instance Instance
	return decodeReferenceObject(raw, (*instance)(node), "type", "blocks", "block_order", "static")
}

// SectionInstances uses the same resolved context as the frozen build.
func (b Build) SectionInstances(name string) map[string]Instance {
	return b.sections[name]
}

// A differently cased suffix must never hide a file from JSON selection,
// store ownership or reference checks on a case-sensitive filesystem.
func canonicalJSONPath(name string) error {
	if !isJSON(name) {
		return nil
	}
	if !strings.HasSuffix(name, ".json") {
		return fmt.Errorf("%s: JSON 文件扩展名须为小写 .json", name)
	}
	switch canonical := strings.ToLower(name); canonical {
	case "config/settings_data.json", "config/settings_schema.json":
		if canonical != name {
			return fmt.Errorf("%s: 请使用 %s", name, canonical)
		}
	}
	return nil
}

// ValidateReferences checks selected files, including inherited sections in
// context templates. Excluded assets cannot satisfy a reference.
func ValidateReferences(tree Tree) error {
	return validateReferences(tree, nil)
}

func validateReferences(tree Tree, resolved map[string]map[string]Instance) error {
	if _, ok := tree["layout/theme.liquid"]; !ok {
		return fmt.Errorf("missing layout/theme.liquid")
	}
	pages := map[string]page{}
	for _, name := range Paths(tree) {
		if err := canonicalJSONPath(name); err != nil {
			return err
		}
		if name == "config/settings_data.json" {
			if err := validateSavedOrders(tree[name].Bytes); err != nil {
				return fmt.Errorf("%s: %w", name, err)
			}
			continue
		}
		dir := path.Dir(name)
		if strings.Contains(dir, "/") && dir != "templates/customers" && dir != "templates/metaobject" {
			return fmt.Errorf("%s: unsupported theme directory", name)
		}
		template := strings.HasPrefix(name, "templates/")
		if !strings.HasSuffix(name, ".json") || (!template && dir != "sections") {
			continue
		}
		if _, ok := tree[strings.TrimSuffix(name, ".json")+".liquid"]; template && ok {
			return fmt.Errorf("%s: JSON / Liquid template conflict", name)
		}
		raw, err := shopifyjson.SourceBytes(tree[name].Bytes)
		if err != nil {
			return fmt.Errorf("%s: %w", name, err)
		}
		var p page
		if err = decodeReferenceObject(raw, &p, "sections", "order", "parent"); err != nil {
			return fmt.Errorf("%s: %w", name, err)
		}
		if p.Sections == nil && p.Parent == "" {
			return fmt.Errorf("%s: missing sections", name)
		}
		pages[name] = p
	}
	for _, name := range sortedKeys(pages) {
		p := pages[name]
		if p.Parent != "" {
			if path.Base(p.Parent) != p.Parent || p.Parent == path.Base(name) {
				return fmt.Errorf("%s: invalid parent %s", name, p.Parent)
			}
			base, ok := pages[path.Join(path.Dir(name), p.Parent)]
			if !ok {
				return fmt.Errorf("%s: missing parent %s", name, p.Parent)
			}
			if base.Parent != "" {
				return fmt.Errorf("%s: invalid context parent %s", name, p.Parent)
			}
			p.Sections = inheritInstances(base.Sections, p.Sections)
		}
		if resolved != nil {
			resolved[name] = p.Sections
		}
		seen := map[string]bool{}
		for _, id := range p.Order {
			if _, ok := p.Sections[id]; !ok || seen[id] || id == "" {
				return fmt.Errorf("%s: invalid order entry %q", name, id)
			}
			seen[id] = true
		}
		for _, id := range sortedKeys(p.Sections) {
			s := p.Sections[id]
			if !seen[id] && p.Parent == "" {
				return fmt.Errorf("%s: missing order entry %q", name, id)
			}
			section := "sections/" + s.Type + ".liquid"
			if _, ok := tree[section]; !ok {
				return fmt.Errorf("%s: %s refers to missing %s", name, id, section)
			}
			if err := validateBlockOrder(s, "sections."+id); err != nil {
				return fmt.Errorf("%s: %w", name, err)
			}
		}
	}
	return nil
}

// Saved settings may use a preset name instead of an inline current object.
func validateSavedOrders(body []byte) error {
	raw, err := shopifyjson.SourceBytes(body)
	if err != nil {
		return err
	}
	var saved struct {
		Current json.RawMessage            `json:"current"`
		Presets map[string]json.RawMessage `json:"presets"`
	}
	if err := decodeReferenceObject(raw, &saved, "current", "presets"); err != nil {
		return err
	}
	check := func(prefix string, data json.RawMessage) error {
		if len(data) == 0 || data[0] != '{' {
			return nil
		}
		var settings struct {
			Sections map[string]Instance `json:"sections"`
		}
		if err := decodeReferenceObject(data, &settings, "sections"); err != nil {
			return fmt.Errorf("%s: %w", prefix, err)
		}
		for _, id := range sortedKeys(settings.Sections) {
			if err := validateBlockOrder(settings.Sections[id], prefix+".sections."+id); err != nil {
				return err
			}
		}
		return nil
	}
	if err := check("current", saved.Current); err != nil {
		return err
	}
	for _, name := range sortedKeys(saved.Presets) {
		if err := check("presets."+name, saved.Presets[name]); err != nil {
			return err
		}
	}
	return nil
}

// Context files only provide overrides. Resolve inherited IDs without
// modifying the original data or leaking overrides into a sibling context.
func inheritInstances(parent, overrides map[string]Instance) map[string]Instance {
	result := make(map[string]Instance, len(parent)+len(overrides))
	for id, node := range parent {
		result[id] = node
	}
	for id, node := range overrides {
		if original, ok := parent[id]; ok && (node.Type == "" || node.Type == original.Type) {
			node.Type = original.Type
			node.Static = node.Static || original.Static
			if node.BlockOrder == nil {
				node.BlockOrder = original.BlockOrder
			}
			node.Blocks = inheritInstances(original.Blocks, node.Blocks)
		}
		result[id] = node
	}
	return result
}

func validateBlockOrder(node Instance, where string) error {
	seen := make(map[string]bool, len(node.BlockOrder))
	for _, id := range node.BlockOrder {
		block, ok := node.Blocks[id]
		if !ok || id == "" || seen[id] || block.Static {
			return fmt.Errorf("%s.block_order: invalid entry %q", where, id)
		}
		seen[id] = true
	}
	for _, id := range sortedKeys(node.Blocks) {
		child := node.Blocks[id]
		if node.BlockOrder != nil && !child.Static && !seen[id] {
			return fmt.Errorf("%s.block_order: missing entry %q", where, id)
		}
		if err := validateBlockOrder(child, where+".blocks."+id); err != nil {
			return err
		}
	}
	return nil
}
