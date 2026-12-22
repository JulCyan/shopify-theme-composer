package backfill

import (
	"bytes"
	"context"
	"encoding/hex"
	"errors"
	"fmt"
	"io/fs"
	"path"
	"slices"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfillplan"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func connectorWindow(o Origin) (string, string, error) {
	binding, base, hasBase := strings.Cut(o.BaseRef, "/")
	cursorBinding, cursor, hasCursor := strings.Cut(o.Cursor, "/")
	if !hasBase || !hasCursor || !fsutil.SHA256(binding) || binding != cursorBinding || !fullOID(base) || !fullOID(cursor) {
		return "", "", errors.New("Connector history requires a matching binding and full commit IDs")
	}
	return base, cursor, nil
}

func fullOID(value string) bool {
	if len(value) != 40 && len(value) != 64 || strings.ToLower(value) != value {
		return false
	}
	_, err := hex.DecodeString(value)
	return err == nil
}

func planHistory(ctx context.Context, p project.Project, build theme.Build, pl *BackfillPlan) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	base, head, err := connectorWindow(pl.Origin)
	if err != nil {
		return err
	}
	prepared, err := backfillplan.Prepare(backfillplan.Options{
		Context: ctx, CurrentInspection: build.FrozenInspection(),
		Root: p.ConfigRoot, Store: pl.Store, Cursor: base, DeployRef: head, Apply: true,
	})
	if err != nil {
		return err
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	report := prepared.Report()
	if report.ProjectIdentity != pl.Project || report.ThemeKey != pl.Theme.Key || report.ThemeRoot != pl.Theme.Root ||
		report.Store != pl.Store || report.RemoteOwnedPolicySHA256 != pl.Rules ||
		report.CursorCommit != base || report.HeadCommit != head {
		return fmt.Errorf("%w: Connector history context or commit window", ErrDrift)
	}
	report.Apply = false
	pl.Base, pl.Candidate, pl.History = report.CursorCommit, report.HeadCommit, &report
	pl.Entries = []Entry{}
	if err := prepared.ApplyError(); err != nil {
		pl.Blocked = err.Error()
	}
	if err := prepared.VerifyPreimages(); err != nil {
		return err
	}
	writes := make(map[string]backfillplan.MaterializedWrite)
	for _, w := range prepared.MaterializedWrites() {
		if _, exists := writes[w.RuntimePath]; exists {
			return fmt.Errorf("duplicate Connector write for %s", w.RuntimePath)
		}
		writes[w.RuntimePath] = w
	}

	for _, pathDecision := range report.RejectedPaths {
		status := "rejected"
		if strings.Contains(pathDecision.Reason, "deferred") {
			status = "deferred"
		}
		entry := decision(pathDecision.Path, status, pathDecision.Reason)
		historySemantic(&entry, pathDecision.Semantic)
		pl.Entries = append(pl.Entries, entry)
	}
	c, err := p.ThemeContext()
	if err != nil {
		return err
	}
	store := p.Config.Stores[pl.Store]
	owners := buildOwners(build)
	for _, pathDecision := range report.AcceptedPaths {
		w, ok := writes[pathDecision.Path]
		if !ok {
			entry := decision(pathDecision.Path, "unchanged", "本地已包含 Connector 变化")
			historySemantic(&entry, pathDecision.Semantic)
			pl.Entries = append(pl.Entries, entry)
			continue
		}
		delete(writes, pathDecision.Path)
		destination, err := c.ThemePath(w.TargetPath)
		if err != nil || pathDecision.TargetPath != w.TargetPath {
			return fmt.Errorf("%w: history target differs from frozen write for %s", ErrDrift, pathDecision.Path)
		}
		layer := overlay.MaterializedLayerStore
		if destination == path.Join("overlays", pathDecision.Path) {
			layer = overlay.MaterializedLayerOverlay
		} else if destination != path.Join(store.Data, pathDecision.Path) {
			return fmt.Errorf("%w: Connector destination %s", ErrDrift, destination)
		}
		owner, exists := owners[pathDecision.Path]
		switch {
		case exists && owner.SourcePath == w.TargetPath:
			if !owner.RuntimeSyncWritable {
				pl.Entries = append(pl.Entries, decision(pathDecision.Path, "conflict", owner.BlockedReason))
				pl.Blocked = "现有 owner 的变更需要单独通过 patch 治理审阅"
				continue
			}
		case layer == overlay.MaterializedLayerOverlay && (exists || build.Evaluation.IncludeMode != "all"):
			pl.Entries = append(pl.Entries, decision(pathDecision.Path, "conflict", "locale 缺少已选中的共享 overlay owner"))
			pl.Blocked = "存在尚未满足共享 locale 治理规则的路径"
			continue
		case exists && owner.Layer == overlay.MaterializedLayerOverlay:
			pl.Entries = append(pl.Entries, decision(pathDecision.Path, "conflict", "店铺数据不能覆盖当前共享 overlay owner"))
			pl.Blocked = "Connector 店铺数据与共享 overlay 归属冲突"
			continue
		default:
			owner, err = writableOwner(c, pathDecision.Path, destination, layer)
			if err != nil {
				return err
			}
		}
		preimage, err := freezeDestination(p, c, destination, &owner)
		if err != nil {
			return err
		}
		if w.BeforeExists != (preimage != nil) || preimage != nil &&
			(overlay.GitFileModeFromFileMode(preimage.Mode) != w.BeforeMode ||
				!bytes.Equal(preimage.Content, w.BeforeContent)) {
			return fmt.Errorf("%w: Connector before-image for %s", ErrDrift, destination)
		}
		mode, err := overlay.GitFileModePermissions(w.Mode)
		if err != nil {
			return err
		}
		body, err := shopifyjson.SourceBytes(w.Content)
		if err != nil {
			return err
		}
		if err := validateHistoryJSON(pathDecision.Path, w.CurrentContent, body, mode); err != nil {
			pl.Entries = append(pl.Entries, decision(pathDecision.Path, "rejected", err.Error()))
			pl.Blocked = "Connector JSON 未通过回流完整性检查"
			continue
		}
		e := decision(pathDecision.Path, "accepted", pathDecision.Reason)
		e.Owner, e.Destination, e.Before, e.Mode, e.Content = &owner, destination, preimage, mode, body
		historySemantic(&e, pathDecision.Semantic)
		pl.Entries = append(pl.Entries, e)
	}
	if len(writes) != 0 {
		return errors.New("Connector prepared a write without a path decision")
	}
	slices.SortFunc(pl.Entries, func(a, b Entry) int { return strings.Compare(a.Path, b.Path) })
	return nil
}

func historySemantic(e *Entry, summary *backfillplan.SemanticSummary) {
	if summary == nil {
		return
	}
	e.Pointers = summary.JSONPointers
	if summary.Error == "" {
		return
	}
	e.Reason = summary.Error
	e.Status = "rejected"
	if summary.Comparison == shopifyjson.ComparisonConflict {
		e.Status = "conflict"
	}
}

func validateHistoryJSON(name string, beforeBytes, candidate []byte, mode fs.FileMode) error {
	before, err := parsedDocument(name, theme.File{Bytes: beforeBytes, Mode: mode}, beforeBytes != nil)
	if err != nil {
		return err
	}
	after, err := parsedDocument(name, theme.File{Bytes: candidate, Mode: mode}, true)
	if err != nil {
		return err
	}
	if !shopifyjson.SameAppNodes(before, after) {
		return errors.New("来自 Connector 的 app-owned 节点变化需审阅")
	}
	return nil
}
