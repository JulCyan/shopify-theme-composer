package backfill

import (
	"bytes"
	"context"
	"fmt"
	"path"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/thememetadata"
)

const schemaPath = "config/settings_schema.json"

type observation struct {
	project project.Project
	theme   themecontext.Context
	store   project.Store
	policy  pathpolicy.Policy
	current theme.Tree
	owners  map[string]overlay.MaterializedOwner
}

func planObservation(ctx context.Context, p project.Project, selected project.Store, build theme.Build, policy pathpolicy.Policy, in Inputs, pl *BackfillPlan) error {
	c, err := p.ThemeContext()
	if err != nil {
		return err
	}
	o := observation{project: p, theme: c, store: selected, current: build.Tree, policy: policy, owners: buildOwners(build)}
	paths := theme.Tree{}
	for name, f := range in.Base {
		paths[name] = f
	}
	for name, f := range in.Candidate {
		paths[name] = f
	}
	for name, f := range build.Tree {
		// Include present paths when checking portable collisions across observations.
		paths[name] = f
	}
	if err := theme.ValidateTree(paths); err != nil {
		return err
	}
	pl.Base, pl.Candidate = theme.RawDigest(in.Base), theme.RawDigest(in.Candidate)
	pl.Entries = []Entry{}
	for _, name := range theme.Paths(paths) {
		if err := ctx.Err(); err != nil {
			return err
		}
		base, basePresent := in.Base[name]
		candidate, candidatePresent := in.Candidate[name]
		if !basePresent && !candidatePresent {
			continue
		}
		e, err := o.classify(in.Origin.Kind, name, base, basePresent, candidate, candidatePresent)
		if err != nil {
			return err
		}
		pl.Entries = append(pl.Entries, e)
	}
	return nil
}

func buildOwners(build theme.Build) map[string]overlay.MaterializedOwner {
	owners := make(map[string]overlay.MaterializedOwner)
	for _, owner := range build.MaterializedOwners() {
		owners[owner.RuntimePath] = owner
	}
	return owners
}

func (o observation) classify(kind, name string, base theme.File, basePresent bool, candidate theme.File, candidatePresent bool) (Entry, error) {
	if basePresent && candidatePresent && base.Mode == candidate.Mode && bytes.Equal(base.Bytes, candidate.Bytes) {
		if path.Ext(name) == ".json" && !o.policy.Match(name) {
			if err := shopifyjson.Validate(candidate.Bytes); err != nil {
				return decision(name, "rejected", err.Error()), nil
			}
		}
		return decision(name, "unchanged", "候选没有引入新变化"), nil
	}
	rule := classifyForOrigin(kind, name, o.store.Data, o.theme.SourceDir, o.policy)
	if rule.Status != "accepted" {
		return decision(name, "rejected", rule.Reason), nil
	}
	if basePresent && candidatePresent &&
		overlay.GitFileModeFromFileMode(base.Mode) != overlay.GitFileModeFromFileMode(candidate.Mode) {
		return decision(name, "rejected", "候选文件权限变化需审阅"), nil
	}
	current, currentPresent := o.current[name]
	before, err := parsedDocument(name, base, basePresent)
	if err != nil {
		return decision(name, "rejected", err.Error()), nil
	}
	incoming, err := parsedDocument(name, candidate, candidatePresent)
	if err != nil {
		return decision(name, "rejected", err.Error()), nil
	}
	if basePresent && candidatePresent {
		same, err := shopifyjson.SemanticEqual(base.Bytes, candidate.Bytes)
		if err != nil {
			return decision(name, "rejected", err.Error()), nil
		}
		if same {
			return decision(name, "unchanged", "候选与基线语义相同"), nil
		}
	}
	if !shopifyjson.SameAppNodes(before, incoming) || !o.current.UnchangedInheritedApps(name, base.Bytes, candidate.Bytes) {
		return decision(name, "rejected", "app-owned 节点变化需人工审阅"), nil
	}

	owner, ownerPresent := o.owners[name]
	destination := rule.TargetPath
	switch {
	case name == schemaPath:
		if !ownerPresent || owner.Layer != overlay.MaterializedLayerSource {
			return decision(name, "rejected", "settings schema 缺少共享源码 owner"), nil
		}
	case ownerPresent && owner.Layer == overlay.MaterializedLayerOverlay:
		if !owner.RuntimeSyncWritable {
			return decision(name, "rejected", owner.BlockedReason), nil
		}
		destination, err = o.theme.ThemePath(owner.SourcePath)
		if err != nil {
			return Entry{}, err
		}
	case !ownerPresent || owner.Layer == overlay.MaterializedLayerSource:
		// A routine store observation must not write to a shared vendor source.
		owner, err = writableOwner(o.theme, name, destination, overlay.MaterializedLayerStore)
		if err != nil {
			return Entry{}, err
		}
	case owner.Layer != overlay.MaterializedLayerStore:
		return Entry{}, fmt.Errorf("unexpected owner layer for %q", name)
	}

	if !candidatePresent {
		return o.planDeletion(name, destination, owner, base, current, currentPresent)
	}
	if basePresent && !currentPresent {
		return decision(name, "conflict", "本地已删除基线文件，候选修改需审阅"), nil
	}
	report, err := shopifyjson.ReconcileThreeWayWithOptionalBaseReport(
		base.Bytes, basePresent, current.Bytes, currentPresent, candidate.Bytes,
	)
	if err != nil {
		if pointers := shopifyjson.ConflictPointers(err); len(pointers) > 0 {
			e := decision(name, "conflict", err.Error())
			e.Pointers = pointers
			return e, nil
		}
		return decision(name, "rejected", err.Error()), nil
	}
	if report.Comparison == shopifyjson.ComparisonSemanticEqual || report.Comparison == shopifyjson.ComparisonByteEqual {
		return decision(name, "unchanged", "本地已包含候选变化"), nil
	}
	body, err := shopifyjson.SourceBytes(report.Bytes)
	if err != nil {
		return decision(name, "rejected", err.Error()), nil
	}
	if name == schemaPath {
		if _, err := thememetadata.Parse(body, owner.SourcePath); err != nil {
			return decision(name, "rejected", err.Error()), nil
		}
	}
	local, err := parsedDocument(name, current, currentPresent)
	if err != nil {
		return decision(name, "rejected", err.Error()), nil
	}
	merged, err := theme.ParseJSONC(body)
	if err != nil {
		return decision(name, "rejected", err.Error()), nil
	}
	if !shopifyjson.SameAppNodes(local, merged) {
		return decision(name, "rejected", "合并会改变本地 app-owned 节点"), nil
	}
	preimage, err := freezeDestination(o.project, o.theme, destination, &owner)
	if err != nil {
		return Entry{}, err
	}
	mode := candidate.Mode
	if preimage != nil {
		mode = preimage.Mode
	}
	e := decision(name, "accepted", rule.Reason)
	e.Destination, e.Owner, e.Before, e.Mode, e.Content = destination, &owner, preimage, mode, body
	e.Pointers = report.ChangedPointers
	return e, nil
}

func (o observation) planDeletion(name, destination string, owner overlay.MaterializedOwner, base, current theme.File, currentPresent bool) (Entry, error) {
	if !currentPresent {
		return decision(name, "unchanged", "本地已删除候选移除的文件"), nil
	}
	if owner.Layer != overlay.MaterializedLayerStore || current.SourcePath != owner.SourcePath {
		return decision(name, "rejected", "仅允许删除本店独有的数据文件"), nil
	}
	same, err := shopifyjson.SemanticEqual(base.Bytes, current.Bytes)
	if err != nil {
		return decision(name, "rejected", err.Error()), nil
	}
	if !same {
		return decision(name, "conflict", "候选删除与本地修改冲突"), nil
	}
	for _, layer := range []string{o.project.Config.Source, "overlays"} {
		payload, err := readPayload(o.project, path.Join(layer, name))
		if err != nil {
			return Entry{}, err
		}
		if payload != nil {
			return decision(name, "rejected", "删除会暴露底层主题文件，需人工审阅"), nil
		}
	}
	before, err := freezeDestination(o.project, o.theme, destination, &owner)
	if err != nil {
		return Entry{}, err
	}
	e := decision(name, "accepted", "可删除本店独有的数据文件")
	e.Destination, e.Owner, e.Before, e.Delete = destination, &owner, before, true
	return e, nil
}

func parsedDocument(name string, file theme.File, present bool) (any, error) {
	if !present {
		return nil, nil
	}
	value, err := theme.ParseJSONC(file.Bytes)
	if err != nil {
		return nil, err
	}
	if name == schemaPath {
		if _, ok := value.([]any); !ok {
			return nil, fmt.Errorf("%s must be a JSON array", name)
		}
		return value, nil
	}
	object, ok := value.(map[string]any)
	if !ok {
		return nil, fmt.Errorf("%s must be a JSON object", name)
	}
	if path.Dir(name) == "sections" {
		kind, _ := object["type"].(string)
		_, sections := object["sections"].(map[string]any)
		_, order := object["order"].([]any)
		if kind == "" || !sections || !order {
			return nil, fmt.Errorf("%s is not a section group", name)
		}
	}
	return object, nil
}

func decision(name, status, reason string) Entry {
	return Entry{Path: name, Status: status, Reason: reason}
}

func writableOwner(c themecontext.Context, runtime, destination string, layer overlay.MaterializedLayer) (overlay.MaterializedOwner, error) {
	repoPath, err := c.RepoPath(destination)
	if err != nil {
		return overlay.MaterializedOwner{}, err
	}
	return overlay.MaterializedOwner{
		ThemeKey: c.ThemeKey, RuntimePath: runtime, Layer: layer, SourcePath: repoPath, RuntimeSyncWritable: true,
	}, nil
}

func freezeDestination(p project.Project, c themecontext.Context, destination string, owner *overlay.MaterializedOwner) (*Payload, error) {
	rel, err := c.ThemePath(owner.SourcePath)
	if err != nil {
		return nil, err
	}
	if rel != destination {
		return nil, fmt.Errorf("frozen owner %q differs from destination %q", rel, destination)
	}
	payload, err := readPayload(p, destination)
	if err != nil {
		return nil, err
	}
	if owner.SourceSHA256 == "" {
		if payload != nil {
			return nil, fmt.Errorf("%w: ungoverned destination %s", ErrDrift, destination)
		}
		return nil, nil
	}
	if payload == nil || owner.SourceSHA256 != fsutil.Hash(payload.Content) ||
		owner.SourceMode != overlay.GitFileModeFromFileMode(payload.Mode) {
		return nil, fmt.Errorf("%w: frozen owner %s", ErrDrift, destination)
	}
	return payload, nil
}
