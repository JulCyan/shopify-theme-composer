package cli

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"path/filepath"
	"slices"
	"strconv"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/delivery"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/dev"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/devworkflow"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themefs"
)

func (a *app) deliveryPlan(arg string) (delivery.DeploymentPlan, error) {
	digest := arg
	if !fsutil.SHA256(arg) {
		b, e := a.readPlanFile(arg)
		if e != nil {
			return delivery.DeploymentPlan{}, e
		}
		pl, e := delivery.DecodePlan(b)
		if e != nil {
			return pl, e
		}
		if e = matchSelectedPlan(arg, pl.Digest); e != nil {
			return pl, e
		}
		digest = pl.Digest
	}
	pl, e := a.svc().LoadPlan(a.alias, digest)
	if e != nil {
		if pl.Version == 1 {
			return pl, conflict("旧版部署计划仅供审计。可用 deploy show 查看，并生成新版计划执行。")
		}
		return pl, e
	}
	return pl, pl.ValidateScope(a.p, a.alias)
}
func (a *app) showDeployment(_ context.Context) (object, error) {
	selected := a.o.v("plan")
	digest := selected
	if !fsutil.SHA256(selected) {
		body, err := a.readAuditPlanFile(selected)
		if err != nil {
			return nil, err
		}
		pl, err := delivery.DecodePlan(body)
		if err != nil {
			return nil, err
		}
		if err := matchSelectedPlan(selected, pl.Digest); err != nil {
			return nil, err
		}
		digest = pl.Digest
	}
	pl, err := a.svc().LoadAuditPlan(a.alias, digest)
	if err != nil {
		return nil, err
	}
	out := object{"plan": pl.Digest, "schema": pl.Version, "mode": pl.Mode, "target": pl.Target,
		"theme": pl.Theme, "source": pl.Source, "changes": pl.Changes, "conflicts": pl.Conflicts,
		"connector": pl.Connector, "remote_owned": pl.RemoteOwned, "remote_owned_paths": pl.RemoteOwnedPaths(), "expires": pl.Expires}
	if pl.Version == 1 {
		out["theme_check"] = pl.ThemeCheck
		out["audit_only"] = true
	} else {
		out["theme_check"] = pl.Quality
		out["evaluation"] = pl.Evaluation
	}
	return out, nil
}
func matchSelectedPlan(selector, digest string) error {
	selected := strings.TrimSuffix(filepath.Base(selector), ".json")
	if selected != digest {
		return conflict("计划正文摘要与所选摘要或文件名不一致，请核对受管计划。")
	}
	return nil
}
func (a *app) readPlanFile(arg string) ([]byte, error) {
	return a.readPlanFileAt(a.p.Root, arg)
}

func (a *app) readAuditPlanFile(arg string) ([]byte, error) {
	data, err := a.readPlanFile(arg)
	if err == nil || a.p.Root == a.p.ConfigRoot {
		return data, err
	}
	// An explicit old path can be outside the new theme root, while still
	// remaining within the original project's managed audit directories.
	_, within := fsutil.RelativeTo(a.p.Root, arg)
	if !errors.Is(err, fs.ErrNotExist) && (!filepath.IsAbs(arg) || within == nil) {
		return nil, err
	}
	data, err = a.readPlanFileAt(a.p.ConfigRoot, arg)
	if err != nil {
		return nil, err
	}
	var header struct {
		Version int
		Scope   string
	}
	if err := json.Unmarshal(data, &header); err != nil || header.Version != 1 || header.Scope != a.p.LegacyAuditScope() {
		return nil, conflict("原配置根下只能审计属于本工程的 v1 记录。")
	}
	return data, nil
}

func (a *app) readPlanFileAt(root, arg string) ([]byte, error) {
	if !filepath.IsAbs(arg) {
		arg = filepath.Join(root, arg)
	}
	rel, e := fsutil.RelativeTo(root, arg)
	if e != nil {
		return nil, conflict("计划文件须位于本项目。")
	}
	parts := strings.Split(rel, "/")
	file := parts[len(parts)-1]
	if !fsutil.SHA256(strings.TrimSuffix(file, ".json")) || !strings.HasSuffix(file, ".json") {
		return nil, usage("--plan 需要计划摘要或本项目受管的计划 JSON 文件。")
	}
	standard := len(parts) == 5 && parts[0] == project.StateDir && (parts[1] == "delivery" || parts[1] == "backfill") && parts[2] == a.alias && parts[3] == "plans"
	watcher := len(parts) == 6 && parts[0] == project.StateDir && parts[1] == "dev" && parts[2] == a.alias && parts[4] == "reviews"
	if !standard && !watcher {
		return nil, conflict("计划文件必须属于选定项目和店铺的受管目录。")
	}
	return fsutil.ReadFile(root, rel)
}
func facts(r delivery.Result) object {
	out := object{"links": r.Links, "publish": false,
		"source_drift":       r.SourceDrift,
		"connector_declared": r.Declared, "connector_binding_verified": false,
		"prepared_commit": r.Prepared, "git_push_attempted": r.GitPushAttempted,
		"git_push_acknowledged": r.GitPushAcknowledged, "git_head_verified": r.GitVerified,
		"readback_verified": r.Verified,
	}
	if r.Lineage != nil {
		out["lineage"] = r.Lineage
	}
	if r.PolicyReview != nil {
		out["theme_check_config"] = r.PolicyReview
	}
	if r.Run.ID != "" {
		out["run_id"] = r.Run.ID
		out["run"] = r.Run
	}
	return out
}
func devFacts(r dev.Result) object {
	out := object{"pending_paths": r.PendingPaths, "target": r.Target, "name": r.Name, "ready": r.Ready, "links": r.Links, "run_id": r.RunID, "runtime": r.Runtime}
	if r.Plan.Digest != "" {
		out["review"] = review(r.Plan)
		out["review_file"] = r.ReviewFile
		out["applied"] = r.Applied
		if r.Applied != nil && actionableReview(r.Plan) {
			out["next_action"] = "按 review.paths 审阅 conflict、rejected 和 deferred；已提交的 accepted 子集见 applied，处理后重新生成 backfill plan。"
		}
	}
	return out
}
func (a *app) remote(ctx context.Context) (object, error) {
	o := a.o
	d := delivery.Options{Store: a.alias, Mode: o.v("mode"), ThemeID: o.v("theme"), Context: o.v("context"), TakeLocal: o.take, CheckConfigPath: o.v("theme-check-config")}
	development := o.name == "dev" || o.name == "target inspect" && d.ThemeID == "" && d.Mode == "" && (d.Context != "" || a.store.ThemeID == "")
	if development {
		name, err := dev.ContextName(a.p, a.alias, d.Context)
		if err != nil {
			return nil, usage(err.Error())
		}
		d.Context = name
	}
	if d.ThemeID != "" && !project.ValidThemeID(d.ThemeID) {
		return nil, usage("--theme 需要准确的数字主题 ID。")
	}
	if d.Context != "" && !fsutil.Segment(d.Context) {
		return nil, usage("--context 需要有效的上下文标识。")
	}
	if o.name == "target create" && !fsutil.Segment(o.v("name")) {
		return nil, usage("--name 需要有效的唯一主题名称。")
	}
	var pl *delivery.DeploymentPlan
	if o.seen["plan"] {
		p, e := a.deliveryPlan(o.v("plan"))
		if e != nil {
			return nil, e
		}
		pl = &p
		if d.Mode != "" && d.Mode != p.Mode || d.ThemeID != "" && d.ThemeID != p.Target.ID || d.Context != "" && d.Context != p.Target.Context {
			return nil, conflict("计划与本次命令的模式、主题或上下文不同。")
		}
		d.Mode = p.Mode
		d.ThemeID = p.Target.ID
		d.Context = p.Target.Context
	}
	needsID := o.name == "readback" || o.name == "deploy plan" || o.name == "target inspect" && d.Mode == "direct"
	if needsID && d.Mode != "connector" && d.ThemeID == "" && a.store.ThemeID == "" {
		return nil, usage("请传 --theme 提供非 Live 主题 ID，或在本店配置 theme_id。")
	}
	if d.Mode == "connector" && a.store.Connector == nil {
		return nil, conflict("本店缺少 Connector 的 remote、branch 和 theme_id 声明。")
	}
	if d.Mode == "connector" && d.ThemeID != "" && d.ThemeID != a.store.Connector.ThemeID {
		return nil, conflict("明确的主题 ID 与 Connector 声明不符。")
	}
	if len(d.TakeLocal) > 0 {
		seen := map[string]bool{}
		for _, name := range d.TakeLocal {
			if !themefs.ThemePath(name) || seen[fsutil.PathKey(name)] {
				return nil, usage("--take-local 需要互不重复的有效主题路径。")
			}
			seen[fsutil.PathKey(name)] = true
		}
		b, err := theme.ComposeContext(ctx, a.p, a.alias)
		if err != nil {
			return nil, err
		}
		owned, err := a.p.RemotePolicy(a.alias)
		if err != nil {
			return nil, err
		}
		for _, name := range d.TakeLocal {
			if _, exists := b.Tree[name]; !exists || owned.Match(name) {
				return nil, conflict("--take-local 只能选择存在的本地受管文件。")
			}
		}
	}
	if o.bool("push") && d.Mode != "connector" {
		return nil, usage("--push 仅用于 Connector 计划。")
	}
	if d.CheckConfigPath != "" {
		if _, err := delivery.ReadCheckConfig(a.p, d.CheckConfigPath); err != nil {
			return nil, usage("Theme Check 配置不受支持或无法读取。" + err.Error())
		}
	}
	if o.name == "deploy apply" && pl != nil {
		if err := pl.ThemeCheckConfig.Recheck(a.p); err != nil {
			return nil, err
		}
	}
	if e := a.dependencies(ctx, d.Mode == "connector"); e != nil {
		return nil, e
	}
	svc := a.svc()
	var out object
	var e error
	switch o.name {
	case "dev", "target inspect":
		if o.name == "target inspect" && (d.ThemeID != "" || d.Mode != "" || d.Context == "" && a.store.ThemeID != "") {
			v, err := svc.TargetInspect(ctx, d)
			out = object{"target": object{"id": v.ID, "role": v.Role, "domain": v.Domain}, "links": v.Links, "ready": false}
			e = err
			break
		}
		opt := dev.Options{Store: a.alias, Context: d.Context, Execute: o.bool("execute"), Backflow: o.v("backflow"), Tools: a.tools}
		opt.Preview = o.v("preview")
		if opt.Preview == "local" {
			opt.Port, _ = strconv.Atoi(o.v("port"))
		}
		var r dev.Result
		if o.name == "dev" {
			fmt.Fprintf(a.log, "development context=%q preview=%s remote_write=true publish=false\n", d.Context, opt.Preview)
			opt.OnReady = func(v dev.Result) {
				fmt.Fprintf(a.log, "开发服务已就绪\nStorefront Preview  %s\nTheme Editor  %s\n", v.Links.Preview, v.Links.Editor)
				if opt.Preview == "local" {
					fmt.Fprintf(a.log, "本地预览  http://127.0.0.1:%d\n", opt.Port)
				} else {
					fmt.Fprintln(a.log, "本地修改同步后，刷新远端预览页面。")
				}
			}
			opt.OnReview = func(v dev.Result) { writeDevReview(a.log, v) }
			opt.OnRuntime = func(v devworkflow.WatchEvent) { writeRuntimeProgress(a.log, v) }
			r, e = dev.Run(ctx, a.p, shopify.Client{}, opt)
		} else {
			r, e = dev.Inspect(ctx, a.p, shopify.Client{}, opt)
		}
		out = devFacts(r)
		if o.name == "dev" {
			out["preview"] = opt.Preview
		}
		if o.name == "dev" && r.RunID != "" {
			actual, loadErr := runstate.Load(a.p, a.alias, r.RunID)
			if loadErr != nil {
				e = errors.Join(e, loadErr)
			} else {
				out["run"] = actual.Manifest
			}
		}
	case "target create":
		fmt.Fprintf(a.log, "unpublished name=%s remote_write=true publish=false\n", o.v("name"))
		r, err := svc.TargetCreate(ctx, delivery.CreateOptions{Store: a.alias, Context: d.Context, Name: o.v("name"), Role: o.v("role"), CheckConfigPath: d.CheckConfigPath}, delivery.Authorization{Execute: true})
		out = facts(r)
		e = err
	case "readback":
		r, err := svc.Readback(ctx, d, pl)
		out = object{"comparison": r, "readback_verified": r.Verified, "links": r.Links}
		e = err
		if e == nil && !r.Verified {
			e = conflict("主题回读有差异，见 differences。")
		}
	case "deploy plan":
		r, err := svc.Plan(ctx, d)
		out = object{"plan": r.Digest, "mode": r.Mode, "target": r.Target, "changes": r.Changes, "conflicts": r.Conflicts, "remote_owned": r.RemoteOwned, "remote_owned_paths": r.RemoteOwnedPaths(), "take_local": r.TakeLocal, "theme_check": r.Quality, "theme": r.Theme, "connector": r.Connector, "source": r.Source, "expires": r.Expires, "remote_write": false, "publish": false}
		if c := r.ThemeCheckConfig; c != nil {
			out["theme_check_config"] = c.Review()
		}
		if r.Digest != "" && err == nil {
			files := make([]object, 0, len(r.FinalTree))
			for _, name := range slices.Sorted(maps.Keys(r.FinalTree)) {
				file := r.FinalTree[name]
				files = append(files, object{"path": name, "owner": file.Owner, "source_path": file.SourcePath})
			}
			out["files"] = files
			out["plan_file"] = filepath.Join(a.p.Root, project.StateDir, "delivery", a.alias, "plans", r.Digest+".json")
		}
		e = err
	case "deploy apply":
		write := pl.Mode == "direct" || o.bool("push")
		fmt.Fprintf(a.log, "%s target=%s role=%s remote_write=%t publish=false\n", pl.Mode, pl.Target.ID, pl.Target.Role, write)
		r, err := svc.Apply(ctx, *pl, delivery.Authorization{Execute: true, Push: o.bool("push")})
		out = facts(r)
		out["remote_write"] = write
		if c := pl.ThemeCheckConfig; c != nil {
			out["theme_check_config"] = c.Review()
		}
		e = err
	default:
		return nil, errors.New("未识别的远端命令")
	}
	if _, ok := out["remote_write"]; !ok {
		out["remote_write"] = o.name == "dev" || o.name == "target create"
	}
	out["publish"] = false
	out["auth_alias"] = a.store.AuthAlias
	out["actor_verified"] = false
	out["tool_versions"] = a.tools
	return out, e
}
