package backfillplan

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path"
	"path/filepath"
	"slices"
	"sort"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/artifactlineage"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runartifact"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themeenv"
)

const (
	statusAccepted = "accepted"
	statusRejected = "rejected"

	bucketStoreJSON   = "store_json"
	bucketOverlayJSON = "overlay_json"
	bucketNoBackfill  = "no_backfill"
)

type Options struct {
	Context           context.Context
	CurrentInspection *overlay.Inspection
	Root              string
	Store             string
	Cursor            string
	DeployRef         string
	EvidenceOut       string
	Apply             bool
	Runtime           *runartifact.Run
}

type Report struct {
	ProjectIdentity         string            `json:"project_identity"`
	ThemeKey                string            `json:"theme_key"`
	ThemeRoot               string            `json:"theme_root"`
	RemoteOwnedPolicySHA256 string            `json:"remote_owned_policy_sha256"`
	Stage                   string            `json:"stage"`
	Store                   string            `json:"store"`
	ShopifyStore            string            `json:"shopify_store,omitempty"`
	SourceBranch            string            `json:"source_branch"`
	SourceCommit            string            `json:"source_commit"`
	CursorRef               string            `json:"cursor_ref,omitempty"`
	CursorCommit            string            `json:"cursor_commit,omitempty"`
	DeployRef               string            `json:"deploy_ref"`
	CommitRange             string            `json:"commit_range"`
	HeadCommit              string            `json:"head_commit,omitempty"`
	Apply                   bool              `json:"apply"`
	RemoteWrite             bool              `json:"remote_write"`
	AcceptedPaths           []PathDecision    `json:"accepted_paths"`
	RejectedPaths           []PathDecision    `json:"rejected_paths"`
	SemanticDiffSummary     []SemanticSummary `json:"semantic_diff_summary"`
	PathProvenance          []PathProvenance  `json:"path_provenance,omitempty"`
	ArtifactExcludedPaths   []string          `json:"artifact_excluded_paths,omitempty"`
	CannotClaim             []string          `json:"cannot_claim"`
}

const (
	ChangeKindArtifact    = "artifact"
	ChangeKindOperational = "operational"
	ChangeKindUnknown     = "unknown"
)

type CommitChange struct {
	Commit string `json:"commit"`
	Parent string `json:"parent"`
	Kind   string `json:"kind"`
}

type PathProvenance struct {
	Path                 string         `json:"path"`
	FirstOperationalBase string         `json:"first_operational_base,omitempty"`
	SemanticBase         string         `json:"semantic_base,omitempty"`
	LatestKind           string         `json:"latest_kind"`
	RetainedOperational  bool           `json:"retained_operational,omitempty"`
	Changes              []CommitChange `json:"changes"`
}

type cursorWindow struct {
	OperationalPaths      []string
	ArtifactExcludedPaths []string
	DeferredPaths         []string
	BaseByPath            map[string]string
	DeferredReasonByPath  map[string]string
	Provenance            []PathProvenance
}

type trustedShopifyBotMerge struct {
	Trusted       bool
	ChangesByPath map[string][]CommitChange
}

type PathDecision struct {
	Path         string           `json:"path"`
	TargetBucket string           `json:"target_bucket"`
	TargetPath   string           `json:"target_path,omitempty"`
	Status       string           `json:"status"`
	Reason       string           `json:"reason"`
	Semantic     *SemanticSummary `json:"semantic,omitempty"`
}

type SemanticSummary struct {
	Path          string   `json:"path"`
	Kind          string   `json:"kind"`
	Comparison    string   `json:"comparison,omitempty"`
	WriteAction   string   `json:"write_action,omitempty"`
	JSONPointers  []string `json:"json_pointers,omitempty"`
	SemanticEqual bool     `json:"semantic_equal"`
	Changed       bool     `json:"changed"`
	Summary       string   `json:"summary"`
	Error         string   `json:"error,omitempty"`
}

type pendingWrite struct {
	currentContent      []byte
	targetPath          string
	targetRepoPath      string
	relativePath        string
	materializedContent []byte
	desiredMode         string
	targetExists        bool
	targetContent       []byte
	targetMode          string
}

type Prepared struct {
	ctx        context.Context
	theme      themecontext.Context
	configRoot string
	configSHA  string
	report     Report
	writes     []pendingWrite
	root       string

	preflightErr            error
	governanceCommit        string
	requireStableGovernance bool
}

type MaterializedWrite struct {
	CurrentContent []byte
	RuntimePath    string
	BeforeContent  []byte
	BeforeMode     string
	BeforeExists   bool
	TargetPath     string
	Content        []byte
	Mode           string
}

func (prepared *Prepared) Report() Report {
	if prepared == nil {
		return Report{}
	}
	body, _ := json.Marshal(prepared.report)
	var cloned Report
	_ = json.Unmarshal(body, &cloned)
	return cloned
}

func Prepare(opts Options) (*Prepared, error) {
	ctx := opts.Context
	if ctx == nil {
		ctx = context.Background()
	}
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	root := opts.Root
	if root == "" {
		root = "."
	}
	if opts.Store == "" {
		return nil, fmt.Errorf("--store is required")
	}
	if opts.Cursor == "" {
		return nil, fmt.Errorf("--cursor is required")
	}
	if opts.DeployRef == "" {
		return nil, fmt.Errorf("--deploy-ref is required")
	}
	rootAbs, err := filepath.Abs(root)
	if err != nil {
		return nil, err
	}
	if opts.EvidenceOut != "" {
		return nil, fmt.Errorf("EvidenceOut is retired; runtime reports are owned by the CLI and evidence-finalize is explicit")
	}

	cfg, err := project.LoadView(root)
	if err != nil {
		return nil, err
	}
	store, ok := cfg.Store(opts.Store)
	if !ok {
		return nil, fmt.Errorf("store %q is not defined in %s", opts.Store, project.ConfigName)
	}

	root = cfg.Context.RepoRoot
	rootAbs = root
	baseCommit, err := resolveCommit(root, opts.Cursor)
	if err != nil {
		return nil, fmt.Errorf("resolve backfill cursor: %w", err)
	}
	candidateCommit, err := resolveCommit(root, opts.DeployRef)
	if err != nil {
		return nil, fmt.Errorf("resolve deploy ref: %w", err)
	}
	sourceBranch, err := currentBranch(root)
	if err != nil {
		return nil, err
	}
	governanceCommit, err := resolveCommit(root, "HEAD")
	if err != nil {
		return nil, err
	}

	report := Report{
		Stage: "connector history backfill", ProjectIdentity: cfg.Project.Config.Project, ThemeKey: cfg.Context.ThemeKey, ThemeRoot: cfg.Context.RelativeRoot(), RemoteOwnedPolicySHA256: store.RemotePolicy.SHA256(),
		Store:        opts.Store,
		ShopifyStore: store.ShopifyStore,
		SourceBranch: sourceBranch,
		SourceCommit: governanceCommit,
		CursorRef:    opts.Cursor,
		CursorCommit: baseCommit,
		DeployRef:    opts.DeployRef,
		CommitRange:  opts.Cursor + ".." + opts.DeployRef,
		HeadCommit:   candidateCommit,
		Apply:        opts.Apply,
		RemoteWrite:  false,
		CannotClaim: []string{
			"Backfill automation does not push or open a PR",
			"Backfill cursor is not advanced",
			"Deploy branch is not updated",
			"Live theme is not changed",
			"Remote theme changes outside the declared commit range are not processed",
			"all-store rollout is not completed",
		},
	}
	prepared := &Prepared{ctx: ctx, theme: cfg.Context, configRoot: cfg.Project.ConfigRoot, configSHA: cfg.Project.Config.Digest(), report: report, root: rootAbs}
	window, err := analyzeCursorWindow(ctx, root, opts.Store, baseCommit, candidateCommit, artifactlineage.Identity{Project: cfg.Project.Config.Project, ThemeKey: cfg.Context.ThemeKey, ThemeRoot: cfg.Context.RelativeRoot()})
	if err != nil {
		return nil, err
	}
	paths := append(append([]string{}, window.OperationalPaths...), window.DeferredPaths...)
	sort.Strings(paths)
	baseByPath := window.BaseByPath
	deferredReasonByPath := window.DeferredReasonByPath
	report.PathProvenance = window.Provenance
	report.ArtifactExcludedPaths = window.ArtifactExcludedPaths
	prepared.report.PathProvenance = window.Provenance
	prepared.report.ArtifactExcludedPaths = window.ArtifactExcludedPaths
	materializedLocaleFiles := map[string]overlay.FrozenFile{}
	requiresMaterializedLocale := slices.ContainsFunc(paths, func(changedPath string) bool {
		decision := classifyCursorPath(changedPath, store.OverlayPath, deferredReasonByPath, store.RemotePolicy)
		return decision.Status == statusAccepted && isDirectLocalePath(decision.Path)
	})
	if requiresMaterializedLocale {
		governanceCommit, err = resolveLocaleGovernanceCommit(root, opts.Store, governanceCommit, opts.Runtime)
		if err != nil {
			return nil, err
		}
		prepared.governanceCommit = governanceCommit
		// Runtime-bound plans require a clean source. The CLI instead
		// freezes the selected tree and rechecks each target preimage.
		prepared.requireStableGovernance = opts.Runtime != nil || opts.CurrentInspection == nil
		materializedLocaleFiles, err = freezeMaterializedThemeFiles(ctx, cfg.Context, governanceCommit, opts.Store, store.RemotePolicy.Patterns())
		if err != nil {
			return nil, err
		}
	}
	currentFiles := map[string]overlay.FrozenFile{}
	currentOwners := map[string]overlay.MaterializedOwner{}
	if opts.CurrentInspection != nil {
		current := opts.CurrentInspection.Report()
		if opts.CurrentInspection.PreflightStatus() != overlay.PreflightReady || opts.CurrentInspection.ContextIdentity() != cfg.Context.Identity() || current.Store != opts.Store || current.ThemeKey != cfg.Context.ThemeKey || current.ThemeRoot != cfg.Context.RelativeRoot() || current.RemoteOwnedPolicySHA256 != store.RemotePolicy.SHA256() {
			return nil, fmt.Errorf("current materialization does not match the selected theme/store policy")
		}
		for _, file := range opts.CurrentInspection.FrozenFiles() {
			currentFiles[file.Path] = file
		}
		for _, owner := range opts.CurrentInspection.MaterializedOwners() {
			currentOwners[owner.RuntimePath] = owner
		}
	}
	writes := []pendingWrite{}
	var applyErr error

	for _, changedPath := range paths {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		decision := classifyCursorPath(changedPath, store.OverlayPath, deferredReasonByPath, store.RemotePolicy)
		if decision.Status != statusAccepted {
			if opts.Apply && decision.Reason == "candidate_path_invalid" {
				applyErr = fmt.Errorf("cannot apply schema-invalid candidate path %q", decision.Path)
			}
			if opts.Apply && decision.Reason == "unknown_provenance_deferred" {
				owner := ClassifyPath(decision.Path, store.OverlayPath, store.RemotePolicy)
				if owner.Status == statusAccepted {
					applyErr = fmt.Errorf("cannot apply with unknown provenance routine JSON %q", decision.Path)
				}
			}
			report.RejectedPaths = append(report.RejectedPaths, decision)
			continue
		}

		decision.TargetPath, err = cfg.Context.RepoPath(decision.TargetPath)
		if err != nil {
			return nil, err
		}
		mode, sourceContent, candidateExists, err := readCandidateBlobOptional(root, candidateCommit, decision.Path)
		if err != nil {
			if isDirectLocalePath(decision.Path) {
				summary := blockedSemanticSummary(decision.Path, "locale candidate rejected", err)
				decision.Semantic = &summary
				report.SemanticDiffSummary = append(report.SemanticDiffSummary, summary)
				if opts.Apply {
					applyErr = fmt.Errorf("cannot apply %s: %s", decision.Path, summary.Error)
				}
			}
			decision.Status = statusRejected
			decision.TargetBucket = bucketNoBackfill
			decision.TargetPath = ""
			decision.Reason = "rejected"
			report.RejectedPaths = append(report.RejectedPaths, decision)
			continue
		}
		if !candidateExists {
			deletionErr := fmt.Errorf("candidate path %q was deleted; automatic backfill deletion is not supported", decision.Path)
			summary := blockedSemanticSummary(decision.Path, "candidate deletion deferred", deletionErr)
			decision = rejectedSemanticDecision(decision, "candidate_deletion_deferred", summary)
			report.SemanticDiffSummary = append(report.SemanticDiffSummary, summary)
			report.RejectedPaths = append(report.RejectedPaths, decision)
			if opts.Apply {
				applyErr = fmt.Errorf("cannot apply candidate deletion %s: %w", decision.Path, deletionErr)
			}
			continue
		}
		if mode != "100644" && mode != "100755" {
			decision.Status = statusRejected
			decision.TargetBucket = bucketNoBackfill
			decision.TargetPath = ""
			decision.Reason = "candidate_path_invalid"
			report.RejectedPaths = append(report.RejectedPaths, decision)
			continue
		}
		if isDirectLocalePath(decision.Path) && mode != overlay.GitFileModeRegular {
			modeErr := fmt.Errorf("locale candidate %q must use Git mode %s, got %s", decision.Path, overlay.GitFileModeRegular, mode)
			summary := blockedSemanticSummary(decision.Path, "locale candidate mode rejected", modeErr)
			decision.Semantic = &summary
			decision.Status = statusRejected
			decision.TargetBucket = bucketNoBackfill
			decision.TargetPath = ""
			decision.Reason = "candidate_path_invalid"
			report.SemanticDiffSummary = append(report.SemanticDiffSummary, summary)
			report.RejectedPaths = append(report.RejectedPaths, decision)
			if opts.Apply {
				applyErr = fmt.Errorf("cannot apply %s: %s", decision.Path, summary.Error)
			}
			continue
		}
		var baseContent []byte
		baseExists := false
		if isJSONPath(decision.Path) {
			comparisonBaseCommit := baseCommit
			if perPathBase := baseByPath[decision.Path]; perPathBase != "" {
				comparisonBaseCommit = perPathBase
			}
			baseMode := ""
			baseMode, baseContent, baseExists, err = readCandidateBlobOptional(root, comparisonBaseCommit, decision.Path)
			if err == nil && !baseExists {
				baseMode, baseContent, baseExists, err = readCandidateBlobOptional(root, comparisonBaseCommit, decision.TargetPath)
			}
			if err == nil && isDirectLocalePath(decision.Path) && baseExists && baseMode != overlay.GitFileModeRegular {
				err = fmt.Errorf("locale base %q must use Git mode %s, got %s", decision.Path, overlay.GitFileModeRegular, baseMode)
			}
			if err != nil {
				summary := blockedSemanticSummary(decision.Path, "base JSON read failed", err)
				decision.Semantic = &summary
				report.SemanticDiffSummary = append(report.SemanticDiffSummary, summary)
				if isDirectLocalePath(decision.Path) {
					decision = rejectedSemanticDecision(decision, "locale_semantic_blocked", summary)
					report.RejectedPaths = append(report.RejectedPaths, decision)
					if opts.Apply {
						applyErr = fmt.Errorf("cannot apply %s: %s", decision.Path, summary.Error)
					}
					continue
				}
				report.AcceptedPaths = append(report.AcceptedPaths, decision)
				if opts.Apply {
					applyErr = fmt.Errorf("cannot apply %s: %s", decision.Path, summary.Error)
				}
				continue
			}
		}

		targetPath := filepath.Join(rootAbs, filepath.FromSlash(decision.TargetPath))
		if err := rejectSymlinksBelow(rootAbs, targetPath, "target path"); err != nil {
			summary := SemanticSummary{
				Path:    decision.Path,
				Kind:    semanticKind(decision.Path),
				Changed: true,
				Summary: "target path rejected",
				Error:   err.Error(),
			}
			decision.Semantic = &summary
			report.SemanticDiffSummary = append(report.SemanticDiffSummary, summary)
			if opts.Apply {
				applyErr = fmt.Errorf("cannot apply %s: %s", decision.Path, summary.Error)
			}
			decision.Status = statusRejected
			decision.TargetBucket = bucketNoBackfill
			decision.TargetPath = ""
			decision.Reason = "target_path_rejected"
			report.RejectedPaths = append(report.RejectedPaths, decision)
			continue
		}
		targetContent, targetExists, snapshotErr := readTargetSnapshot(targetPath)
		currentContent := targetContent
		currentExists := targetExists
		currentMode := ""
		if snapshotErr == nil && !isDirectLocalePath(decision.Path) && opts.CurrentInspection != nil {
			if owner, ok := currentOwners[decision.Path]; ok {
				if owner.Layer == overlay.MaterializedLayerOverlay {
					snapshotErr = fmt.Errorf("routine JSON owner %q is governed by a shared overlay and requires review", decision.Path)
				} else if !targetExists {
					if file, exists := currentFiles[decision.Path]; exists {
						currentContent = append([]byte(nil), file.Bytes...)
						currentExists = true
						currentMode = file.Mode
					}
				}
			}
		}
		if snapshotErr == nil && isDirectLocalePath(decision.Path) {
			materialized, ok := materializedLocaleFiles[decision.Path]
			if !ok {
				if targetExists {
					snapshotErr = fmt.Errorf("frozen materialized locale owner %q is missing", decision.Path)
				}
			} else if materialized.Mode != overlay.GitFileModeRegular {
				snapshotErr = fmt.Errorf("frozen materialized locale owner %q has unsupported mode %s", decision.Path, materialized.Mode)
			} else {
				currentContent = append([]byte(nil), materialized.Bytes...)
				currentExists = true
				currentMode = materialized.Mode
				if targetExists {
					targetMode, modeErr := targetSnapshotMode(targetPath, true)
					if modeErr != nil {
						snapshotErr = fmt.Errorf("freeze locale target %q: %w", decision.Path, modeErr)
					} else if !bytes.Equal(targetContent, currentContent) || targetMode != currentMode {
						snapshotErr = fmt.Errorf("locale target %q drifted from the frozen materialized owner", decision.Path)
					}
				}
			}
		}
		var summary SemanticSummary
		var materializedContent []byte
		if snapshotErr != nil {
			summary = blockedSemanticSummary(decision.Path, "target read failed", snapshotErr)
		} else {
			summary, materializedContent = summarizePathWithCurrent(
				decision.Path,
				targetContent,
				targetExists,
				currentContent,
				currentExists,
				baseContent,
				baseExists,
				sourceContent,
			)
		}
		if opts.Apply && summary.Error != "" {
			applyErr = fmt.Errorf("cannot apply %s: %s", decision.Path, summary.Error)
		}
		if summary.Error == "" {
			targetMode, modeErr := targetSnapshotMode(targetPath, targetExists)
			if modeErr != nil {
				if opts.Apply {
					applyErr = fmt.Errorf("cannot freeze target mode %s before apply: %w", decision.Path, modeErr)
				}
				summary.Error = modeErr.Error()
				summary.Comparison = shopifyjson.ComparisonInvalid
				summary.WriteAction = "blocked"
				summary.SemanticEqual = false
				summary.Changed = true
				summary.Summary = "target mode read failed"
			} else {
				modeChanged := targetExists && mode != targetMode
				if !targetExists && currentExists && currentMode != "" {
					modeChanged = mode != currentMode
				}
				if summary.Changed || modeChanged {
					summary.WriteAction = "written"
					writes = append(writes, pendingWrite{
						currentContent:      append([]byte(nil), currentContent...),
						targetPath:          targetPath,
						targetRepoPath:      decision.TargetPath,
						relativePath:        decision.Path,
						materializedContent: materializedContent,
						desiredMode:         mode,
						targetExists:        targetExists,
						targetContent:       targetContent,
						targetMode:          targetMode,
					})
				}
			}
		}
		if summary.Error != "" && isDirectLocalePath(decision.Path) {
			decision = rejectedSemanticDecision(decision, "locale_semantic_blocked", summary)
			report.SemanticDiffSummary = append(report.SemanticDiffSummary, summary)
			report.RejectedPaths = append(report.RejectedPaths, decision)
			continue
		}
		decision.Semantic = &summary
		report.SemanticDiffSummary = append(report.SemanticDiffSummary, summary)
		report.AcceptedPaths = append(report.AcceptedPaths, decision)
	}
	prepared.report.AcceptedPaths = report.AcceptedPaths
	prepared.report.RejectedPaths = report.RejectedPaths
	prepared.report.SemanticDiffSummary = report.SemanticDiffSummary
	prepared.writes = writes
	prepared.preflightErr = applyErr
	return prepared, nil
}

func rejectedSemanticDecision(decision PathDecision, reason string, summary SemanticSummary) PathDecision {
	decision.Status = statusRejected
	decision.TargetBucket = bucketNoBackfill
	decision.TargetPath = ""
	decision.Reason = reason
	decision.Semantic = &summary
	return decision
}

func (prepared *Prepared) VerifyPreimages() error {
	if err := prepared.verifyContext(); err != nil {
		return err
	}
	if prepared == nil {
		return fmt.Errorf("prepared backfill plan is required")
	}
	if err := prepared.verifyGovernanceSourceStable(); err != nil {
		return err
	}
	for _, write := range prepared.writes {
		if err := validatePreparedTarget(prepared.root, write); err != nil {
			return err
		}
	}
	return nil
}

func (prepared *Prepared) verifyGovernanceSourceStable() error {
	if prepared == nil || !prepared.requireStableGovernance {
		return nil
	}
	current, err := runartifact.InspectSource(prepared.root)
	if err != nil {
		return fmt.Errorf("reinspect locale governance source: %w", err)
	}
	if current.Commit != prepared.governanceCommit || current.WorktreeDirty || current.Detached {
		return fmt.Errorf(
			"locale governance source is not stable: expected_commit=%s current_commit=%s dirty=%t detached=%t",
			prepared.governanceCommit,
			current.Commit,
			current.WorktreeDirty,
			current.Detached,
		)
	}
	return nil
}

func (prepared *Prepared) MaterializedWrites() []MaterializedWrite {
	if prepared == nil {
		return nil
	}
	writes := make([]MaterializedWrite, 0, len(prepared.writes))
	for _, write := range prepared.writes {
		writes = append(writes, MaterializedWrite{
			CurrentContent: append([]byte(nil), write.currentContent...), RuntimePath: write.relativePath, BeforeContent: append([]byte(nil), write.targetContent...), BeforeMode: write.targetMode, BeforeExists: write.targetExists, TargetPath: filepath.ToSlash(write.targetRepoPath),
			Content: append([]byte(nil), write.materializedContent...),
			Mode:    write.desiredMode,
		})
	}
	return writes
}

func readTargetSnapshot(targetPath string) ([]byte, bool, error) {
	body, err := os.ReadFile(targetPath)
	if err == nil {
		return body, true, nil
	}
	if os.IsNotExist(err) {
		return nil, false, nil
	}
	return nil, false, err
}

func validatePreparedTarget(root string, write pendingWrite) error {
	if err := rejectSymlinksBelow(root, write.targetPath, "prepared target path"); err != nil {
		return fmt.Errorf("backfill target %s changed after backfill prepare: %w", write.relativePath, err)
	}
	current, exists, err := readTargetSnapshot(write.targetPath)
	if err != nil {
		return fmt.Errorf("backfill target %s changed after backfill prepare: %w", write.relativePath, err)
	}
	if exists != write.targetExists || !bytes.Equal(current, write.targetContent) {
		return fmt.Errorf("backfill target %s changed after backfill prepare", write.relativePath)
	}
	mode, err := targetSnapshotMode(write.targetPath, exists)
	if err != nil {
		return fmt.Errorf("backfill target %s changed after backfill prepare: %w", write.relativePath, err)
	}
	if mode != write.targetMode {
		return fmt.Errorf("backfill target %s mode changed after backfill prepare", write.relativePath)
	}
	return nil
}

func targetSnapshotMode(targetPath string, exists bool) (string, error) {
	if !exists {
		return "", nil
	}
	info, err := os.Lstat(targetPath)
	if err != nil {
		return "", err
	}
	if !info.Mode().IsRegular() {
		return "", fmt.Errorf("target is not a regular file")
	}
	if info.Mode().Perm()&0o111 != 0 {
		return "100755", nil
	}
	return "100644", nil
}

func ClassifyPath(relativePath string, storeOverlayPath string, policies ...pathpolicy.Policy) PathDecision {
	clean, ok := cleanThemePath(relativePath)
	if !ok {
		return rejected(relativePath, "rejected")
	}

	if matchesRemoteOwned(clean, policies) {
		return rejected(clean, "remote_owned_preserve")
	}
	if isDirectLocalePath(clean) {
		return accepted(clean, bucketOverlayJSON, path.Join("overlays", clean), "shared overlay locale")
	}
	if isStoreOwnedJSONPath(clean) {
		return accepted(clean, bucketStoreJSON, path.Join(filepath.ToSlash(storeOverlayPath), clean), "store json path")
	}
	return rejected(clean, "feature_provenance_deferred")
}

func cleanThemePath(relativePath string) (string, bool) {
	if relativePath == "" || strings.ContainsRune(relativePath, 0) {
		return relativePath, false
	}
	slash := filepath.ToSlash(relativePath)
	if strings.HasPrefix(slash, "/") {
		return slash, false
	}
	clean := path.Clean(slash)
	if clean == "." || clean == ".." || strings.HasPrefix(clean, "../") {
		return clean, false
	}
	return clean, true
}

func isStoreOwnedJSONPath(clean string) bool {
	if clean == "config/settings_data.json" {
		return true
	}
	return isDirectChildWithSuffix(clean, "sections", ".json") ||
		(strings.HasPrefix(clean, "templates/") && strings.HasSuffix(clean, ".json"))
}

func isRoutineJSONPath(clean string) bool {
	return isStoreOwnedJSONPath(clean) || isDirectLocalePath(clean)
}

func isDirectLocalePath(clean string) bool {
	return isDirectChildWithSuffix(clean, "locales", ".json")
}

func matchesRemoteOwned(relative string, policies []pathpolicy.Policy) bool {
	for _, policy := range policies {
		if policy.Match(relative) {
			return true
		}
	}
	return false
}

func isDirectChildWithSuffix(clean string, dir string, suffix string) bool {
	prefix := dir + "/"
	if !strings.HasPrefix(clean, prefix) || !strings.HasSuffix(clean, suffix) {
		return false
	}
	rest := strings.TrimPrefix(clean, prefix)
	return rest != "" && !strings.Contains(rest, "/")
}

func accepted(clean string, bucket string, target string, reason string) PathDecision {
	return PathDecision{
		Path:         clean,
		TargetBucket: bucket,
		TargetPath:   target,
		Status:       statusAccepted,
		Reason:       reason,
	}
}

func rejected(clean string, reason string) PathDecision {
	return PathDecision{
		Path:         clean,
		TargetBucket: bucketNoBackfill,
		Status:       statusRejected,
		Reason:       reason,
	}
}

func classifyCursorPath(clean, storeOverlay string, deferredReasonByPath map[string]string, policies ...pathpolicy.Policy) PathDecision {
	if reason := deferredReasonByPath[clean]; reason != "" {
		return rejected(clean, reason)
	}
	return ClassifyPath(clean, storeOverlay, policies...)
}

func changedPaths(root string, baseRef string, deployRef string) ([]string, error) {
	out, err := runGitBytes(root, "diff", "--no-renames", "--name-only", "-z", baseRef, deployRef, "--")
	if err != nil {
		return nil, err
	}
	parts := bytes.Split(out, []byte{0})
	paths := make([]string, 0, len(parts))
	for _, part := range parts {
		if len(part) > 0 {
			paths = append(paths, filepath.ToSlash(string(part)))
		}
	}
	return paths, nil
}

func analyzeCursorWindow(ctx context.Context, root, store, cursorCommit, deployCommit string, identities ...artifactlineage.Identity) (cursorWindow, error) {
	window := cursorWindow{BaseByPath: map[string]string{}, DeferredReasonByPath: map[string]string{}}
	ancestor := themeenv.GitCommandContext(ctx, "--no-replace-objects", "-C", root, "merge-base", "--is-ancestor", cursorCommit, deployCommit)
	if output, err := ancestor.CombinedOutput(); err != nil {
		return window, fmt.Errorf("backfill cursor %s is not an ancestor of deploy commit %s: %w: %s", cursorCommit, deployCommit, err, strings.TrimSpace(string(output)))
	}
	firstParent := themeenv.GitCommandContext(ctx, "--no-replace-objects", "-C", root, "rev-list", "--first-parent", deployCommit)
	firstParentOutput, err := firstParent.CombinedOutput()
	if err != nil {
		return window, fmt.Errorf("enumerate deploy first-parent chain from %s: %w: %s", deployCommit, err, strings.TrimSpace(string(firstParentOutput)))
	}
	onFirstParentChain := false
	for _, commit := range strings.Fields(string(firstParentOutput)) {
		if commit == cursorCommit {
			onFirstParentChain = true
			break
		}
	}
	if !onFirstParentChain {
		return window, fmt.Errorf("backfill cursor %s is not on the first-parent chain of deploy commit %s", cursorCommit, deployCommit)
	}
	cursorLineage, declared, err := artifactlineage.FindLatestDeployMerge(ctx, root, store, cursorCommit)
	if err != nil {
		return window, fmt.Errorf("inspect backfill cursor lineage: %w", err)
	}
	if declared && len(identities) > 0 && cursorLineage.Identity != identities[0] {
		return window, fmt.Errorf("backfill cursor lineage belongs to another project or theme")
	}
	out, err := runGit(root, "rev-list", "--first-parent", "--reverse", cursorCommit+".."+deployCommit)
	if err != nil {
		return window, fmt.Errorf("enumerate first-parent backfill window: %w", err)
	}
	state := map[string]*PathProvenance{}
	semanticBaseByPath := map[string]string{}
	retainedOperationalByPath := map[string]bool{}
	lineageInspector := artifactlineage.NewInspector(root)
	for _, commit := range strings.Fields(out) {
		if err := ctx.Err(); err != nil {
			return window, err
		}
		parent, err := resolveCommit(root, commit+"^1")
		if err != nil {
			return window, fmt.Errorf("resolve first parent for backfill commit %s: %w", commit, err)
		}
		kind := ChangeKindUnknown
		var operationalChangesByPath map[string][]CommitChange
		lineage, declared, inspectErr := lineageInspector.InspectDeployMerge(ctx, commit)
		if inspectErr != nil {
			return window, fmt.Errorf("inspect backfill lineage commit %s: %w", commit, inspectErr)
		}
		if declared {
			if len(identities) > 0 && lineage.Identity != identities[0] {
				return window, fmt.Errorf("deploy lineage belongs to another project or theme")
			}
			if lineage.Store != store {
				return window, fmt.Errorf("deploy lineage commit %s belongs to store %s, want %s", commit, lineage.Store, store)
			}
			kind = ChangeKindArtifact
		} else {
			trusted, identityErr := isShopifyBotCommit(root, commit)
			if identityErr != nil {
				return window, fmt.Errorf("inspect backfill commit identity %s: %w", commit, identityErr)
			}
			if !trusted {
				botMerge, mergeErr := isTrustedShopifyBotMerge(root, commit)
				identityErr = mergeErr
				if identityErr != nil {
					return window, fmt.Errorf("inspect backfill merge provenance %s: %w", commit, identityErr)
				}
				trusted = botMerge.Trusted
				if trusted {
					operationalChangesByPath = botMerge.ChangesByPath
				}
			}
			if trusted {
				kind = ChangeKindOperational
			}
		}
		paths, err := changedPaths(root, parent, commit)
		if err != nil {
			return window, fmt.Errorf("inspect backfill commit %s first-parent diff: %w", commit, err)
		}
		if declared && lineage.Artifact.Parent != "" {
			artifactPaths, artifactErr := changedPaths(root, lineage.Artifact.Parent, lineage.Artifact.Commit)
			if artifactErr != nil {
				return window, fmt.Errorf("inspect backfill commit %s artifact parent diff: %w", commit, artifactErr)
			}
			seen := make(map[string]struct{}, len(paths)+len(artifactPaths))
			for _, changedPath := range paths {
				seen[changedPath] = struct{}{}
			}
			for _, changedPath := range artifactPaths {
				if _, exists := seen[changedPath]; !exists {
					paths = append(paths, changedPath)
					seen[changedPath] = struct{}{}
				}
			}
			sort.Strings(paths)
		}
		for _, changedPath := range paths {
			changes := []CommitChange{{Commit: commit, Parent: parent, Kind: kind}}
			if kind == ChangeKindOperational && operationalChangesByPath != nil {
				changes = operationalChangesByPath[changedPath]
				if len(changes) == 0 {
					return window, fmt.Errorf("trusted Shopify bot merge %s has no bot commit provenance for changed path %s", commit, changedPath)
				}
			}
			provenance := state[changedPath]
			if provenance == nil {
				provenance = &PathProvenance{Path: changedPath, Changes: []CommitChange{}}
				state[changedPath] = provenance
			}
			if kind == ChangeKindOperational && semanticBaseByPath[changedPath] == "" {
				semanticBaseByPath[changedPath] = parent
				if provenance.FirstOperationalBase == "" || provenance.LatestKind == ChangeKindArtifact {
					provenance.FirstOperationalBase = parent
				}
			}
			if kind == ChangeKindArtifact {
				hadOperational := slices.ContainsFunc(provenance.Changes, func(change CommitChange) bool { return change.Kind == ChangeKindOperational })
				retained := false
				if hadOperational {
					var retainedErr error
					retained, retainedErr = pathDiffersBetweenCommits(root, lineage.Artifact.Commit, commit, changedPath)
					if retainedErr != nil {
						return window, fmt.Errorf("inspect retained operational delta for %s at %s: %w", changedPath, commit, retainedErr)
					}
				}
				if retained {
					semanticBaseByPath[changedPath] = lineage.Artifact.Commit
					retainedOperationalByPath[changedPath] = true
				} else {
					delete(semanticBaseByPath, changedPath)
					delete(retainedOperationalByPath, changedPath)
				}
			}
			provenance.LatestKind = kind
			provenance.Changes = append(provenance.Changes, changes...)
		}
	}
	for _, provenance := range state {
		hasOperational := slices.ContainsFunc(provenance.Changes, func(change CommitChange) bool { return change.Kind == ChangeKindOperational })
		hasUnknown := slices.ContainsFunc(provenance.Changes, func(change CommitChange) bool { return change.Kind == ChangeKindUnknown })
		switch {
		case hasUnknown:
			window.DeferredPaths = append(window.DeferredPaths, provenance.Path)
			window.DeferredReasonByPath[provenance.Path] = "unknown_provenance_deferred"
		case provenance.LatestKind == ChangeKindOperational:
			provenance.SemanticBase = semanticBaseByPath[provenance.Path]
			if provenance.SemanticBase == "" {
				provenance.SemanticBase = provenance.FirstOperationalBase
			}
			provenance.RetainedOperational = retainedOperationalByPath[provenance.Path]
			window.OperationalPaths = append(window.OperationalPaths, provenance.Path)
			window.BaseByPath[provenance.Path] = provenance.SemanticBase
		case hasOperational && provenance.LatestKind == ChangeKindArtifact:
			if retainedOperationalByPath[provenance.Path] {
				provenance.SemanticBase = semanticBaseByPath[provenance.Path]
				provenance.RetainedOperational = true
				window.OperationalPaths = append(window.OperationalPaths, provenance.Path)
				window.BaseByPath[provenance.Path] = provenance.SemanticBase
			} else {
				window.ArtifactExcludedPaths = append(window.ArtifactExcludedPaths, provenance.Path)
			}
		default:
			window.ArtifactExcludedPaths = append(window.ArtifactExcludedPaths, provenance.Path)
		}
		window.Provenance = append(window.Provenance, *provenance)
	}
	sort.Slice(window.Provenance, func(i, j int) bool { return window.Provenance[i].Path < window.Provenance[j].Path })
	sort.Strings(window.OperationalPaths)
	sort.Strings(window.ArtifactExcludedPaths)
	sort.Strings(window.DeferredPaths)
	return window, nil
}

func isShopifyBotCommit(root, commit string) (bool, error) {
	out, err := runGitBytes(root, "show", "-s", "--format=%P%x00%an%x00%ae", commit)
	if err != nil {
		return false, err
	}
	parts := bytes.Split(bytes.TrimSuffix(out, []byte{'\n'}), []byte{0})
	if len(parts) != 3 {
		return false, fmt.Errorf("unexpected commit identity payload")
	}
	if len(strings.Fields(string(parts[0]))) != 1 {
		return false, nil
	}
	return string(parts[1]) == "shopify[bot]" && string(parts[2]) == "79544226+shopify[bot]@users.noreply.github.com", nil
}

func isTrustedShopifyBotMerge(root, commit string) (trustedShopifyBotMerge, error) {
	result := trustedShopifyBotMerge{ChangesByPath: map[string][]CommitChange{}}
	parentsRaw, err := runGit(root, "show", "-s", "--format=%P", commit)
	if err != nil {
		return result, err
	}
	parents := strings.Fields(parentsRaw)
	if len(parents) != 2 {
		return result, nil
	}
	secondOnlyRaw, err := runGit(root, "rev-list", "--reverse", parents[1], "^"+parents[0])
	if err != nil {
		return result, err
	}
	secondOnly := strings.Fields(secondOnlyRaw)
	if len(secondOnly) == 0 {
		return result, nil
	}
	for _, remoteCommit := range secondOnly {
		trusted, err := isShopifyBotCommit(root, remoteCommit)
		if err != nil {
			return result, err
		}
		if !trusted {
			return trustedShopifyBotMerge{ChangesByPath: map[string][]CommitChange{}}, nil
		}
		remoteParentsRaw, err := runGit(root, "show", "-s", "--format=%P", remoteCommit)
		if err != nil {
			return result, err
		}
		remoteParents := strings.Fields(remoteParentsRaw)
		if len(remoteParents) != 1 {
			return trustedShopifyBotMerge{ChangesByPath: map[string][]CommitChange{}}, nil
		}
		remoteParent := remoteParents[0]
		paths, err := changedPaths(root, remoteParent, remoteCommit)
		if err != nil {
			return result, err
		}
		for _, changedPath := range paths {
			result.ChangesByPath[changedPath] = append(result.ChangesByPath[changedPath], CommitChange{
				Commit: remoteCommit, Parent: remoteParent, Kind: ChangeKindOperational,
			})
		}
	}
	autoMergeRaw, err := runGit(root, "merge-tree", "--write-tree", parents[0], parents[1])
	if err != nil {
		return trustedShopifyBotMerge{ChangesByPath: map[string][]CommitChange{}}, nil
	}
	autoMergeFields := strings.Fields(autoMergeRaw)
	if len(autoMergeFields) == 0 {
		return trustedShopifyBotMerge{ChangesByPath: map[string][]CommitChange{}}, nil
	}
	actualTree, err := runGit(root, "rev-parse", commit+"^{tree}")
	if err != nil {
		return result, err
	}
	result.Trusted = autoMergeFields[0] == strings.TrimSpace(actualTree)
	if !result.Trusted {
		result.ChangesByPath = map[string][]CommitChange{}
	}
	return result, nil
}

func pathDiffersBetweenCommits(root, baseCommit, deployCommit, relativePath string) (bool, error) {
	if baseCommit == "" {
		return false, fmt.Errorf("artifact semantic base is empty")
	}
	baseMode, baseContent, baseExists, err := readCandidateBlobOptional(root, baseCommit, relativePath)
	if err != nil {
		return false, err
	}
	deployMode, deployContent, deployExists, err := readCandidateBlobOptional(root, deployCommit, relativePath)
	if err != nil {
		return false, err
	}
	return baseExists != deployExists || baseMode != deployMode || !bytes.Equal(baseContent, deployContent), nil
}

func resolveCommit(root string, ref string) (string, error) {
	out, err := runGit(root, "rev-parse", "--verify", ref+"^{commit}")
	if err != nil {
		return "", err
	}
	return strings.TrimSpace(out), nil
}

func currentBranch(root string) (string, error) {
	out, err := runGit(root, "rev-parse", "--abbrev-ref", "HEAD")
	if err != nil {
		return "", err
	}
	branch := strings.TrimSpace(out)
	if branch == "" {
		return "", fmt.Errorf("resolve source owner branch: empty branch")
	}
	return branch, nil
}

func readCandidateBlobOptional(root, commit, relativePath string) (string, []byte, bool, error) {
	clean, ok := cleanThemePath(relativePath)
	if !ok || clean != filepath.ToSlash(relativePath) {
		return "", nil, false, fmt.Errorf("candidate path is invalid: %q", relativePath)
	}
	out, err := runGitBytes(root, "ls-tree", "-z", commit, "--", clean)
	if err != nil {
		return "", nil, false, err
	}
	if len(out) == 0 {
		return "", nil, false, nil
	}
	entry := bytes.TrimSuffix(out, []byte{0})
	tab := bytes.IndexByte(entry, '\t')
	if tab < 0 || !bytes.Equal(entry[tab+1:], []byte(clean)) {
		return "", nil, false, fmt.Errorf("candidate tree entry mismatch for %q", clean)
	}
	fields := strings.Fields(string(entry[:tab]))
	if len(fields) != 3 {
		return "", nil, false, fmt.Errorf("candidate tree entry is malformed for %q", clean)
	}
	mode := fields[0]
	if mode != "100644" && mode != "100755" {
		return mode, nil, false, fmt.Errorf("candidate path %q has unsupported tree mode %s", clean, mode)
	}
	body, err := runGitBytes(root, "cat-file", "blob", fields[2])
	if err != nil {
		return mode, nil, false, err
	}
	return mode, body, true, nil
}

func resolveLocaleGovernanceCommit(root, store, headCommit string, runtimeRun *runartifact.Run) (string, error) {
	if runtimeRun == nil {
		return headCommit, nil
	}
	if runtimeRun.StoreID != store || runtimeRun.Manifest.Store != store {
		return "", fmt.Errorf("locale governance runtime store mismatch: run=%q manifest=%q want=%q", runtimeRun.StoreID, runtimeRun.Manifest.Store, store)
	}
	const wantCapability = "backfill-plan"
	if runtimeRun.Capability != wantCapability || runtimeRun.Manifest.Capability != wantCapability {
		return "", fmt.Errorf("locale governance runtime capability mismatch: run=%q manifest=%q want=%q", runtimeRun.Capability, runtimeRun.Manifest.Capability, wantCapability)
	}
	expected, err := resolveCommit(root, runtimeRun.Manifest.SourceCommit)
	if err != nil {
		return "", fmt.Errorf("resolve locale governance runtime source commit: %w", err)
	}
	current, err := runartifact.InspectSource(root)
	if err != nil {
		return "", fmt.Errorf("inspect locale governance source: %w", err)
	}
	if runtimeRun.Manifest.SourceWorktreeDirty || runtimeRun.Manifest.SourceDetached ||
		current.Commit != expected || current.WorktreeDirty || current.Detached {
		return "", fmt.Errorf(
			"locale governance runtime source is not stable: manifest_commit=%s current_commit=%s manifest_dirty=%t current_dirty=%t manifest_detached=%t current_detached=%t",
			expected,
			current.Commit,
			runtimeRun.Manifest.SourceWorktreeDirty,
			current.WorktreeDirty,
			runtimeRun.Manifest.SourceDetached,
			current.Detached,
		)
	}
	return expected, nil
}

func freezeMaterializedThemeFiles(ctx context.Context, theme themecontext.Context, commit, store string, patterns []string) (map[string]overlay.FrozenFile, error) {
	tempParent, err := os.MkdirTemp("", "shopify-backfill-materialized-")
	if err != nil {
		return nil, err
	}
	defer os.RemoveAll(tempParent)
	frozen := filepath.Join(tempParent, "repo")
	if _, err := runGitBytesInputContext(ctx, ".", nil, "clone", "--quiet", "--shared", "--no-checkout", theme.RepoRoot, frozen); err != nil {
		return nil, fmt.Errorf("clone frozen materialized owner commit: %w", err)
	}
	if _, err := runGitBytesInputContext(ctx, frozen, nil, "checkout", "--quiet", "--detach", commit); err != nil {
		return nil, fmt.Errorf("checkout frozen materialized owner commit: %w", err)
	}
	frozenContext, err := themecontext.NewWithSource(frozen, filepath.Join(frozen, theme.RelativeRoot()), theme.ThemeKey, theme.SourceDir)
	if err != nil {
		return nil, err
	}
	inspection, err := overlay.Inspect(ctx, overlay.InspectOptions{
		Context: frozenContext, RemoteOwnedPatterns: patterns,
		Store:   store,
		Purpose: overlay.PurposeBackfill,
	})
	if err != nil {
		return nil, fmt.Errorf("inspect frozen materialized owner commit: %w", err)
	}
	if inspection.PreflightStatus() != overlay.PreflightReady {
		return nil, fmt.Errorf("frozen materialized owner commit is not ready: %+v", inspection.Report().Findings)
	}
	files := inspection.FrozenFiles()
	result := make(map[string]overlay.FrozenFile, len(files))
	for _, file := range files {
		result[file.Path] = overlay.FrozenFile{
			Path:  file.Path,
			Bytes: append([]byte(nil), file.Bytes...),
			Mode:  file.Mode,
		}
	}
	return result, nil
}

func runGit(root string, args ...string) (string, error) {
	out, err := runGitBytes(root, args...)
	return string(out), err
}

func runGitBytes(root string, args ...string) ([]byte, error) {
	return runGitBytesInput(root, nil, args...)
}

func runGitBytesInput(root string, input []byte, args ...string) ([]byte, error) {
	return runGitBytesInputContext(context.Background(), root, input, args...)
}

func runGitBytesInputContext(ctx context.Context, root string, input []byte, args ...string) ([]byte, error) {
	commandArgs := append([]string{"--no-replace-objects", "-C", root}, args...)
	cmd := themeenv.GitCommandContext(ctx, commandArgs...)
	if input != nil {
		cmd.Stdin = bytes.NewReader(input)
	}
	out, err := cmd.CombinedOutput()
	if err != nil {
		return nil, fmt.Errorf("git %s: %w: %s", strings.Join(args, " "), err, strings.TrimSpace(string(out)))
	}
	return out, nil
}

func summarizePath(
	relativePath string,
	targetContent []byte,
	targetExists bool,
	baseContent []byte,
	baseExists bool,
	sourceContent []byte,
) (SemanticSummary, []byte) {
	return summarizePathWithCurrent(
		relativePath,
		targetContent,
		targetExists,
		targetContent,
		targetExists,
		baseContent,
		baseExists,
		sourceContent,
	)
}

func blockedSemanticSummary(relativePath, summary string, err error) SemanticSummary {
	return SemanticSummary{
		Path: relativePath, Kind: semanticKind(relativePath), Comparison: shopifyjson.ComparisonInvalid,
		WriteAction: "blocked", Changed: true, Summary: summary, Error: err.Error(),
	}
}

func summarizePathWithCurrent(
	relativePath string,
	targetContent []byte,
	targetExists bool,
	currentContent []byte,
	currentExists bool,
	baseContent []byte,
	baseExists bool,
	sourceContent []byte,
) (SemanticSummary, []byte) {
	if isJSONPath(relativePath) {
		current := currentContent
		if !currentExists {
			current = []byte("null")
		}
		var reconciliation shopifyjson.ReconcileReport
		var err error
		usedThreeWay := baseExists || isRoutineJSONPath(relativePath)
		if baseExists {
			reconciliation, err = shopifyjson.ReconcileThreeWayWithReport(baseContent, current, sourceContent)
		} else if isRoutineJSONPath(relativePath) {
			reconciliation, err = shopifyjson.ReconcileThreeWayWithOptionalBaseReport(nil, false, currentContent, currentExists, sourceContent)
		} else {
			reconciliation, err = shopifyjson.ReconcileWithReport(current, sourceContent)
		}
		if err != nil {
			summary := "json parse failed during reconciliation"
			comparison := shopifyjson.ComparisonInvalid
			pointers := []string(nil)
			if usedThreeWay && len(shopifyjson.ConflictPointers(err)) > 0 {
				summary = "json three-way reconciliation failed"
				comparison = shopifyjson.ComparisonConflict
				pointers = shopifyjson.ConflictPointers(err)
			}
			return SemanticSummary{
				Path: relativePath, Kind: "json", Comparison: comparison, WriteAction: "blocked",
				JSONPointers: pointers, Changed: true, Summary: summary, Error: err.Error(),
			}, nil
		}
		materializedBytes := reconciliation.Bytes
		if isDirectLocalePath(relativePath) {
			materializedBytes, err = shopifyjson.SourceBytes(materializedBytes)
			if err != nil {
				return SemanticSummary{
					Path: relativePath, Kind: "json", Changed: true,
					Summary: "locale canonicalization failed", Error: err.Error(),
				}, nil
			}
		}
		comparison := reconciliation.Comparison
		changed := !currentExists || comparison == shopifyjson.ComparisonSemanticChanged
		if !currentExists {
			comparison = shopifyjson.ComparisonSemanticChanged
		}
		summaryText := "json " + strings.ReplaceAll(comparison, "_", " ")
		if !currentExists {
			summaryText = "target missing"
		}
		writeAction := "no-op"
		if changed {
			writeAction = "written"
		}
		return SemanticSummary{
			Path: relativePath, Kind: "json", Comparison: comparison,
			WriteAction: writeAction, JSONPointers: reconciliation.ChangedPointers,
			SemanticEqual: !changed, Changed: changed, Summary: summaryText,
		}, materializedBytes
	}

	changed := !targetExists || !bytes.Equal(targetContent, sourceContent)
	summary := "text content equal"
	comparison := shopifyjson.ComparisonByteEqual
	writeAction := "no-op"
	if changed {
		summary = "text content changed"
		comparison = shopifyjson.ComparisonSemanticChanged
		writeAction = "written"
	}
	if !targetExists {
		summary = "target missing"
	}
	return SemanticSummary{
		Path: relativePath, Kind: "text", Comparison: comparison, WriteAction: writeAction,
		SemanticEqual: !changed, Changed: changed, Summary: summary,
	}, append([]byte(nil), sourceContent...)
}

func semanticKind(relativePath string) string {
	if isJSONPath(relativePath) {
		return "json"
	}
	return "text"
}

func isJSONPath(relativePath string) bool {
	return strings.HasSuffix(relativePath, ".json")
}

func rejectSymlinksBelow(baseAbs string, targetAbs string, label string) error {
	rel, err := filepath.Rel(baseAbs, targetAbs)
	if err != nil {
		return err
	}
	if rel == "." || rel == ".." || strings.HasPrefix(rel, ".."+string(filepath.Separator)) {
		return fmt.Errorf("%s must stay inside project root", label)
	}
	current := baseAbs
	for _, part := range strings.Split(rel, string(filepath.Separator)) {
		if part == "" || part == "." {
			continue
		}
		current = filepath.Join(current, part)
		info, err := os.Lstat(current)
		if os.IsNotExist(err) {
			return nil
		}
		if err != nil {
			return err
		}
		if info.Mode()&os.ModeSymlink != 0 {
			return fmt.Errorf("%s contains symlink: %s", label, filepath.ToSlash(current))
		}
	}
	return nil
}

func (prepared *Prepared) verifyContext() error {
	if prepared == nil {
		return fmt.Errorf("prepared backfill plan is required")
	}
	if prepared.ctx != nil {
		if err := prepared.ctx.Err(); err != nil {
			return err
		}
	}
	if err := prepared.theme.Validate(); err != nil {
		return err
	}
	cfg, err := project.LoadView(prepared.configRoot)
	if err != nil {
		return err
	}
	if cfg.Context.Identity() != prepared.theme.Identity() || cfg.Project.Config.Digest() != prepared.configSHA {
		return fmt.Errorf("project configuration changed after backfill prepare")
	}
	for _, write := range prepared.writes {
		if _, err := prepared.theme.ThemePath(write.targetRepoPath); err != nil {
			return err
		}
	}
	return nil
}

// ApplyError returns the frozen all-or-nothing preflight error without applying writes.
func (prepared *Prepared) ApplyError() error {
	if prepared == nil {
		return fmt.Errorf("backfill plan is nil")
	}
	return prepared.preflightErr
}
