package delivery

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"path"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/artifactlineage"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/quality"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func (s scope) start(command, digest string, t *runstate.Target) (*runstate.Run, error) {
	r, e := runstate.Create(s.p, runstate.Options{Tools: s.tools, Command: command, Store: s.alias, Context: s.context, InputDigest: digest, Target: t})
	if e != nil {
		return nil, e
	}
	return r, r.Start()
}
func step(r *runstate.Run, name string, status runstate.Status) error {
	return r.RecordStep(runstate.Step{Name: name, Status: status})
}
func stop(r *runstate.Run, out Result, status runstate.Status, e error) (Result, error) {
	next := "review inputs and generate a new plan"
	if status == runstate.Incomplete {
		next = "inspect the exact target and resume readback before another write"
	}
	// External outputs and endpoint strings stay out of persisted diagnostics.
	reason := "preflight or preparation failed"
	if status == runstate.Incomplete {
		reason = "delivery outcome needs independent verification"
	}
	if diagnostic, action := shopify.Diagnostic(e); diagnostic != "" {
		reason, next = diagnostic, action
	}
	switch {
	case out.Lineage != nil && len(out.Lineage.ConflictPaths) != 0:
		reason = "Connector native merge has conflicts; worktree retained"
		next = "inspect the preserved worktree and review the native abort or continue command"
	case errors.Is(e, ErrPushGate):
		reason = "Git could not execute the local pre-push check"
		next = "use a project worktree on an executable filesystem, verify Git can run its hook, and retry"
	case errors.Is(e, ErrConfiguredPrePush):
		reason = "Git has configured pre-push definitions registered"
		next = "use the approved native Git workflow for the prepared commit and verify the exact target with readback"
	}
	fin := r.Finish(status, reason, next)
	out.Run = r.Manifest
	return out, errors.Join(e, fin)
}
func (svc Service) Apply(ctx context.Context, p DeploymentPlan, auth Authorization) (Result, error) {
	if e := p.valid(); e != nil {
		return Result{}, e
	}
	if !auth.Execute {
		return Result{}, ErrAuthorization
	}
	if p.Mode == "direct" && auth.Push {
		return Result{}, errors.New("Git push authorization requires Connector mode")
	}
	s, e := svc.scope(p.Target.Store, p.Target.Context)
	if e != nil {
		return Result{}, e
	}
	if e = p.ValidateScope(s.p, s.alias); e != nil {
		return Result{}, e
	}
	if e = p.ThemeCheckConfig.Recheck(s.p); e != nil {
		return Result{}, e
	}
	if e = s.dependency(ctx, p.Mode); e != nil {
		return Result{}, e
	}
	lease, e := runstate.AcquireTargetLease(s.p, s.alias, s.context, p.Target.ID)
	if e != nil {
		return Result{}, e
	}
	defer lease.Close()
	if time.Now().After(p.Expires) {
		return Result{}, fmt.Errorf("%w: plan expired", ErrConflict)
	}
	// Compare to the reviewed, persisted plan before any new action.
	if _, e = svc.LoadPlan(s.alias, p.Digest); e != nil {
		return Result{}, e
	}
	s.stage("远端快照")
	links, e := s.recheck(ctx, p)
	if e != nil {
		return Result{}, e
	}
	out := Result{Links: links, Declared: p.Mode == "connector"}
	if p.ThemeCheckConfig != nil {
		out.PolicyReview = p.ThemeCheckConfig.Review()
	}
	r, e := s.start("deploy-apply", p.Digest, &p.Target)
	if e != nil {
		return out, e
	}
	if e = p.ThemeCheckConfig.record(r); e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	cur, e := s.pull(ctx, p.Target)
	if e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	base, _, e := s.baseline(ctx, p.Target)
	if e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	if !sameRemote(cur, p.Remote.tree()) || base.Plan != p.Baseline || base.Run != p.BaselineRun {
		return stop(r, out, runstate.Failed, fmt.Errorf("%w: target snapshot or last successful baseline changed", ErrConflict))
	}
	if e = step(r, "preflight", runstate.Succeeded); e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	s.stage("准备")
	final := p.FinalTree.tree()
	s.stage("Theme Check")
	if e = s.verifyQuality(ctx, p); e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	if e = r.AddEvidence("theme-check.json", jsonBytes(p.Quality)); e != nil {
		return stop(r, out, runstate.Failed, e)
	}

	if e = step(r, "theme-check", runstate.Succeeded); e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	if p.Mode == "connector" {
		s.stage("准备")
		lineage, prepareErr := s.prepare(ctx, p)
		out.Prepared, out.Lineage = lineage.DeployCommit, &lineage
		if lineage.Error != "" {
			lineage.Error = "native Connector preparation did not finish"
		}
		e = r.AddEvidence("lineage.json", jsonBytes(lineage))
		if prepareErr != nil || e != nil {
			status := runstate.Failed
			if len(lineage.ConflictPaths) != 0 {
				status = runstate.Incomplete
				prepareErr = errors.Join(ErrConflict, errors.New("Connector merge has conflicts in the preserved worktree"))
			}
			return stop(r, out, status, errors.Join(prepareErr, e))
		}
		if e = r.AddEvidence("prepared.json", jsonBytes(preparedRecord{Version: deliverySchema, Plan: p.Digest, Lineage: lineage})); e != nil {
			return stop(r, out, runstate.Failed, e)
		}

		if e = step(r, "artifact-prepared", runstate.Succeeded); e != nil {
			return stop(r, out, runstate.Failed, e)
		}
		if !auth.Push {
			e = r.Finish(runstate.Succeeded, "", "")
			out.Run = r.Manifest
			return out, e
		}
	}
	s.stage("远端快照")
	// Git preparation and hooks can take time. Revalidate mutable inputs after preparation.
	if s, e = svc.scope(s.alias, s.context); e == nil {
		_, e = s.recheck(ctx, p)
	}
	if e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	cur, e = s.pull(ctx, p.Target)
	if e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	if !sameRemote(cur, p.Remote.tree()) {
		return stop(r, out, runstate.Failed, ErrConflict)
	}
	if e := quality.VerifyFrozenThemeCheck(ctx, s.qualityOptions(p), *p.Quality); e != nil {
		return stop(r, out, runstate.Failed, errors.Join(ErrConflict, e))
	}
	if p.Mode == "connector" {
		if e = step(r, "git-receiver", runstate.Running); e != nil {
			return stop(r, out, runstate.Failed, e)
		}
		s.stage("推送")
		facts, pushErr := s.push(ctx, p, out.Prepared)
		out.GitPushAttempted, out.GitPushAcknowledged, out.GitVerified = facts.Attempted, facts.Acknowledged, facts.Verified
		gitEvidence := map[string]any{
			"version": 1, "attempted": facts.Attempted, "acknowledged": facts.Acknowledged,
			"head_verified": facts.Verified, "expected_commit": out.Prepared,
		}
		e = errors.Join(pushErr, r.AddEvidence("git.json", jsonBytes(gitEvidence)))
		if e != nil {
			status := runstate.Incomplete
			if errors.Is(pushErr, ErrPushGate) || errors.Is(pushErr, ErrConfiguredPrePush) {
				status = runstate.Failed
			}
			return stop(r, out, status, e)
		}
		if e = step(r, "git-receiver", runstate.Succeeded); e != nil {
			return stop(r, out, runstate.Incomplete, e)
		}
	} else if !sameRemote(cur, final) {
		if e = step(r, "upload-attempt", runstate.Running); e != nil {
			return stop(r, out, runstate.Failed, e)
		}
		s.stage("推送")
		uploadErr := s.upload(ctx, p, lease)
		if e = recordAttempt(r, "upload-attempt", uploadErr); e != nil {
			return stop(r, out, runstate.Incomplete, e)
		}
		// A warning/identity mismatch is an explicit invalid response, not a lost acknowledgement.
		// Record the readback even then; require a separate reconciliation to close the run.
		if rejected(uploadErr) {
			s.stage("读回")
			got, readErr := s.pull(ctx, p.Target)
			if readErr == nil {
				readErr = r.AddEvidence("diagnostic-readback.json", jsonBytes(map[string]any{
					"version": 1, "observed_raw": theme.RawDigest(got), "expected_raw": theme.RawDigest(shopify.TransferTree(final)),
				}))
			}
			return stop(r, out, runstate.Incomplete, errors.Join(uploadErr, readErr))
		}
	}
	return s.finishReadback(ctx, r, out, p)
}
func rejected(e error) bool {
	return errors.Is(e, shopify.ErrPushResponse) || errors.Is(e, shopify.ErrTargetRole) || errors.Is(e, shopify.ErrPermission) || errors.Is(e, shopify.ErrAuthentication)
}
func recordAttempt(r *runstate.Run, name string, external error) error {
	detail := "external command acknowledged the request"
	if external != nil {
		detail = "acknowledgement unavailable or rejected; target contents require separate verification"
	}
	return r.RecordStep(runstate.Step{Name: name, Status: runstate.Succeeded, Detail: detail})
}
func jsonBytes(v any) []byte { b, _ := json.Marshal(v); return b }
func incompleteReadback(r *runstate.Run, out Result, err error) (Result, error) {
	return stop(r, out, runstate.Incomplete, errors.Join(err, step(r, "readback", runstate.Incomplete)))
}

func (s scope) finishReadback(ctx context.Context, r *runstate.Run, out Result, p DeploymentPlan) (Result, error) {
	s.stage("读回")
	if err := step(r, "readback", runstate.Running); err != nil {
		return stop(r, out, runstate.Incomplete, err)
	}
	got, err := s.pull(ctx, p.Target)
	if err != nil {
		return incompleteReadback(r, out, err)
	}
	return s.recordReadback(ctx, r, out, p, got, true)
}

func (s scope) recordReadback(ctx context.Context, r *runstate.Run, out Result, p DeploymentPlan, got theme.Tree, advanceBaseline bool) (Result, error) {
	final := p.FinalTree.tree()
	ok, e := verifiedDeployment(p.Mode, got, final)
	if e != nil || !ok {
		return incompleteReadback(r, out, errors.Join(ErrConflict, e))
	}
	// Record ownership from the reviewed plan and bytes actually returned by Shopify.
	snapshot := maps.Clone(got)
	var managed, owned = theme.Tree{}, theme.Tree{}
	type fileProof struct {
		Owner      theme.Owner `json:"owner"`
		SourcePath string      `json:"source_path"`
		Expected   string      `json:"expected_sha256"`
		Observed   string      `json:"observed_sha256"`
	}
	files := make(map[string]fileProof, len(got))
	for k, f := range snapshot {
		src := final[k]
		files[k] = fileProof{Owner: src.Owner, SourcePath: src.SourcePath, Expected: theme.FileDigest(src.Bytes), Observed: theme.FileDigest(f.Bytes)}
		f.Owner = src.Owner
		f.SourcePath = src.SourcePath
		snapshot[k] = f
		if f.Owner == theme.OwnerRemote {
			owned[k] = f
		} else {
			managed[k] = f
		}
	}
	ref := "delivery/" + r.Manifest.ID
	if e = backfill.SaveSnapshot(ctx, s.p, s.alias, ref, snapshot); e != nil {
		return incompleteReadback(r, out, e)
	}
	evidence := map[string]any{
		"version": 1, "target": p.Target, "mode": p.Mode, "connector_declared": out.Declared,
		"expected_raw": theme.RawDigest(shopify.TransferTree(final)), "observed_raw": theme.RawDigest(got),
		"managed_raw": theme.RawDigest(managed), "remote_owned_raw": theme.RawDigest(owned),
		"files": files, "semantic_verified": true, "plan": p.Digest, "links": out.Links,
		"git_head_verified": out.GitVerified, "prepared_commit": out.Prepared, "publish": false,
		"source_drift": out.SourceDrift,
	}
	if e = r.AddEvidence("readback.json", jsonBytes(evidence)); e != nil {
		return incompleteReadback(r, out, e)
	}
	if e = step(r, "readback", runstate.Succeeded); e != nil {
		return incompleteReadback(r, out, e)
	}
	if e = r.Finish(runstate.Succeeded, "", ""); e != nil {
		return out, e
	}
	out.Run = r.Manifest
	out.Verified = true
	if !advanceBaseline {
		return out, nil
	}
	return out, s.persist(s.baselinePath(p.Target), baseline{Version: 1, Plan: p.Digest, Run: r.Manifest.ID, Ref: ref}, false)
}

// The caller holds the same target/name lock as the original operation. Reload
// after locking so a concurrently completed run keeps its actual terminal state.
func (s scope) closeInterrupted(id string) error {
	r, e := runstate.Load(s.p, s.alias, id)
	if e != nil || r.Manifest.Status.Terminal() {
		return e
	}
	if r.Manifest.Status == runstate.Planned {
		if e = r.Start(); e != nil {
			return e
		}
	}
	return r.Finish(runstate.Incomplete, "operation stopped without a terminal observation", "inspect the independent recovery run")
}
func (svc Service) Resume(ctx context.Context, store, id string, auth Authorization) (Result, error) {
	s, e := svc.scope(store, "")
	if e != nil {
		return Result{}, e
	}
	old, e := runstate.Load(s.p, s.alias, id)
	if e != nil {
		return Result{}, e
	}
	if old.Manifest.Command == "target-create" || old.Manifest.Command == "create-resume" {
		return svc.resumeCreate(ctx, s, old)
	}
	if old.Manifest.Command != "deploy-apply" && old.Manifest.Command != "deploy-resume" {
		return Result{}, errors.New("run is not a delivery run")
	}
	p, e := svc.LoadPlan(s.alias, old.Manifest.InputDigest)
	if e != nil {
		return Result{}, e
	}
	s.context = p.Target.Context
	if e = p.ValidateScope(s.p, s.alias); e != nil {
		return Result{}, e
	}
	if e = p.ThemeCheckConfig.Recheck(s.p); e != nil {
		return Result{}, e
	}
	if e = s.dependency(ctx, p.Mode); e != nil {
		return Result{}, e
	}
	if old.Manifest.Target == nil || *old.Manifest.Target != p.Target || s.store.Domain != p.Target.Domain {
		return Result{}, ErrConflict
	}
	unlock, e := runstate.AcquireLock(s.p, s.alias, s.context, p.Target.ID)
	if e != nil {
		return Result{}, e
	}
	defer unlock()
	s, e = svc.scope(s.alias, s.context)
	if e != nil {
		return Result{}, e
	}
	if e = p.ValidateScope(s.p, s.alias); e != nil {
		return Result{}, e
	}
	if e = s.closeInterrupted(id); e != nil {
		return Result{}, e
	}
	out := Result{Declared: p.Mode == "connector"}
	if p.ThemeCheckConfig != nil {
		out.PolicyReview = p.ThemeCheckConfig.Review()
	}
	r, e := s.start("deploy-resume", p.Digest, &p.Target)
	if e != nil {
		return out, e
	}
	if e = r.AddEvidence("parent.json", jsonBytes(map[string]any{"version": 1, "run": id})); e != nil {
		return stop(r, out, runstate.Failed, e)
	}
	if e = p.ThemeCheckConfig.record(r); e != nil {
		return stop(r, out, runstate.Failed, e)
	}

	// Observe the frozen target before consulting a mutable source draft or the
	// current Connector checkout. Recovery performs no remote write.
	s.stage("读回")
	if e = step(r, "readback", runstate.Running); e != nil {
		return stop(r, out, runstate.Incomplete, e)
	}
	t, links, e := s.observe(ctx, p.Target.ID)
	out.Links = links
	if e != nil || t != p.Target {
		return incompleteReadback(r, out, errors.Join(ErrConflict, e))
	}
	got, e := s.pull(ctx, p.Target)
	if e != nil {
		return incompleteReadback(r, out, e)
	}
	build, buildErr := theme.ComposeForPurpose(ctx, s.p, s.alias, overlay.PurposeDeploy)
	out.SourceDrift = buildErr != nil || build.SourceDigest != p.Source
	if p.Mode == "connector" {
		lineage, e := s.prepared(ctx, p)
		if e != nil || lineage.DeployCommit == "" {
			return incompleteReadback(r, out, errors.Join(ErrConflict, e))
		}
		out.Prepared, out.Lineage = lineage.DeployCommit, &lineage
		h, e := s.boundHead(ctx, p)
		if e != nil {
			return incompleteReadback(r, out, e)
		}
		out.GitVerified = h == out.Prepared
		if !out.GitVerified {
			return incompleteReadback(r, out, fmt.Errorf("%w: prepared commit is not the observed remote head", ErrConflict))
		}
	}
	current, _, e := s.baseline(ctx, p.Target)
	if e != nil {
		return incompleteReadback(r, out, e)
	}
	if current.Plan == p.Digest {
		return s.recordReadback(ctx, r, out, p, got, false)
	}
	if current.Plan != p.Baseline || current.Run != p.BaselineRun {
		return incompleteReadback(r, out, fmt.Errorf("%w: newer deployment baseline", ErrConflict))
	}
	return s.recordReadback(ctx, r, out, p, got, true)
}

type preparedRecord struct {
	Version int                    `json:"version"`
	Plan    string                 `json:"plan"`
	Lineage artifactlineage.Report `json:"lineage"`
}

func (s scope) preparedPath(p DeploymentPlan) string { return path.Join("prepared", p.Digest+".json") }
func (s scope) readPrepared(p DeploymentPlan) (preparedRecord, error) {
	var d preparedRecord
	b, e := fsutil.ReadFile(s.p.Root, path.Join(s.dir(), s.preparedPath(p)))
	if e != nil {
		return d, e
	}
	if e = strict(b, &d); e != nil {
		return d, e
	}
	if d.Version != deliverySchema || d.Plan != p.Digest || !oid(d.Lineage.DeployCommit) {
		return d, ErrConflict
	}
	return d, nil
}
