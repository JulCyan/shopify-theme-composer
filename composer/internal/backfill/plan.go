// Package backfill freezes governed observations for local transactional writes.
package backfill

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfillplan"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

const (
	ActiveDev        = "active-dev"
	DevSnapshot      = "dev-snapshot"
	ConnectorHistory = "connector-history"

	currentSchema = 2
)

type Origin struct {
	Kind    string           `json:"kind"`
	BaseRef string           `json:"base_ref"`
	Cursor  string           `json:"cursor"`
	Target  *runstate.Target `json:"target,omitempty"`
}

// Base and Candidate apply to observed development files. ConnectorHistory
// resolves its commit window from Origin and never accepts file trees.
type Inputs struct {
	Origin          Origin
	Base, Candidate theme.Tree
}

type PlanTheme struct {
	Key  string `json:"key"`
	Root string `json:"root"`
}

type BackfillPlan struct {
	Version       int                  `json:"version,omitempty"` // Legacy audit format.
	Schema        int                  `json:"schema,omitempty"`
	Theme         *PlanTheme           `json:"theme,omitempty"`
	Project       string               `json:"project"`
	Scope         string               `json:"scope"`
	Store         string               `json:"store"`
	Origin        Origin               `json:"origin"`
	Base          string               `json:"base"`
	Current       string               `json:"current"`
	Candidate     string               `json:"candidate"`
	Source        string               `json:"source"`
	Layers        string               `json:"layers"`
	StoreAfter    string               `json:"store_after,omitempty"` // Legacy audit format. See checksum.
	ArtifactAfter string               `json:"artifact_after,omitempty"`
	SourceAfter   string               `json:"source_after,omitempty"`
	Governance    string               `json:"governance,omitempty"`
	Rules         string               `json:"rules,omitempty"`
	Config        string               `json:"config"`
	Entries       []Entry              `json:"entries"`
	History       *backfillplan.Report `json:"history,omitempty"`
	Blocked       string               `json:"blocked,omitempty"`
	Digest        string               `json:"digest"`
}

type Entry struct {
	Path        string                     `json:"path"`
	Status      string                     `json:"status"`
	Reason      string                     `json:"reason"`
	Destination string                     `json:"destination,omitempty"`
	Delete      bool                       `json:"delete,omitempty"`
	Content     []byte                     `json:"content,omitempty"`
	Mode        fs.FileMode                `json:"mode,omitempty"`
	Before      *Payload                   `json:"before,omitempty"`
	Owner       *overlay.MaterializedOwner `json:"owner,omitempty"`
	Pointers    []string                   `json:"json_pointers,omitempty"`
}

type Payload struct {
	Content []byte      `json:"content"`
	Mode    fs.FileMode `json:"mode"`
}

func Plan(ctx context.Context, p project.Project, store string, in Inputs) (BackfillPlan, error) {
	current, alias, selected, err := selectProject(p, store)
	if err != nil {
		return BackfillPlan{}, err
	}
	in.Origin.Kind = SourceKind(in.Origin.Kind)
	if err := validateInputs(alias, selected, in); err != nil {
		return BackfillPlan{}, err
	}
	build, err := theme.ComposeContext(ctx, current, alias)
	if err != nil {
		return BackfillPlan{}, err
	}
	policy, err := current.RemotePolicy(alias)
	if err != nil {
		return BackfillPlan{}, err
	}
	pl := BackfillPlan{
		Schema: currentSchema, Theme: &PlanTheme{Key: build.ThemeKey, Root: build.ThemeRoot},
		Project: current.Config.Project, Scope: scope(current), Store: alias, Origin: in.Origin,
		Current: build.Digest, Source: build.SourceDigest, Layers: build.LayersDigest,
		Governance: governanceDigest(build), Rules: policy.SHA256(), Config: current.Config.Digest(),
	}
	if target := in.Origin.Target; target != nil {
		copy := *target
		pl.Origin.Target = &copy
	}
	if in.Origin.Kind == ConnectorHistory {
		err = planHistory(ctx, current, build, &pl)
	} else {
		err = planObservation(ctx, current, selected, build, policy, in, &pl)
	}
	if err != nil {
		return BackfillPlan{}, err
	}
	if err := pl.freezeOutput(build); err != nil {
		return BackfillPlan{}, err
	}
	pl.Digest, err = pl.checksum()
	return pl, err
}

func governanceDigest(b theme.Build) string {
	report := b.Evaluation
	return fsutil.Hash([]byte(report.GovernanceHashAlgorithm + "\x00" + report.ManifestSHA256 + "\x00" +
		report.RegistrySHA256 + "\x00" + report.RemoteOwnedPolicySHA256))
}

func (pl *BackfillPlan) freezeOutput(build theme.Build) error {
	artifact := maps.Clone(build.Tree)
	source := make(map[string]overlay.FrozenFile)
	for _, file := range build.FrozenSourceFiles() {
		source[file.Path] = file
	}
	for index, e := range pl.Entries {
		if e.Status != "accepted" {
			continue
		}
		// Recheck the actual merged bytes for every origin, including history.
		if !build.Tree.UnchangedInheritedApps(e.Path, build.Tree[e.Path].Bytes, e.Content) {
			pl.Entries[index] = decision(e.Path, "rejected", "继承的 app-owned 节点变化需人工审阅")
			continue
		}
		if e.Delete {
			delete(artifact, e.Path)
			continue
		}
		artifact[e.Path] = theme.File{Bytes: e.Content, Mode: e.Mode}
		if e.Owner.Layer == overlay.MaterializedLayerSource {
			source[e.Path] = overlay.FrozenFile{Path: e.Path, Bytes: e.Content, Mode: overlay.GitFileModeFromFileMode(e.Mode)}
		}
	}
	if err := theme.ValidateComposition(artifact); err != nil {
		return fmt.Errorf("invalid projected artifact: %w", err)
	}
	pl.ArtifactAfter = theme.RawDigest(artifact)
	frozen := make([]overlay.FrozenFile, 0, len(source))
	for _, f := range source {
		frozen = append(frozen, f)
	}
	var err error
	pl.SourceAfter, err = overlay.HashThemeFiles(frozen)
	return err
}

func scope(p project.Project) string {
	c, err := p.ThemeContext()
	if err != nil {
		return ""
	}
	return fsutil.Hash([]byte(c.Identity() + "\x00" + p.Config.Project))
}

func selectProject(p project.Project, store string) (project.Project, string, project.Store, error) {
	live, err := project.Load(p.ConfigRoot)
	if err != nil {
		return project.Project{}, "", project.Store{}, err
	}
	if scope(live) != scope(p) {
		return project.Project{}, "", project.Store{}, errors.New("project or theme identity changed")
	}
	alias, selected, err := live.SelectStore(store)
	return live, alias, selected, err
}

func SourceKind(raw string) string {
	switch raw {
	case "dev", ActiveDev:
		return ActiveDev
	case "snapshot", DevSnapshot:
		return DevSnapshot
	case "connector", ConnectorHistory:
		return ConnectorHistory
	default:
		return ""
	}
}

func validateInputs(alias string, sel project.Store, in Inputs) error {
	o := in.Origin
	if err := validateOriginTarget(alias, sel, o); err != nil {
		return err
	}
	if o.Kind == ConnectorHistory {
		if in.Base != nil || in.Candidate != nil {
			return errors.New("Connector history requires a Git window, not theme trees")
		}
		return nil
	}
	if in.Base == nil || in.Candidate == nil {
		return errors.New("development observations require explicit baseline and candidate files")
	}
	for _, tree := range []theme.Tree{in.Base, in.Candidate} {
		if err := theme.ValidateTree(tree); err != nil {
			return err
		}
	}
	return nil
}

func validateOriginTarget(alias string, sel project.Store, o Origin) error {
	if o.Kind == "" || o.Kind != SourceKind(o.Kind) || strings.TrimSpace(o.BaseRef) == "" || strings.TrimSpace(o.Cursor) == "" {
		return errors.New("backfill requires a recognized source, baseline and cursor")
	}
	t := o.Target
	if t == nil {
		if o.Kind != DevSnapshot {
			return errors.New("active development and Connector history require an observed target")
		}
		if safepath.PathKey(o.BaseRef) == safepath.PathKey(o.Cursor) {
			return errors.New("local snapshot requires distinct baseline and candidate")
		}
		for _, ref := range []string{o.BaseRef, o.Cursor} {
			relative, ok := strings.CutPrefix(ref, "local/")
			if !ok || !safepath.StoreSnapshot(relative, alias) {
				return errors.New("local snapshot requires snapshots/<store>/<id>/theme for the selected store")
			}
		}
		return nil
	}
	if t.Store != alias || t.Domain != sel.Domain || !project.ValidThemeID(t.ID) || !fsutil.Segment(t.Context) {
		return errors.New("backfill target does not match current store, domain, ID or context")
	}
	if o.Kind == ConnectorHistory {
		if t.Role != "unpublished" || sel.Connector == nil || t.ID != sel.Connector.ThemeID {
			return errors.New("target does not match the configured Connector")
		}
		_, _, err := connectorWindow(o)
		return err
	}
	if t.Role != "development" {
		return errors.New("dev and dev snapshot require a development target")
	}
	return nil
}

type planChecksum BackfillPlan

func (pl BackfillPlan) persisted() ([]byte, error) {
	if pl.Version != 1 {
		return json.Marshal(planChecksum(pl))
	}
	// Old plans always emitted store_after, even if the old empty store hash
	// was empty. Preserve the exact serialized field order for their checksum.
	return json.Marshal(struct {
		Version    int     `json:"version"`
		Project    string  `json:"project"`
		Scope      string  `json:"scope"`
		Store      string  `json:"store"`
		Origin     Origin  `json:"origin"`
		Base       string  `json:"base"`
		Current    string  `json:"current"`
		Candidate  string  `json:"candidate"`
		Source     string  `json:"source"`
		Layers     string  `json:"layers"`
		StoreAfter string  `json:"store_after"`
		Config     string  `json:"config"`
		Entries    []Entry `json:"entries"`
		Digest     string  `json:"digest"`
	}{
		Version: pl.Version, Project: pl.Project, Scope: pl.Scope, Store: pl.Store, Origin: pl.Origin,
		Base: pl.Base, Current: pl.Current, Candidate: pl.Candidate, Source: pl.Source, Layers: pl.Layers,
		StoreAfter: pl.StoreAfter, Config: pl.Config, Entries: pl.Entries, Digest: pl.Digest,
	})
}

func (pl BackfillPlan) MarshalJSON() ([]byte, error) { return pl.persisted() }

func (pl BackfillPlan) checksum() (string, error) {
	pl.Digest = ""
	data, err := pl.persisted()
	if err != nil {
		return "", fmt.Errorf("encode frozen backfill: %w", err)
	}
	return fsutil.Hash(data), nil
}
