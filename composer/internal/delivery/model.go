// Package delivery plans and verifies delivery to a single non-live theme.
package delivery

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"path"
	"path/filepath"
	"reflect"
	"slices"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/artifactlineage"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/quality"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

const deliverySchema = 2

var ErrConflict = errors.New("delivery requires review or a fresh plan")
var ErrAuthorization = errors.New("explicit authorization required")

type Shopify interface {
	Info(context.Context, project.Store, string) (shopify.Theme, error)
	List(context.Context, project.Store, string) ([]shopify.Theme, error)
	Pull(context.Context, project.Store, string, string) (theme.Tree, error)
	PushWithPolicy(context.Context, project.Store, string, string, string, shopify.PushScope) (shopify.Theme, error)
	Create(context.Context, project.Store, string, string, string) (shopify.Theme, error)
}
type Service struct {
	OnStage          func(string)
	Tools            runstate.ToolVersions
	Project          project.Project
	Shopify          Shopify
	Git              process.Runner
	ThemeCheckRunner quality.ThemeCheckCommandRunner
}
type Options struct {
	Store, Context, ThemeID, Mode, CheckConfigPath string
	TakeLocal                                      []string
}
type Authorization struct{ Execute, Push bool }
type Payload struct {
	Content    []byte      `json:"content"`
	Mode       fs.FileMode `json:"mode"`
	Owner      theme.Owner `json:"owner"`
	SourcePath string      `json:"source_path"`
}
type Files map[string]Payload

func freeze(t theme.Tree) Files {
	if t == nil {
		return nil
	}
	out := make(Files, len(t))
	for k, f := range t {
		out[k] = Payload{Content: f.Bytes, Mode: f.Mode, Owner: f.Owner, SourcePath: f.SourcePath}
	}
	return out
}
func (f Files) tree() theme.Tree {
	if f == nil {
		return nil
	}
	out := make(theme.Tree, len(f))
	for k, v := range f {
		out[k] = theme.File{Bytes: v.Content, Mode: v.Mode, Owner: v.Owner, SourcePath: v.SourcePath}
	}
	return out
}

type Change struct {
	Path   string `json:"path"`
	Action string `json:"action"`
}
type Declaration struct {
	address      string // Resolved only within a Git operation. Never serialized.
	Remote       string `json:"remote"`
	Branch       string `json:"branch"`
	Endpoint     string `json:"endpoint_digest"`
	Head         string `json:"head"`
	SourceBranch string `json:"source_branch"`
	LocalHead    string `json:"local_head"`
	SourceCommit string `json:"source_commit,omitempty"`
}
type DeploymentPlan struct {
	Version           int                         `json:"version"`
	Mode              string                      `json:"mode"`
	Scope             string                      `json:"scope"`
	Source            string                      `json:"source"`
	Config            string                      `json:"config"`
	Target            runstate.Target             `json:"target"`
	Remote            Files                       `json:"remote"`
	Baseline          string                      `json:"baseline"`
	BaselineRun       string                      `json:"baseline_run"`
	FinalTree         Files                       `json:"final_tree"`
	Changes           []Change                    `json:"changes"`
	Conflicts         []Change                    `json:"conflicts"`
	RemoteOwned       []string                    `json:"remote_owned"`
	TakeLocal         []string                    `json:"take_local"`
	ThemeCheck        shopify.CheckResult         `json:"theme_check"`
	ThemeCheckConfig  *CheckConfig                `json:"theme_check_config,omitempty"`
	Connector         *Declaration                `json:"connector,omitempty"`
	Expires           time.Time                   `json:"expires"`
	Digest            string                      `json:"digest"`
	Theme             *artifactlineage.Identity   `json:"theme,omitempty"`
	Evaluation        *overlay.EvaluationReport   `json:"evaluation,omitempty"`
	Artifact          Files                       `json:"artifact,omitempty"`
	GitBaseline       Files                       `json:"git_baseline,omitempty"`
	RemoteOwnedPolicy string                      `json:"remote_owned_policy_sha256,omitempty"`
	Quality           *quality.ThemeCheckEvidence `json:"quality,omitempty"`
}
type Result struct {
	PolicyReview        map[string]any          `json:"theme_check_config,omitempty"`
	Run                 runstate.Manifest       `json:"run"`
	Links               shopify.Links           `json:"links"`
	Declared            bool                    `json:"connector_declared"`
	Prepared            string                  `json:"prepared_commit,omitempty"`
	GitPushAttempted    bool                    `json:"git_push_attempted"`
	GitPushAcknowledged bool                    `json:"git_push_acknowledged"`
	GitVerified         bool                    `json:"git_head_verified"`
	Verified            bool                    `json:"readback_verified"`
	SourceDrift         bool                    `json:"source_drift,omitempty"`
	Lineage             *artifactlineage.Report `json:"lineage,omitempty"`
}
type scope struct {
	onStage     func(string)
	tools       runstate.ToolVersions
	p           project.Project
	alias       string
	store       project.Store
	api         Shopify
	git         process.Runner
	context     string
	policy      pathpolicy.Policy
	checkRunner quality.ThemeCheckCommandRunner
}

func (s Service) scope(alias, c string) (scope, error) {
	p, e := project.Load(s.Project.ConfigRoot)
	if e != nil {
		return scope{}, e
	}
	if p.Config.Project != s.Project.Config.Project || p.Root != s.Project.Root ||
		p.Config.Theme != s.Project.Config.Theme {

		return scope{}, fmt.Errorf("%w: project changed", ErrConflict)
	}
	alias, st, e := p.SelectStore(alias)
	if e != nil {
		return scope{}, e
	}
	if c == "" {
		c = "default"
	}
	if !fsutil.Segment(c) {
		return scope{}, errors.New("invalid context")
	}
	api := s.Shopify
	if api == nil {
		api = shopify.Client{}
	}
	git := s.Git
	if git.Executable == "" {
		git.Executable = "git"
	}
	policy, e := p.RemotePolicy(alias)
	if e != nil {
		return scope{}, e
	}
	return scope{onStage: s.OnStage, tools: s.Tools, p: p, alias: alias, store: st, context: c, api: api,
		git: git, policy: policy, checkRunner: s.ThemeCheckRunner}, nil
}
func (s scope) stage(label string) {
	if s.onStage != nil {
		s.onStage(label)
	}
}

func (s scope) key() string { return scopeKey(s.p) }

func scopeKey(p project.Project) string {
	c, err := p.ThemeContext()
	if err != nil {
		return ""
	}
	return fsutil.Hash([]byte(c.Identity() + "\x00" + p.Config.Project))
}

func (s scope) identity() artifactlineage.Identity {
	root, _ := filepath.Rel(s.p.RepoRoot, s.p.Root)
	return artifactlineage.Identity{Project: s.p.Config.Project, ThemeKey: s.p.Config.Theme.Key, ThemeRoot: filepath.ToSlash(root)}
}
func (s scope) dir() string    { return path.Join(project.StateDir, "delivery", s.alias) }
func (s scope) config() string { return s.p.Config.Digest() }
func (s scope) id(o Options) (string, error) {
	id := o.ThemeID
	switch o.Mode {
	case "direct":
		if id == "" {
			id = s.store.ThemeID
		}
	case "connector":
		c := s.store.Connector
		if c == nil || id != "" && id != c.ThemeID {
			return "", fmt.Errorf("%w: connector target declaration missing or differs", ErrConflict)
		}
		id = c.ThemeID
	default:
		return "", errors.New("choose direct or connector mode")
	}
	if !project.ValidThemeID(id) {
		return "", errors.New("exact theme ID required")
	}
	return id, nil
}
func (s scope) observe(ctx context.Context, id string) (runstate.Target, shopify.Links, error) {
	v, e := s.api.Info(ctx, s.store, id)
	if e != nil {
		return runstate.Target{}, shopify.Links{}, e
	}
	if v.Domain != s.store.Domain || v.ID != id || v.Role != "development" && v.Role != "unpublished" {
		return runstate.Target{}, shopify.Links{}, errors.Join(ErrConflict, shopify.ErrTargetRole)
	}
	return runstate.Target{Store: s.alias, Domain: v.Domain, ID: id, Role: v.Role, Context: s.context}, v.Links, nil
}
func (s scope) pull(ctx context.Context, t runstate.Target) (theme.Tree, error) {
	r, e := s.api.Pull(ctx, s.store, t.ID, t.Role)
	if e != nil {
		return nil, e
	}
	if r == nil {
		return nil, errors.New("missing Shopify snapshot")
	}
	r = shopify.TransferTree(r)
	return r, theme.ValidateTree(r)
}
func (p DeploymentPlan) checksum() string {
	p.Digest = ""
	b, _ := json.Marshal(p)
	return fsutil.Hash(b)
}
func strict(data []byte, v any) error {
	value, e := fsutil.DecodeJSON(data)
	if e != nil {
		return e
	}
	d := json.NewDecoder(bytes.NewReader(data))
	d.DisallowUnknownFields()
	if e = d.Decode(v); e != nil {
		return e
	}
	encoded, e := json.Marshal(v)
	if e != nil {
		return e
	}
	canonical, e := fsutil.DecodeJSON(encoded)
	if e != nil {
		return e
	}
	if !reflect.DeepEqual(value, canonical) {
		return errors.New("unexpected or missing delivery record fields")
	}
	return nil
}
func DecodePlan(data []byte) (DeploymentPlan, error) {
	var p DeploymentPlan
	e := strict(data, &p)
	if e == nil {
		e = p.auditable()
	}
	return p, e
}

func (p DeploymentPlan) auditable() error {
	if p.Version != 1 && p.Version != deliverySchema || !fsutil.SHA256(p.Digest) ||
		p.checksum() != p.Digest || p.FinalTree == nil || p.Remote == nil {
		return fmt.Errorf("%w: invalid plan or checksum", ErrConflict)
	}
	if p.Version == deliverySchema {
		return p.validShape()
	}
	return nil
}

func (p DeploymentPlan) valid() error {
	if err := p.auditable(); err != nil {
		return err
	}
	if p.Version != deliverySchema {
		return fmt.Errorf("%w: legacy delivery plan is read-only; generate a new plan", ErrConflict)
	}
	return nil
}

func (p DeploymentPlan) validShape() error {
	if p.Theme == nil || p.Theme.Validate() != nil || p.Quality == nil || !p.Quality.Ratchet.Passed ||
		p.Evaluation == nil || p.Artifact == nil || !fsutil.SHA256(p.RemoteOwnedPolicy) || len(p.Conflicts) != 0 ||
		(p.Mode != "connector" && p.Mode != "direct") || (p.Mode == "connector") != (p.Connector != nil) {
		return fmt.Errorf("%w: incomplete governed deployment plan", ErrConflict)
	}
	if p.Connector != nil && !oid(p.Connector.SourceCommit) {
		return fmt.Errorf("%w: Connector source commit is missing", ErrConflict)
	}
	if p.Evaluation.Store != p.Target.Store || p.Evaluation.ThemeKey != p.Theme.ThemeKey ||
		p.Evaluation.ThemeRoot != p.Theme.ThemeRoot || p.Evaluation.RemoteOwnedPolicySHA256 != p.RemoteOwnedPolicy ||
		!p.Evaluation.Deliverable || p.Evaluation.MaterializedRootSHA256 == nil ||
		*p.Evaluation.MaterializedRootSHA256 != theme.RawDigest(p.Artifact.tree()) {
		return fmt.Errorf("%w: artifact evaluation differs from reviewed plan", ErrConflict)
	}
	return errors.Join(quality.ValidateFrozenEvaluation(*p.Evaluation, frozenFiles(p.Artifact.tree())),
		p.ThemeCheckConfig.valid(), theme.ValidateTree(p.Remote.tree()),
		theme.ValidateTree(p.FinalTree.tree()), theme.ValidateTree(p.Artifact.tree()), theme.ValidateTree(p.GitBaseline.tree()))
}

// ValidateScope requires a current plan in the selected project and theme.
func (p DeploymentPlan) ValidateScope(project project.Project, alias string) error {
	if err := p.valid(); err != nil {
		return err
	}
	context, err := project.ThemeContext()
	if err != nil {
		return err
	}
	if p.Scope != scopeKey(project) || p.Config != project.Config.Digest() || p.Theme.Project != project.Config.Project ||
		p.Theme.ThemeKey != context.ThemeKey || p.Theme.ThemeRoot != context.RelativeRoot() || p.Target.Store != alias ||
		p.Target.Domain != project.Config.Stores[alias].Domain {
		return fmt.Errorf("%w: workspace, theme or target configuration changed", ErrConflict)
	}
	policy, err := project.RemotePolicy(alias)
	if err != nil {
		return err
	}
	return p.validateOwnership(policy)
}

func (p DeploymentPlan) validateOwnership(owned pathpolicy.Policy) error {
	if !slices.Equal(p.RemoteOwned, owned.Patterns()) || p.RemoteOwnedPolicy != owned.SHA256() {
		return fmt.Errorf("%w: remote ownership declaration changed", ErrConflict)
	}
	changed := func(k string) error {
		return fmt.Errorf("%w: review a new plan for remote-owned path %q", ErrConflict, k)
	}
	for _, k := range p.TakeLocal {
		if owned.Match(k) {
			return changed(k)
		}
	}
	for _, change := range p.Changes {
		if owned.Match(change.Path) {
			return changed(change.Path)
		}
	}
	for k, f := range p.FinalTree {
		if !owned.Match(k) {
			if want, ok := p.Artifact[k]; !ok || !bytes.Equal(f.Content, want.Content) || f.Mode != want.Mode ||
				f.Owner != want.Owner || f.SourcePath != want.SourcePath || f.Owner == theme.OwnerRemote {
				return fmt.Errorf("%w: final managed path %q differs from artifact", ErrConflict, k)
			}
			continue
		}
		remote, ok := p.Remote[k]
		if !ok || f.Owner != theme.OwnerRemote || f.SourcePath != k || !bytes.Equal(f.Content, remote.Content) {
			return changed(k)
		}
	}
	for k := range p.Artifact {
		if _, ok := p.FinalTree[k]; !ok || owned.Match(k) {
			return changed(k)
		}
	}
	for k := range p.Remote {
		if _, ok := p.FinalTree[k]; !ok && owned.Match(k) {
			return changed(k)
		}
	}
	return nil
}

func (p DeploymentPlan) RemoteOwnedPaths() []string {
	names := []string{}
	for name, file := range p.FinalTree {
		if file.Owner == theme.OwnerRemote {
			names = append(names, name)
		}
	}
	slices.Sort(names)
	return names
}

func (s scope) persist(relative string, v any, immutable bool) error {
	b, e := json.Marshal(v)
	if e != nil {
		return e
	}
	name := path.Join(s.dir(), relative)
	if e = fsutil.MkdirAll(s.p.Root, path.Dir(name), 0700); e != nil {
		return e
	}
	if !immutable {
		return fsutil.AtomicWrite(s.p.Root, name, b, 0600)
	}
	e = fsutil.AtomicCreate(s.p.Root, name, b, 0600)
	if !errors.Is(e, fs.ErrExist) {
		return e
	}
	old, e := fsutil.ReadFile(s.p.Root, name)
	if e != nil {
		return e
	}
	if !bytes.Equal(old, b) {
		return errors.New("immutable delivery record differs")
	}
	return nil
}
func (s Service) LoadAuditPlan(store, digest string) (DeploymentPlan, error) {
	c, e := s.scope(store, "")
	if e != nil {
		return DeploymentPlan{}, e
	}
	if !fsutil.SHA256(digest) {
		return DeploymentPlan{}, errors.New("invalid plan digest")
	}
	b, e := fsutil.ReadFile(c.p.Root, path.Join(c.dir(), "plans", digest+".json"))
	legacyRoot := false
	if errors.Is(e, fs.ErrNotExist) && c.p.ConfigRoot != c.p.Root {
		b, e = fsutil.ReadFile(c.p.ConfigRoot, path.Join(project.StateDir, "delivery", c.alias, "plans", digest+".json"))
		legacyRoot = true
	}
	if e != nil {
		return DeploymentPlan{}, e
	}
	p, e := DecodePlan(b)
	if e == nil && (p.Digest != digest || p.Target.Store != c.alias ||
		p.Theme != nil && p.Theme.Project != c.p.Config.Project ||
		legacyRoot && p.Version != 1 || p.Version == 1 && p.Scope != c.p.LegacyAuditScope()) {
		e = fmt.Errorf("%w: plan scope differs", ErrConflict)
	}
	return p, e
}
func (s Service) LoadPlan(store, digest string) (DeploymentPlan, error) {
	c, err := s.scope(store, "")
	if err != nil {
		return DeploymentPlan{}, err
	}
	p, err := s.LoadAuditPlan(c.alias, digest)
	if err != nil {
		return p, err
	}
	return p, p.ValidateScope(c.p, c.alias)
}

func sorted(in []string) []string { v := slices.Clone(in); slices.Sort(v); return v }
