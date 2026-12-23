package cli

import (
	"context"
	"encoding/json"
	"fmt"
	"maps"
	"os/exec"
	"slices"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/dev"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/quality"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/upgrade"
)

func (a *app) themeCheck(ctx context.Context) (object, error) {
	b, err := a.inspectBuild(ctx, overlay.PurposeBuild, "")
	if err != nil {
		return nil, err
	}
	if _, err := exec.LookPath("shopify"); err != nil {
		return nil, issue{4, "shopify_dependency", "未找到 Shopify CLI。", "请先安装并检查 shopify version。"}
	}
	proof, err := quality.EvaluateFrozenThemeCheck(ctx, quality.ThemeCheckOptions{
		Root: a.p.Root, CandidateFiles: b.FrozenInspection().FrozenFiles(), Config: quality.DefaultThemeCheckConfig(),
	})
	result := object{
		"remote_write": false, "inspected": proof.CandidateInspectedFiles,
		"errors": proof.Candidate.Errors, "warnings": proof.Candidate.Warnings, "passed": false,
	}
	if err != nil {
		return result, err
	}
	dest, err := b.LocalArtifact(ctx, "", "", true)
	if err != nil {
		return result, err
	}
	result["out"], result["passed"] = dest, true
	return result, nil
}

func (a *app) inspectSource(ctx context.Context) (object, error) {
	hash, paths, err := theme.InspectSource(ctx, a.p)
	if err != nil {
		return nil, err
	}
	return object{"shared_data_sha256": hash, "files": paths, "matches": hash == a.p.Config.Theme.SharedData, "remote_write": false, "next_action": "仅在这些 JSON 都可跨店复用时，将摘要填入 composer.yaml 的 theme.shared_data_sha256。"}, nil
}

func (a *app) demo(ctx context.Context) (object, error) {
	stores := a.p.Config.Stores
	if len(stores) != 2 || stores["alpha"].Domain != project.ExampleDomain || stores["beta"].Domain != project.ExampleDomain || a.p.Config.Project != "storefront" {
		return nil, usage(fmt.Sprintf("demo 仅适用于内置示例。可用店铺 %v，请使用 make build STORE=别名。", slices.Sorted(maps.Keys(stores))))
	}
	report := object{"remote_write": false}
	var builds []theme.Build
	for _, alias := range []string{"alpha", "beta"} {
		a.alias = alias
		a.store = stores[alias]
		b, err := a.inspectBuild(ctx, overlay.PurposeBuild, "")
		if err != nil {
			return nil, err
		}
		var page struct {
			Order    []string
			Sections map[string]struct {
				Type     string
				Settings struct{ Message string }
			}
		}
		if err := json.Unmarshal(b.Tree["templates/index.json"].Bytes, &page); err != nil {
			return nil, usage("当前主题没有示例首页，请运行 make build STORE=" + alias)
		}
		if _, ok := b.Tree["sections/store-message.liquid"]; !ok {
			return nil, usage("工程已替换示例，请运行 make build STORE=" + alias)
		}
		report[alias] = object{"homepage": "dist/" + alias + "/templates/index.json", "order": page.Order, "message": page.Sections["store_message"].Settings.Message}
		builds = append(builds, b)
	}
	for _, b := range builds {
		if _, err := b.LocalArtifact(ctx, "", "", true); err != nil {
			return nil, err
		}
	}
	report["next_action"] = "改 overlays/sections/store-message.liquid 观察两店变化，或只改 stores/alpha/templates/index.json。"
	return report, nil
}

func (a *app) explain(ctx context.Context) (object, error) {
	b, err := a.inspectBuild(ctx, overlay.PurposeCheck, "")
	if err != nil {
		return nil, err
	}
	name := a.o.v("file")
	file, ok := b.Tree[name]
	if !ok {
		return nil, usage("本店没有此有效文件，请核对模板引用、清单与远端保护规则。")
	}
	out := object{"store": a.alias, "file": name, "layer": file.Owner, "source": file.SourcePath, "remote_write": false}
	for _, owner := range b.MaterializedOwners() {
		if owner.RuntimePath == name {
			out["editor_writable"] = owner.RuntimeSyncWritable
			out["blocked_reason"] = owner.BlockedReason
		}
	}
	if file.Owner != theme.OwnerSource {
		for _, f := range b.FrozenSourceFiles() {
			if f.Path == name {
				out["shadowed"] = a.p.Config.Source + "/" + name
			}
		}
	} else {
		out["next_action"] = "共享原版。未登记的直接编辑须自行对照基线审阅。新增组件放入 overlays/，单店数据放入 stores/" + a.alias + "/，同名代码替换先审阅。"
	}
	affected := []string{a.alias}
	out["scope_note"] = "静态文件归属。动态 Liquid、应用和实际页面渲染需另行核实。"
	var unavailable []string
	for _, alias := range slices.Sorted(maps.Keys(a.p.Config.Stores)) {
		if alias == a.alias {
			continue
		}
		other := *a
		other.alias, other.store = alias, a.p.Config.Stores[alias]
		selected, err := other.inspectBuild(ctx, overlay.PurposeCheck, "")
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		if err != nil {
			unavailable = append(unavailable, alias)
			continue
		}
		if f, ok := selected.Tree[name]; ok && f.SourcePath == file.SourcePath {
			affected = append(affected, alias)
		}
	}
	slices.Sort(affected)
	out["affected_stores"] = affected
	if len(unavailable) > 0 {
		out["unknown_stores"] = unavailable
	}
	if strings.HasPrefix(name, "sections/") && strings.HasSuffix(name, ".liquid") {
		var pages []string
		for _, n := range theme.Paths(b.Tree) {
			if slices.Contains(b.SectionReferences(n), name) {
				pages = append(pages, n)
			}
		}
		out["referenced_by"] = pages
	}
	if refs := b.SectionReferences(name); len(refs) > 0 {
		out["sections"] = refs
		out["instances"] = b.SectionInstances(name)
	}
	return out, nil
}

func (a *app) preflight(ctx context.Context) (object, error) {
	b, err := a.inspectBuild(ctx, overlay.PurposeCheck, "")
	if err != nil {
		return nil, err
	}
	missing, _ := storeSeedFiles(b, a.store.Data)
	writable := []string{}
	for _, o := range b.MaterializedOwners() {
		if o.RuntimeSyncWritable {
			writable = append(writable, o.RuntimePath)
		}
	}
	name, err := dev.ContextName(a.p, a.alias, a.o.v("context"))
	if err != nil {
		return nil, usage("--context 需要有效的开发上下文，最长 50 个字符。")
	}
	_, cliErr := exec.LookPath("shopify")
	next := "仅在确认店铺、身份和独立 development 目标的写入授权后，在当前目录运行  " +
		a.invocation().command("dev", "--store", a.alias, "--context", name, "--execute")
	if a.store.Domain == project.ExampleDomain {
		next = "请先在 composer.yaml 配置本店真实域名，再核对开发目标。"
	}
	return object{
		"project": a.p.Config.Project, "theme": b.ThemeKey, "context": name,
		"store": a.alias, "domain": a.store.Domain, "shopify_cli_found": cliErr == nil,
		"editor_writable": writable, "missing_store_copies": theme.Paths(missing),
		"remote_verified": false, "remote_write": false, "next_action": next,
	}, nil
}

func (a *app) changeTheme(ctx context.Context) (object, error) {
	o := a.o
	if o.bool("execute") != (o.seen["plan"] && o.seen["out"]) || o.seen["plan"] != o.seen["out"] {
		return nil, usage("生成独立候选需要 --execute --plan <预演摘要> --out <全新目录>")
	}
	plan, err := upgrade.PlanChange(ctx, a.p, o.v("from"), o.v("base"))
	if err != nil {
		return nil, err
	}
	result := object{"plan": plan, "remote_write": false}
	if len(plan.Conflicts) > 0 {
		return result, conflict("原版、定制或样例有冲突，保留当前工程。")
	}
	if o.bool("execute") {
		if plan.Digest != o.v("plan") {
			return result, conflict("摘要不匹配，可能是输入已变化。请重新预演并核对 plan.digest。")
		}
		if err := plan.Stage(ctx, o.v("plan"), o.v("out")); err != nil {
			return result, err
		}
		result["out"] = o.v("out")
		result["next_action"] = "已复验各店组合。请在独立工作区核对候选输入和全部受影响店铺，再通过正常版本控制切换。"
	} else {
		args := []string{o.name}
		for _, key := range []string{"base", "from"} {
			if value := o.v(key); value != "" {
				if strings.HasPrefix(value, "-") {
					args = append(args, "--"+key+"="+value)
				} else {
					args = append(args, "--"+key, value)
				}
			}
		}
		args = append(args, "--plan", plan.Digest, "--execute")
		result["next_action"] = "核对差异、共享 JSON 和 plan.digest 后，将变量 out 设为全新的候选目录。请在当前目录用本地可执行文件直接运行  " +
			a.invocation().command(args...) + ` --out "$out"`
	}
	return result, nil
}
