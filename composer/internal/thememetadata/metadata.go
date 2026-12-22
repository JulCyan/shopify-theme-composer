package thememetadata

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
)

const SchemaPath = "config/settings_schema.json"

type Identity struct {
	Name         string `json:"name"`
	Author       string `json:"author"`
	Version      string `json:"version"`
	SourcePath   string `json:"sourcePath"`
	SourceSHA256 string `json:"sourceSha256"`
}

func Load(c themecontext.Context) (Identity, error) {
	name, err := c.RepoPath(c.SourceDir + "/" + SchemaPath)
	if err != nil {
		return Identity{}, err
	}
	body, err := fsutil.ReadFile(c.RepoRoot, name)
	if err != nil {
		return Identity{}, fmt.Errorf("read %s: %w", name, err)
	}
	return Parse(body, name)
}

func Parse(body []byte, sourcePath string) (Identity, error) {
	digest := sha256.Sum256(body)
	body, err := shopifyjson.SourceBytes(body)
	if err != nil {
		return Identity{}, fmt.Errorf("parse %s: %w", sourcePath, err)
	}
	trimmed := bytes.TrimSpace(body)
	if len(trimmed) == 0 || trimmed[0] != '[' {
		return Identity{}, fmt.Errorf("parse %s: top-level JSON must be an array", sourcePath)
	}
	var entries []json.RawMessage
	if err := json.Unmarshal(body, &entries); err != nil {
		return Identity{}, fmt.Errorf("parse %s: %w", sourcePath, err)
	}

	var matches []map[string]json.RawMessage
	for index, raw := range entries {
		var entry map[string]json.RawMessage
		if err := json.Unmarshal(raw, &entry); err != nil {
			return Identity{}, fmt.Errorf("parse %s entry %d: %w", sourcePath, index, err)
		}
		nameRaw, ok := entry["name"]
		if !ok {
			continue
		}
		var name string
		if err := json.Unmarshal(nameRaw, &name); err != nil {
			return Identity{}, fmt.Errorf("parse %s entry %d name: must be a string", sourcePath, index)
		}
		if name == "theme_info" {
			matches = append(matches, entry)
		}
	}
	if len(matches) != 1 {
		return Identity{}, fmt.Errorf("parse %s: expected exactly one theme_info entry, got %d", sourcePath, len(matches))
	}

	name, err := requiredString(matches[0], "theme_name")
	if err != nil {
		return Identity{}, fmt.Errorf("parse %s theme_info: %w", sourcePath, err)
	}
	author, err := requiredString(matches[0], "theme_author")
	if err != nil {
		return Identity{}, fmt.Errorf("parse %s theme_info: %w", sourcePath, err)
	}
	version, err := requiredString(matches[0], "theme_version")
	if err != nil {
		return Identity{}, fmt.Errorf("parse %s theme_info: %w", sourcePath, err)
	}

	return Identity{
		Name:         name,
		Author:       author,
		Version:      version,
		SourcePath:   sourcePath,
		SourceSHA256: hex.EncodeToString(digest[:]),
	}, nil
}

func requiredString(entry map[string]json.RawMessage, key string) (string, error) {
	raw, ok := entry[key]
	if !ok {
		return "", fmt.Errorf("%s is required", key)
	}
	var value string
	if err := json.Unmarshal(raw, &value); err != nil {
		return "", fmt.Errorf("%s must be a string", key)
	}
	value = strings.TrimSpace(value)
	if value == "" {
		return "", fmt.Errorf("%s must not be empty", key)
	}
	return value, nil
}
