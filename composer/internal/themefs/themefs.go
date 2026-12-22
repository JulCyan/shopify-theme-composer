package themefs

import (
	"fmt"
	"os"
	"path"
	"path/filepath"
	"slices"
	"strings"
)

type Classification string

const (
	SharedSource Classification = "shared_source"
	StoreOverlay Classification = "store_overlay"
)

var allowedRootDirs = []string{
	"assets",
	"blocks",
	"config",
	"layout",
	"locales",
	"sections",
	"snippets",
	"templates",
}

func AllowedRootDirs() []string {
	return slices.Clone(allowedRootDirs)
}

func Classify(relativePath string) Classification {
	clean := path.Clean(filepath.ToSlash(relativePath))

	if clean == "config/settings_data.json" {
		return StoreOverlay
	}
	if strings.HasPrefix(clean, "sections/") && strings.HasSuffix(clean, ".json") {
		return StoreOverlay
	}
	if strings.HasPrefix(clean, "templates/") && strings.HasSuffix(clean, ".json") {
		return StoreOverlay
	}

	return SharedSource
}

func IsAllowedRootDir(name string) bool {
	return slices.Contains(allowedRootDirs, name)
}

func ValidateThemeRoot(root string) error {
	entries, err := os.ReadDir(root)
	if err != nil {
		return fmt.Errorf("read theme root: %w", err)
	}

	for _, entry := range entries {
		if !entry.IsDir() {
			return fmt.Errorf("unsupported root file %q", entry.Name())
		}
		if !IsAllowedRootDir(entry.Name()) {
			return fmt.Errorf("unsupported root directory %q", entry.Name())
		}
	}

	return nil
}
