package shopifyjson

import (
	"bytes"
	"encoding/json"
	"reflect"
	"strconv"
	"strings"
)

func pointer(parent, key string) string {
	key = strings.ReplaceAll(strings.ReplaceAll(key, "~", "~0"), "/", "~1")
	return parent + "/" + key
}

type appLocation struct {
	pointer string
	// Zero denotes the node itself. Array positions are one-based.
	position int
}

// Compare complete app-owned subtrees by JSON pointer, including removal via an ancestor.
func appNodes(value any) map[appLocation]any {
	nodes := map[appLocation]any{}
	var visit func(string, any, []any)
	visit = func(at string, v any, order []any) {
		switch x := v.(type) {
		case map[string]any:
			kind, _ := x["type"].(string)
			if kind == "@app" || strings.HasPrefix(kind, "shopify://apps/") {
				nodes[appLocation{pointer: at}] = x
				return
			}
			for key, child := range x {
				var childOrder []any
				switch key {
				case "sections":
					childOrder, _ = x["order"].([]any)
				case "blocks":
					childOrder, _ = x["block_order"].([]any)
				}
				before := len(nodes)
				visit(pointer(at, key), child, childOrder)
				// A stable JSON pointer alone misses changes to the display
				// position of an app block or one of its ancestors.
				if len(nodes) != before && len(order) > 0 {
					for index, id := range order {
						if id == key {
							nodes[appLocation{pointer: at, position: index + 1}] = key
						}
					}
				}
			}
		case []any:
			for i, child := range x {
				visit(pointer(at, strconv.Itoa(i)), child, nil)
			}
		}
	}
	visit("", value, nil)
	return nodes
}

// SameAppNodes applies the same ownership rule to snapshots and history.
func SameAppNodes(before, after any) bool {
	return reflect.DeepEqual(appNodes(before), appNodes(after))
}

// UnchangedApps compares complete subtrees, including create, move and delete.
// nil represents a missing file. Invalid existing data must be reviewed.
func UnchangedApps(before, after []byte) bool {
	var values [2]any
	for index, raw := range [][]byte{before, after} {
		if raw == nil {
			continue
		}
		data, err := SourceBytes(raw)
		if err != nil {
			return false
		}
		decoder := json.NewDecoder(bytes.NewReader(data))
		decoder.UseNumber()
		if err := decoder.Decode(&values[index]); err != nil {
			return false
		}
	}
	return SameAppNodes(values[0], values[1])
}
