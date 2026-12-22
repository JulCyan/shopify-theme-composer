// Package upgrade compares upstream themes and prepares new, isolated input trees.
// No operation in this package replaces an existing project.
package upgrade

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"os"
	"path"
	"path/filepath"
	"slices"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/patchregistry"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/starter"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/thememetadata"
	"gopkg.in/yaml.v3"
)

type Plan struct {
	Added          []string `json:"added"`
	Changed        []string `json:"changed"`
	Deleted        []string `json:"deleted"`
	Conflicts      []string `json:"conflicts"`
	Preserved      []string `json:"preserved"`
	RemovedSamples []string `json:"removed_samples"`
	SharedData     string   `json:"shared_data_sha256"`
	Review         []string `json:"review_shared_data"`
	Digest         string   `json:"digest"`
	files          theme.Tree
	inputs         theme.Tree
	roots          []string
}

func equal(a, b theme.Tree, n string) bool {
	x, ax := a[n]
	y, by := b[n]
	if ax != by || overlay.GitFileModeFromFileMode(x.Mode) != overlay.GitFileModeFromFileMode(y.Mode) {
		return false
	}
	if bytes.Equal(x.Bytes, y.Bytes) {
		return true
	}
	if !strings.EqualFold(path.Ext(n), ".json") {
		return false
	}
	// init --from removes Shopify's generated header. Ignore only that
	// transport difference when comparing, retaining original candidate bytes.
	left, err := shopifyjson.SourceBytes(x.Bytes)
	if err != nil {
		return false
	}
	right, err := shopifyjson.SourceBytes(y.Bytes)
	return err == nil && bytes.Equal(left, right)
}

func compare(base, local, next theme.Tree) Plan {
	p := Plan{files: maps.Clone(next), inputs: theme.Tree{}}
	all := maps.Clone(base)
	maps.Copy(all, local)
	maps.Copy(all, next)
	for _, n := range theme.Paths(all) {
		_, before := base[n]
		_, after := next[n]
		switch {
		case equal(local, next, n):
			continue
		case !equal(local, base, n):
			if !equal(next, base, n) {
				p.Conflicts = append(p.Conflicts, n)
				continue
			}
			if f, ok := local[n]; ok {
				p.files[n] = f
			} else {
				delete(p.files, n)
			}
			p.Preserved = append(p.Preserved, n)
		case !before:
			p.Added = append(p.Added, n)
		case !after:
			p.Deleted = append(p.Deleted, n)
		default:
			p.Changed = append(p.Changed, n)
		}
	}
	return p
}

func PlanChange(ctx context.Context, pr project.Project, from, base string) (Plan, error) {
	var zero Plan
	if pr.Config.Theme.Root != "." {
		return zero, errors.New("请从项目副本手工升级嵌套主题，保留原配置根")
	}
	next, err := theme.ReadStrict(ctx, from)
	if err != nil {
		return zero, err
	}
	if _, err := thememetadata.Parse(next["config/settings_schema.json"].Bytes, "config/settings_schema.json"); err != nil {
		return zero, err
	}
	local, err := theme.ReadStrict(ctx, filepath.Join(pr.Root, pr.Config.Source))
	if err != nil {
		return zero, err
	}
	var original theme.Tree
	if base == "" {
		original = local
	} else {
		original, err = baseline(ctx, pr, base)
		if err != nil {
			return zero, err
		}
	}
	if _, ok := next["layout/theme.liquid"]; !ok {
		return zero, errors.New("新原版缺少 layout/theme.liquid")
	}
	if base != "" {
		if _, ok := original["layout/theme.liquid"]; !ok {
			return zero, errors.New("旧原版缺少 layout/theme.liquid")
		}
		if _, err := thememetadata.Parse(original["config/settings_schema.json"].Bytes, "config/settings_schema.json"); err != nil {
			return zero, fmt.Errorf("旧原版无效: %w", err)
		}
	}
	p := compare(original, local, next)
	p.roots = []string{pr.Root, from}
	if base != "" {
		if info, e := os.Stat(base); e == nil && info.IsDir() {
			p.roots = append(p.roots, base)
		}
	}
	if base == "" {
		bundle, e := starter.Folio()
		if e != nil {
			return zero, e
		}
		for _, n := range theme.Paths(local) {
			if equal(local, next, n) {
				continue
			}
			body, e := fs.ReadFile(bundle, n)
			if e != nil || !bytes.Equal(body, local[n].Bytes) || local[n].Mode.Perm()&0111 != 0 {
				p.Conflicts = append(p.Conflicts, pr.Config.Source+"/"+n)
			}
		}
	}
	for n, f := range p.files {
		p.inputs[pr.Config.Source+"/"+n] = f
	}
	// Names alone never establish that a file is disposable.
	for _, dir := range []string{"overlays", "stores"} {
		e := p.collect(ctx, pr, dir, base == "")
		if e != nil {
			return zero, e
		}
	}
	for n, data := range project.DefaultControls() {
		if _, ok := p.inputs[n]; !ok {
			p.inputs[n] = theme.File{Bytes: []byte(data), Mode: 0644}
		}
	}
	registry, err := patchregistry.Parse(p.inputs["overlays/patches.json"].Bytes)
	if err != nil {
		return zero, err
	}
	for _, patch := range registry.Patches {
		p.Conflicts = append(p.Conflicts, "review patch "+patch.ID+" in original repository")
	}
	p.SharedData, p.Review = theme.SharedData(p.files)
	cfg := pr.Config
	cfg.Theme.SharedData = p.SharedData
	data, err := yaml.Marshal(cfg)
	if err != nil {
		return zero, err
	}
	p.inputs[project.ConfigName] = theme.File{Bytes: data, Mode: 0644}
	slices.Sort(p.Conflicts)
	body, err := json.Marshal(p)
	if err != nil {
		return zero, err
	}
	p.Digest = fsutil.Hash(append(body, []byte(pr.Root+pr.Config.Digest()+theme.RawDigest(original)+theme.RawDigest(local)+theme.RawDigest(next)+inputDigest(p.inputs))...))
	return p, nil
}

func inputDigest(files theme.Tree) string {
	h := map[string]string{}
	for n, f := range files {
		h[n] = fmt.Sprintf("%o:%s", f.Mode.Perm(), fsutil.Hash(f.Bytes))
	}
	data, _ := json.Marshal(h)
	return fsutil.Hash(data)
}

func (p *Plan) collect(ctx context.Context, pr project.Project, dir string, adopt bool) error {
	root, err := fsutil.Resolve(pr.Root, dir)
	if err != nil {
		return err
	}
	if _, e := os.Lstat(root); errors.Is(e, fs.ErrNotExist) {
		return nil
	}
	return filepath.WalkDir(root, func(file string, de fs.DirEntry, e error) error {
		if e != nil {
			return e
		}
		if err := ctx.Err(); err != nil {
			return err
		}
		if de.IsDir() {
			return nil
		}
		rel, err := filepath.Rel(pr.Root, file)
		if err != nil {
			return err
		}
		n := filepath.ToSlash(rel)
		info, err := de.Info()
		if err != nil {
			return err
		}
		if !info.Mode().IsRegular() {
			return fmt.Errorf("unsafe file %s", n)
		}
		parts := strings.Split(n, "/")
		if dir == "stores" {
			if len(parts) < 4 || !strings.HasSuffix(n, ".json") || !theme.IsThemePath(strings.Join(parts[2:], "/")) {
				return fmt.Errorf("unrecognized store data %s", n)
			}
		} else if _, ok := project.DefaultControls()[n]; !ok && !theme.IsThemePath(strings.TrimPrefix(n, "overlays/")) {
			return fmt.Errorf("unrecognized overlay %s", n)
		}
		data, err := fsutil.ReadFile(pr.Root, n)
		if err != nil {
			return err
		}
		if adopt {
			if sum, known := starter.SampleSHA256(n); known {
				if sum != fsutil.Hash(data) || info.Mode().Perm()&0111 != 0 {
					p.Conflicts = append(p.Conflicts, n)
				} else {
					p.RemovedSamples = append(p.RemovedSamples, n)
				}
				return nil
			}
		}
		if dir == "overlays" {
			if _, exists := p.files[strings.TrimPrefix(n, "overlays/")]; exists {
				p.Conflicts = append(p.Conflicts, n)
			}
		}
		p.inputs[n] = theme.File{Bytes: data, Mode: info.Mode().Perm()}
		return nil
	})
}

// Stage requires a fresh destination outside all inputs. A failed validation
// discards only the private staging area, leaving the active tree untouched.
func (p Plan) Stage(ctx context.Context, reviewed, out string) error {
	if reviewed != p.Digest || reviewed == "" || len(p.Conflicts) > 0 {
		return errors.New("计划已变更或存在未解决的冲突")
	}
	dest, err := fsutil.Absolute(out)
	if err != nil {
		return err
	}
	for _, root := range p.roots {
		overlap, err := fsutil.PathsOverlap(root, dest)
		if err != nil {
			return err
		}
		if overlap {
			return errors.New("候选目录不得与原工程、基线或输入目录重叠")
		}
	}
	return fsutil.PublishDirectory(filepath.Dir(dest), filepath.Base(dest), func(stage string) error {
		for _, name := range theme.Paths(p.inputs) {
			if err := ctx.Err(); err != nil {
				return err
			}
			if dir := path.Dir(name); dir != "." {
				if err := fsutil.MkdirAll(stage, dir, 0755); err != nil {
					return err
				}
			}
			f := p.inputs[name]
			if err := fsutil.AtomicCreate(stage, name, f.Bytes, f.Mode.Perm()); err != nil {
				return err
			}
		}
		candidate, err := project.Load(stage)
		if err != nil {
			return err
		}
		for _, alias := range slices.Sorted(maps.Keys(candidate.Config.Stores)) {
			if _, err := theme.ComposeContext(ctx, candidate, alias); err != nil {
				return fmt.Errorf("%s: %w", alias, err)
			}
		}
		return nil
	}, nil)
}
