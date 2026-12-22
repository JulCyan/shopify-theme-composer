package delivery

import (
	"bytes"
	"errors"
	"path"
	"slices"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
)

type CheckConfig struct {
	Path                      string   `json:"path"`
	SHA256                    string   `json:"sha256"`
	Bytes                     []byte   `json:"bytes"`
	UnrecognizedDisabledRules []string `json:"unrecognized_disabled_rules,omitempty"`
}

// Review contains policy provenance safe to show in CLI output and export.
func (c *CheckConfig) Review() map[string]any {
	result := map[string]any{"path": c.Path, "sha256": c.SHA256}
	if len(c.UnrecognizedDisabledRules) > 0 {
		result["unrecognized_disabled_rules"] = c.UnrecognizedDisabledRules
	}
	return result
}

func (c *CheckConfig) record(run *runstate.Run) error {
	if c == nil {
		return nil
	}
	return run.AddEvidence("theme-check-policy.json", jsonBytes(c.Review()))
}

func configName(name string) bool {
	ext := path.Ext(name)
	return fsutil.Relative(name) && (ext == ".yml" || ext == ".yaml")
}

func ReadCheckConfig(p project.Project, name string) (*CheckConfig, error) {
	if name == "" {
		return nil, nil
	}
	if !configName(name) {
		return nil, errors.New("expected a project-relative .yml or .yaml Theme Check config")
	}
	if _, err := p.IndependentFile(name); err != nil {
		return nil, err
	}
	data, err := fsutil.ReadFileLimit(p.Root, name, shopify.MaxCheckConfigBytes)
	if err != nil {
		return nil, err
	}
	inactive, err := shopify.InspectCheckConfig(data)
	if err != nil {
		return nil, err
	}
	return &CheckConfig{Path: name, SHA256: fsutil.Hash(data), Bytes: data, UnrecognizedDisabledRules: inactive}, nil
}

func (c *CheckConfig) valid() error {
	if c == nil {
		return nil
	}
	if !configName(c.Path) || c.SHA256 != fsutil.Hash(c.Bytes) {
		return ErrConflict
	}
	inactive, err := shopify.InspectCheckConfig(c.Bytes)
	if err != nil {
		return err
	}
	if !slices.Equal(inactive, c.UnrecognizedDisabledRules) {
		return ErrConflict
	}
	return nil
}

func (c *CheckConfig) Recheck(p project.Project) error {
	if c == nil {
		return nil
	}
	cur, err := ReadCheckConfig(p, c.Path)
	if err != nil || cur == nil || cur.SHA256 != c.SHA256 || !bytes.Equal(cur.Bytes, c.Bytes) {
		return errors.Join(ErrConflict, errors.New("selected Theme Check config changed or is unavailable"), err)
	}
	return nil
}
