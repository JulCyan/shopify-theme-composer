package project

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"path"
	"path/filepath"
	"slices"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/starter"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themefs"
)

type initialFile struct {
	name string
	data []byte
}

// StoreSeedPath keeps first-project and later store initialization aligned
// with the Editor paths that can have a writable store owner.
func StoreSeedPath(name string) bool {
	if themefs.Classify(name) != themefs.StoreOverlay {
		return false
	}
	return !strings.HasPrefix(name, "sections/") ||
		(path.Dir(name) == "sections" && !strings.Contains(path.Base(name), ".context."))
}

func seedStoreData(ctx context.Context, root string, config Config) error {
	aliases := slices.Sorted(maps.Keys(config.Stores))
	if len(aliases) == 0 {
		return ctx.Err()
	}
	policies := make(map[string]pathpolicy.Policy, len(aliases))
	p := Project{Root: root, Config: config}
	for _, alias := range aliases {
		policy, err := p.RemotePolicy(alias)
		if err != nil {
			return err
		}
		policies[alias] = policy
	}
	return themefs.WalkTheme(ctx, filepath.Join(root, config.Source), false, func(name string, mode fs.FileMode, data []byte) error {
		if !StoreSeedPath(name) {
			return nil
		}
		for _, alias := range aliases {
			if err := ctx.Err(); err != nil {
				return err
			}
			if policies[alias].Match(name) {
				continue
			}
			target := config.Stores[alias].Data + "/" + name
			if err := fsutil.MkdirAll(root, path.Dir(target), 0o755); err != nil {
				return err
			}
			if err := fsutil.AtomicCreate(root, target, data, mode); err != nil {
				return fmt.Errorf("initialize store data %s: %w", target, err)
			}
		}
		return nil
	})
}

func walkStarter(ctx context.Context, name string, visit func(string, fs.FileMode, []byte) error) error {
	if name == "" {
		return ctx.Err()
	}
	if name != "folio" {
		return fmt.Errorf("unknown bundled theme %q", name)
	}
	tree, err := starter.Folio()
	if err != nil {
		return err
	}
	return fs.WalkDir(tree, ".", func(path string, entry fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if err := ctx.Err(); err != nil {
			return err
		}
		if entry.IsDir() {
			return nil
		}
		if !entry.Type().IsRegular() || !themefs.ThemePath(path) {
			return fmt.Errorf("invalid bundled theme path %q", path)
		}
		data, err := fs.ReadFile(tree, path)
		if err != nil {
			return err
		}
		return visit(path, 0o644, data)
	})
}

func projectDocuments(config Config, options InitOptions) ([]initialFile, error) {
	if options.Starter != "" && (options.Starter != "folio" || options.From != "") {
		return nil, errors.New("choose either the bundled Folio starter or a theme import directory")
	}
	resources := starter.Documents()
	guide, err := fs.ReadFile(resources, "docs/project-guide.md")
	if err != nil {
		return nil, err
	}
	patches, err := fs.ReadFile(resources, "docs/patches.md")
	if err != nil {
		return nil, err
	}
	starter := "从已有主题目录导入"
	if options.Starter == "folio" {
		starter = "Folio 原创示例（MIT），许可见 FOLIO-LICENSE.txt"
	}
	if options.Starter == "" && options.From == "" {
		starter = "空源码目录；构建前需放入完整主题"
	}
	aliases := slices.Sorted(maps.Keys(config.Stores))
	if len(aliases) == 0 {
		return nil, errors.New("a project guide requires a configured store")
	}
	// Keep the relative link valid in both the source tree and the user project.
	replace := strings.NewReplacer(
		"{{project}}", config.Project, "{{alias}}", aliases[0], "{{starter}}", starter,
		"](patches.md)", "](COMPOSER-PATCHES.md)",
	)
	files := []initialFile{
		{name: "COMPOSER.md", data: []byte(replace.Replace(string(guide)))},
		{name: "COMPOSER-PATCHES.md", data: patches},
	}
	if options.Starter == "folio" {
		license, err := fs.ReadFile(resources, "LICENSE")
		if err != nil {
			return nil, err
		}
		files = append(files, initialFile{name: "FOLIO-LICENSE.txt", data: license})
	}
	return files, nil
}
