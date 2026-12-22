package cli

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/delivery"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/dev"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/devsync"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func encoded(x any) []byte { b, _ := json.Marshal(x); return b }

type buildRecord struct {
	Build     theme.Build `json:"build"`
	Out       string      `json:"out,omitempty"`
	ReviewRun string      `json:"review_run,omitempty"`
	Files     theme.Tree  `json:"files"`
}

func (a *app) start(command, digest, context string, target *runstate.Target) (*runstate.Run, error) {
	r, e := runstate.Create(a.p, runstate.Options{Command: command, Store: a.alias, InputDigest: digest, Context: context, Target: target, Tools: a.tools})
	if e != nil {
		return nil, e
	}
	return r, r.Start()
}
func finish(r *runstate.Run, e error) error {
	if e == nil {
		return r.Finish(runstate.Succeeded, "", "")
	}
	i := problem(e, r.Manifest.Command)
	return errors.Join(e, r.Finish(runstate.Failed, i.message, i.next))
}
func (a *app) inspectBuild(ctx context.Context, purpose overlay.Purpose, intent string) (theme.Build, error) {
	release, err := backfill.AcquireSourceRead(ctx, a.p)
	if err != nil {
		return theme.Build{}, err
	}
	defer release()
	return theme.InspectLocal(ctx, a.p, a.alias, purpose, intent)
}

func (a *app) build(ctx context.Context) (object, error) {
	intent := a.o.v("review-intent")
	b, e := a.inspectBuild(ctx, overlay.Purpose(a.o.name), intent)
	r, startErr := a.start(a.o.name, b.SourceDigest, "", nil)
	if startErr != nil {
		return nil, errors.Join(e, startErr)
	}
	out := object{"run_id": r.Manifest.ID, "remote_write": false}
	rec := buildRecord{Build: b, Files: b.Tree}
	if e == nil && a.o.name == "build" {
		if intent != "" {
			rec.ReviewRun = r.Manifest.ID
		}
		rec.Out, e = rec.Build.LocalArtifact(ctx, a.o.v("out"), rec.ReviewRun, true)
		if e == nil {
			out["out"] = rec.Out
		}
	}
	out["build"] = rec.Build
	if e == nil {
		e = r.AddEvidence("build.json", encoded(rec))
	}
	if e == nil {
		e = r.RecordStep(runstate.Step{Name: a.o.name, Status: runstate.Succeeded})
	}
	e = finish(r, e)
	out["status"] = r.Manifest.Status
	return out, e
}
func (a *app) inspectRun(ctx context.Context) (object, error) {
	o := a.o
	switch o.name {
	case "doctor", "status":
		runs, e := runstate.List(a.p, a.alias)
		out := object{"runs": runs, "root": a.p.Root, "project": a.p.Config.Project, "store": a.alias, "domain": a.store.Domain, "connector_declared": a.store.Connector != nil, "connector_binding_verified": false, "auth_alias": a.store.AuthAlias, "actor_verified": false}
		byStore, attemptErr := backfill.UnlinkedAttemptsByStore(a.p)
		attempts := byStore[a.alias]
		if len(byStore) > 0 {
			out["unlinked_backfill_by_store"] = byStore
		}
		var retained *devsync.RetainedEdit
		if err := devsync.CheckRetained(a.p.Root); errors.As(err, &retained) {
			out["retained_edit"] = retained.Directory
		} else {
			e = errors.Join(e, err)
		}
		pending, pendingErr := backfill.PendingJournals(a.p)
		e = errors.Join(e, attemptErr, pendingErr)
		if len(pending) > 0 {
			out["pending_backfills"] = pending
		}
		if e == nil {
			stopped, inspectErr := a.pollingStops(runs)
			e = inspectErr
			if len(stopped) > 0 {
				out["polling_exhausted_runs"] = stopped
			}
		}
		if len(attempts) > 0 {
			out["unlinked_backfill_attempts"] = attempts
			out["next_action"] = "核对本店正在运行的回流操作。结束后复查 attempts 与 pending.json，保留仍未关联的记录供审阅。"
		}
		if o.name == "doctor" {
			shopErr := a.probeShopify(ctx)
			gitErr := a.probeGit(ctx)
			checks := object{}
			for name, err := range map[string]error{"shopify": shopErr, "git": gitErr} {
				if err == nil {
					checks[name] = object{"available": true}
				} else {
					v := problem(err, "doctor")
					checks[name] = object{"available": false, "code": v.code, "next_action": v.next}
				}
			}
			out["dependencies"] = checks
			e = errors.Join(e, shopErr, gitErr)
			out["tool_versions"] = a.tools
		}
		return out, e
	case "evidence export":
		v, e := runstate.ExportContext(ctx, a.p, a.alias, o.v("run"), o.v("out"))
		return object{"archive": v, "out": o.v("out")}, e
	}
	if o.name == "run show" {
		audit, err := runstate.ReadAudit(a.p, a.alias, o.v("run"))
		return object{"run": audit.Manifest, "legacy_read_only": audit.Legacy}, err
	}
	r, e := runstate.Load(a.p, a.alias, o.v("run"))
	if e != nil {
		return nil, e
	}
	// A local build or recovery has no Shopify target. Snapshot replay
	// checks the origin in source() before contacting any external provider.
	if a.store.Domain == project.ExampleDomain {
		switch r.Manifest.Command {
		case "dev", "dev-observe", "deploy-apply", "deploy-resume", "target-create", "create-resume":
			return nil, usage("样例域名不能连接店铺，请先替换 composer.yaml 中的 domain。")
		}
	}
	switch r.Manifest.Command {
	case "check", "build", "check-observe", "build-observe":
		return a.resumeBuild(ctx, r)
	case "dev", "dev-observe":
		return a.resumeDev(ctx, r)
	case "backfill-recover":
		return observeRecovery(r)
	case "backfill-apply", "backfill-observe":
		return a.resumeBackfill(ctx, r)
	case "deploy-apply", "deploy-resume", "target-create", "create-resume":
		m := r.Manifest
		if m.StoreConfig != "" && m.StoreConfig != a.store.Digest() || m.Actor != nil && m.Actor.AuthAlias != a.store.AuthAlias || m.Target != nil && m.Target.Domain != a.store.Domain {
			return nil, conflict("运行绑定的店铺或身份声明已变化。")
		}
		connector := false
		if r.Manifest.Command == "deploy-apply" || r.Manifest.Command == "deploy-resume" {
			pl, e := a.deliveryPlan(r.Manifest.InputDigest)
			if e != nil {
				return nil, e
			}
			if e = pl.ThemeCheckConfig.Recheck(a.p); e != nil {
				return nil, e
			}
			connector = pl.Mode == "connector"
		} else if e = a.svc().CheckCreationIntent(r); e != nil {
			return nil, e
		}
		if e = a.dependencies(ctx, connector); e != nil {
			return nil, e
		}
		v, e := a.svc().Resume(ctx, a.alias, r.Manifest.ID, delivery.Authorization{})
		out := facts(v)
		out["parent_run"] = r.Manifest.ID
		out["actor_verified"] = false
		return out, e
	default:
		return nil, fmt.Errorf("无法识别运行记录的命令 %q，请核对生产该记录的版本", r.Manifest.Command)
	}
}
func readEvidence(r *runstate.Run, name string) ([]byte, error) {
	for _, ev := range r.Manifest.Evidence {
		if ev.Path == name {
			b, e := fsutil.ReadFile(r.Dir(), "evidence/"+name)
			if e != nil {
				return nil, e
			}
			if fsutil.Hash(b) != ev.SHA256 || int64(len(b)) != ev.Size {
				return nil, errors.New("运行证据校验失败")
			}
			return b, nil
		}
	}
	return nil, errors.New("运行尚未保存所需证据，请检查 run show")
}
func (a *app) resumeBuild(ctx context.Context, r *runstate.Run) (object, error) {
	parentID := r.Manifest.ID
	// Old check observations may point to a build through preceding check runs.
	// Resolve the verified evidence chain to the original local operation.
	seen := map[string]bool{}
	for r.Manifest.Command == "check" && slices.ContainsFunc(r.Manifest.Evidence, func(ev runstate.EvidenceFile) bool { return ev.Path == "parent.json" }) {
		if seen[r.Manifest.ID] {
			return nil, conflict("旧观察记录的父链重复。")
		}
		seen[r.Manifest.ID] = true
		data, e := readEvidence(r, "parent.json")
		if e != nil {
			return nil, e
		}
		var parent struct {
			Run string `json:"run"`
		}
		if e = json.Unmarshal(data, &parent); e != nil {
			return nil, e
		}
		from, e := runstate.Load(a.p, a.alias, parent.Run)
		if e != nil {
			return nil, e
		}
		if from.Manifest.InputDigest != r.Manifest.InputDigest || (from.Manifest.Command != "check" && from.Manifest.Command != "build") {
			return nil, conflict("旧观察记录的原操作或输入不一致。")
		}
		r = from
	}
	data, e := readEvidence(r, "build.json")
	if e != nil {
		return nil, e
	}
	var rec buildRecord
	if e = json.Unmarshal(data, &rec); e != nil {
		return nil, e
	}
	// Earlier check records used the build purpose. Preserve their digest
	// when observing them without treating them as published artifacts.
	var intent string
	if rec.Build.Evaluation.ReviewIntent != nil {
		intent = *rec.Build.Evaluation.ReviewIntent
	}
	b, e := a.inspectBuild(ctx, rec.Build.Evaluation.Purpose, intent)
	if e != nil {
		return nil, e
	}
	if b.SourceDigest != r.Manifest.InputDigest || b.Digest != rec.Build.Digest {
		return nil, conflict("构建输入已变化，请重新 check 和 build。")
	}
	kind := strings.TrimSuffix(r.Manifest.Command, "-observe")
	if kind == "build" {
		if rec.Out == "" {
			return nil, conflict("缺少原构建的输出路径。")
		}
		requested := rec.Out
		if intent != "" {
			requested = ""
		}
		dest, e := b.LocalArtifact(ctx, requested, rec.ReviewRun, false)
		if e != nil {
			return nil, e
		}
		if dest != rec.Out {
			return nil, conflict("已有产物与原构建不同，请重新 build。")
		}
	}
	// Use a new local check run to document this observation without rewriting output.
	observed, e := a.start(kind+"-observe", b.SourceDigest, "", nil)
	if e != nil {
		return nil, e
	}
	e = observed.AddEvidence("build.json", encoded(buildRecord{Build: b, Files: b.Tree, Out: rec.Out, ReviewRun: rec.ReviewRun}))
	if e == nil {
		e = observed.AddEvidence("parent.json", encoded(object{"run": parentID, "verified_output": rec.Out}))
	}
	e = finish(observed, e)
	return object{"run_id": observed.Manifest.ID, "parent_run": parentID, "verified": e == nil}, e
}
func (a *app) resumeDev(ctx context.Context, r *runstate.Run) (object, error) {
	if e := dev.ValidateObservation(ctx, a.p, r.Manifest); e != nil {
		return nil, e
	}
	if e := a.dependencies(ctx, false); e != nil {
		return nil, e
	}
	now, digest, e := dev.ObserveRun(ctx, a.p, shopify.Client{}, r.Manifest)
	if e != nil {
		return devFacts(now), e
	}
	observed, e := a.start("dev-observe", digest, r.Manifest.Context, now.Target)
	if e != nil {
		return nil, e
	}
	out := devFacts(now)
	out["parent_run"] = r.Manifest.ID
	out["original_input"] = r.Manifest.InputDigest
	out["current_input"] = digest
	out["input_changed"] = digest != r.Manifest.InputDigest
	out["run_id"] = observed.Manifest.ID
	e = observed.AddEvidence("observation.json", encoded(out))
	if e == nil && len(now.PendingPaths) > 0 {
		e = conflict("远端仍有未确认的暂存路径，请核对 pending_paths 后重新采集 snapshot。")
		return out, errors.Join(e, observed.Finish(runstate.Incomplete, e.Error(), "运行 backfill plan --origin snapshot 并核对待确认路径。"))
	}
	e = finish(observed, e)
	return out, e
}
