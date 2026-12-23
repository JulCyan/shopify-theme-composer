package cli

import (
	"context"
	"errors"
	"maps"
	"slices"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/thememetadata"
)

func validateImportedTheme(ctx context.Context, directory string) error {
	tree, err := theme.ReadStrict(ctx, directory)
	if err != nil {
		return err
	}
	const schema = "config/settings_schema.json"
	if _, err = thememetadata.Parse(tree[schema].Bytes, schema); err != nil {
		return err
	}
	return theme.ValidateReferences(tree)
}

func (a *app) initialize(ctx context.Context) (object, error) {
	o := a.o
	var stores map[string]project.Store
	if o.v("domain") != "" || o.v("store") != "" {
		alias := o.v("store")
		if alias == "" {
			alias = "alpha"
		}
		if !project.ValidDomain(o.v("domain")) {
			return nil, usage("指定店铺时请用 --domain 提供有效 myshopify.com 域名。")
		}
		stores = map[string]project.Store{alias: {Domain: o.v("domain")}}
	}
	starter := ""
	if o.v("from") == "" {
		starter = "folio"
	}
	p, e := project.InitContext(ctx, project.InitOptions{
		Root: o.v("root"), Project: o.v("project"), From: o.v("from"), Stores: stores, Starter: starter, ValidateImport: validateImportedTheme,
	})
	var conflict *project.InitConflict
	if errors.As(e, &conflict) {
		return object{"proposed_paths": conflict.ProposedPaths}, issue{
			3, "init_conflict", "初始化遇到已有配置、主题目录或项目说明。" + e.Error(),
			"在现有项目运行 check，或选用新的 --root；原有文件均保留。",
		}
	}
	if e != nil {
		return nil, e
	}
	if starter == "" {
		starter = "import"
	}
	a.p = p
	aliases := slices.Sorted(maps.Keys(p.Config.Stores))
	return object{
		"root": p.Root, "project": p.Config.Project, "stores": aliases,
		"starter": starter, "guide": "COMPOSER.md",
		"next_action": "请阅读新工程的 COMPOSER.md，真实预览前核对店铺域名。检查新工程可在当前目录运行  " +
			a.invocation().command("check", "--store", aliases[0]),
	}, nil
}
