package cli

import (
	"bytes"
	"fmt"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/dev"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/devsync"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/devworkflow"
)

func TestDevReviewLogLocatesWorkWithoutDumpingUnchangedTheme(t *testing.T) {
	entries := []backfill.Entry{}
	for index := range 345 {
		entries = append(entries, backfill.Entry{
			Path: fmt.Sprintf("assets/unchanged-%03d.js", index), Status: "unchanged", Reason: "候选没有引入新变化",
		})
	}
	entries = append(entries,
		backfill.Entry{Path: "templates/index.json", Status: "accepted", Destination: "stores/alpha/templates/index.json", Content: []byte("private-payload-must-stay-in-evidence")},
		backfill.Entry{Path: "config/settings_data.json", Status: "conflict", Reason: "本地与 Editor 修改冲突"},
		backfill.Entry{Path: "locales/en.default.json", Status: "rejected", Reason: "locale_needs_review"},
		backfill.Entry{Path: "templates/app-owned.json", Status: "rejected", Reason: "remote_owned_preserve"},
	)
	result := dev.Result{
		Plan:         backfill.BackfillPlan{Digest: "review-digest", Entries: entries},
		ReviewFile:   ".composer/dev/alpha/context/reviews/review-digest.json",
		Applied:      &backfill.ApplyResult{Outcome: backfill.Committed, Accepted: 1, Conflict: 1, Rejected: 2},
		PendingPaths: []string{"layout/theme.liquid"},
	}
	var log bytes.Buffer
	writeDevReview(&log, result)
	text := log.String()
	for _, required := range []string{
		"已回流 1", "冲突 1", "拒绝 1", "远端保护 1", "未变 345",
		"stores/alpha/templates/index.json", "config/settings_data.json", "本地与 Editor 修改冲突",
		"locales/en.default.json", "locale_needs_review", "layout/theme.liquid", "待确认", result.ReviewFile,
	} {
		if !strings.Contains(text, required) {
			t.Errorf("cannot locate %q in progress: %s", required, text)
		}
	}
	for _, hidden := range []string{"assets/unchanged-", "private-payload-must-stay-in-evidence", "preview_url"} {
		if strings.Contains(text, hidden) {
			t.Errorf("progress dumped irrelevant data %q: %s", hidden, text)
		}
	}
	if len(strings.Split(strings.TrimSpace(text), "\n")) > 12 {
		t.Fatalf("small actionable delta produced a long progress log: %s", text)
	}
	facts := devFacts(result)
	full := facts["review"].(object)["paths"].([]object)
	if len(full) != len(entries) {
		t.Fatal("compact human log removed full audit paths")
	}
}

func TestDevReviewProtectionIsNotAnActionableRejection(t *testing.T) {
	result := dev.Result{
		Plan: backfill.BackfillPlan{Digest: "protected", Entries: []backfill.Entry{
			{Path: "templates/app-owned.json", Status: "rejected", Reason: "remote_owned_preserve"},
		}},
		ReviewFile: ".composer/dev/alpha/context/reviews/protected.json",
		Applied:    &backfill.ApplyResult{Outcome: backfill.Committed, Rejected: 1},
	}
	var log bytes.Buffer
	writeDevReview(&log, result)
	if !strings.Contains(log.String(), "远端保护 1") {
		t.Fatalf("protection disappeared from summary: %s", log.String())
	}
	for _, incorrect := range []string{"需处理", "拒绝 1", "失败", "故障"} {
		if strings.Contains(log.String(), incorrect) {
			t.Errorf("normal protection reported as %q: %s", incorrect, log.String())
		}
	}
	if _, exists := devFacts(result)["next_action"]; exists {
		t.Fatal("normal remote protection asks user to resolve a rejected modification")
	}
}

func TestDevReviewDoesNotClaimUncommittedBackfill(t *testing.T) {
	result := dev.Result{
		Plan: backfill.BackfillPlan{Digest: "review", Entries: []backfill.Entry{
			{Path: "templates/index.json", Status: "accepted", Destination: "stores/alpha/templates/index.json"},
		}},
		ReviewFile: ".composer/review.json",
		Applied:    &backfill.ApplyResult{Outcome: backfill.Unconfirmed, Accepted: 1},
	}
	var log bytes.Buffer
	writeDevReview(&log, result)
	if strings.Contains(log.String(), "已回流") || !strings.Contains(log.String(), "待确认") {
		t.Fatalf("unconfirmed write looked complete: %s", log.String())
	}
}

func TestRuntimeProgressSeparatesLocalPublicationAndRemoteConfirmation(t *testing.T) {
	var log bytes.Buffer
	writeRuntimeProgress(&log, devworkflow.WatchEvent{
		Type: devworkflow.WatchEventRebuild, RuntimeRoot: "/project/.composer/runtime", Rebuilds: 3,
	})
	if !strings.Contains(log.String(), "源码已写入本地 runtime") || strings.Contains(log.String(), "远端已确认") {
		t.Fatalf("runtime publication overclaimed remote state: %s", log.String())
	}
	log.Reset()
	writeRuntimeProgress(&log, devworkflow.WatchEvent{
		Type: devworkflow.WatchEventRuntimeJSONApplied, RuntimePath: "templates/index.json",
		SourcePath: "stores/alpha/templates/index.json", ChangeKind: devsync.ChangeModify,
	})
	if !strings.Contains(log.String(), "已回流") || !strings.Contains(log.String(), "stores/alpha/templates/index.json") {
		t.Fatalf("user cannot find the modified owner: %s", log.String())
	}
	log.Reset()
	writeRuntimeProgress(&log, devworkflow.WatchEvent{
		Type: devworkflow.WatchEventRuntimeJSONBlocked, RuntimePath: "templates/index.json",
		Reason: "source_changed_since_materialization", ChangeKind: devsync.ChangeModify,
	})
	if !strings.Contains(log.String(), "templates/index.json") || !strings.Contains(log.String(), "source_changed_since_materialization") {
		t.Fatalf("blocked runtime edit cannot be diagnosed: %s", log.String())
	}
	if strings.Contains(log.String(), "已回流") {
		t.Fatalf("blocked runtime edit looked applied: %s", log.String())
	}
}

func TestRuntimeProgressDescribesProtectedRuntimeWithoutError(t *testing.T) {
	var log bytes.Buffer
	writeRuntimeProgress(&log, devworkflow.WatchEvent{
		Type: devworkflow.WatchEventRuntimeJSONNoop, RuntimePath: "templates/app-owned.json",
		Reason: "remote_owned_runtime_preserved",
	})
	if !strings.Contains(log.String(), "保留远端归属文件") || !strings.Contains(log.String(), "templates/app-owned.json") {
		t.Fatalf("protected runtime change disappeared from progress: %s", log.String())
	}
	if strings.Contains(log.String(), "需审阅") || strings.Contains(log.String(), "受阻") {
		t.Fatalf("normal ownership protection looked like a failure: %s", log.String())
	}
}
