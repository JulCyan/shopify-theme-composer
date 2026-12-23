package cli

import (
	"bytes"
	"context"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"path"
	"path/filepath"
	"slices"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/delivery"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/dev"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func review(pl backfill.BackfillPlan) object {
	rows := []object{}
	counts := map[string]int{"accepted": 0, "unchanged": 0, "conflict": 0, "rejected": 0, "deferred": 0}
	for _, entry := range pl.Entries {
		counts[entry.Status]++
		row := object{"path": entry.Path, "status": entry.Status, "reason": entry.Reason, "destination": entry.Destination, "delete": entry.Delete}
		if entry.Owner != nil {
			row["owner"] = entry.Owner
		}
		if len(entry.Pointers) != 0 {
			row["json_pointers"] = entry.Pointers
		}
		rows = append(rows, row)
	}
	out := object{"plan": pl.Digest, "origin": pl.Origin, "counts": counts, "paths": rows, "local_snapshot": pl.Origin.Target == nil, "actor_verified": false}
	if pl.Theme != nil {
		out["schema"] = pl.Schema
		out["theme"] = pl.Theme
	}
	if pl.History != nil {
		out["history"] = pl.History
	}
	if pl.Blocked != "" {
		out["apply_blocked"] = pl.Blocked
	}
	return out
}
func (a *app) saveReview(pl backfill.BackfillPlan) (string, error) {
	dir := path.Join(project.StateDir, "backfill", a.alias, "plans")
	if e := fsutil.MkdirAll(a.p.Root, dir, 0700); e != nil {
		return "", e
	}
	file := path.Join(dir, pl.Digest+".json")
	b, e := json.Marshal(pl)
	if e != nil {
		return "", e
	}
	if e = fsutil.AtomicCreate(a.p.Root, file, b, 0600); errors.Is(e, fs.ErrExist) {
		old, err := fsutil.ReadFile(a.p.Root, file)
		if err != nil {
			return "", err
		}
		if !bytes.Equal(old, b) {
			return "", conflict("已保存的回流计划与摘要不符。")
		}
		e = nil
	}
	return file, e
}
func (a *app) loadReview(arg string) (backfill.BackfillPlan, error) {
	pl, e := a.readReview(arg)
	if e != nil {
		return pl, e
	}
	return pl, pl.ValidateScope(a.p, a.alias)
}
func (a *app) readReview(arg string) (backfill.BackfillPlan, error) {
	if fsutil.SHA256(arg) {
		arg = path.Join(project.StateDir, "backfill", a.alias, "plans", arg+".json")
	}
	read := a.readPlanFile
	if a.o.name == "backfill show" {
		read = a.readAuditPlanFile
	}
	data, e := read(arg)
	if e != nil {
		return backfill.BackfillPlan{}, e
	}
	pl, e := backfill.DecodePlan(data)
	if e != nil {
		return pl, e
	}
	if e = matchSelectedPlan(arg, pl.Digest); e != nil {
		return pl, e
	}
	return pl, nil
}
func (a *app) showBackfill(_ context.Context) (object, error) {
	arg := a.o.v("plan")
	pl, err := a.readReview(arg)
	// A dev session may have stopped before it printed the review path.
	// Never use this fallback for explicit paths or for execution.
	if fsutil.SHA256(arg) && errors.Is(err, fs.ErrNotExist) {
		pending, lookupErr := backfill.PendingReview(a.p, a.alias, arg)
		if lookupErr == nil {
			out := review(pending)
			out["audit_only"] = true
			return out, nil
		}
		if !errors.Is(lookupErr, fs.ErrNotExist) {
			return nil, lookupErr
		}
	}
	if err != nil {
		return nil, err
	}
	if pl.Project != a.p.Config.Project || pl.Store != a.alias || pl.Version == 1 && pl.Scope != a.p.LegacyAuditScope() {
		return nil, conflict("回流计划不属于当前项目和店铺。")
	}
	out := review(pl)
	if pl.Version == 1 {
		out["schema"] = pl.Version
		out["audit_only"] = true
	}
	return out, nil
}

func (a *app) localInputs(ctx context.Context, base, candidate string) (backfill.Inputs, error) {
	read := func(arg string) (theme.Tree, string, error) {
		if !filepath.IsAbs(arg) {
			arg = filepath.Join(a.p.Root, arg)
		}
		rel, e := fsutil.RelativeTo(a.p.Root, arg)
		if e != nil {
			return nil, "", e
		}
		if !safepath.StoreSnapshot(rel, a.alias) {
			return nil, "", conflict("本地快照须为 snapshots/" + a.alias + "/<id>/theme，请用 build --out 创建本店独立快照。")
		}
		dir, e := fsutil.Resolve(a.p.Root, rel)
		if e != nil {
			return nil, "", e
		}
		t, e := theme.ReadObserved(ctx, dir, true)
		return t, "local/" + rel, e
	}
	b, br, e := read(base)
	if e != nil {
		return backfill.Inputs{}, e
	}
	c, cr, e := read(candidate)
	if e != nil {
		return backfill.Inputs{}, e
	}
	if safepath.PathKey(br) == safepath.PathKey(cr) {
		return backfill.Inputs{}, conflict("基线目录和候选目录应分别提供。")
	}
	return backfill.Inputs{Origin: backfill.Origin{Kind: backfill.DevSnapshot, BaseRef: br, Cursor: cr}, Base: b, Candidate: c}, nil
}

type producer struct {
	kind, base, candidate, context string
	target                         *runstate.Target
	local                          bool
}

func (a *app) source(pl *backfill.BackfillPlan) (producer, error) {
	o := a.o
	s := producer{kind: backfill.SourceKind(o.v("origin")), base: o.v("base"), candidate: o.v("candidate"), context: o.v("context")}
	if pl != nil {
		s.kind = pl.Origin.Kind
		s.target = pl.Origin.Target
		if s.target != nil {
			if s.context != "" && s.context != s.target.Context {
				return s, conflict("上下文与计划冻结目标不同。")
			}
			s.context = s.target.Context
		}
		if pl.Origin.Target == nil {
			b, ok := strings.CutPrefix(pl.Origin.BaseRef, "local/")
			c, ok2 := strings.CutPrefix(pl.Origin.Cursor, "local/")
			if !ok || !ok2 {
				return s, conflict("计划缺少本地采集路径。")
			}
			if !o.seen["base"] {
				s.base = b
				s.candidate = c
			}
		} else if o.seen["base"] {
			return s, usage("远端计划按冻结的目标重新采集，请省略目录参数。")
		} else if s.kind == backfill.ConnectorHistory {
			_, s.base, _ = strings.Cut(pl.Origin.BaseRef, "/")
			_, s.candidate, _ = strings.Cut(pl.Origin.Cursor, "/")
		}
	}
	switch s.kind {
	case backfill.DevSnapshot:
		s.local = s.base != ""
	case backfill.ConnectorHistory:
		for _, id := range []string{s.base, s.candidate} {
			_, e := hex.DecodeString(id)
			if e != nil || len(id) != 40 && len(id) != 64 || strings.ToLower(id) != id {
				return s, usage("Connector 需要 --base 和 --candidate 的完整小写提交 ID。")
			}
		}
	case backfill.ActiveDev:
		if s.base != "" {
			return s, usage("dev 来源使用当前上下文的实际基线和回读，请省略目录参数。")
		}
	default:
		return s, usage("--origin 需要 dev、snapshot 或 connector。")
	}
	if s.context != "" && !fsutil.Segment(s.context) {
		return s, usage("--context 需要有效的上下文标识。")
	}
	if s.kind == backfill.ConnectorHistory && a.store.Connector == nil {
		return s, conflict("本店缺少 Connector 声明。")
	}
	if !s.local && a.store.Domain == project.ExampleDomain {
		return s, usage("样例域名只能使用显式提供本地基线与候选目录的快照。")
	}
	if s.local && s.context != "" {
		return s, usage("本地目录快照没有远端 context。")
	}
	return s, nil
}
func (a *app) collect(ctx context.Context, s producer) (backfill.BackfillPlan, error) {
	if s.local {
		in, e := a.localInputs(ctx, s.base, s.candidate)
		if e != nil {
			return backfill.BackfillPlan{}, e
		}
		return backfill.Plan(ctx, a.p, a.alias, in)
	}
	if s.kind == backfill.ConnectorHistory {
		return a.svc().HistoryPlan(ctx, delivery.Options{Store: a.alias, Context: s.context}, s.base, s.candidate)
	}
	o := dev.Options{Store: a.alias, Context: s.context, ExpectedTarget: s.target}
	var r dev.Result
	var e error
	if s.kind == backfill.ActiveDev {
		r, e = dev.ReviewStoppedDev(ctx, a.p, shopify.Client{}, o)
	} else {
		r, e = dev.Snapshot(ctx, a.p, shopify.Client{}, o)
	}
	return r.Plan, e
}
func (a *app) applyReview(ctx context.Context, s producer, pl backfill.BackfillPlan) (backfill.ApplyResult, error) {
	if s.local {
		in, e := a.localInputs(ctx, s.base, s.candidate)
		if e != nil {
			return backfill.ApplyResult{}, e
		}
		return backfill.Apply(ctx, a.p, a.alias, pl, in)
	}
	if s.kind == backfill.ConnectorHistory {
		return a.svc().HistoryApply(ctx, delivery.Options{Store: a.alias, Context: s.context}, pl)
	}
	o := dev.Options{Store: a.alias, Context: s.context, ExpectedTarget: s.target}
	if s.kind == backfill.ActiveDev {
		return dev.ApplyStoppedDev(ctx, a.p, shopify.Client{}, o, pl)
	}
	return dev.ApplySnapshot(ctx, a.p, shopify.Client{}, o, pl)
}
func (a *app) recoverBackfill(ctx context.Context) (object, error) {
	arg := a.o.v("plan")
	digest := arg
	var saved *backfill.BackfillPlan
	plan, err := a.readReview(arg)
	if err == nil {
		if err := plan.ValidateScope(a.p, a.alias); err != nil {
			return nil, err
		}
		saved = &plan
		digest = plan.Digest
	} else if !fsutil.SHA256(arg) || !errors.Is(err, fs.ErrNotExist) {
		return nil, err
	}
	r, err := a.start("backfill-recover", digest, "", nil)
	if err != nil {
		return nil, err
	}
	outcome, err := backfill.RecoverPlan(ctx, a.p, a.alias, digest, saved)
	next := "重新生成 backfill plan，审阅当前来源和目标 owner。"
	if err != nil && outcome == "conflict" {
		next = "核对本店原计划、pending journal、见证和目标文件，再运行 backfill recover。"
		err = issue{3, "conflict", fmt.Sprintf("本地回流恢复冲突：%s", err), next}
	}
	out := object{"run_id": r.Manifest.ID, "plan": digest, "transaction_outcome": outcome, "next_action": next}
	err = errors.Join(err, r.AddEvidence("recovery.json", encoded(out)))
	return out, finish(r, err)
}

// Recovery is an explicit mutation. Resume reads only the original manifest
// and its checked evidence, even if the store now has another transaction.
func observeRecovery(r *runstate.Run) (object, error) {
	m := r.Manifest
	out := object{"run_id": m.ID, "status": m.Status, "plan": m.InputDigest,
		"next_action": "用 run show 核对原恢复记录，再依据当前来源生成 backfill plan。如需处理挂起事务，核对其原计划并显式执行 backfill recover。"}
	if !slices.ContainsFunc(m.Evidence, func(e runstate.EvidenceFile) bool { return e.Path == "recovery.json" }) {
		out["next_action"] = "原恢复运行尚无结果证据。用 run show 核对状态、pending journal 和见证，确认原计划后再决定是否显式恢复。"
		return out, nil
	}
	data, err := readEvidence(r, "recovery.json")
	if err != nil {
		return out, err
	}
	var evidence struct {
		RunID   string `json:"run_id"`
		Plan    string `json:"plan"`
		Outcome string `json:"transaction_outcome"`
	}
	if err := json.Unmarshal(data, &evidence); err != nil {
		return out, err
	}
	if evidence.RunID != m.ID || evidence.Plan != m.InputDigest || evidence.Outcome == "" {
		return out, errors.New("回流恢复证据与原运行不符")
	}
	out["recorded_transaction_outcome"] = evidence.Outcome
	return out, nil
}

func (a *app) backfill(ctx context.Context) (object, error) {
	var pl *backfill.BackfillPlan
	if a.o.name == "backfill apply" {
		p, e := a.loadReview(a.o.v("plan"))
		if e != nil {
			return nil, e
		}
		pl = &p
	}
	s, e := a.source(pl)
	if e != nil {
		return nil, e
	}
	if !s.local {
		if e = a.dependencies(ctx, s.kind == backfill.ConnectorHistory); e != nil {
			return nil, e
		}
	}
	if pl == nil {
		plan, e := a.collect(ctx, s)
		if e != nil {
			return nil, e
		}
		file, e := a.saveReview(plan)
		out := review(plan)
		out["plan_file"] = file
		return out, e
	}
	if _, e = a.saveReview(*pl); e != nil {
		return nil, e
	}
	r, e := a.start("backfill-apply", pl.Digest, s.context, s.target)
	if e != nil {
		return nil, e
	}
	applied, e := a.applyReview(ctx, s, *pl)
	out := review(*pl)
	return finishBackfill(ctx, r, out, applied, e)
}

func finishBackfill(ctx context.Context, r *runstate.Run, out object, result backfill.ApplyResult, err error) (object, error) {
	outcome := result.Outcome
	if outcome == "" {
		outcome = backfill.NotStarted
	}
	out["run_id"] = r.Manifest.ID
	out["transaction_outcome"] = outcome
	if outcome == backfill.Committed || outcome == backfill.CommittedCleanupPending {
		out["applied"] = result
		if result.Conflict+result.Rejected+result.Deferred > 0 {
			out["next_action"] = "accepted 子集已写入。按 paths 审阅冲突、拒绝和延期项，处理后重新生成 backfill plan。"
		}
	}
	status := runstate.Succeeded
	message, next := "", ""
	if err != nil {
		status = runstate.Failed
		i := problem(err, "backfill apply")
		switch outcome {
		case backfill.RolledBack:
			i.message = "本次回流已中止，已核实回滚。"
			i.next = "核对原计划和目的文件后再决定是否重新应用。"
		case backfill.Unconfirmed:
			status = runstate.Incomplete
			i.message = "回流事务的写入与回滚结果尚未确认。"
			i.next = "核对原运行、本店 pending journal、见证和目标文件。按 status 中的原店铺和计划提示审阅，再决定是否执行回流恢复。"
		case backfill.CommittedCleanupPending:
			status = runstate.Incomplete
			i.message = "回流已写入持久回执，本地事务仍待清理。"
			i.next = "核对本店回执和写后文件，按 status 中的原店铺和计划提示复验回执并清理。"
		}
		message, next = i.message, i.next
		out["next_action"] = next
		err = i
	}
	evidenceErr := r.AddEvidence("backfill.json", encoded(out))
	if evidenceErr != nil {
		status = runstate.Incomplete
		message = "尚未完整保存回流证据。"
		next = "核对本店回执、运行证据与目标文件后再决定恢复。"
	}
	end := r.Finish(status, message, next)
	err = errors.Join(err, evidenceErr, end)
	// The receipt and evidence determine the run's status. A signal during
	// cleanup or recording still determines the process exit.
	if ctx.Err() == context.Canceled {
		if err == nil {
			return out, ctx.Err()
		}
		diagnostic := problem(err, "backfill apply")
		diagnostic.exit, diagnostic.code = 130, "interrupted"
		return out, diagnostic
	}
	return out, err
}
func (a *app) resumeBackfill(ctx context.Context, r *runstate.Run) (object, error) {
	pl, e := a.loadReview(r.Manifest.InputDigest)
	if e != nil {
		return nil, e
	}
	s, e := a.source(&pl)
	if e != nil {
		return nil, e
	}
	if !s.local {
		if e = a.dependencies(ctx, s.kind == backfill.ConnectorHistory); e != nil {
			return nil, e
		}
	}
	now, e := a.collect(ctx, s)
	if e != nil {
		return nil, e
	}
	if now.Base != pl.Base || now.Candidate != pl.Candidate || !bytes.Equal(encoded(now.Origin), encoded(pl.Origin)) {
		return nil, conflict("回流来源发生变化，请生成新计划。")
	}
	applied := true
	for _, v := range now.Entries {
		if v.Status == "accepted" {
			applied = false
		}
	}
	if now.Config != pl.Config || now.Rules != pl.Rules || now.Governance != pl.Governance ||
		now.Source != pl.Source && (!applied || pl.MatchesAppliedState(ctx, a.p, a.alias) != nil) {
		return nil, conflict("回流配置或本地输入偏离原计划与预期写后状态，请重新审阅。")
	}
	observed, e := a.start("backfill-observe", pl.Digest, s.context, s.target)
	if e != nil {
		return nil, e
	}
	out := review(now)
	out["run_id"] = observed.Manifest.ID
	out["parent_run"] = r.Manifest.ID
	out["no_accepted_pending"] = applied
	out["next_action"] = "如需处理本地事务，先核对原计划，再决定是否使用 backfill apply 写回。"
	e = observed.AddEvidence("observation.json", encoded(out))
	// The invocation path belongs to this terminal, not the portable evidence.
	out["next_action"] = "如需写回，先审阅原计划。请在当前目录运行  " +
		a.invocation().command("backfill", "show", "--store", a.alias, "--plan", pl.Digest)
	return out, finish(observed, e)
}
