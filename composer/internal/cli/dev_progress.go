package cli

import (
	"fmt"
	"io"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/dev"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/devworkflow"
)

func preservedRemoteEntry(entry backfill.Entry) bool {
	return entry.Status == "rejected" && entry.Reason == "remote_owned_preserve"
}

func actionableReview(plan backfill.BackfillPlan) bool {
	for _, entry := range plan.Entries {
		if entry.Status != "accepted" && entry.Status != "unchanged" && !preservedRemoteEntry(entry) {
			return true
		}
	}
	return plan.Blocked != ""
}

// Human progress includes actionable deltas. devFacts and the frozen review keep
// every path for machine consumers and later audit.
func writeDevReview(out io.Writer, result dev.Result) {
	counts := map[string]int{"accepted": 0, "unchanged": 0, "conflict": 0, "rejected": 0, "review": 0, "protected": 0}
	for _, entry := range result.Plan.Entries {
		switch {
		case preservedRemoteEntry(entry):
			counts["protected"]++
		case entry.Status == "accepted" || entry.Status == "unchanged" || entry.Status == "conflict" || entry.Status == "rejected":
			counts[entry.Status]++
		default:
			counts["review"]++
		}
	}
	changed := len(result.Plan.Entries) - counts["unchanged"]
	if changed == 0 && len(result.PendingPaths) == 0 && result.Plan.Blocked == "" {
		return
	}
	applied := result.Applied != nil &&
		(result.Applied.Outcome == backfill.Committed || result.Applied.Outcome == backfill.CommittedCleanupPending) &&
		result.Applied.Accepted == counts["accepted"]
	acceptedLabel := "待回流"
	if applied {
		acceptedLabel = "已回流"
	}
	fmt.Fprintf(out, "回流检查：%s %d，冲突 %d，拒绝 %d，待审 %d，远端保护 %d，未变 %d。\n",
		acceptedLabel, counts["accepted"], counts["conflict"], counts["rejected"], counts["review"], counts["protected"], counts["unchanged"])
	for _, entry := range result.Plan.Entries {
		if entry.Status == "unchanged" || preservedRemoteEntry(entry) {
			continue
		}
		label := "待审（" + entry.Status + "）"
		switch entry.Status {
		case "accepted":
			label = acceptedLabel
		case "conflict":
			label = "冲突"
		case "rejected":
			label = "拒绝"
		case "deferred":
			label = "待审"
		}
		operation := ""
		if entry.Delete {
			operation = "删除 "
		}
		fmt.Fprintf(out, "  %s：%s%s", label, operation, entry.Path)
		if entry.Destination != "" {
			fmt.Fprintf(out, " → %s", entry.Destination)
		}
		if entry.Reason != "" {
			fmt.Fprintf(out, "（%s）", oneLine(entry.Reason))
		}
		fmt.Fprintln(out)
	}
	if counts["protected"] > 0 {
		fmt.Fprintln(out, "  远端归属文件保持原样，不上传、不回流。")
	}
	if result.Applied != nil && result.Applied.Outcome == backfill.Unconfirmed {
		fmt.Fprintln(out, "  回流写入待确认；先核对运行记录与原事务，不重复应用。")
	}
	if result.Applied != nil && result.Applied.Outcome == backfill.CommittedCleanupPending {
		fmt.Fprintln(out, "  回流已提交，事务清理待完成；按原计划核对恢复记录。")
	}
	for _, name := range result.PendingPaths {
		fmt.Fprintf(out, "  远端待确认：%s\n", name)
	}
	if result.Plan.Blocked != "" {
		fmt.Fprintf(out, "  回流已阻断：%s\n", oneLine(result.Plan.Blocked))
	}
	if result.ReviewFile != "" {
		fmt.Fprintf(out, "审阅记录  %s\n", result.ReviewFile)
	}
}

func writeRuntimeProgress(out io.Writer, event devworkflow.WatchEvent) {
	switch event.Type {
	case devworkflow.WatchEventStart:
		fmt.Fprintln(out, "正在监听本地源码与 Editor 变化。")
	case devworkflow.WatchEventRebuild:
		fmt.Fprintf(out, "源码已写入本地 runtime（重建 %d）。\n", event.Rebuilds)
	case devworkflow.WatchEventRuntimeJSONApplied:
		fmt.Fprintf(out, "Editor / runtime 修改已回流：%s → %s（%s）。\n",
			event.RuntimePath, event.SourcePath, event.ChangeKind)
	case devworkflow.WatchEventRuntimeJSONBlocked:
		fmt.Fprintf(out, "运行时修改已保留，需审阅：%s（%s）。\n", event.RuntimePath, oneLine(event.Reason))
	case devworkflow.WatchEventRuntimeJSONNoop:
		if event.Reason == "remote_owned_preserve" || event.Reason == "remote_owned_runtime_preserved" {
			fmt.Fprintf(out, "保留远端归属文件：%s，不回流。\n", event.RuntimePath)
		}
	case devworkflow.WatchEventWarning:
		fmt.Fprintf(out, "开发观察提醒：%s\n", oneLine(event.Message))
	case devworkflow.WatchEventError:
		fmt.Fprintf(out, "开发观察受阻：%s\n", oneLine(event.Message))
	case devworkflow.WatchEventStop:
		fmt.Fprintln(out, "开发监听已停止。")
	}
}

func oneLine(text string) string { return strings.Join(strings.Fields(text), " ") }
