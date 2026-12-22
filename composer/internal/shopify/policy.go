package shopify

import (
	"bytes"
	"errors"
	"fmt"
	"io"
	"regexp"
	"slices"
	"strings"

	"gopkg.in/yaml.v3"
)

// These public rule identifiers occur in both supported CLIs' built-in
// theme-check:all. Native Theme Check silently ignores some unknown names.
var nativeChecks = strings.Fields(`AppBlockMissingSchema AppBlockValidTags AssetPreload AssetSizeAppBlockCSS
AssetSizeAppBlockJavaScript AssetSizeCSS AssetSizeJavaScript BlockContentUsage
BlockIdUsage CdnPreconnect ContentForHeaderModification DeprecateBgsizes
DeprecateLazysizes DeprecatedFilter DeprecatedFontsOnSectionsAndBlocks
DeprecatedFontsOnSettingsData DeprecatedFontsOnSettingsSchema DeprecatedTag
DuplicateBlockArguments DuplicateContentForArguments DuplicateRenderSnippetArguments
EmptyBlockContent ExcessiveSettingsCount HardcodedRoutes ImgWidthAndHeight
JSONMissingBlock JSONMissingSection JSONSyntaxError JavascriptOncePerFile
JavascriptTagInWrongFile LiquidComplexity LiquidFreeSettings LiquidHTMLSyntaxError
LiquidNestingDepth LiquidSyntaxError MatchingTranslations MaxFileSize MissingAsset
MissingBlockArguments MissingContentForArguments MissingRenderSnippetArguments
MissingTemplate OrphanedSnippet PaginationSize ParserBlockingScript RemoteAsset
RequiredLayoutThemeObject ReservedDocParamNames SchemaOncePerFile SchemaPresetsBlockOrder
SchemaPresetsStaticBlocks SchemaSectionOrBlockOnly StaticStylesheetAndJavascriptTags
StylesheetOncePerFile StylesheetTagInWrongFile TranslationKeyExists UnclosedHTMLElement
UndefinedObject UniqueDocParamNames UniqueSettingId UniqueStaticBlockId UnknownFilter
UnrecognizedBlockArguments UnrecognizedContentForArguments
UnrecognizedRenderSnippetArguments UnsupportedDocTag UnsupportedFilterArguments
UnusedAssign UnusedDocParam ValidBlockArgumentTypes ValidBlockContentSettingType
ValidBlockTagPlacement ValidBlockTarget ValidContentForArgumentTypes
ValidContentForArguments ValidDocParamTypes ValidHTMLTranslation ValidJSON
ValidLocalBlocks ValidRenderSnippetArgumentTypes ValidSchema ValidSchemaName
ValidSchemaTranslations ValidScopedCSSClass ValidSettingsKey ValidStandardEventData
ValidStaticBlockType ValidVisibleIf VariableName`)

var checkIdentifier = regexp.MustCompile(`^[A-Z][A-Za-z0-9]{0,95}$`)

const MaxCheckConfigBytes = 64 << 10

func literal(n *yaml.Node, tag string) bool {
	return n.Tag == tag && n.Anchor == "" && n.Kind != yaml.AliasNode && n.Style&yaml.TaggedStyle == 0
}

func policyMapping(n *yaml.Node, visit func(string, *yaml.Node) error) error {
	if !literal(n, "!!map") || n.Kind != yaml.MappingNode || len(n.Content) == 0 {
		return errors.New("Theme Check config requires a nonempty mapping")
	}
	seen := map[string]bool{}
	for i := 0; i < len(n.Content); i += 2 {
		key := n.Content[i]
		if !literal(key, "!!str") || seen[key.Value] {
			return errors.New("invalid or duplicate Theme Check config key")
		}
		seen[key.Value] = true
		if err := visit(key.Value, n.Content[i+1]); err != nil {
			return err
		}
	}
	return nil
}

func checkOption(name string, n *yaml.Node) error {
	switch name {
	case "enabled":
		if literal(n, "!!bool") && (n.Value == "true" || n.Value == "false") {
			return nil
		}
	case "severity":
		if literal(n, "!!int") && slices.Contains([]string{"0", "1", "2"}, n.Value) {
			return nil
		}
		if literal(n, "!!str") && slices.Contains([]string{"error", "warning", "info", "suggestion", "style"}, n.Value) {
			return nil
		}
	}
	return fmt.Errorf("unsupported Theme Check option or value at line %d", n.Line)
}

// ValidateCheckConfig limits configuration dependencies. The native checker is
// responsible for interpreting supported check options and examining the theme.
func ValidateCheckConfig(data []byte) error {
	_, err := InspectCheckConfig(data)
	return err
}

// InspectCheckConfig also reports inactive declarations not in the reviewed
// built-in rule catalog. Never infer that such a rule is active.
func InspectCheckConfig(data []byte) ([]string, error) {
	if len(data) == 0 || len(data) > MaxCheckConfigBytes {
		return nil, errors.New("invalid Theme Check config size")
	}
	d := yaml.NewDecoder(bytes.NewReader(data))
	var doc, extra yaml.Node
	if err := d.Decode(&doc); err != nil || len(doc.Content) != 1 {
		return nil, errors.New("invalid Theme Check YAML")
	}
	if err := d.Decode(&extra); !errors.Is(err, io.EOF) {
		return nil, errors.New("expected one Theme Check YAML document")
	}
	var inactive []string
	err := policyMapping(doc.Content[0], func(name string, n *yaml.Node) error {
		if name == "extends" {
			if literal(n, "!!str") && slices.Contains([]string{"theme-check:recommended", "theme-check:all", "theme-check:theme-app-extension"}, n.Value) {
				return nil
			}
			return errors.New("expected a supported built-in Theme Check extends")
		}
		if !slices.Contains(nativeChecks, name) {
			if !checkIdentifier.MatchString(name) {
				return fmt.Errorf("unsupported Theme Check directive at line %d", n.Line)
			}
			err := policyMapping(n, func(key string, v *yaml.Node) error {
				if key != "enabled" || !literal(v, "!!bool") || v.Value != "false" {
					return fmt.Errorf("unrecognized Theme Check rule at line %d can only declare enabled: false", v.Line)
				}
				return nil
			})
			if err == nil {
				inactive = append(inactive, name)
			}
			return err
		}
		return policyMapping(n, checkOption)
	})
	slices.Sort(inactive)
	return inactive, err
}
