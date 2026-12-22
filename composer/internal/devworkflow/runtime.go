package devworkflow

import (
	"context"
	"errors"
	"fmt"
	"path/filepath"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/devsync"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
)

type Options struct {
	Root                string
	Store               string
	Out                 string
	OverlayReviewIntent string
	// SessionRuntime uses the already bound product session directory. It does
	// not allocate a Development context or change materialization semantics.
	SessionRuntime bool
	BeforePublish  func(context.Context, *overlay.Inspection, string) error
	// Exclude unfinished source transactions during inspection or an Editor
	// change. Idle frames, runtime publication and network I/O hold no lease.
	AcquireSourceRead  func(context.Context) (func(), error)
	AcquireSourceWrite func(context.Context) (func(), error)
	observedJSON       map[string]string
}

type runtimeBuildResult struct {
	RuntimeRoot   string
	RuntimeOwners []overlay.MaterializedOwner
	PublishedJSON devsync.Snapshot
}

func resolveSessionRoot(c themecontext.Context, store, root string) (string, error) {
	if root == "" || !filepath.IsAbs(root) {
		return "", fmt.Errorf("isolated runtime requires an absolute root")
	}
	relative, err := filepath.Rel(c.ThemeRoot, root)
	if err != nil {
		return "", err
	}
	segments := strings.Split(filepath.ToSlash(relative), "/")
	if len(segments) != 7 || segments[0] != ".composer" || segments[1] != "dev" ||
		segments[2] != store || !safepath.IsSafeSegment(segments[3]) || segments[4] != "sessions" ||
		!safepath.IsSafeSegment(segments[5]) || segments[6] != "theme" {
		return "", fmt.Errorf("isolated runtime must be a session theme for store %q", store)
	}
	if err := safepath.RejectSymlinksBelow(c.ThemeRoot, root, "runtime output"); err != nil {
		return "", err
	}
	return filepath.Clean(root), nil
}

type publicationObserverError struct{ err error }

func (e *publicationObserverError) Error() string { return e.err.Error() }
func (e *publicationObserverError) Unwrap() error { return e.err }

func BuildRuntime(opts Options) (string, error) {
	result, err := buildRuntimeWithOwners(opts)
	return result.RuntimeRoot, err
}

func buildRuntimeWithOwners(opts Options) (runtimeBuildResult, error) {
	return buildRuntimeWithOwnersContext(context.Background(), opts)
}

func buildRuntimeWithOwnersContext(ctx context.Context, opts Options) (runtimeBuildResult, error) {
	root := opts.Root
	if root == "" {
		root = "."
	}
	if opts.Store == "" {
		return runtimeBuildResult{}, fmt.Errorf("--store is required")
	}
	cfg, err := project.LoadView(root)
	if err != nil {
		return runtimeBuildResult{}, err
	}
	root = cfg.Context.ThemeRoot
	opts.Root = root
	store, ok := cfg.Store(opts.Store)
	if !ok {
		return runtimeBuildResult{}, fmt.Errorf("store %q is not defined in %s", opts.Store, project.ConfigName)
	}
	runtimeRoot := opts.Out
	if runtimeRoot == "" {
		runtimeRoot = filepath.Join(root, ".composer/runtime", store.ID)
	}
	if err := safepath.RejectSymlinksBelow(root, runtimeRoot, "runtime output"); err != nil {
		return runtimeBuildResult{}, err
	}
	runtimeRoot, err = safepath.CanonicalAbs(runtimeRoot)
	if err != nil {
		return runtimeBuildResult{}, err
	}
	if opts.SessionRuntime {
		runtimeRoot, err = resolveSessionRoot(cfg.Context, store.ID, runtimeRoot)
		if err != nil {
			return runtimeBuildResult{}, err
		}
	} else if err := validateRuntimeOutput(root, ".composer/runtime", runtimeRoot); err != nil {
		return runtimeBuildResult{}, err
	}
	result := runtimeBuildResult{RuntimeRoot: runtimeRoot}
	beforePublish := opts.BeforePublish
	opts.BeforePublish = func(ctx context.Context, inspection *overlay.Inspection, root string) error {
		result.PublishedJSON = devsync.Snapshot{}
		for _, file := range inspection.FrozenFiles() {
			if strings.HasSuffix(file.Path, ".json") {
				result.PublishedJSON[file.Path] = devsync.RuntimeJSONFile{Path: file.Path, SHA256: theme.FileDigest(file.Bytes), Bytes: file.Bytes}
			}
		}
		if beforePublish != nil {
			return beforePublish(ctx, inspection, root)
		}
		return nil
	}
	_, _, owners, err := materializeRuntime(ctx, opts, runtimeRoot, false, false)
	result.RuntimeOwners = owners
	if err != nil {
		var cleanupErr *overlay.PublishedCleanupError
		if errors.As(err, &cleanupErr) {
			return result, err
		}
		return runtimeBuildResult{}, err
	}
	return result, nil
}

func ResolveRuntimeOwners(opts Options) ([]overlay.MaterializedOwner, error) {
	return resolveRuntimeOwners(context.Background(), opts)
}

func resolveRuntimeOwners(ctx context.Context, opts Options) ([]overlay.MaterializedOwner, error) {
	_, _, owners, err := materializeRuntime(ctx, opts, "", true, true)
	return owners, err
}

func resolveRuntimeRoot(opts Options) (string, error) {
	root := opts.Root
	if root == "" {
		root = "."
	}
	cfg, err := project.LoadView(root)
	if err != nil {
		return "", err
	}
	root = cfg.Context.ThemeRoot
	opts.Root = root
	store, ok := cfg.Store(opts.Store)
	if !ok {
		return "", fmt.Errorf("store %q is not defined in %s", opts.Store, project.ConfigName)
	}
	runtimeRoot := opts.Out
	if runtimeRoot == "" {
		runtimeRoot = filepath.Join(root, ".composer/runtime", store.ID)
	}
	if err := safepath.RejectSymlinksBelow(root, runtimeRoot, "runtime output"); err != nil {
		return "", err
	}
	runtimeRoot, err = safepath.CanonicalAbs(runtimeRoot)
	if err != nil {
		return "", err
	}
	if err := validateRuntimeOutput(root, ".composer/runtime", runtimeRoot); err != nil {
		return "", err
	}
	return runtimeRoot, nil
}

func materializeRuntime(ctx context.Context, opts Options, runtimeRoot string, allowReviewOnly bool, inspectOnly bool) (overlay.EvaluationReport, overlay.PreflightStatus, []overlay.MaterializedOwner, error) {
	root := opts.Root
	if root == "" {
		root = "."
	}
	var release func()
	if opts.AcquireSourceRead != nil {
		var err error
		release, err = opts.AcquireSourceRead(ctx)
		if err != nil {
			return overlay.EvaluationReport{}, overlay.PreflightBlocked, nil, &publicationObserverError{err}
		}
	}
	cfg, err := project.LoadView(root)
	var inspection overlay.Inspection
	if err == nil {
		inspection, err = theme.InspectDevelopment(ctx, cfg.Project, opts.Store, opts.OverlayReviewIntent)
	}
	if release != nil {
		release()
	}
	if err != nil {
		return overlay.EvaluationReport{}, overlay.PreflightBlocked, nil, err
	}
	status := inspection.PreflightStatus()
	if status == overlay.PreflightReviewOnly && !allowReviewOnly {
		return overlay.EvaluationReport{}, status, nil, fmt.Errorf("review-only overlay runtime requires --dry-run and cannot start Shopify CLI")
	}
	if inspectOnly {
		return inspection.ExpectedMaterializationReport(), status, inspection.MaterializedOwners(), nil
	}
	if opts.BeforePublish != nil {
		if err := opts.BeforePublish(ctx, &inspection, runtimeRoot); err != nil {
			return overlay.EvaluationReport{}, status, nil, &publicationObserverError{err}
		}
	}
	result, err := overlay.MaterializePreservingObserved(ctx, inspection, runtimeRoot, opts.observedJSON)
	return result, status, inspection.MaterializedOwners(), err
}

func validateRuntimeOutput(root string, runtimePath string, out string) error {
	absRoot, err := filepath.Abs(root)
	if err != nil {
		return err
	}
	absRuntimeBase, err := filepath.Abs(filepath.Join(root, runtimePath))
	if err != nil {
		return err
	}
	absOut, err := filepath.Abs(out)
	if err != nil {
		return err
	}
	if err := safepath.RejectSymlinksBelow(absRoot, absRuntimeBase, "runtime path"); err != nil {
		return err
	}
	if err := safepath.RejectSymlinksBelow(absRoot, absOut, "runtime output"); err != nil {
		return err
	}
	rel, err := filepath.Rel(absRuntimeBase, absOut)
	if err != nil {
		return err
	}
	if rel == "." || strings.HasPrefix(rel, ".."+string(filepath.Separator)) || rel == ".." || filepath.IsAbs(rel) {
		return fmt.Errorf("runtime output must stay inside %s under project %s", runtimePath, absRoot)
	}
	return nil
}
