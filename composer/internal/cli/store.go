package cli

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"path"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func (a *app) storeInit(ctx context.Context) (object, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	execute := a.o.bool("execute")
	if execute {
		// Do not change owners underneath a running watcher or a backfill.
		lease, err := runstate.DevelopmentConfigLease(a.p, false)
		if err != nil {
			return nil, err
		}
		defer lease.Close()
		unlock, err := backfill.LockIdleTheme(a.p, a.alias)
		if err != nil {
			return nil, err
		}
		defer unlock()
		current, err := project.Load(a.p.ConfigRoot)
		if err != nil {
			return nil, err
		}
		if current.Root != a.p.Root || current.RepoRoot != a.p.RepoRoot || current.Config.Digest() != a.p.Config.Digest() {
			return nil, conflict("项目或店铺配置已变化，请重新预演。")
		}
	} else if err := backfill.CheckIdleTheme(a.p); err != nil {
		return nil, err
	}
	build, err := theme.InspectLocal(ctx, a.p, a.alias, overlay.PurposeCheck, "")
	if err != nil {
		return nil, err
	}
	files, skipped := storeSeedFiles(build, a.store.Data)
	paths := theme.Paths(files)
	result := object{
		"theme": build.ThemeKey, "theme_root": build.ThemeRoot, "store": a.alias,
		"execute": execute, "remote_write": false,
		"proposed_paths": paths, "created_paths": []string{}, "skipped": skipped,
	}
	if !execute {
		return result, nil
	}
	created := make([]string, 0, len(paths))
	for _, target := range paths {
		if err := ctx.Err(); err != nil {
			return result, err
		}
		if err := fsutil.MkdirAll(a.p.Root, path.Dir(target), 0755); err != nil {
			return result, err
		}
		file := files[target]
		if err := fsutil.AtomicCreate(a.p.Root, target, file.Bytes, file.Mode); err != nil {
			if errors.Is(err, fs.ErrExist) {
				skipped[target] = "created_concurrently"
				continue
			}
			return result, fmt.Errorf("初始化 %s 失败，已创建的文件会在重试时保留。%w", target, err)
		}
		created = append(created, target)
		result["created_paths"] = created
	}
	return result, nil
}

func storeSeedFiles(build theme.Build, data string) (theme.Tree, map[string]string) {
	files := theme.Tree{}
	skipped := map[string]string{}
	// A direct-src patch retains its source owner. Seeding that path would
	// hide future changes to the governed file behind a store copy.
	governed := map[string]bool{}
	for _, patch := range build.Evaluation.Patches {
		if patch.Applicable {
			for name := range patch.ReviewedPayloadHashes {
				governed[name] = true
			}
		}
	}
	for _, name := range build.Evaluation.RemoteOwnedFiles {
		if project.StoreSeedPath(name) {
			skipped[path.Join(data, name)] = "remote_owned"
		}
	}
	for name, file := range build.Tree {
		if !project.StoreSeedPath(name) {
			continue
		}
		target := path.Join(data, name)
		switch {
		case file.Owner == theme.OwnerStore:
			skipped[target] = "existing_store"
		case governed[name]:
			skipped[target] = "patch"
		case file.Owner != theme.OwnerSource:
			skipped[target] = "shared_overlay"
		default:
			files[target] = file
		}
	}
	return files, skipped
}
