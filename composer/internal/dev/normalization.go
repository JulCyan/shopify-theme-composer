package dev

import (
	"bytes"
	"encoding/json"
	"path"
	"reflect"
	"regexp"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

var liquidSchema = regexp.MustCompile(`(?s)\{%-?\s*schema\s*-?%\}(.*?)\{%-?\s*endschema\s*-?%\}`)

// bootstrapNormalization accepts only the observed representation changes on
// editor documents created from the exact frozen upload. All other changes
// remain subject to the usual baseline conflict.
func bootstrapNormalization(name string, input, observed theme.Tree) bool {
	return editorNormalization(name, input, observed, false)
}

func editorNormalization(name string, input, observed theme.Tree, sectionSettingsOnly bool) bool {
	if path.Ext(name) != ".json" || (!strings.HasPrefix(name, "templates/") && path.Dir(name) != "sections") {
		return false
	}
	upload, uploaded := input[name]
	readback, present := observed[name]
	if !uploaded || !present {
		return false
	}
	before := jsonObject(upload.Bytes)
	after := jsonObject(readback.Bytes)
	if before == nil || after == nil {
		return false
	}
	removedSetting := false
	beforeSections, afterSections := memberObject(before, "sections"), memberObject(after, "sections")
	for id, value := range beforeSections {
		oldSection, _ := value.(map[string]any)
		newSection := memberObject(afterSections, id)
		sectionType, _ := oldSection["type"].(string)
		if !fsutil.Segment(sectionType) || newSection["type"] != sectionType {
			continue
		}
		oldBlocks, newBlocks := memberObject(oldSection, "blocks"), memberObject(newSection, "blocks")
		if reflect.DeepEqual(oldSection, newSection) {
			continue
		}
		section, declared := uploadedSettings(sectionType, input, observed)
		removed := section != nil && removeUndeclaredSettings(oldSection, newSection, section)
		if sectionSettingsOnly {
			// For an acknowledged update, only removal of an undeclared section
			// setting can explain a divergent section. Preserve all other fields.
			if !removed {
				return false
			}
			removedSetting = true
			omitEmptyEditorObject(oldSection, "settings")
			omitEmptyEditorObject(newSection, "settings")
			continue
		}
		for blockID, value := range oldBlocks {
			oldBlock, _ := value.(map[string]any)
			newBlock := memberObject(newBlocks, blockID)
			blockType, _ := oldBlock["type"].(string)
			if !fsutil.Segment(blockType) || newBlock["type"] != blockType {
				continue
			}
			allowed, known := declared[blockType]
			if known && memberObject(newBlock, "settings") != nil {
				removeUndeclaredSettings(oldBlock, newBlock, allowed)
			}
			omitEmptyEditorObject(oldBlock, "settings")
			omitEmptyEditorObject(newBlock, "settings")
		}
		for _, key := range []string{"settings", "blocks"} {
			omitEmptyEditorObject(oldSection, key)
			omitEmptyEditorObject(newSection, key)
		}
		omitEmptyEditorArray(oldSection, "block_order")
		omitEmptyEditorArray(newSection, "block_order")
	}
	if sectionSettingsOnly && !removedSetting {
		return false
	}
	left, err := json.Marshal(before)
	if err != nil {
		return false
	}
	right, err := json.Marshal(after)
	if err != nil {
		return false
	}
	same, err := shopifyjson.SemanticEqual(left, right)
	return err == nil && same
}

func jsonObject(data []byte) map[string]any {
	value, err := theme.ParseJSONC(data)
	if err != nil {
		return nil
	}
	doc, _ := value.(map[string]any)
	return doc
}

func memberObject(object map[string]any, key string) map[string]any {
	child, _ := object[key].(map[string]any)
	return child
}

func omitEmptyEditorObject(doc map[string]any, key string) {
	if child := memberObject(doc, key); child != nil && len(child) == 0 {
		delete(doc, key)
	}
}

func omitEmptyEditorArray(doc map[string]any, key string) {
	if child, ok := doc[key].([]any); ok && len(child) == 0 {
		delete(doc, key)
	}
}

func removeUndeclaredSettings(before, after map[string]any, declared map[string]bool) bool {
	removed := false
	old, current := memberObject(before, "settings"), memberObject(after, "settings")
	for key := range old {
		if _, present := current[key]; !present && !declared[key] {
			delete(old, key)
			removed = true
		}
	}
	return removed
}

func settingIDs(value any) map[string]bool {
	settings, ok := value.([]any)
	if !ok {
		return nil
	}
	ids := make(map[string]bool, len(settings))
	for _, item := range settings {
		setting, ok := item.(map[string]any)
		if !ok {
			return nil
		}
		typ, ok := setting["type"].(string)
		if !ok || typ == "" {
			return nil
		}
		if _, present := setting["id"]; !present && (typ == "header" || typ == "paragraph") {
			continue
		}
		id, ok := setting["id"].(string)
		if !ok || id == "" || ids[id] {
			return nil
		}
		ids[id] = true
	}
	return ids
}

func uploadedSettings(section string, input, observed theme.Tree) (map[string]bool, map[string]map[string]bool) {
	name := path.Join("sections", section+".liquid")
	file, uploaded := input[name]
	readback, present := observed[name]
	if !uploaded || !present || !bytes.Equal(file.Bytes, readback.Bytes) {
		return nil, nil
	}
	matches := liquidSchema.FindAllSubmatch(file.Bytes, 2)
	if len(matches) != 1 {
		return nil, nil
	}
	value, err := fsutil.DecodeJSON(bytes.TrimSpace(matches[0][1]))
	schema, ok := value.(map[string]any)
	if err != nil || !ok {
		return nil, nil
	}
	blocks, ok := schema["blocks"].([]any)
	if _, present := schema["blocks"]; present && !ok {
		return nil, nil
	}
	declared := make(map[string]map[string]bool, len(blocks))
	for _, item := range blocks {
		block, ok := item.(map[string]any)
		if !ok {
			return nil, nil
		}
		typ, _ := block["type"].(string)
		if typ == "" {
			return nil, nil
		}
		if _, duplicate := declared[typ]; duplicate {
			return nil, nil
		}
		keys := settingIDs(block["settings"])
		if _, present := block["settings"]; present && keys == nil {
			return nil, nil
		}
		declared[typ] = keys
	}
	settings, present := schema["settings"]
	if !present {
		// A section can declare blocks without declaring any section settings.
		return map[string]bool{}, declared
	}
	return settingIDs(settings), declared
}
