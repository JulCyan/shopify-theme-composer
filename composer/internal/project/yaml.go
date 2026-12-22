package project

import (
	"bytes"
	"errors"
	"fmt"
	"io"
	"reflect"
	"strings"

	"gopkg.in/yaml.v3"
)

func decodeConfig(data []byte, config *Config) error {
	decoder := yaml.NewDecoder(bytes.NewReader(data))
	var document yaml.Node
	if err := decoder.Decode(&document); err != nil {
		return err
	}
	if len(document.Content) != 1 {
		return errors.New("expected one project configuration")
	}
	var extra yaml.Node
	if err := decoder.Decode(&extra); !errors.Is(err, io.EOF) {
		if err != nil {
			return err
		}
		return errors.New("multiple YAML documents are not allowed")
	}
	root := document.Content[0]
	if root.Kind == yaml.MappingNode {
		versions := 0
		legacy := false
		for index := 0; index < len(root.Content); index += 2 {
			if root.Content[index].Value == "source" && root.Content[index+1].Tag == "!!str" && root.Content[index+1].Value == "" {
				return errors.New("source must name a directory when specified")
			}
			if root.Content[index].Value == "version" {
				versions++
				value := root.Content[index+1]
				legacy = value.Tag == "!!int" && value.Value == "1"
			}
		}
		if versions == 1 && legacy {
			return errors.New("configuration version 1 requires explicit migration to version 2; existing files and frozen records were not changed")
		}
	}
	if err := validateNode(document.Content[0], reflect.TypeOf(*config)); err != nil {
		return err
	}
	return document.Content[0].Decode(config)
}

func validateNode(node *yaml.Node, expected reflect.Type) error {
	if expected.Kind() == reflect.Pointer {
		expected = expected.Elem()
	}
	if node.Anchor != "" || node.Kind == yaml.AliasNode {
		return fmt.Errorf("line %d: YAML anchors and aliases are not allowed", node.Line)
	}
	switch expected.Kind() {
	case reflect.Struct, reflect.Map:
		if node.Kind != yaml.MappingNode || node.Tag != "!!map" {
			return fmt.Errorf("line %d: expected a mapping", node.Line)
		}
		seen := make(map[string]bool)
		for index := 0; index < len(node.Content); index += 2 {
			key := node.Content[index]
			if err := validateNode(key, reflect.TypeFor[string]()); err != nil {
				return err
			}
			if seen[key.Value] {
				return fmt.Errorf("line %d: duplicate key %q", key.Line, key.Value)
			}
			seen[key.Value] = true
			var fieldType reflect.Type
			if expected.Kind() == reflect.Map {
				fieldType = expected.Elem()
			} else {
				for fieldIndex := 0; fieldIndex < expected.NumField(); fieldIndex++ {
					field := expected.Field(fieldIndex)
					name, _, _ := strings.Cut(field.Tag.Get("yaml"), ",")
					if name != "-" && name == key.Value {
						fieldType = field.Type
						break
					}
				}
			}
			if fieldType == nil {
				return fmt.Errorf("line %d: unknown field %q", key.Line, key.Value)
			}
			if err := validateNode(node.Content[index+1], fieldType); err != nil {
				return err
			}
		}
	case reflect.Slice:
		if node.Kind != yaml.SequenceNode || node.Tag != "!!seq" {
			return fmt.Errorf("line %d: expected a sequence", node.Line)
		}
		for _, child := range node.Content {
			if err := validateNode(child, expected.Elem()); err != nil {
				return err
			}
		}
	case reflect.String:
		if node.Kind != yaml.ScalarNode || node.Tag != "!!str" {
			return fmt.Errorf("line %d: expected a string", node.Line)
		}
	case reflect.Int:
		if node.Kind != yaml.ScalarNode || node.Tag != "!!int" {
			return fmt.Errorf("line %d: expected an integer", node.Line)
		}
	default:
		return fmt.Errorf("line %d: unsupported configuration type %s", node.Line, expected)
	}
	return nil
}
