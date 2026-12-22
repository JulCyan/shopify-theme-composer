package overlaymanifest

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/themefs"
)

const (
	IncludeModeAll      = "all"
	IncludeModeSelected = "selected"
)

var (
	manifestIDPattern  = regexp.MustCompile(`^[a-z0-9]+(?:-[a-z0-9]+)*$`)
	payloadPathPattern = regexp.MustCompile(`^(assets|blocks|config|layout|locales|sections|snippets|templates)/[A-Za-z0-9_@+-][A-Za-z0-9._@+-]*(/[A-Za-z0-9_@+-][A-Za-z0-9._@+-]*)*$`)
)

var controlFiles = map[string]struct{}{
	"manifest.json": {},
	"patches.json":  {},
}

type Manifest struct {
	Version     int      `json:"version"`
	ID          string   `json:"id"`
	IncludeMode string   `json:"includeMode"`
	Includes    []string `json:"includes"`
	Excludes    []string `json:"excludes"`
	Stores      []string `json:"stores"`
	AllStores   bool     `json:"allStores"`
}

type Selection struct {
	Selected      []string
	Excluded      []string
	ScopeExcluded []string
}

func Load(path string) (Manifest, error) {
	expectedInfo, err := os.Lstat(path)
	if err != nil {
		return Manifest{}, fmt.Errorf("open overlay manifest: %w", err)
	}
	if expectedInfo.Mode()&os.ModeSymlink != 0 {
		return Manifest{}, fmt.Errorf("overlay manifest must not be a symlink")
	}
	if !expectedInfo.Mode().IsRegular() {
		return Manifest{}, fmt.Errorf("overlay manifest must be a regular file")
	}

	file, err := os.Open(path)
	if err != nil {
		return Manifest{}, fmt.Errorf("open overlay manifest: %w", err)
	}
	defer file.Close()
	openedInfo, err := file.Stat()
	if err != nil {
		return Manifest{}, fmt.Errorf("inspect opened overlay manifest: %w", err)
	}
	if !openedInfo.Mode().IsRegular() || !os.SameFile(expectedInfo, openedInfo) {
		return Manifest{}, fmt.Errorf("overlay manifest changed during open or is not a regular file")
	}

	return parseManifest(file)
}

// Parse validates an in-memory overlay manifest with the same rules as Load.
func Parse(body []byte) (Manifest, error) {
	return parseManifest(bytes.NewReader(body))
}

func parseManifest(input io.Reader) (Manifest, error) {
	fields, err := decodeExactManifestObject(json.NewDecoder(input))
	if err != nil {
		return Manifest{}, fmt.Errorf("parse overlay manifest: %w", err)
	}

	var manifest Manifest
	destinations := []struct {
		field       string
		destination any
	}{
		{field: "version", destination: &manifest.Version},
		{field: "id", destination: &manifest.ID},
		{field: "includeMode", destination: &manifest.IncludeMode},
		{field: "includes", destination: &manifest.Includes},
		{field: "excludes", destination: &manifest.Excludes},
		{field: "stores", destination: &manifest.Stores},
		{field: "allStores", destination: &manifest.AllStores},
	}
	for _, binding := range destinations {
		value, ok := fields[binding.field]
		if !ok {
			return Manifest{}, fmt.Errorf("overlay manifest missing required field %q", binding.field)
		}
		if bytes.Equal(bytes.TrimSpace(value), []byte("null")) {
			return Manifest{}, fmt.Errorf("overlay manifest field %q must not be null", binding.field)
		}
		if err := json.Unmarshal(value, binding.destination); err != nil {
			return Manifest{}, fmt.Errorf("parse overlay manifest field %q: %w", binding.field, err)
		}
	}
	if err := manifest.Validate(); err != nil {
		return Manifest{}, err
	}
	return manifest, nil
}

func decodeExactManifestObject(decoder *json.Decoder) (map[string]json.RawMessage, error) {
	start, err := decoder.Token()
	if err != nil {
		return nil, err
	}
	if delimiter, ok := start.(json.Delim); !ok || delimiter != '{' {
		return nil, fmt.Errorf("manifest must be a JSON object")
	}

	allowed := map[string]struct{}{
		"version": {}, "id": {}, "includeMode": {}, "includes": {},
		"excludes": {}, "stores": {}, "allStores": {},
	}
	fields := make(map[string]json.RawMessage, len(allowed))
	for decoder.More() {
		token, err := decoder.Token()
		if err != nil {
			return nil, err
		}
		field, ok := token.(string)
		if !ok {
			return nil, fmt.Errorf("manifest field name must be a string")
		}
		if _, ok := allowed[field]; !ok {
			return nil, fmt.Errorf("unknown field %q", field)
		}
		if _, duplicate := fields[field]; duplicate {
			return nil, fmt.Errorf("duplicate field %q", field)
		}
		var value json.RawMessage
		if err := decoder.Decode(&value); err != nil {
			return nil, err
		}
		fields[field] = value
	}
	if _, err := decoder.Token(); err != nil {
		return nil, err
	}
	var trailing any
	if err := decoder.Decode(&trailing); err != io.EOF {
		if err == nil {
			return nil, fmt.Errorf("trailing JSON values")
		}
		return nil, fmt.Errorf("trailing JSON values: %w", err)
	}
	return fields, nil
}

func (manifest Manifest) Validate() error {
	if manifest.Version != 2 {
		return fmt.Errorf("overlay manifest version must be 2")
	}
	if !manifestIDPattern.MatchString(manifest.ID) {
		return fmt.Errorf("overlay manifest id must be kebab-case")
	}
	switch manifest.IncludeMode {
	case IncludeModeAll:
		if len(manifest.Includes) != 0 {
			return fmt.Errorf("overlay manifest all mode requires empty includes")
		}
	case IncludeModeSelected:
		if len(manifest.Includes) == 0 {
			return fmt.Errorf("overlay manifest selected mode requires includes")
		}
	default:
		return fmt.Errorf("overlay manifest includeMode must be %q or %q", IncludeModeAll, IncludeModeSelected)
	}
	if err := validatePathList("includes", manifest.Includes); err != nil {
		return err
	}
	if err := validatePathList("excludes", manifest.Excludes); err != nil {
		return err
	}
	return validateStoreScope(manifest)
}

func (manifest Manifest) EnabledForStore(store string) bool {
	if manifest.AllStores {
		return true
	}
	for _, candidate := range manifest.Stores {
		if candidate == store {
			return true
		}
	}
	return false
}

func (manifest Manifest) Select(overlayRoot string, store string) (Selection, error) {
	if err := manifest.Validate(); err != nil {
		return Selection{}, err
	}
	payloads, err := collectPayloadPaths(overlayRoot)
	if err != nil {
		return Selection{}, err
	}
	for _, relativePath := range append(append([]string{}, manifest.Includes...), manifest.Excludes...) {
		if err := requireRegularPayload(overlayRoot, relativePath); err != nil {
			return Selection{}, err
		}
	}

	selection := Selection{
		Selected:      []string{},
		Excluded:      []string{},
		ScopeExcluded: []string{},
	}
	if !manifest.EnabledForStore(store) {
		selection.ScopeExcluded = payloads
		return selection, nil
	}

	includes := make(map[string]struct{}, len(manifest.Includes))
	for _, path := range manifest.Includes {
		includes[path] = struct{}{}
	}
	excludes := make(map[string]struct{}, len(manifest.Excludes))
	for _, path := range manifest.Excludes {
		excludes[path] = struct{}{}
	}
	for _, path := range payloads {
		_, included := includes[path]
		_, excluded := excludes[path]
		if !excluded && (manifest.IncludeMode == IncludeModeAll || included) {
			selection.Selected = append(selection.Selected, path)
			continue
		}
		selection.Excluded = append(selection.Excluded, path)
	}
	return selection, nil
}

func validatePathList(label string, paths []string) error {
	seen := make(map[string]struct{}, len(paths))
	for _, path := range paths {
		if _, control := controlFiles[path]; control {
			return fmt.Errorf("overlay manifest %s path %q is a control file", label, path)
		}
		if !payloadPathPattern.MatchString(path) || filepath.IsAbs(path) || filepath.ToSlash(filepath.Clean(filepath.FromSlash(path))) != path {
			return fmt.Errorf("overlay manifest %s path %q must be a canonical exact Shopify path", label, path)
		}
		if _, ok := seen[path]; ok {
			return fmt.Errorf("overlay manifest duplicate %s path %q", label, path)
		}
		seen[path] = struct{}{}
	}
	return nil
}

func validateStoreScope(manifest Manifest) error {
	if manifest.AllStores && len(manifest.Stores) > 0 {
		return fmt.Errorf("overlay manifest store scope is ambiguous")
	}
	if !manifest.AllStores && len(manifest.Stores) == 0 {
		return fmt.Errorf("overlay manifest store scope is required")
	}

	seen := map[string]struct{}{}
	for _, store := range manifest.Stores {
		if store == "" || strings.TrimSpace(store) != store {
			return fmt.Errorf("overlay manifest store scope contains invalid store")
		}
		if _, ok := seen[store]; ok {
			return fmt.Errorf("overlay manifest duplicate store %q", store)
		}
		seen[store] = struct{}{}
	}
	return nil
}

func collectPayloadPaths(overlayRoot string) ([]string, error) {
	rootInfo, err := os.Lstat(overlayRoot)
	if err != nil {
		return nil, fmt.Errorf("inspect overlays root: %w", err)
	}
	if rootInfo.Mode()&os.ModeSymlink != 0 {
		return nil, fmt.Errorf("overlays root must not be a symlink")
	}
	if !rootInfo.IsDir() {
		return nil, fmt.Errorf("overlays root must be a directory")
	}

	paths := []string{}
	err = filepath.WalkDir(overlayRoot, func(path string, entry os.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		relativePath, err := filepath.Rel(overlayRoot, path)
		if err != nil {
			return err
		}
		if relativePath == "." {
			return nil
		}
		relativePath = filepath.ToSlash(relativePath)
		if _, control := controlFiles[relativePath]; control {
			if entry.Type()&os.ModeSymlink != 0 {
				return fmt.Errorf("overlay control path %q must not be a symlink", relativePath)
			}
			info, err := entry.Info()
			if err != nil {
				return err
			}
			if !info.Mode().IsRegular() {
				return fmt.Errorf("overlay control path %q must be a regular file", relativePath)
			}
			return nil
		}
		if entry.Type()&os.ModeSymlink != 0 {
			return fmt.Errorf("overlay payload %q must not be a symlink", relativePath)
		}
		rootName := strings.SplitN(relativePath, "/", 2)[0]
		if !themefs.IsAllowedRootDir(rootName) {
			return fmt.Errorf("unsupported overlays root %q", rootName)
		}
		if entry.IsDir() {
			return nil
		}
		if err := validatePathList("payload", []string{relativePath}); err != nil {
			return err
		}
		info, err := entry.Info()
		if err != nil {
			return err
		}
		if !info.Mode().IsRegular() {
			return fmt.Errorf("overlay payload %q must be a regular file", relativePath)
		}
		paths = append(paths, relativePath)
		return nil
	})
	if err != nil {
		return nil, fmt.Errorf("scan overlays root: %w", err)
	}
	sort.Strings(paths)
	return paths, nil
}

func requireRegularPayload(overlayRoot string, relativePath string) error {
	path := filepath.Join(overlayRoot, filepath.FromSlash(relativePath))
	info, err := os.Lstat(path)
	if os.IsNotExist(err) {
		return fmt.Errorf("overlay manifest path %q does not exist", relativePath)
	}
	if err != nil {
		return fmt.Errorf("inspect overlay manifest path %q: %w", relativePath, err)
	}
	if info.Mode()&os.ModeSymlink != 0 {
		return fmt.Errorf("overlay manifest path %q must not be a symlink", relativePath)
	}
	if !info.Mode().IsRegular() {
		return fmt.Errorf("overlay manifest path %q must be a regular file", relativePath)
	}
	return nil
}
