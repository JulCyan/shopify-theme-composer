package artifactlineage

import (
	"fmt"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"path"
	"strings"
)

// Identity is portable across clones and never includes a local absolute path.
type Identity struct {
	Project   string `json:"project"`
	ThemeKey  string `json:"theme_key"`
	ThemeRoot string `json:"theme_root"`
}

func (identity Identity) Validate() error {
	if !safepath.IsSafeSegment(identity.Project) || !safepath.IsSafeSegment(identity.ThemeKey) {
		return fmt.Errorf("artifact project and theme identities are required")
	}
	if identity.ThemeRoot == "" || path.IsAbs(identity.ThemeRoot) || path.Clean(identity.ThemeRoot) != identity.ThemeRoot || strings.HasPrefix(identity.ThemeRoot, "../") || identity.ThemeRoot == ".." || strings.ContainsAny(identity.ThemeRoot, "\\\x00\r\n") {
		return fmt.Errorf("artifact theme root must be a canonical repository-relative path")
	}
	return nil
}
func identityTrailers(prefix string, identity Identity) string {
	return fmt.Sprintf("%sProject: %s\n%sTheme: %s\n%sTheme-Root: %s\n", prefix, identity.Project, prefix, identity.ThemeKey, prefix, identity.ThemeRoot)
}
func parseIdentity(prefix string, trailers map[string]string) (Identity, error) {
	id := Identity{Project: trailers[prefix+"Project"], ThemeKey: trailers[prefix+"Theme"], ThemeRoot: trailers[prefix+"Theme-Root"]}
	return id, id.Validate()
}
