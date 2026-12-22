package cli

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"path/filepath"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/patchregistry"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themeenv"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themefs"
)

// Patch views use the composition evaluator, including blocked evaluations.
// Registry edits remain ordinary reviewable project changes.
func (a *app) patches(ctx context.Context) (object, error) {
	c, err := a.p.ThemeContext()
	if err != nil {
		return nil, err
	}
	policy, err := a.p.RemotePolicy(a.alias)
	if err != nil {
		return nil, err
	}
	const registryPath = "overlays/patches.json"
	before, err := fsutil.ReadFile(c.ThemeRoot, registryPath)
	if err != nil {
		return nil, err
	}
	registry, err := patchregistry.Load(filepath.Join(c.ThemeRoot, registryPath))
	if err != nil {
		return nil, err
	}
	inspection, err := overlay.Inspect(ctx, overlay.InspectOptions{Context: c, Store: a.alias, Purpose: overlay.PurposeCheck, RemoteOwnedPatterns: policy.Patterns()})
	if err != nil {
		return nil, err
	}
	after, err := fsutil.ReadFile(c.ThemeRoot, registryPath)
	if err != nil {
		return nil, err
	}
	if !bytes.Equal(before, after) {
		return nil, conflict("patch registry 在检查期间发生变化，请重新读取。")
	}
	report := inspection.Report()
	registryHash, err := overlay.RegistrySHA256(registry)
	if err != nil {
		return nil, err
	}
	if registryHash != report.RegistrySHA256 {
		return nil, conflict("展示的 patch registry 与冻结评估不一致，请重新读取。")
	}
	result := object{"theme": c.ThemeKey, "theme_root": c.RelativeRoot(), "store": a.alias, "preflight": inspection.PreflightStatus(), "registry": registry, "evaluation": report, "remote_write": false}
	if a.o.name == "patch show" {
		id := a.o.v("id")
		for _, entry := range registry.Patches {
			if entry.ID == id {
				for _, assessment := range report.Patches {
					if assessment.PatchID == id {
						result["patch"], result["assessment"] = entry, assessment
						paths := map[string]bool{}
						for _, change := range entry.Changes {
							paths[change.Path] = true
						}
						for _, payload := range entry.Payloads {
							paths[payload.Path] = true
						}
						owners := []overlay.MaterializedOwner{}
						for _, owner := range inspection.MaterializedOwners() {
							if paths[owner.RuntimePath] {
								owners = append(owners, owner)
							}
						}
						result["effective_owners"] = owners
						delete(result, "registry")
						return result, nil
					}
				}
				return nil, errors.New("patch registry 与 evaluation 身份不一致")
			}
		}
		return nil, fmt.Errorf("patch %q 不存在", id)
	}
	if a.o.name == "patch check" && inspection.PreflightStatus() != overlay.PreflightReady {
		return result, conflict("patch 治理检查尚未就绪，请审阅 evaluation 中的归属、范围和证据。")
	}
	return result, nil
}

// preparePatch only derives anchors from committed, locally matching objects.
// Approval, justification, scope and evidence belong to the reviewer.
func (a *app) preparePatch(ctx context.Context) (object, error) {
	name := a.o.v("file")
	policy, err := a.p.RemotePolicy(a.alias)
	if err != nil {
		return nil, err
	}
	if !themefs.ThemePath(name) || policy.Match(name) {
		return nil, usage("请选择本店允许管理的主题路径。")
	}
	c, err := a.p.ThemeContext()
	if err != nil {
		return nil, err
	}
	resolver, err := patchregistry.NewResolver(ctx, c)
	if err != nil {
		return nil, conflict("需要 Git 工作区，先提交原版和定制文件。")
	}
	git := func(object string) (string, error) {
		raw, e := themeenv.GitCommandContext(ctx, "-C", c.RepoRoot, "rev-parse", "--verify", "--end-of-options", object).Output()
		if e != nil {
			return "", conflict("缺少 Git 对象，请先提交原版和 overlays 定制。")
		}
		return strings.TrimSpace(string(raw)), nil
	}
	rev, err := git("HEAD^{commit}")
	if err != nil {
		return nil, err
	}
	vendor, err := c.RepoPath(c.SourceDir + "/" + name)
	if err != nil {
		return nil, err
	}
	payload, err := c.RepoPath("overlays/" + name)
	if err != nil {
		return nil, err
	}
	oid, err := git(rev + ":" + payload)
	if err != nil {
		return nil, err
	}
	from, err := fsutil.ReadFile(c.RepoRoot, vendor)
	if err != nil {
		return nil, err
	}
	to, err := fsutil.ReadFile(c.RepoRoot, payload)
	if err != nil {
		return nil, err
	}
	v := patchregistry.VendorBase{Path: name, Locator: patchregistry.GitObjectLocator{Kind: "git-object", Revision: rev, TreePath: vendor}, ReviewedSHA256: fsutil.Hash(from)}
	resolved, err := resolver.ResolveVendor(ctx, v)
	if err != nil {
		return nil, err
	}
	q := patchregistry.PayloadReview{Path: name, Locator: patchregistry.GitBlobLocator{Kind: "git-blob", ObjectID: oid}, ReviewedSHA256: fsutil.Hash(to)}
	if _, err = resolver.ResolvePayload(ctx, q); err != nil {
		return nil, err
	}
	change := patchregistry.PatchChange{Path: name, OldVendor: patchregistry.PatchAnchor{Locator: patchregistry.GitAnchorLocator{Kind: "git-object", Revision: rev, TreePath: vendor}, SHA256: v.ReviewedSHA256}, CurrentPatched: patchregistry.PatchAnchor{Locator: patchregistry.GitAnchorLocator{Kind: "git-blob", ObjectID: oid}, SHA256: q.ReviewedSHA256}}
	return object{"changes": []patchregistry.PatchChange{change}, "diff_command": "git diff --no-ext-diff " + resolved.ObjectID + " " + oid, "approved": false, "remote_write": false, "next_action": "核对差异，在登记表补充适用店铺、原因、风险、退出条件与真实审核证据。"}, nil
}
