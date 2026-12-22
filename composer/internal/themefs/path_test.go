package themefs

import (
	"testing"
)

func TestThemePathUsesShopifyRootsAndCanonicalNames(t *testing.T) {
	for _, root := range AllowedRootDirs() {
		t.Run(root, func(t *testing.T) {
			if !ThemePath(root + "/sample.json") {
				t.Fatal("supported theme file rejected")
			}
			for _, invalid := range []string{root, root + "/", root + "/.hidden", root + "/../custom.json", root + "-copy/file"} {
				if ThemePath(invalid) {
					t.Errorf("accepted %q", invalid)
				}
			}
		})
	}
}
