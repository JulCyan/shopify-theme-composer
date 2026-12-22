package theme

import (
	"context"
	"fmt"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
)

// SharedData binds data that could become a fallback or be copied into a new
// store. Liquid and asset edits do not require a new acknowledgement.
func SharedData(tree Tree) (string, []string) {
	data := Tree{}
	for name, f := range tree {
		if isJSON(name) && name != "config/settings_schema.json" {
			data[name] = f
		}
	}
	return RawDigest(data), Paths(data)
}

func InspectSource(ctx context.Context, p project.Project) (string, []string, error) {
	c, err := p.ThemeContext()
	if err != nil {
		return "", nil, err
	}
	tree, err := ReadStrict(ctx, c.SourceRoot())
	if err != nil {
		return "", nil, err
	}
	for _, name := range Paths(tree) {
		if err := canonicalJSONPath(name); err != nil {
			return "", nil, err
		}
	}
	hash, paths := SharedData(tree)
	return hash, paths, nil
}

func validateShared(files []overlay.FrozenFile, expected string) error {
	tree := Tree{}
	for _, f := range files {
		if err := canonicalJSONPath(f.Path); err != nil {
			return err
		}
		m, err := overlay.GitFileModePermissions(f.Mode)
		if err != nil {
			return err
		}
		tree[f.Path] = File{Mode: m, Bytes: f.Bytes}
	}
	actual, paths := SharedData(tree)
	if expected == "" && len(paths) == 0 {
		return nil
	}
	if actual != expected {
		return fmt.Errorf("原版共享数据来源未确认（%d 个 JSON）。运行 shopify-theme-composer source（模板可用 make source），先将专属数据移至 stores/<alias>/，核对原版后更新 theme.shared_data_sha256", len(paths))
	}
	return nil
}
