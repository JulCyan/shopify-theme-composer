package runstate

import (
	"crypto/sha256"
	"encoding/hex"
	"io"
	"os"
	"runtime"
	"runtime/debug"
	"sync"
)

// Optional fields distinguish tools not used by an operation and legacy records.
type ToolVersions struct {
	SourceRevision string `json:"source_revision,omitempty"`
	Composer       string `json:"composer"`
	ComposerSHA256 string `json:"composer_sha256,omitempty"`
	Go             string `json:"go"`
	Shopify        string `json:"shopify,omitempty"`
	Git            string `json:"git,omitempty"`
}

// Populated by the release build from the exact archived worktree commit.
var version = "(devel)"
var revision string

var localVersions = sync.OnceValue(func() ToolVersions {
	v := ToolVersions{Go: runtime.Version(), Composer: version, SourceRevision: revision}
	if v.Composer == "(devel)" {
		if info, ok := debug.ReadBuildInfo(); ok && info.Main.Version != "" && info.Main.Replace == nil {
			v.Composer = info.Main.Version
		}
	}
	// A compiler VCS stamp can refer to an enclosing checkout when a linked
	// worktree is nested inside it. Fingerprint the executable independently.
	name, err := os.Executable()
	if err != nil {
		return v
	}
	file, err := os.Open(name)
	if err != nil {
		return v
	}
	defer file.Close()
	sum := sha256.New()
	if _, err = io.Copy(sum, file); err == nil {
		v.ComposerSHA256 = hex.EncodeToString(sum.Sum(nil))
	}
	return v
})

func LocalVersions() ToolVersions { return localVersions() }
