// Package theme composes and materializes Shopify theme file trees.
package theme

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themefs"
)

type Owner string

const (
	OwnerSource  Owner = "source"
	OwnerOverlay Owner = "overlay"
	OwnerStore   Owner = "store"
	OwnerRemote  Owner = "remote"
)

type File struct {
	Bytes      []byte      `json:"-"`
	Mode       fs.FileMode `json:"mode"`
	Owner      Owner       `json:"owner,omitempty"`
	SourcePath string      `json:"source_path,omitempty"`
}

type Tree map[string]File

type Build struct {
	ThemeKey       string                   `json:"theme_key"`
	ThemeRoot      string                   `json:"theme_root"`
	Evaluation     overlay.EvaluationReport `json:"evaluation"`
	inspection     *overlay.Inspection
	sections       map[string]map[string]Instance
	Project        project.Project          `json:"-"`
	ProjectID      string                   `json:"project"`
	Store          string                   `json:"store"`
	LayersDigest   string                   `json:"layers_digest"`
	SourceDigest   string                   `json:"source_digest"`
	Digest         string                   `json:"digest"`
	SemanticDigest string                   `json:"semantic_digest"`
	Tree           Tree                     `json:"-"`
	Timings        map[string]time.Duration `json:"timings_ns"`
}

// MaterializedOwners returns the governed owners frozen with this build.
func (b Build) MaterializedOwners() []overlay.MaterializedOwner {
	if b.inspection == nil {
		return nil
	}
	return b.inspection.MaterializedOwners()
}

func (b Build) FrozenSourceFiles() []overlay.FrozenFile {
	if b.inspection == nil {
		return nil
	}
	return b.inspection.FrozenSourceFiles()
}

func Read(root string) (Tree, error) {
	return ReadContext(context.Background(), root)
}

func ReadContext(ctx context.Context, root string) (Tree, error) {
	return read(ctx, root, false)
}

// ReadStrict rejects non-theme entries as well as invalid theme files.
func ReadStrict(ctx context.Context, root string) (Tree, error) {
	return read(ctx, root, true)
}

func read(ctx context.Context, root string, strict bool) (Tree, error) {
	return readFiles(ctx, root, strict, true)
}

// ReadObserved preserves invalid JSON bytes for review. Structural path and mode
// validation still applies. Use ReadStrict before producing deployable files.
func ReadObserved(ctx context.Context, root string, strict bool) (Tree, error) {
	return readFiles(ctx, root, strict, false)
}

// ReadObservedJSON observes runtime JSON without reading unrelated asset bytes.
// Every theme entry still participates in path, mode and collision validation.
func ReadObservedJSON(ctx context.Context, root string) (Tree, error) {
	return readSelectedFiles(ctx, root, false, false, func(name string) bool {
		return strings.HasSuffix(name, ".json")
	})
}

func readFiles(ctx context.Context, root string, strict, validateJSON bool) (Tree, error) {
	return readSelectedFiles(ctx, root, strict, validateJSON, nil)
}

func readSelectedFiles(ctx context.Context, root string, strict, validateJSON bool, selected func(string) bool) (Tree, error) {
	tree := make(Tree)
	err := themefs.WalkThemeSelected(ctx, root, strict, selected, func(name string, mode fs.FileMode, data []byte) error {
		if validateJSON && isJSON(name) {
			if _, err := ParseJSONC(data); err != nil {
				return fmt.Errorf("invalid theme JSON %s: %w", name, err)
			}
		}
		tree[name] = File{Bytes: data, Mode: mode, Owner: OwnerSource, SourcePath: name}
		return nil
	})
	if err != nil {
		return nil, err
	}
	if err := ValidateTree(tree); err != nil {
		return nil, err
	}
	if selected != nil {
		for name := range tree {
			if !selected(name) {
				delete(tree, name)
			}
		}
	}
	return tree, nil
}

func Compose(p project.Project, store string) (Build, error) {
	return ComposeContext(context.Background(), p, store)
}

func ComposeContext(ctx context.Context, p project.Project, store string) (Build, error) {
	return ComposeForPurpose(ctx, p, store, overlay.PurposeBuild)
}

func ComposeForPurpose(ctx context.Context, p project.Project, store string, purpose overlay.Purpose) (Build, error) {
	return compose(ctx, p, store, purpose, "")
}

// InspectLocal keeps the planned artifact digest for drift checks. The visible
// evaluation stays at preflight until a local artifact passes readback.
func InspectLocal(ctx context.Context, p project.Project, store string, purpose overlay.Purpose, intent string) (Build, error) {
	if purpose != overlay.PurposeBuild && purpose != overlay.PurposeCheck || purpose == overlay.PurposeCheck && intent != "" {
		return Build{}, errors.New("local review requires build")
	}
	b, err := compose(ctx, p, store, purpose, intent)
	if b.inspection != nil {
		b.Evaluation = b.inspection.Report()
	}
	return b, err
}

// InspectDevelopment freezes the same inputs as build. Only a clean
// inspection can be published to a session by the runtime.
func InspectDevelopment(ctx context.Context, p project.Project, store, intent string) (overlay.Inspection, error) {
	b, err := compose(ctx, p, store, overlay.PurposeDev, intent)
	if err != nil {
		return overlay.Inspection{}, err
	}
	return *b.FrozenInspection(), nil
}

func compose(ctx context.Context, p project.Project, store string, purpose overlay.Purpose, intent string) (Build, error) {
	started := time.Now()
	if err := p.Validate(); err != nil {
		return Build{}, err
	}
	alias, _, err := p.SelectStore(store)
	if err != nil {
		return Build{}, err
	}
	themeContext, err := p.ThemeContext()
	if err != nil {
		return Build{}, err
	}
	policy, err := p.RemotePolicy(alias)
	if err != nil {
		return Build{}, err
	}
	inspection, err := overlay.Inspect(ctx, overlay.InspectOptions{
		Context: themeContext, Store: alias, Purpose: purpose, ReviewIntent: intent, RemoteOwnedPatterns: policy.Patterns(),
	})
	if err != nil {
		return Build{}, err
	}
	report := inspection.Report()
	status := inspection.PreflightStatus()
	if status != overlay.PreflightReady && !(intent != "" && status == overlay.PreflightReviewOnly) {
		details, _ := json.Marshal(report.Findings)
		return Build{Evaluation: report, Store: alias}, fmt.Errorf("governed composition is %s: %s", status, details)
	}
	if expected := p.Config.Theme.SharedData; expected != "" || len(p.Config.Stores) > 1 {
		if err := validateShared(inspection.FrozenSourceFiles(), expected); err != nil {
			return Build{}, err
		}
	}
	owners := map[string]overlay.MaterializedOwner{}
	for _, owner := range inspection.MaterializedOwners() {
		owners[owner.RuntimePath] = owner
	}
	tree := make(Tree)
	for _, frozen := range inspection.FrozenFiles() {
		mode, err := overlay.GitFileModePermissions(frozen.Mode)
		if err != nil {
			return Build{}, err
		}
		owner, ok := owners[frozen.Path]
		if !ok {
			return Build{}, fmt.Errorf("materialized path %q has no owner", frozen.Path)
		}
		layer := OwnerSource
		switch owner.Layer {
		case overlay.MaterializedLayerOverlay:
			layer = OwnerOverlay
		case overlay.MaterializedLayerStore:
			layer = OwnerStore
		}
		tree[frozen.Path] = File{Bytes: frozen.Bytes, Mode: mode, Owner: layer, SourcePath: owner.SourcePath}
	}
	sections := make(map[string]map[string]Instance)
	if err := validateComposition(tree, sections); err != nil {
		return Build{}, err
	}

	report = inspection.ExpectedMaterializationReport()
	digest := RawDigest(tree)
	if report.MaterializedRootSHA256 == nil || *report.MaterializedRootSHA256 != digest {
		return Build{}, errors.New("frozen materialization digest differs from governed inspection")
	}
	sourceHash, err := overlay.HashThemeFiles(inspection.FrozenSourceFiles())
	if err != nil {
		return Build{}, err
	}
	reportBytes, err := overlay.MarshalEvaluationJSON(report)
	if err != nil {
		return Build{}, err
	}
	layers := newDigester()
	layers.addString(sourceHash)
	// Normalizing a generated header must not erase the raw source binding.
	for _, o := range inspection.MaterializedOwners() {
		if f, ok := tree[o.RuntimePath]; ok && isJSON(o.RuntimePath) && fsutil.Hash(f.Bytes) != o.SourceSHA256 {
			layers.addString(o.SourcePath)
			layers.addString(o.SourceSHA256)
		}
	}
	layers.addBytes(reportBytes)
	inputs := newDigester()
	inputs.addString(p.Config.Digest())
	inputs.addString(themeContext.Identity())
	inputs.addString(layers.sum())
	semantic, err := SemanticDigest(tree)
	if err != nil {
		return Build{}, err
	}
	return Build{Project: p, ProjectID: p.Config.Project, ThemeKey: themeContext.ThemeKey, ThemeRoot: themeContext.RelativeRoot(),
		Store: alias, LayersDigest: layers.sum(), SourceDigest: inputs.sum(), Digest: digest, SemanticDigest: semantic,
		Evaluation: report, inspection: &inspection, sections: sections, Tree: tree, Timings: map[string]time.Duration{"inspect": time.Since(started)},
	}, nil
}

// ValidateComposition is shared by every build purpose and the projected
// result of a backfill. Partial observations only use ValidateTree.
func ValidateComposition(tree Tree) error {
	return validateComposition(tree, nil)
}

func validateComposition(tree Tree, resolved map[string]map[string]Instance) error {
	if err := ValidateTree(tree); err != nil {
		return err
	}
	return validateReferences(tree, resolved)
}

// ValidateTree checks portable path and mode invariants without reading the filesystem.
func ValidateTree(tree Tree) error {
	casing := make(map[string]string, len(tree))
	for _, name := range Paths(tree) {
		file := tree[name]
		if !themefs.ThemePath(name) || !file.Mode.IsRegular() || file.Mode != file.Mode.Perm() {
			return fmt.Errorf("invalid regular theme file %q", name)
		}
		for current := name; current != "."; current = path.Dir(current) {
			lower := fsutil.PathKey(current)
			if recorded, exists := casing[lower]; exists && recorded != current {
				return fmt.Errorf("theme paths collide on disk: %q and %q", recorded, current)
			}
			casing[lower] = current
			if _, exists := tree[current]; current != name && exists {
				return fmt.Errorf("theme file %q also serves as a parent of %q", current, name)
			}
		}
	}
	return nil
}

func sortedKeys[V any](values map[string]V) []string {
	keys := make([]string, 0, len(values))
	for name := range values {
		keys = append(keys, name)
	}
	slices.Sort(keys)
	return keys
}

// ManagedTree projects a local or observed tree onto the paths Composer can
// seed in a new theme. Configured ownership uses portable theme path keys.
func ManagedTree(tree Tree, remoteOwned []string) Tree {
	owned := fsutil.NewPathSet(remoteOwned)
	managed := make(Tree, len(tree))
	for k, f := range tree {
		if !owned.Contains(k) {
			managed[k] = f
		}
	}
	return managed
}

func Paths(tree Tree) []string {
	return sortedKeys(tree)
}

func Materialize(build Build, out string) error {
	return MaterializeContext(context.Background(), build, out)
}

func MaterializeContext(ctx context.Context, build Build, out string) error {
	return materializeLocal(ctx, build, out, "")
}

// A review destination is derived from the original run. User-supplied paths
// still go through Project.OutputPath and cannot address Composer state.
func (b Build) localOutput(requested, reviewRun string) (string, error) {
	if b.inspection == nil {
		return "", errors.New("missing frozen inspection")
	}
	if b.inspection.PreflightStatus() == overlay.PreflightReviewOnly {
		if requested != "" || !fsutil.Segment(reviewRun) {
			return "", errors.New("review output requires an isolated local run")
		}
		return fsutil.Resolve(b.Project.Root, path.Join(project.StateDir, "review", b.Store, reviewRun))
	}
	if reviewRun != "" {
		return "", errors.New("unexpected review run")
	}
	return b.Project.OutputPath(b.Store, requested)
}

var ErrArtifactDrift = errors.New("实际产物与本地构建摘要不同，请重新 build")

// LocalArtifact publishes once or independently verifies an existing output.
// The caller receives a successful evaluation only after exact readback.
func (b *Build) LocalArtifact(ctx context.Context, requested, reviewRun string, write bool) (string, error) {
	dest, err := b.localOutput(requested, reviewRun)
	if err != nil {
		return "", err
	}
	if write {
		if err := materializeLocal(ctx, *b, requested, reviewRun); err != nil {
			return "", err
		}
	}
	tree, err := ReadStrict(ctx, dest)
	if err != nil {
		return "", err
	}
	if RawDigest(tree) != b.Digest {
		return "", ErrArtifactDrift
	}
	b.Evaluation = b.inspection.ExpectedMaterializationReport()
	return dest, nil
}

func materializeLocal(ctx context.Context, build Build, out, reviewRun string) error {
	if build.ProjectID != build.Project.Config.Project || build.Digest != RawDigest(build.Tree) {
		return errors.New("build no longer matches its project or content digest")
	}
	if build.inspection == nil {
		return errors.New("build has no frozen governed inspection; compose again before materializing")
	}
	destination, err := build.localOutput(out, reviewRun)
	if err != nil {
		return err
	}
	_, err = overlay.Materialize(ctx, *build.inspection, destination)
	return err
}

func MaterializeTree(ctx context.Context, p project.Project, store string, tree Tree, out string) error {
	if err := p.Validate(); err != nil {
		return err
	}
	destination, err := p.OutputPath(store, out)
	if err != nil {
		return err
	}
	relative, err := fsutil.RelativeTo(p.Root, destination)
	if err != nil {
		return err
	}
	parent := path.Dir(relative)
	if parent != "." {
		if err := fsutil.MkdirAll(p.Root, parent, 0o755); err != nil {
			return err
		}
	}
	return fsutil.PublishDirectory(p.Root, relative, func(stage string) error {
		return WriteTree(ctx, stage, tree)
	}, func(existing string) error {
		if strings.HasPrefix(relative, safepath.SnapshotRoot+"/") {
			return fmt.Errorf("snapshot already exists: %s", relative)
		}
		return themefs.WalkTheme(ctx, existing, true, func(string, fs.FileMode, []byte) error {
			return nil
		})
	})
}

// WriteTree populates an existing empty directory supplied by a staging caller.
func WriteTree(ctx context.Context, root string, tree Tree) error {
	return writeTree(ctx, root, tree, fsutil.AtomicCreate)
}

// TemporaryToolInput builds a new private directory owned by one tool call.
// The caller discards it afterwards. Recovery reconstructs it from frozen inputs.
func TemporaryToolInput(ctx context.Context, tree Tree) (string, func(), error) {
	root, err := os.MkdirTemp("", "composer-delivery-")
	if err != nil {
		return "", nil, err
	}
	clean := func() { _ = os.RemoveAll(root) }
	if err := writeTree(ctx, root, tree, fsutil.CreateTemporaryFile); err != nil {
		clean()
		return "", nil, err
	}
	return root, clean, nil
}

func writeTree(ctx context.Context, root string, tree Tree, create func(string, string, []byte, fs.FileMode) error) error {
	if err := ValidateTree(tree); err != nil {
		return err
	}
	if _, err := SemanticDigest(tree); err != nil {
		return err
	}
	root, err := fsutil.Absolute(root)
	if err != nil {
		return err
	}
	entries, err := os.ReadDir(root)
	if err != nil {
		return err
	}
	if len(entries) != 0 {
		return errors.New("theme staging directory is not empty")
	}
	for _, name := range Paths(tree) {
		if err := ctx.Err(); err != nil {
			return err
		}
		file := tree[name]
		if err := fsutil.MkdirAll(root, path.Dir(name), 0o755); err != nil {
			return err
		}
		if err := create(root, name, file.Bytes, file.Mode); err != nil {
			return err
		}
	}
	return ctx.Err()
}

// IsThemePath reports whether a canonical project-relative path names a Shopify file.
func IsThemePath(name string) bool {
	return themefs.ThemePath(name)
}

func isJSON(name string) bool {
	return strings.EqualFold(filepath.Ext(name), ".json")
}

// FrozenInspection exposes the immutable composition snapshot to governed workflows.
func (b Build) FrozenInspection() *overlay.Inspection {
	if b.inspection == nil {
		return nil
	}
	inspection := *b.inspection
	return &inspection
}
