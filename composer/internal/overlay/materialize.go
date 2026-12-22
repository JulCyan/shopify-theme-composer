package overlay

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlaymanifest"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/patchregistry"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/thememetadata"
)

type Purpose string

const (
	PurposeCheck      Purpose = "check"
	PurposeBuild      Purpose = "build"
	PurposeDev        Purpose = "dev"
	PurposeDeploy     Purpose = "deploy"
	PurposeRawUpgrade Purpose = "raw-upgrade"
	PurposeBackfill   Purpose = "backfill"
)

var ErrMaterializationBlocked = errors.New("overlay materialization is blocked")

type InspectErrorCode string

const (
	InspectErrorManifestInvalid         InspectErrorCode = "manifest-invalid"
	InspectErrorManifestSelection       InspectErrorCode = "manifest-selection-invalid"
	InspectErrorRegistryInvalid         InspectErrorCode = "patch-registry-invalid"
	InspectErrorEvaluatorUnavailable    InspectErrorCode = "patch-evaluator-unavailable"
	InspectErrorEvaluationFailed        InspectErrorCode = "patch-evaluation-failed"
	InspectErrorSourceInvalid           InspectErrorCode = "source-layer-invalid"
	InspectErrorStoreInvalid            InspectErrorCode = "store-layer-invalid"
	InspectErrorThemeIdentityInvalid    InspectErrorCode = "theme-identity-invalid"
	InspectErrorFrozenInputInconsistent InspectErrorCode = "frozen-input-inconsistent"
)

type InspectError struct {
	Code  InspectErrorCode
	Cause error
}

func (err *InspectError) Error() string { return fmt.Sprintf("%s: %v", err.Code, err.Cause) }
func (err *InspectError) Unwrap() error { return err.Cause }

type PreflightStatus string

const (
	PreflightReady      PreflightStatus = "ready"
	PreflightReviewOnly PreflightStatus = "review-only"
	PreflightBlocked    PreflightStatus = "blocked"
)

type InspectOptions struct {
	Context             themecontext.Context
	Store               string
	Purpose             Purpose
	ReviewIntent        string
	RemoteOwnedPatterns []string
}

type PatchEvaluation struct {
	PatchID               string                        `json:"patchId"`
	DeclaredState         string                        `json:"declaredState"`
	Placement             string                        `json:"placement,omitempty"`
	EffectiveState        *patchregistry.EffectiveState `json:"effectiveState"`
	Applicable            bool                          `json:"applicable"`
	Selected              bool                          `json:"selected"`
	Materialized          bool                          `json:"materialized"`
	ReviewedVendorHashes  map[string]string             `json:"reviewedVendorHashes"`
	CurrentVendorHashes   map[string]string             `json:"currentVendorHashes"`
	ReviewedPayloadHashes map[string]string             `json:"reviewedPayloadHashes"`
	CurrentPayloadHashes  map[string]string             `json:"currentPayloadHashes"`
	Findings              []patchregistry.Finding       `json:"findings"`
}

type EvaluationReport struct {
	GovernanceHashAlgorithm       string                  `json:"governanceHashAlgorithm"`
	ManifestSHA256                string                  `json:"manifestSha256"`
	RegistrySHA256                string                  `json:"registrySha256"`
	ThemeKey                      string                  `json:"themeKey"`
	ThemeRoot                     string                  `json:"themeRoot"`
	SourceDir                     string                  `json:"sourceDir,omitempty"`
	RemoteOwnedPatterns           []string                `json:"remoteOwnedPatterns"`
	RemoteOwnedPolicySHA256       string                  `json:"remoteOwnedPolicySha256"`
	RemoteOwnedFiles              []string                `json:"remoteOwnedFiles"`
	SchemaVersion                 int                     `json:"schemaVersion"`
	Store                         string                  `json:"store"`
	Purpose                       Purpose                 `json:"purpose"`
	ManifestSchemaVersion         int                     `json:"manifestSchemaVersion"`
	ManifestID                    string                  `json:"manifestId"`
	IncludeMode                   string                  `json:"includeMode"`
	RegistrySchemaVersion         int                     `json:"registrySchemaVersion"`
	ThemeIdentity                 thememetadata.Identity  `json:"themeIdentity"`
	ReviewIntent                  *string                 `json:"reviewIntent"`
	SelectedFiles                 []string                `json:"selectedFiles"`
	ExcludedFiles                 []string                `json:"excludedFiles"`
	ScopeExcludedFiles            []string                `json:"scopeExcludedFiles"`
	Patches                       []PatchEvaluation       `json:"patches"`
	Findings                      []patchregistry.Finding `json:"findings"`
	Deliverable                   bool                    `json:"deliverable"`
	MaterializedRootHashAlgorithm string                  `json:"materializedRootHashAlgorithm"`
	MaterializedRootSHA256        *string                 `json:"materializedRootSha256"`
}

type MaterializedLayer string

const (
	// Stable owner ID in stored v2 records. SourcePath holds the actual directory.
	MaterializedLayerSource  MaterializedLayer = "src"
	MaterializedLayerOverlay MaterializedLayer = "overlays"
	MaterializedLayerStore   MaterializedLayer = "stores"
)

type MaterializedOwner struct {
	ThemeKey            string            `json:"theme_key"`
	RuntimePath         string            `json:"runtime_path"`
	Layer               MaterializedLayer `json:"layer"`
	SourcePath          string            `json:"source_path"`
	SourceSHA256        string            `json:"source_sha256"`
	SourceMode          string            `json:"source_mode"`
	RuntimeSyncWritable bool              `json:"runtime_sync_writable"`
	BlockedReason       string            `json:"blocked_reason,omitempty"`
}

// Inspection is an immutable virtual artifact and its deterministic report.
// Materialize writes only these frozen bytes and never reopens source layers.
type Inspection struct {
	report        EvaluationReport
	successReport EvaluationReport
	files         []FrozenFile
	sourceFiles   []FrozenFile
	owners        []MaterializedOwner
	projectRoot   string
	theme         themecontext.Context
	blocked       bool
	publishHooks  *publishTestHooks
}

func (inspection Inspection) Report() EvaluationReport {
	return cloneEvaluationReport(inspection.report)
}

// ContextIdentity binds local consumers to the workspace that was inspected.
// It is separate from the portable theme identity in the evaluation report.
func (inspection Inspection) ContextIdentity() string {
	return inspection.theme.Identity()
}

// ExpectedMaterializationReport returns the successful managed artifact report
// without writing an output tree. It is used by dry-run consumers that must
// report the planned artifact while leaving a missing runtime untouched.
func (inspection Inspection) ExpectedMaterializationReport() EvaluationReport {
	return cloneEvaluationReport(inspection.successReport)
}

func (inspection Inspection) MaterializedOwners() []MaterializedOwner {
	owners := append([]MaterializedOwner(nil), inspection.owners...)
	sort.Slice(owners, func(left, right int) bool {
		return owners[left].RuntimePath < owners[right].RuntimePath
	})
	return owners
}

// FrozenFiles returns a deep clone of the immutable virtual artifact frozen by
// Inspect. Read-only consumers can compare exact bytes without reopening any
// source, overlay, or store path after the inspection boundary.
func (inspection Inspection) FrozenFiles() []FrozenFile {
	return cloneFrozenFiles(inspection.files)
}

// FrozenSourceFiles returns the independent source/vendor snapshot captured by
// Inspect before overlay payloads and store data are materialized. Its modes
// therefore stay paired with the vendor hashes recorded by patch evaluation.
func (inspection Inspection) FrozenSourceFiles() []FrozenFile {
	return cloneFrozenFiles(inspection.sourceFiles)
}

// PreflightStatus exposes the materializer-derived gate without requiring a
// read-only consumer to reinterpret findings or write a temporary artifact.
func (inspection Inspection) PreflightStatus() PreflightStatus {
	if inspection.blocked || inspection.successReport.MaterializedRootSHA256 == nil || len(inspection.files) == 0 {
		return PreflightBlocked
	}
	if !inspection.successReport.Deliverable {
		return PreflightReviewOnly
	}
	return PreflightReady
}

func (inspection Inspection) CanonicalJSON() ([]byte, error) {
	return MarshalEvaluationJSON(inspection.report)
}

func MarshalEvaluationJSON(report EvaluationReport) ([]byte, error) {
	normalized := cloneEvaluationReport(report)
	sort.Strings(normalized.SelectedFiles)
	sort.Strings(normalized.ExcludedFiles)
	sort.Strings(normalized.ScopeExcludedFiles)
	sort.Slice(normalized.Patches, func(left, right int) bool {
		return normalized.Patches[left].PatchID < normalized.Patches[right].PatchID
	})
	for index := range normalized.Patches {
		normalized.Patches[index].Findings = stableReportFindings(normalized.Patches[index].Findings)
	}
	normalized.Findings = stableReportFindings(normalized.Findings)
	body, err := json.Marshal(normalized)
	if err != nil {
		return nil, fmt.Errorf("marshal overlay evaluation: %w", err)
	}
	return append(body, '\n'), nil
}

func Inspect(ctx context.Context, options InspectOptions) (Inspection, error) {
	if err := ctx.Err(); err != nil {
		return Inspection{}, err
	}
	if err := options.Context.Validate(); err != nil {
		return Inspection{}, err
	}
	projectRoot := options.Context.ThemeRoot
	policy, err := pathpolicy.New(options.RemoteOwnedPatterns)
	if err != nil {
		return Inspection{}, err
	}
	if !safepath.IsSafeSegment(options.Store) {
		return Inspection{}, fmt.Errorf("store must be a safe non-empty segment")
	}
	if !validPurpose(options.Purpose) {
		return Inspection{}, fmt.Errorf("unsupported overlay evaluation purpose %q", options.Purpose)
	}
	if options.ReviewIntent != "" {
		if strings.TrimSpace(options.ReviewIntent) == "" {
			return Inspection{}, fmt.Errorf("overlay review intent must contain non-whitespace text")
		}
		if !localIntentPurpose(options.Purpose) {
			return Inspection{}, fmt.Errorf("overlay review intent is forbidden for purpose %q", options.Purpose)
		}
	}

	overlayRoot := filepath.Join(projectRoot, "overlays")
	manifest, err := overlaymanifest.Load(filepath.Join(overlayRoot, "manifest.json"))
	if err != nil {
		return Inspection{}, &InspectError{Code: InspectErrorManifestInvalid, Cause: err}
	}
	selection, err := manifest.Select(overlayRoot, options.Store)
	if err != nil {
		return Inspection{}, &InspectError{Code: InspectErrorManifestSelection, Cause: err}
	}
	registry, err := patchregistry.Load(filepath.Join(overlayRoot, "patches.json"))
	if err != nil {
		return Inspection{}, &InspectError{Code: InspectErrorRegistryInvalid, Cause: err}
	}

	var evaluation patchregistry.EvaluationResult
	if len(registry.Patches) > 0 {
		evaluator, err := patchregistry.NewEvaluator(ctx, options.Context)
		if err != nil {
			return Inspection{}, &InspectError{Code: InspectErrorEvaluatorUnavailable, Cause: err}
		}
		defer evaluator.Close()
		evaluation, err = evaluator.Evaluate(ctx, registry, patchregistry.EvaluateOptions{
			Store: options.Store,
			ManifestScope: patchregistry.StoreScope{
				Stores: append([]string(nil), manifest.Stores...), AllStores: manifest.AllStores,
			},
			Selection: patchregistry.SelectionSnapshot{
				Selected: append([]string(nil), selection.Selected...), Excluded: append([]string(nil), selection.Excluded...),
				ScopeExcluded: append([]string(nil), selection.ScopeExcluded...),
			},
		})
		if err != nil {
			return Inspection{}, &InspectError{Code: InspectErrorEvaluationFailed, Cause: err}
		}
	}
	if err := ctx.Err(); err != nil {
		return Inspection{}, err
	}

	source, err := inspectThemeTreeContained(ctx, projectRoot, options.Context.SourceRoot(), treeScanOptions{})
	if err != nil {
		return Inspection{}, &InspectError{Code: InspectErrorSourceInvalid, Cause: err}
	}
	store, err := inspectThemeTreeContained(ctx, projectRoot, filepath.Join(projectRoot, "stores", options.Store), treeScanOptions{allowEmpty: true, allowMissing: true})
	if err != nil {
		return Inspection{}, &InspectError{Code: InspectErrorStoreInvalid, Cause: err}
	}

	sourceByPath := frozenFilesByPath(source.Files)
	overlayTree, overlayTreeErr := inspectThemeTreeContained(ctx, projectRoot, overlayRoot, treeScanOptions{allowEmpty: true, allowOverlayControls: true})
	if overlayTreeErr != nil {
		return Inspection{}, &InspectError{Code: InspectErrorFrozenInputInconsistent, Cause: overlayTreeErr}
	}
	overlayByPath := frozenFilesByPath(overlayTree.Files)
	settings, ok := sourceByPath["config/settings_schema.json"]
	if !ok {
		return Inspection{}, &InspectError{Code: InspectErrorThemeIdentityInvalid, Cause: fmt.Errorf("source settings schema missing")}
	}
	identityPath, err := options.Context.RepoPath(options.Context.SourceDir + "/" + thememetadata.SchemaPath)
	if err != nil {
		return Inspection{}, err
	}
	identity, err := thememetadata.Parse(settings.Bytes, identityPath)
	if err != nil {
		return Inspection{}, &InspectError{Code: InspectErrorThemeIdentityInvalid, Cause: err}
	}

	if err := ctx.Err(); err != nil {
		return Inspection{}, &InspectError{Code: InspectErrorFrozenInputInconsistent, Cause: err}
	}

	assessments := evaluation.Assessments()
	payloadSnapshots := payloadSnapshotsByPath(evaluation.PayloadSnapshots())
	if err := validateAssessmentSourceParity(registry, assessments, sourceByPath); err != nil {
		return Inspection{}, err
	}
	manifestHash, registryHash, err := governanceHashes(manifest, registry)
	if err != nil {
		return Inspection{}, err
	}

	report := EvaluationReport{
		GovernanceHashAlgorithm: "composer-governance-json-sha256-v1", ManifestSHA256: manifestHash, RegistrySHA256: registryHash,
		SchemaVersion: registry.Version, Store: options.Store, Purpose: options.Purpose,
		ThemeKey: options.Context.ThemeKey, ThemeRoot: options.Context.RelativeRoot(), SourceDir: options.Context.SourceDir, RemoteOwnedPatterns: policy.Patterns(), RemoteOwnedPolicySHA256: policy.SHA256(), RemoteOwnedFiles: []string{},
		ManifestSchemaVersion: manifest.Version, ManifestID: manifest.ID, IncludeMode: manifest.IncludeMode,
		RegistrySchemaVersion: registry.Version, ThemeIdentity: identity,
		SelectedFiles: append([]string{}, selection.Selected...), ExcludedFiles: append([]string{}, selection.Excluded...),
		ScopeExcludedFiles: append([]string{}, selection.ScopeExcluded...), Patches: []PatchEvaluation{},
		Findings: []patchregistry.Finding{}, Deliverable: false,
		MaterializedRootHashAlgorithm: ThemeTreeHashAlgorithm,
	}
	if options.ReviewIntent != "" {
		intent := options.ReviewIntent
		report.ReviewIntent = &intent
	}
	for _, assessment := range assessments {
		report.Patches = append(report.Patches, patchEvaluationFromAssessment(assessment))
		report.Findings = append(report.Findings, cloneFindings(assessment.Findings)...)
	}

	patchOwners := map[string]string{}
	entries := map[string]patchregistry.PatchEntry{}
	for _, patch := range registry.Patches {
		entries[patch.ID] = patch
		if patch.DeclaredState == "active" {
			for _, assessment := range assessments {
				if assessment.PatchID != patch.ID || !assessment.Applicable {
					continue
				}
				for _, payload := range patch.Payloads {
					if policy.Match(payload.Path) {
						report.Findings = append(report.Findings, reportFinding("error", "remote_owned_patch_conflict", payload.Path, "patch cannot own a remote-owned path"))
					}
				}
			}
		}
		if registry.Version == 2 && patch.Placement != patchregistry.PlacementOverlayReplacement {
			continue
		}
		for _, payload := range patch.Payloads {
			patchOwners[payload.Path] = patch.ID
		}
	}
	managedAdditive := map[string]FrozenFile{}
	selectedPaths := map[string]struct{}{}
	for _, path := range selection.Selected {
		selectedPaths[path] = struct{}{}
	}
	for _, path := range selectionInventory(selection) {
		if policy.Match(path) {
			continue
		}
		if _, registered := patchOwners[path]; !registered {
			if registry.Version == 1 {
				report.Findings = append(report.Findings, reportFinding("error", "unregistered_overlay_payload", path, "manifest-selected overlay payload has no patch registry owner"))
				continue
			}
			if _, collides := sourceByPath[path]; collides {
				report.Findings = append(report.Findings, reportFinding("error", "unregistered_overlay_replacement", path, "overlay payload intersects vendor source but has no overlay-replacement owner"))
				continue
			}
			if _, selected := selectedPaths[path]; !selected {
				continue
			}
			file, exists := overlayByPath[path]
			if !exists {
				report.Findings = append(report.Findings, reportFinding("error", "managed_additive_missing", path, "manifest-selected managed additive payload is missing from frozen overlay input"))
				continue
			}
			if strings.HasSuffix(path, ".json") && !supportedJSON(file.Bytes) {
				report.Findings = append(report.Findings, reportFinding("error", "overlay_json_invalid", path, "managed additive JSON payload is not strict JSON"))
				continue
			}
			managedAdditive[path] = FrozenFile{Path: path, Bytes: append([]byte(nil), file.Bytes...), Mode: file.Mode}
		}
	}
	for _, snapshot := range evaluation.PayloadSnapshots() {
		if policy.Match(snapshot.Path) {
			// Applicable patch conflicts were checked above. A snapshot from a
			// different store does not acquire ownership in this inspection.
			continue
		}
		if strings.HasSuffix(snapshot.Path, ".json") && !strictSourceJSON(snapshot.Bytes) {
			report.Findings = append(report.Findings, reportFinding("error", "overlay_json_invalid", snapshot.Path, "overlay JSON payload is not strict JSON"))
		}
		if snapshot.SHA256 != sha256HexBytes(snapshot.Bytes) {
			return Inspection{}, fmt.Errorf("evaluator payload snapshot hash mismatch for %q", snapshot.Path)
		}
	}
	for _, file := range store.Files {
		if policy.Match(file.Path) {
			continue
		}
		if !isAllowedStoreDataPath(file.Path) {
			report.Findings = append(report.Findings, reportFinding("error", "store_runtime_code", file.Path, "store layer contains runtime code or unsupported data path"))
			continue
		}
		if !supportedJSON(file.Bytes) {
			report.Findings = append(report.Findings, reportFinding("error", "store_json_invalid", file.Path, "store data is not strict JSON"))
		}
	}
	for _, file := range source.Files {
		if !policy.Match(file.Path) && strings.HasSuffix(file.Path, ".json") && !supportedJSON(file.Bytes) {
			report.Findings = append(report.Findings, reportFinding("error", "source_json_invalid", file.Path, "source data is not strict JSON"))
		}
	}
	for _, tree := range [][]FrozenFile{source.Files, overlayTree.Files, store.Files} {
		for _, file := range tree {
			if policy.Match(file.Path) {
				report.RemoteOwnedFiles = append(report.RemoteOwnedFiles, file.Path)
			}
		}
	}
	sort.Strings(report.RemoteOwnedFiles)
	report.RemoteOwnedFiles = uniqueStrings(report.RemoteOwnedFiles)
	report.Findings = stableReportFindings(report.Findings)

	blocked := hasReportError(report.Findings)
	hasApplicableReviewRequired := false
	for _, patch := range report.Patches {
		if patch.EffectiveState != nil && *patch.EffectiveState == patchregistry.StateInvalid {
			blocked = true
		}
		if patch.DeclaredState == "active" && patch.Applicable && patch.EffectiveState != nil && *patch.EffectiveState == patchregistry.StateReviewRequired && options.ReviewIntent == "" {
			blocked = true
		}
		if patch.DeclaredState == "active" && patch.Applicable && patch.EffectiveState != nil && *patch.EffectiveState == patchregistry.StateReviewRequired {
			hasApplicableReviewRequired = true
		}
	}
	if blocked {
		for index := range report.Patches {
			report.Patches[index].Materialized = false
		}
		return Inspection{report: cloneEvaluationReport(report), files: []FrozenFile{}, sourceFiles: cloneFrozenFiles(source.Files), projectRoot: projectRoot, theme: options.Context, blocked: true}, nil
	}
	if options.ReviewIntent != "" && !hasApplicableReviewRequired {
		return Inspection{}, fmt.Errorf("overlay review intent requires an applicable review-required patch")
	}

	artifact := frozenFilesByPath(source.Files)
	materializedOwners := make(map[string]MaterializedOwner, len(artifact)+len(managedAdditive)+len(store.Files))
	for _, file := range source.Files {
		materializedOwners[file.Path] = newMaterializedOwner(
			file.Path,
			MaterializedLayerSource,
			pathJoin(options.Context.SourceDir, file.Path),
			file.Bytes,
			file.Mode,
			false,
			"source_owner_requires_review",
		)
	}
	for path, file := range managedAdditive {
		artifact[path] = FrozenFile{Path: path, Bytes: append([]byte(nil), file.Bytes...), Mode: file.Mode}
		materializedOwners[path] = newMaterializedOwner(
			path,
			MaterializedLayerOverlay,
			pathJoin("overlays", path),
			file.Bytes,
			file.Mode,
			strings.HasSuffix(path, ".json"),
			blockedReasonForJSON(path, "non_json_runtime_sync_unsupported"),
		)
	}
	for index := range report.Patches {
		patch := &report.Patches[index]
		if patch.Placement == patchregistry.PlacementDirectSource {
			patch.Materialized = patch.DeclaredState == "active" && patch.Applicable && patch.EffectiveState != nil &&
				(*patch.EffectiveState == patchregistry.StateReady || (*patch.EffectiveState == patchregistry.StateReviewRequired && options.ReviewIntent != ""))
			continue
		}
		if patch.DeclaredState != "active" || !patch.Applicable || !patch.Selected || patch.EffectiveState == nil {
			continue
		}
		if *patch.EffectiveState != patchregistry.StateReady && !(*patch.EffectiveState == patchregistry.StateReviewRequired && options.ReviewIntent != "") {
			continue
		}
		entry, ok := entries[patch.PatchID]
		if !ok {
			return Inspection{}, fmt.Errorf("missing registry entry for evaluated patch %q", patch.PatchID)
		}
		for _, payload := range entry.Payloads {
			snapshot, ok := payloadSnapshots[payload.Path]
			if !ok {
				return Inspection{}, fmt.Errorf("missing frozen payload snapshot for %q", payload.Path)
			}
			payloadFile, exists := overlayByPath[payload.Path]
			if !exists {
				return Inspection{}, fmt.Errorf("missing frozen overlay mode for %q", payload.Path)
			}
			artifact[payload.Path] = FrozenFile{Path: payload.Path, Bytes: append([]byte(nil), snapshot.Bytes...), Mode: payloadFile.Mode}
			materializedOwners[payload.Path] = newMaterializedOwner(
				payload.Path,
				MaterializedLayerOverlay,
				pathJoin("overlays", payload.Path),
				snapshot.Bytes,
				payloadFile.Mode,
				false,
				"registered_overlay_requires_review",
			)
		}
		patch.Materialized = true
	}
	for _, file := range store.Files {
		artifact[file.Path] = FrozenFile{Path: file.Path, Bytes: append([]byte(nil), file.Bytes...), Mode: file.Mode}
		materializedOwners[file.Path] = newMaterializedOwner(
			file.Path,
			MaterializedLayerStore,
			pathJoin("stores/"+options.Store, file.Path),
			file.Bytes,
			file.Mode,
			strings.HasSuffix(file.Path, ".json"),
			blockedReasonForJSON(file.Path, "non_json_runtime_sync_unsupported"),
		)
	}
	for path := range artifact {
		if policy.Match(path) {
			delete(artifact, path)
			delete(materializedOwners, path)
			continue
		}
		// Retain the raw SHA on the owner and normalize only the emitted bytes.
		if f := artifact[path]; strings.HasSuffix(path, ".json") && !json.Valid(f.Bytes) {
			normalized, err := shopifyjson.SourceBytes(f.Bytes)
			if err != nil {
				return Inspection{}, fmt.Errorf("normalize %s: %w", path, err)
			}
			f.Bytes = normalized
			artifact[path] = f
		}
	}
	for path, owner := range materializedOwners {
		sourcePath, err := options.Context.RepoPath(owner.SourcePath)
		if err != nil {
			return Inspection{}, err
		}
		owner.SourcePath = sourcePath
		owner.ThemeKey = options.Context.ThemeKey
		materializedOwners[path] = owner
	}
	files := frozenFileMapValues(artifact)
	if len(files) == 0 {
		return Inspection{}, fmt.Errorf("managed theme artifact is empty")
	}
	inputRootHash, err := HashThemeFiles(files)
	if err != nil {
		return Inspection{}, fmt.Errorf("hash virtual theme artifact: %w", err)
	}
	rootHash := inputRootHash
	report.MaterializedRootSHA256 = &rootHash
	report.Deliverable = options.ReviewIntent == ""
	successReport := cloneEvaluationReport(report)
	preflightReport := cloneEvaluationReport(report)
	preflightReport.Deliverable = false
	preflightReport.MaterializedRootSHA256 = nil
	for index := range preflightReport.Patches {
		preflightReport.Patches[index].Materialized = false
	}
	return Inspection{
		report: preflightReport, successReport: successReport, files: cloneFrozenFiles(files), sourceFiles: cloneFrozenFiles(source.Files), owners: materializedOwnerMapValues(materializedOwners), projectRoot: projectRoot, theme: options.Context,
	}, nil
}

func newMaterializedOwner(runtimePath string, layer MaterializedLayer, sourcePath string, body []byte, mode string, writable bool, blockedReason string) MaterializedOwner {
	if writable {
		blockedReason = ""
	}
	return MaterializedOwner{
		RuntimePath:         runtimePath,
		Layer:               layer,
		SourcePath:          sourcePath,
		SourceSHA256:        sha256HexBytes(body),
		SourceMode:          mode,
		RuntimeSyncWritable: writable,
		BlockedReason:       blockedReason,
	}
}

func blockedReasonForJSON(runtimePath string, reason string) string {
	if strings.HasSuffix(runtimePath, ".json") {
		return ""
	}
	return reason
}

func pathJoin(root string, relative string) string {
	return strings.TrimSuffix(root, "/") + "/" + strings.TrimPrefix(relative, "/")
}

func materializedOwnerMapValues(owners map[string]MaterializedOwner) []MaterializedOwner {
	result := make([]MaterializedOwner, 0, len(owners))
	for _, owner := range owners {
		result = append(result, owner)
	}
	sort.Slice(result, func(left, right int) bool {
		return result[left].RuntimePath < result[right].RuntimePath
	})
	return result
}

func Materialize(ctx context.Context, inspection Inspection, outRoot string) (EvaluationReport, error) {
	return materialize(ctx, inspection, outRoot, false, nil)
}

// MaterializePreserving builds a Development runtime from the current managed
// inspection while retaining safe files that already exist only in the local
// runtime. Managed paths always win. Other purposes must remain deterministic
// replacement artifacts and are rejected here.
func MaterializePreserving(ctx context.Context, inspection Inspection, outRoot string) (EvaluationReport, error) {
	if inspection.report.Purpose != PurposeDev {
		return inspection.Report(), fmt.Errorf("preserve-existing materialization is dev-only")
	}
	return materialize(ctx, inspection, outRoot, true, nil)
}

// MaterializePreservingObserved also binds managed JSON to the watcher's last
// complete observation. The transaction checks it under the publication lock,
// before its existing per-file CAS protects the remaining publication window.
func MaterializePreservingObserved(ctx context.Context, inspection Inspection, outRoot string, observedJSON map[string]string) (EvaluationReport, error) {
	if inspection.report.Purpose != PurposeDev {
		return inspection.Report(), fmt.Errorf("preserve-existing materialization is dev-only")
	}
	return materialize(ctx, inspection, outRoot, true, observedJSON)
}

func materialize(ctx context.Context, inspection Inspection, outRoot string, preserveExisting bool, observedJSON map[string]string) (result EvaluationReport, resultErr error) {
	report := inspection.Report()
	successReport := cloneEvaluationReport(inspection.successReport)
	result = report
	if err := inspection.theme.Validate(); err != nil {
		return report, err
	}
	if err := ctx.Err(); err != nil {
		return report, err
	}
	if inspection.blocked || len(inspection.files) == 0 || successReport.MaterializedRootSHA256 == nil {
		return report, ErrMaterializationBlocked
	}
	if err := safeOutputPath(outRoot); err != nil {
		return report, err
	}
	for label, input := range map[string]string{
		"source root":   inspection.theme.SourceRoot(),
		"stores root":   filepath.Join(inspection.projectRoot, "stores"),
		"overlays root": filepath.Join(inspection.projectRoot, "overlays"),
	} {
		if err := rejectOverlappingOutput(outRoot, label, input); err != nil {
			return report, err
		}
	}
	outAbs, err := filepath.Abs(outRoot)
	if err != nil {
		return report, err
	}
	if !safepath.IsSubpath(inspection.projectRoot, outAbs) {
		return report, fmt.Errorf("output root must stay inside the theme root")
	}
	relativeOut, err := filepath.Rel(inspection.projectRoot, outAbs)
	if err != nil {
		return report, err
	}
	if err := validateMaterializationOutputTarget(report, relativeOut); err != nil {
		return report, err
	}
	if err := safepath.RejectSymlinksBelow(inspection.projectRoot, outAbs, "output root"); err != nil {
		return report, err
	}
	if inspection.publishHooks != nil && inspection.publishHooks.beforeOutputTransaction != nil {
		if err := inspection.publishHooks.beforeOutputTransaction(); err != nil {
			return report, fmt.Errorf("before output transaction: %w", err)
		}
	}
	files := cloneFrozenFiles(inspection.files)
	tx, err := beginContainedOutputTransaction(inspection.projectRoot, relativeOut)
	if err != nil {
		return report, err
	}
	tx.createOnly = safepath.StoreSnapshot(filepath.ToSlash(relativeOut), report.Store)
	defer func() {
		if closeErr := tx.Close(); closeErr != nil {
			if tx.Committed() {
				result = successReport
			}
			resultErr = errors.Join(resultErr, closeErr)
		}
	}()
	if err := writeFrozenTheme(ctx, tx.StageRoot(), files, !preserveExisting, inspection.publishHooks); err != nil {
		return report, err
	}
	stagedHash, err := tx.SealStage(ctx)
	if err != nil {
		return report, err
	}
	if stagedHash != *successReport.MaterializedRootSHA256 {
		return report, fmt.Errorf("staged artifact root hash mismatch")
	}
	var publishErr error
	if preserveExisting {
		publishErr = tx.PublishStablePreserving(ctx, &stagedHash, inspection.files, inspection.publishHooks, observedJSON)
		successReport.MaterializedRootSHA256 = &stagedHash
	} else {
		publishErr = tx.Publish(ctx, stagedHash, inspection.publishHooks)
	}
	if publishErr != nil {
		if tx.Committed() {
			return successReport, publishErr
		}
		return report, publishErr
	}
	return successReport, nil
}

func validateMaterializationOutputTarget(report EvaluationReport, relativeOut string) error {
	canonical := filepath.ToSlash(filepath.Clean(relativeOut))
	segments := strings.Split(canonical, "/")
	for index, segment := range segments {
		if !safepath.IsPathSegment(segment) || (strings.HasPrefix(segment, ".") && !(index == 0 && segment == ".composer")) {
			return fmt.Errorf("output root contains unsafe segment %q", segment)
		}
	}
	rootKey := safepath.PathKey(segments[0])
	if safepath.TemplateRoot(segments[0]) || rootKey == safepath.PathKey(report.SourceDir) || rootKey == themecontext.DefaultSource || rootKey == themecontext.LegacySource || rootKey == "overlays" || rootKey == "stores" || rootKey == "composer.yaml" ||
		(len(segments) == 1 && (rootKey == "dist" || rootKey == ".composer")) {
		return fmt.Errorf("output root must be an isolated store-scoped leaf, not an input or container root")
	}
	composerOutput := segments[0] == ".composer" && len(segments) >= 3
	developmentOutput := (len(segments) == 3 && segments[0] == ".composer" && segments[1] == "runtime" && segments[2] == report.Store) ||
		(len(segments) == 7 && segments[0] == ".composer" && segments[1] == "dev" && segments[2] == report.Store && segments[4] == "sessions" && segments[6] == "theme")
	if report.ReviewIntent != nil && !composerOutput {
		return fmt.Errorf("review-only output must stay in the theme .composer tree")
	}
	switch report.Purpose {
	case PurposeCheck:
		if !composerOutput {
			return fmt.Errorf("check output must stay in the theme .composer tree")
		}
	case PurposeDev:
		if !developmentOutput {
			return fmt.Errorf("dev output must use the evaluated store's .composer runtime or isolated session theme")
		}
	case PurposeDeploy, PurposeRawUpgrade, PurposeBackfill:
		if canonical != "dist/"+report.Store {
			return fmt.Errorf("%s output must be dist/%s", report.Purpose, report.Store)
		}
	case PurposeBuild:
		review := report.ReviewIntent != nil && len(segments) == 4 && segments[0] == ".composer" && segments[1] == "review" && segments[2] == report.Store && safepath.IsSafeSegment(segments[3])
		if !review && !developmentOutput && !safepath.StoreOutput(canonical, report.Store) {
			return fmt.Errorf("build output must be dist/%s or snapshots/%s/<id>/theme", report.Store, report.Store)
		}
	default:
		return fmt.Errorf("unsupported materialization purpose %q", report.Purpose)
	}
	return nil
}

// writeFrozenTheme always closes every completed stage file. Replacement
// artifacts additionally sync each file because they may become durable
// build/dist evidence. A preserving Development runtime is reproducible from
// source and already receives full-tree seal and post-publish validation, so
// it deliberately skips per-file sync to avoid hundreds of fsync waits.
func writeFrozenTheme(
	ctx context.Context,
	capability *os.Root,
	files []FrozenFile,
	syncFiles bool,
	hooks *publishTestHooks,
) error {
	for _, file := range cloneFrozenFiles(files) {
		if err := ctx.Err(); err != nil {
			return err
		}
		if err := validateThemeFilePath(file.Path); err != nil {
			return err
		}
		dir := filepath.ToSlash(filepath.Dir(filepath.FromSlash(file.Path)))
		if dir != "." {
			if err := capability.MkdirAll(dir, 0o755); err != nil {
				return err
			}
		}
		mode, err := GitFileModePermissions(file.Mode)
		if err != nil {
			return fmt.Errorf("write frozen theme %q: %w", file.Path, err)
		}
		opened, err := capability.OpenFile(file.Path, os.O_CREATE|os.O_EXCL|os.O_WRONLY, mode)
		if err != nil {
			return err
		}
		if _, err := opened.Write(file.Bytes); err != nil {
			_ = opened.Close()
			return err
		}
		if syncFiles {
			if hooks != nil && hooks.beforeStageFileSync != nil {
				hooks.beforeStageFileSync(file.Path)
			}
			if err := opened.Sync(); err != nil {
				_ = opened.Close()
				return err
			}
		}
		if err := opened.Close(); err != nil {
			return err
		}
	}
	return nil
}

func validPurpose(purpose Purpose) bool {
	switch purpose {
	case PurposeCheck, PurposeBuild, PurposeDev, PurposeDeploy, PurposeRawUpgrade, PurposeBackfill:
		return true
	default:
		return false
	}
}

func localIntentPurpose(purpose Purpose) bool {
	return purpose == PurposeCheck || purpose == PurposeBuild || purpose == PurposeDev
}

func patchEvaluationFromAssessment(assessment patchregistry.PatchAssessment) PatchEvaluation {
	var state *patchregistry.EffectiveState
	if assessment.EffectiveState != nil {
		copy := *assessment.EffectiveState
		state = &copy
	}
	return PatchEvaluation{
		PatchID: assessment.PatchID, DeclaredState: assessment.DeclaredState, Placement: assessment.Placement, EffectiveState: state,
		Applicable: assessment.Applicable, Selected: assessment.Selected, Materialized: false,
		ReviewedVendorHashes: cloneStringMap(assessment.ReviewedVendorHashes), CurrentVendorHashes: cloneStringMap(assessment.CurrentVendorHashes),
		ReviewedPayloadHashes: cloneStringMap(assessment.ReviewedPayloadHashes), CurrentPayloadHashes: cloneStringMap(assessment.CurrentPayloadHashes),
		Findings: cloneFindings(assessment.Findings),
	}
}

func validateAssessmentSourceParity(registry patchregistry.Registry, assessments []patchregistry.PatchAssessment, source map[string]FrozenFile) error {
	byPatch := map[string]patchregistry.PatchAssessment{}
	for _, assessment := range assessments {
		byPatch[assessment.PatchID] = assessment
	}
	for _, patch := range registry.Patches {
		assessment, ok := byPatch[patch.ID]
		if !ok {
			return fmt.Errorf("missing assessment for patch %q", patch.ID)
		}
		if patch.DeclaredState == "retired" {
			continue
		}
		if registry.Version == 2 && patch.Placement == patchregistry.PlacementDirectSource {
			for _, payload := range patch.Payloads {
				file, exists := source[payload.Path]
				current, recorded := assessment.CurrentPayloadHashes[payload.Path]
				if exists != recorded || (exists && sha256HexBytes(file.Bytes) != current) {
					return fmt.Errorf("direct source snapshot diverged from patch assessment for %q", payload.Path)
				}
			}
			continue
		}
		basePaths := map[string]struct{}{}
		for _, base := range patch.VendorBases {
			basePaths[base.Path] = struct{}{}
			file, exists := source[base.Path]
			current, recorded := assessment.CurrentVendorHashes[base.Path]
			if exists != recorded || (exists && sha256HexBytes(file.Bytes) != current) {
				return fmt.Errorf("source snapshot diverged from patch assessment for %q", base.Path)
			}
		}
		for _, payload := range patch.Payloads {
			if _, based := basePaths[payload.Path]; based {
				continue
			}
			file, exists := source[payload.Path]
			current, recorded := assessment.CurrentVendorHashes[payload.Path]
			if exists != recorded || (exists && sha256HexBytes(file.Bytes) != current) {
				return fmt.Errorf("additive source snapshot diverged from patch assessment for %q", payload.Path)
			}
		}
	}
	return nil
}

func selectionInventory(selection overlaymanifest.Selection) []string {
	set := map[string]struct{}{}
	for _, paths := range [][]string{selection.Selected, selection.Excluded, selection.ScopeExcluded} {
		for _, path := range paths {
			set[path] = struct{}{}
		}
	}
	paths := make([]string, 0, len(set))
	for path := range set {
		paths = append(paths, path)
	}
	sort.Strings(paths)
	return paths
}

func frozenFilesByPath(files []FrozenFile) map[string]FrozenFile {
	result := make(map[string]FrozenFile, len(files))
	for _, file := range files {
		result[file.Path] = FrozenFile{Path: file.Path, Bytes: append([]byte(nil), file.Bytes...), Mode: file.Mode}
	}
	return result
}

func payloadSnapshotsByPath(files []patchregistry.FileSnapshot) map[string]FrozenFile {
	result := make(map[string]FrozenFile, len(files))
	for _, file := range files {
		result[file.Path] = FrozenFile{Path: file.Path, Bytes: append([]byte(nil), file.Bytes...)}
	}
	return result
}

func frozenFileMapValues(files map[string]FrozenFile) []FrozenFile {
	result := make([]FrozenFile, 0, len(files))
	for _, file := range files {
		result = append(result, FrozenFile{Path: file.Path, Bytes: append([]byte(nil), file.Bytes...), Mode: file.Mode})
	}
	sort.Slice(result, func(left, right int) bool { return result[left].Path < result[right].Path })
	return result
}

func sha256HexBytes(body []byte) string {
	digest := sha256.Sum256(body)
	return hex.EncodeToString(digest[:])
}

func reportFinding(severity, code, path, message string) patchregistry.Finding {
	return patchregistry.Finding{Severity: severity, Code: code, Path: path, Message: message}
}

func stableReportFindings(findings []patchregistry.Finding) []patchregistry.Finding {
	unique := map[string]patchregistry.Finding{}
	for _, finding := range findings {
		key := finding.Severity + "\x00" + finding.Code + "\x00" + finding.Path + "\x00" + finding.Message
		unique[key] = finding
	}
	result := make([]patchregistry.Finding, 0, len(unique))
	for _, finding := range unique {
		result = append(result, finding)
	}
	return patchregistry.StableFindings(result)
}

func hasReportError(findings []patchregistry.Finding) bool {
	for _, finding := range findings {
		if finding.Severity == "error" {
			return true
		}
	}
	return false
}

func cloneEvaluationReport(report EvaluationReport) EvaluationReport {
	clone := report
	clone.RemoteOwnedPatterns = append([]string{}, report.RemoteOwnedPatterns...)
	clone.RemoteOwnedFiles = append([]string{}, report.RemoteOwnedFiles...)
	clone.SelectedFiles = append([]string{}, report.SelectedFiles...)
	clone.ExcludedFiles = append([]string{}, report.ExcludedFiles...)
	clone.ScopeExcludedFiles = append([]string{}, report.ScopeExcludedFiles...)
	clone.Findings = cloneFindings(report.Findings)
	clone.Patches = make([]PatchEvaluation, len(report.Patches))
	for index, patch := range report.Patches {
		clone.Patches[index] = patch
		if patch.EffectiveState != nil {
			state := *patch.EffectiveState
			clone.Patches[index].EffectiveState = &state
		}
		clone.Patches[index].ReviewedVendorHashes = cloneStringMap(patch.ReviewedVendorHashes)
		clone.Patches[index].CurrentVendorHashes = cloneStringMap(patch.CurrentVendorHashes)
		clone.Patches[index].ReviewedPayloadHashes = cloneStringMap(patch.ReviewedPayloadHashes)
		clone.Patches[index].CurrentPayloadHashes = cloneStringMap(patch.CurrentPayloadHashes)
		clone.Patches[index].Findings = cloneFindings(patch.Findings)
	}
	if report.ReviewIntent != nil {
		intent := *report.ReviewIntent
		clone.ReviewIntent = &intent
	}
	if report.MaterializedRootSHA256 != nil {
		digest := *report.MaterializedRootSHA256
		clone.MaterializedRootSHA256 = &digest
	}
	return clone
}

func cloneStringMap(values map[string]string) map[string]string {
	clone := make(map[string]string, len(values))
	for key, value := range values {
		clone[key] = value
	}
	return clone
}

func cloneFindings(findings []patchregistry.Finding) []patchregistry.Finding {
	return append([]patchregistry.Finding{}, findings...)
}

func supportedJSON(body []byte) bool {
	if json.Valid(body) {
		return shopifyjson.Validate(body) == nil
	}
	_, err := shopifyjson.SourceBytes(body)
	return err == nil
}

func strictSourceJSON(body []byte) bool { return json.Valid(body) && shopifyjson.Validate(body) == nil }
func uniqueStrings(values []string) []string {
	result := []string{}
	for _, value := range values {
		if len(result) == 0 || result[len(result)-1] != value {
			result = append(result, value)
		}
	}
	return result
}

// The controls use sets for their ordered wire arrays. Sorting cloned values
// makes their full semantic identity independent of registry presentation.
func governanceHashes(manifest overlaymanifest.Manifest, registry patchregistry.Registry) (string, string, error) {
	manifestHash, err := ManifestSHA256(manifest)
	if err != nil {
		return "", "", err
	}
	registryHash, err := RegistrySHA256(registry)
	if err != nil {
		return "", "", err
	}
	return manifestHash, registryHash, nil
}

// ManifestSHA256 computes the canonical governance identity frozen by Inspect
// without mutating the supplied manifest.
func ManifestSHA256(manifest overlaymanifest.Manifest) (string, error) {
	manifest.Includes = append([]string{}, manifest.Includes...)
	manifest.Excludes = append([]string{}, manifest.Excludes...)
	manifest.Stores = append([]string{}, manifest.Stores...)
	sort.Strings(manifest.Includes)
	sort.Strings(manifest.Excludes)
	sort.Strings(manifest.Stores)
	manifestBytes, err := json.Marshal(manifest)
	if err != nil {
		return "", err
	}
	return sha256HexBytes(manifestBytes), nil
}

// RegistrySHA256 computes the same canonical governance identity frozen by
// Inspect. It preserves review, scope and anchor metadata while normalizing
// presentation order, and never mutates the caller's registry.
func RegistrySHA256(registry patchregistry.Registry) (string, error) {
	registry.Patches = append([]patchregistry.PatchEntry{}, registry.Patches...)
	sort.Slice(registry.Patches, func(i, j int) bool { return registry.Patches[i].ID < registry.Patches[j].ID })
	for index := range registry.Patches {
		patch := &registry.Patches[index]
		patch.Scope.Stores = append([]string{}, patch.Scope.Stores...)
		patch.Changes = append([]patchregistry.PatchChange{}, patch.Changes...)
		patch.Payloads = append([]patchregistry.PayloadReview{}, patch.Payloads...)
		patch.VendorBases = append([]patchregistry.VendorBase{}, patch.VendorBases...)
		patch.ValidationEvidence = append([]patchregistry.EvidenceRef{}, patch.ValidationEvidence...)
		sort.Strings(patch.Scope.Stores)
		sort.Slice(patch.Changes, func(i, j int) bool { return patch.Changes[i].Path < patch.Changes[j].Path })
		sort.Slice(patch.Payloads, func(i, j int) bool { return patch.Payloads[i].Path < patch.Payloads[j].Path })
		sort.Slice(patch.VendorBases, func(i, j int) bool { return patch.VendorBases[i].Path < patch.VendorBases[j].Path })
		sort.Slice(patch.ValidationEvidence, func(i, j int) bool { return patch.ValidationEvidence[i].Path < patch.ValidationEvidence[j].Path })
	}
	registryBytes, err := json.Marshal(registry)
	if err != nil {
		return "", err
	}
	return sha256HexBytes(registryBytes), nil
}
