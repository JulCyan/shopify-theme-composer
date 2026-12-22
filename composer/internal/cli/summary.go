package cli

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"maps"
	"os"
	"slices"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
)

const retainedHint = "先等 Editor 回写结束。若仍有残留，请停止本工程开发，备份并核对 owner 指向的文件、original 和可能存在的 original.undo，人工合并后将保留目录移出 .composer。"

func recoveryHint(j backfill.PendingJournal, rootFlag string) string {
	if j.Plan == "" {
		return "保留事务目录，用原店铺配置核对 pending.json 与计划。验证前不要执行恢复。"
	}
	return fmt.Sprintf("先等回流结束并复查 status。若仍挂起，用 shopify-theme-composer backfill show --store %[1]s --plan %[2]s%[3]s 核对后，再运行 shopify-theme-composer backfill recover --store %[1]s --plan %[2]s --execute%[3]s", j.Store, j.Plan, rootFlag)
}

// List is newest first. An observation is a separate run and never rewrites
// the stopped session. Do not infer process liveness from a manifest.
func recentDevelopment(runs []runstate.Manifest) []runstate.Manifest {
	var recent []runstate.Manifest
	seen := map[string]bool{}
	for _, r := range runs {
		if (r.Command == "dev" || r.Command == "dev-observe") && !seen[r.Context] {
			seen[r.Context] = true
			recent = append(recent, r)
		}
	}
	return recent
}

// Use only the final, hash-checked diagnosis, never a transient auth warning.
func (a *app) pollingStops(runs []runstate.Manifest) ([]string, error) {
	var ids []string
	for _, m := range recentDevelopment(runs) {
		if m.Version != 2 || m.Command != "dev" || m.Status != runstate.Incomplete ||
			!slices.ContainsFunc(m.Evidence, func(ev runstate.EvidenceFile) bool { return ev.Path == "external-failure.json" }) {
			continue
		}
		r, err := runstate.Load(a.p, a.alias, m.ID)
		if err != nil {
			return nil, err
		}
		data, err := readEvidence(r, "external-failure.json")
		if err != nil {
			return nil, err
		}
		var detail shopify.ExternalFailure
		if err := json.Unmarshal(data, &detail); err != nil {
			return nil, err
		}
		if detail.Action == "theme.dev" && detail.Phase == "stream" && detail.Reason == "polling_exhausted" {
			ids = append(ids, m.ID)
		}
	}
	return ids, nil
}

func cleanDevStop(name string, res object, err error) bool {
	m, ok := res["run"].(runstate.Manifest)
	pending, known := res["pending_paths"].([]string)
	return name == "dev" && ok && m.Status == runstate.Succeeded && res["ready"] == true &&
		known && len(pending) == 0 && errors.Is(err, context.Canceled)
}

func writeSummary(w io.Writer, name string, res object, err error, rootFlag string) bool {
	switch name {
	case "demo":
		if err != nil {
			return false
		}
		fmt.Fprintln(w, "双店构建完成 · 仅本地")
		for _, alias := range []string{"alpha", "beta"} {
			page, ok := res[alias].(object)
			if !ok {
				return false
			}
			fmt.Fprintf(w, "  %-6s %s  %s\n    顺序 %v\n", alias, page["message"], page["homepage"], page["order"])
		}
		fmt.Fprintln(w, res["next_action"])
		return true
	case "status", "doctor":
		runs, ok := res["runs"].([]runstate.Manifest)
		if !ok {
			return false
		}
		fmt.Fprintf(w, "%s · %s（%s） 共 %d 条运行记录，加 --json 查看完整历史。\n", res["project"], res["store"], res["domain"], len(runs))
		fmt.Fprintf(w, "工程目录  %q\n", res["root"])
		if checks, ok := res["dependencies"].(object); ok {
			tools, _ := res["tool_versions"].(runstate.ToolVersions)
			for _, dep := range []struct{ name, version string }{{"shopify", tools.Shopify}, {"git", tools.Git}} {
				check, _ := checks[dep.name].(object)
				if check["available"] == true {
					fmt.Fprintf(w, "%s  %s\n", dep.name, dep.version)
				} else {
					fmt.Fprintf(w, "%s  %s  %s\n", dep.name, check["code"], check["next_action"])
				}
			}
			fmt.Fprintln(w, "这里只检查工具版本。未运行 Theme Check，也未验证登录身份或 Connector 绑定。")
		}
		pending, _ := res["pending_backfills"].([]backfill.PendingJournal)
		for _, j := range pending {
			fmt.Fprintf(w, "店铺 %s 有未完成的回流。%s\n", j.Store, recoveryHint(j, rootFlag))
		}
		attempts, _ := res["unlinked_backfill_by_store"].(map[string][]string)
		for _, store := range slices.Sorted(maps.Keys(attempts)) {
			fmt.Fprintf(w, "店铺 %s 有 %d 条未关联回流记录。请在操作结束后核对 .composer/backfill/%s/attempts 与 pending.json。\n", store, len(attempts[store]), store)
		}
		if dir, ok := res["retained_edit"].(string); ok {
			fmt.Fprintf(w, "待核对的 Editor 写入 %q。%s\n", dir, retainedHint)
		}
		if len(runs) == 0 {
			return true
		}
		if r := runs[0]; r.Command != "dev" && r.Command != "dev-observe" {
			fmt.Fprintf(w, "最近运行  %s  %s  %s\n", r.Command, r.Status, r.ID)
		}
		stopped, _ := res["polling_exhausted_runs"].([]string)
		for _, r := range recentDevelopment(runs) {
			label := "开发记录"
			if r.Command == "dev-observe" {
				label = "独立观察"
			}
			fmt.Fprintf(w, "%s  %q  %s  %s\n", label, r.Context, r.Status, r.ID)
			if slices.Contains(stopped, r.ID) {
				fmt.Fprintln(w, "Shopify CLI 连续轮询失败，监听已停止。先核对网络与 CLI 登录状态。")
			}
			if !r.Status.Terminal() {
				fmt.Fprintln(w, "仅为上次记录，未核实进程是否在线。")
			}
			if r.Status == runstate.Incomplete && len(pending) == 0 && r.Version == 2 && res["retained_edit"] == nil {
				if r.Command == "dev-observe" {
					fmt.Fprintf(w, "核对待确认路径  shopify-theme-composer backfill plan --origin snapshot --store %s --context %s%s\n", r.Store, r.Context, rootFlag)
					continue
				}
				fmt.Fprintf(w, "先独立核对目标  shopify-theme-composer run resume --store %s --run %s%s\n", r.Store, r.ID, rootFlag)
			} else if r.Status != runstate.Succeeded {
				fmt.Fprintf(w, "查看详情  shopify-theme-composer run show --store %s --run %s%s\n", r.Store, r.ID, rootFlag)
			}
		}
		return true
	case "dev":
		m, ok := res["run"].(runstate.Manifest)
		if !ok || res["baseline_review"] != nil {
			return false
		}
		fmt.Fprintf(w, "开发记录  %q  %s  %s\n", m.Context, m.Status, m.ID)
		if cleanDevStop(name, res, err) {
			fmt.Fprintln(w, "已正常停止，未发现待确认上传。")
		} else if detail, ok := shopify.FailureDetails(err); ok && detail.Reason == "polling_exhausted" {
			fmt.Fprintln(w, "Shopify CLI 连续轮询失败，监听已停止。")
		}
		if paths, ok := res["pending_paths"].([]string); ok && len(paths) > 0 {
			fmt.Fprintf(w, "待确认上传 %d 项，先独立回读，勿直接重发。\n", len(paths))
			for _, p := range paths {
				fmt.Fprintf(w, "  %q\n", p)
			}
		}
		if ref, ok := res["review_file"].(string); ok && ref != "" {
			fmt.Fprintf(w, "回流审阅  %q\n", ref)
		}
		if m.Status != runstate.Succeeded {
			fmt.Fprintf(w, "查看详情  shopify-theme-composer run show --store %s --run %s%s\n", m.Store, m.ID, rootFlag)
		}
		return true
	case "store init":
		if err != nil {
			return false
		}
		paths, _ := res["proposed_paths"].([]string)
		skipped, _ := res["skipped"].(map[string]string)
		verb := "预计新增"
		if res["execute"] == true {
			paths, _ = res["created_paths"].([]string)
			verb = "已新增"
		}
		fmt.Fprintf(w, "店铺 %s 本地数据%s %d 项，保留 %d 项。加 --json 查看跳过原因。\n", res["store"], verb, len(paths), len(skipped))
		for _, p := range paths {
			fmt.Fprintf(w, "  %q\n", p)
		}
		if res["execute"] != true && len(paths) > 0 {
			command := "shopify-theme-composer"
			if os.Args[0] == "./.composer/bin/"+command || os.Args[0] == ".composer/bin/"+command {
				command = ".composer/bin/" + command
			}
			fmt.Fprintf(w, "核对后运行  %s store init --store %s --execute%s\n", command, res["store"], rootFlag)
		}
		return true
	}
	return false
}
