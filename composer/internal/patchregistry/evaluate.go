package patchregistry

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
)

type EffectiveState string

const (
	StateReady          EffectiveState = "ready"
	StateReviewRequired EffectiveState = "review-required"
	StateInvalid        EffectiveState = "invalid"
)

const (
	FindingReviewEvidenceMissing     = "review_evidence_missing"
	FindingReviewEvidenceInvalid     = "review_evidence_invalid"
	FindingValidationEvidenceMissing = "validation_evidence_missing"
	FindingValidationEvidenceInvalid = "validation_evidence_invalid"
	FindingPatchScopeInvalid         = "patch_scope_invalid"
	FindingPatchStructureInvalid     = "patch_structure_invalid"
	FindingPartialSelection          = "partial_selection"
	FindingRetiredPayloadSelected    = "retired_payload_selected"
	FindingRetiredPayloadResidue     = "retired_payload_residue"
	FindingVendorLocatorInvalid      = "vendor_locator_invalid"
	FindingPayloadLocatorInvalid     = "payload_locator_invalid"
	FindingActivePayloadMissing      = "active_payload_missing"
	FindingActivePayloadUnsafe       = "active_payload_unsafe"
	FindingCurrentVendorUnsafe       = "current_vendor_unsafe"
	FindingStoreRuntimeConflict      = "store_runtime_conflict"
	FindingVendorPathMissing         = "vendor_path_missing"
	FindingVendorContentDrift        = "vendor_content_drift"
	FindingAdditiveVendorCollision   = "additive_vendor_collision"
	FindingPayloadContentDrift       = "payload_content_drift"
	FindingOverlayPatchMarkerInvalid = "overlay_patch_marker_invalid"
	FindingDirectSourceMarkerInvalid = "direct_source_marker_invalid"
)

type Finding struct {
	Severity string `json:"severity"`
	Code     string `json:"code"`
	Path     string `json:"path,omitempty"`
	Message  string `json:"message"`
}

type PatchAssessment struct {
	PatchID               string
	DeclaredState         string
	Placement             string
	EffectiveState        *EffectiveState
	Applicable            bool
	Selected              bool
	ReviewedVendorHashes  map[string]string
	CurrentVendorHashes   map[string]string
	ReviewedPayloadHashes map[string]string
	CurrentPayloadHashes  map[string]string
	Findings              []Finding
}

type FileSnapshot struct {
	Path   string
	SHA256 string
	Bytes  []byte
}

type EvaluateOptions struct {
	Store         string
	ManifestScope StoreScope
	Selection     SelectionSnapshot
}

type EvaluationResult struct {
	assessments []PatchAssessment
	payloads    []FileSnapshot
}

func (result EvaluationResult) Assessments() []PatchAssessment {
	assessments := make([]PatchAssessment, len(result.assessments))
	for index, assessment := range result.assessments {
		assessments[index] = cloneAssessment(assessment)
	}
	return assessments
}

func (result EvaluationResult) PayloadSnapshots() []FileSnapshot {
	return cloneSnapshots(result.payloads)
}

type Evaluator struct {
	mu       sync.RWMutex
	closed   bool
	resolver *Resolver
	evidence *evidenceReader
	project  *currentFileRoot
	source   *currentFileRoot
	overlay  *currentFileRoot
}

var (
	ErrEvaluatorClosed            = errors.New("patch evaluator is closed")
	errCurrentRootIdentityChanged = errors.New("current file root identity changed")
)

func NewEvaluator(ctx context.Context, theme themecontext.Context) (*Evaluator, error) {
	if err := theme.Validate(); err != nil {
		return nil, err
	}
	projectRoot := theme.ThemeRoot
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	projectAbs, err := filepath.Abs(projectRoot)
	if err != nil {
		return nil, err
	}
	resolver, err := NewResolver(ctx, theme)
	if err != nil {
		return nil, err
	}
	evidence, err := newEvidenceReader(projectAbs, theme.SourceDir)
	if err != nil {
		return nil, err
	}
	project, err := newCurrentFileRoot(projectAbs, "project root")
	if err != nil {
		evidence.Close()
		return nil, err
	}
	source, err := newCurrentFileRoot(theme.SourceRoot(), "source root")
	if err != nil {
		project.Close()
		evidence.Close()
		return nil, err
	}
	overlay, err := newCurrentFileRoot(filepath.Join(projectAbs, "overlays"), "overlay root")
	if err != nil {
		source.Close()
		project.Close()
		evidence.Close()
		return nil, err
	}
	return &Evaluator{
		resolver: resolver,
		evidence: evidence,
		project:  project,
		source:   source,
		overlay:  overlay,
	}, nil
}

func (evaluator *Evaluator) Close() error {
	evaluator.mu.Lock()
	defer evaluator.mu.Unlock()
	if evaluator.closed {
		return nil
	}
	evaluator.closed = true
	return errors.Join(evaluator.overlay.Close(), evaluator.source.Close(), evaluator.project.Close(), evaluator.evidence.Close())
}

func (evaluator *Evaluator) Evaluate(ctx context.Context, registry Registry, options EvaluateOptions) (EvaluationResult, error) {
	evaluator.mu.RLock()
	defer evaluator.mu.RUnlock()
	if evaluator.closed {
		return EvaluationResult{}, ErrEvaluatorClosed
	}
	if err := ctx.Err(); err != nil {
		return EvaluationResult{}, err
	}
	if !safepath.IsSafeSegment(options.Store) {
		return EvaluationResult{}, fmt.Errorf("store must be a safe non-empty segment")
	}
	if err := evaluator.validateRunIdentity(); err != nil {
		return EvaluationResult{}, err
	}
	if err := validateStoreScope(options.ManifestScope, "manifest"); err != nil {
		return EvaluationResult{}, err
	}
	if err := validateSelectionSnapshot(options.Selection); err != nil {
		return EvaluationResult{}, err
	}
	normalized := cloneRegistryForEvaluation(registry)
	if normalized.Version != 1 && normalized.Version != 2 {
		return EvaluationResult{}, fmt.Errorf("patch registry version must be 1 or 2")
	}
	for _, patch := range normalized.Patches {
		if !patchIDPattern.MatchString(patch.ID) {
			return EvaluationResult{}, fmt.Errorf("patch id %q cannot identify an evaluation row", patch.ID)
		}
		if patch.DeclaredState != "active" && patch.DeclaredState != "retired" {
			return EvaluationResult{}, fmt.Errorf("patch %q declared state cannot identify an evaluation row", patch.ID)
		}
		if len(patch.Payloads) == 0 {
			return EvaluationResult{}, fmt.Errorf("patch %q has no payload identity", patch.ID)
		}
	}
	if err := validateGlobalRegistryIdentity(normalized); err != nil {
		return EvaluationResult{}, err
	}

	patches := append([]PatchEntry(nil), normalized.Patches...)
	sort.Slice(patches, func(left, right int) bool { return patches[left].ID < patches[right].ID })
	selected := stringSet(options.Selection.Selected)
	assessments := make([]PatchAssessment, 0, len(patches))
	payloadSnapshots := map[string]FileSnapshot{}
	for _, patch := range patches {
		if err := ctx.Err(); err != nil {
			return EvaluationResult{}, err
		}
		assessment, snapshots, err := evaluator.evaluatePatch(ctx, patch, options, selected)
		if err != nil {
			return EvaluationResult{}, err
		}
		assessments = append(assessments, assessment)
		for _, snapshot := range snapshots {
			payloadSnapshots[snapshot.Path] = snapshot
		}
	}
	if err := ctx.Err(); err != nil {
		return EvaluationResult{}, err
	}
	if err := evaluator.validateRunIdentity(); err != nil {
		return EvaluationResult{}, err
	}

	snapshots := make([]FileSnapshot, 0, len(payloadSnapshots))
	for _, snapshot := range payloadSnapshots {
		snapshots = append(snapshots, snapshot)
	}
	sort.Slice(snapshots, func(left, right int) bool { return snapshots[left].Path < snapshots[right].Path })
	return EvaluationResult{assessments: assessments, payloads: cloneSnapshots(snapshots)}, nil
}

func (evaluator *Evaluator) evaluatePatch(ctx context.Context, patch PatchEntry, options EvaluateOptions, selected map[string]struct{}) (PatchAssessment, []FileSnapshot, error) {
	assessment := PatchAssessment{
		PatchID:               patch.ID,
		DeclaredState:         patch.DeclaredState,
		Placement:             patch.Placement,
		Applicable:            patch.DeclaredState == "active" && scopeContainsStore(patch.Scope, options.Store),
		ReviewedVendorHashes:  map[string]string{},
		CurrentVendorHashes:   map[string]string{},
		ReviewedPayloadHashes: map[string]string{},
		CurrentPayloadHashes:  map[string]string{},
	}
	for _, base := range patch.VendorBases {
		assessment.ReviewedVendorHashes[base.Path] = base.ReviewedSHA256
	}
	for _, payload := range patch.Payloads {
		assessment.ReviewedPayloadHashes[payload.Path] = payload.ReviewedSHA256
	}
	assessment.Findings = append(assessment.Findings, inspectPatchStructure(patch)...)

	selectedCount := 0
	for _, payload := range patch.Payloads {
		if _, ok := selected[payload.Path]; ok {
			selectedCount++
		}
	}
	assessment.Selected = selectedCount == len(patch.Payloads)
	if selectedCount > 0 && selectedCount < len(patch.Payloads) {
		assessment.Findings = append(assessment.Findings, newFinding(FindingPartialSelection, patch.ID, "error"))
	}
	if err := validateScopeSubset(patch, options.ManifestScope); err != nil {
		assessment.Findings = append(assessment.Findings, newFinding(FindingPatchScopeInvalid, patch.ID, "error"))
	}
	if err := validatePatchRelationships(patch); err != nil {
		assessment.Findings = append(assessment.Findings, newFinding(FindingPatchStructureInvalid, patch.ID, "error"))
	}
	for _, issue := range inspectPatchEvidence(evaluator.evidence, patch) {
		assessment.Findings = append(assessment.Findings, newFinding(issue.Code, issue.Path, "error"))
	}

	for _, base := range patch.VendorBases {
		if _, err := evaluator.resolver.ResolveVendor(ctx, base); err != nil {
			if fatal := fatalEvaluationError(ctx, err); fatal != nil {
				return PatchAssessment{}, nil, fatal
			}
			assessment.Findings = append(assessment.Findings, newFinding(FindingVendorLocatorInvalid, base.Path, "error"))
		}
	}
	for _, payload := range patch.Payloads {
		if _, err := evaluator.resolver.ResolvePayload(ctx, payload); err != nil {
			if fatal := fatalEvaluationError(ctx, err); fatal != nil {
				return PatchAssessment{}, nil, fatal
			}
			assessment.Findings = append(assessment.Findings, newFinding(FindingPayloadLocatorInvalid, payload.Path, "error"))
		}
	}

	snapshots := []FileSnapshot{}
	basePaths := map[string]struct{}{}
	baseHashes := map[string]string{}
	for _, base := range patch.VendorBases {
		basePaths[base.Path] = struct{}{}
		baseHashes[base.Path] = base.ReviewedSHA256
	}
	if patch.DeclaredState == "retired" {
		assessment.Applicable = false
		if patch.Placement == PlacementDirectSource {
			reviewedVendor := map[string]string{}
			for _, base := range patch.VendorBases {
				reviewedVendor[base.Path] = base.ReviewedSHA256
			}
			for _, payload := range patch.Payloads {
				snapshot, exists, err := evaluator.source.Read(payload.Path)
				if err != nil {
					if errors.Is(err, errCurrentRootIdentityChanged) {
						return PatchAssessment{}, nil, err
					}
					assessment.Findings = append(assessment.Findings, newFinding(FindingRetiredPayloadResidue, payload.Path, "error"))
					continue
				}
				if !exists || snapshot.SHA256 != reviewedVendor[payload.Path] || hasExactPatchMarkerPair(snapshot.Bytes, patch.ID) {
					assessment.Findings = append(assessment.Findings, newFinding(FindingRetiredPayloadResidue, payload.Path, "error"))
				}
			}
			assessment.Findings = stableFindings(assessment.Findings)
			if hasErrorFinding(assessment.Findings) {
				state := StateInvalid
				assessment.EffectiveState = &state
			}
			return assessment, snapshots, nil
		}
		if selectedCount > 0 {
			assessment.Findings = append(assessment.Findings, newFinding(FindingRetiredPayloadSelected, patch.ID, "error"))
		}
		for _, payload := range patch.Payloads {
			snapshot, exists, err := evaluator.overlay.Read(payload.Path)
			if err != nil {
				if errors.Is(err, errCurrentRootIdentityChanged) {
					return PatchAssessment{}, nil, err
				}
				assessment.Findings = append(assessment.Findings, newFinding(FindingRetiredPayloadResidue, payload.Path, "error"))
			} else if exists {
				assessment.CurrentPayloadHashes[payload.Path] = snapshot.SHA256
				snapshots = append(snapshots, snapshot)
				assessment.Findings = append(assessment.Findings, newFinding(FindingRetiredPayloadResidue, payload.Path, "error"))
			}
			if err := evaluator.inspectStoreConflict(payload.Path, options.Store, &assessment); err != nil {
				return PatchAssessment{}, nil, err
			}
		}
		assessment.Findings = stableFindings(assessment.Findings)
		if hasErrorFinding(assessment.Findings) {
			state := StateInvalid
			assessment.EffectiveState = &state
		}
		return assessment, snapshots, nil
	}

	if patch.Placement == PlacementDirectSource {
		for _, payload := range patch.Payloads {
			snapshot, exists, err := evaluator.source.Read(payload.Path)
			if err != nil {
				if errors.Is(err, errCurrentRootIdentityChanged) {
					return PatchAssessment{}, nil, err
				}
				assessment.Findings = append(assessment.Findings, newFinding(FindingCurrentVendorUnsafe, payload.Path, "error"))
				continue
			}
			if !exists {
				assessment.Findings = append(assessment.Findings, newFinding(FindingActivePayloadMissing, payload.Path, "error"))
				continue
			}
			assessment.CurrentPayloadHashes[payload.Path] = snapshot.SHA256
			if snapshot.SHA256 != payload.ReviewedSHA256 {
				assessment.Findings = append(assessment.Findings, newFinding(FindingPayloadContentDrift, payload.Path, "warning"))
			}
			if !hasExactPatchMarkerPair(snapshot.Bytes, patch.ID) {
				assessment.Findings = append(assessment.Findings, newFinding(FindingDirectSourceMarkerInvalid, payload.Path, "error"))
			}
			if err := evaluator.inspectStoreConflict(payload.Path, options.Store, &assessment); err != nil {
				return PatchAssessment{}, nil, err
			}
		}
		assessment.Findings = stableFindings(assessment.Findings)
		state := StateReady
		if hasErrorFinding(assessment.Findings) {
			state = StateInvalid
		} else if len(assessment.Findings) > 0 {
			state = StateReviewRequired
		}
		assessment.EffectiveState = &state
		return assessment, snapshots, nil
	}

	for _, base := range patch.VendorBases {
		snapshot, exists, err := evaluator.source.Read(base.Path)
		if err != nil {
			if errors.Is(err, errCurrentRootIdentityChanged) {
				return PatchAssessment{}, nil, err
			}
			assessment.Findings = append(assessment.Findings, newFinding(FindingCurrentVendorUnsafe, base.Path, "error"))
			continue
		}
		if !exists {
			assessment.Findings = append(assessment.Findings, newFinding(FindingVendorPathMissing, base.Path, "warning"))
			continue
		}
		assessment.CurrentVendorHashes[base.Path] = snapshot.SHA256
		if snapshot.SHA256 != base.ReviewedSHA256 {
			assessment.Findings = append(assessment.Findings, newFinding(FindingVendorContentDrift, base.Path, "warning"))
		}
	}
	for _, payload := range patch.Payloads {
		if _, hasBase := basePaths[payload.Path]; !hasBase {
			sourceSnapshot, exists, err := evaluator.source.Read(payload.Path)
			if err != nil {
				if errors.Is(err, errCurrentRootIdentityChanged) {
					return PatchAssessment{}, nil, err
				}
				assessment.Findings = append(assessment.Findings, newFinding(FindingCurrentVendorUnsafe, payload.Path, "error"))
			} else if exists {
				assessment.CurrentVendorHashes[payload.Path] = sourceSnapshot.SHA256
				assessment.Findings = append(assessment.Findings, newFinding(FindingAdditiveVendorCollision, payload.Path, "warning"))
			}
		}
		payloadSnapshot, exists, err := evaluator.overlay.Read(payload.Path)
		if err != nil {
			if errors.Is(err, errCurrentRootIdentityChanged) {
				return PatchAssessment{}, nil, err
			}
			assessment.Findings = append(assessment.Findings, newFinding(FindingActivePayloadUnsafe, payload.Path, "error"))
		} else if !exists {
			assessment.Findings = append(assessment.Findings, newFinding(FindingActivePayloadMissing, payload.Path, "error"))
		} else {
			assessment.CurrentPayloadHashes[payload.Path] = payloadSnapshot.SHA256
			snapshots = append(snapshots, payloadSnapshot)
			if payloadSnapshot.SHA256 != payload.ReviewedSHA256 {
				assessment.Findings = append(assessment.Findings, newFinding(FindingPayloadContentDrift, payload.Path, "warning"))
			}
			if patch.Placement == PlacementOverlayReplacement && directSourcePathAllowed(payload.Path) &&
				baseHashes[payload.Path] != payload.ReviewedSHA256 && !hasExactPatchMarkerPair(payloadSnapshot.Bytes, patch.ID) {
				assessment.Findings = append(assessment.Findings, newFinding(FindingOverlayPatchMarkerInvalid, payload.Path, "error"))
			}
		}
		if err := evaluator.inspectStoreConflict(payload.Path, options.Store, &assessment); err != nil {
			return PatchAssessment{}, nil, err
		}
	}

	assessment.Findings = stableFindings(assessment.Findings)
	state := StateReady
	if hasErrorFinding(assessment.Findings) {
		state = StateInvalid
	} else if len(assessment.Findings) > 0 {
		state = StateReviewRequired
	}
	assessment.EffectiveState = &state
	return assessment, snapshots, nil
}

func hasExactPatchMarkerPair(body []byte, patchID string) bool {
	begin := []byte("composer-patch:" + patchID + ":begin")
	end := []byte("composer-patch:" + patchID + ":end")
	if bytes.Count(body, begin) != 1 || bytes.Count(body, end) != 1 {
		return false
	}
	return bytes.Index(body, begin) < bytes.Index(body, end)
}

func fatalEvaluationError(ctx context.Context, err error) error {
	if contextErr := ctx.Err(); contextErr != nil {
		return contextErr
	}
	if strings.Contains(err.Error(), "repository identity changed") {
		return err
	}
	return nil
}

func (evaluator *Evaluator) inspectStoreConflict(path, store string, assessment *PatchAssessment) error {
	relative := filepath.ToSlash(filepath.Join("stores", store, filepath.FromSlash(path)))
	_, exists, err := evaluator.project.Read(relative)
	if errors.Is(err, errCurrentRootIdentityChanged) {
		return err
	}
	if err != nil || (exists && !isAllowedStoreDataPath(path)) {
		assessment.Findings = append(assessment.Findings, newFinding(FindingStoreRuntimeConflict, path, "error"))
	}
	return nil
}

func (evaluator *Evaluator) validateRunIdentity() error {
	if err := evaluator.resolver.validateRepositoryIdentity(); err != nil {
		return err
	}
	for _, root := range []*currentFileRoot{evaluator.project, evaluator.source, evaluator.overlay} {
		if err := root.validateIdentity(); err != nil {
			return err
		}
	}
	return nil
}

func cloneRegistryForEvaluation(registry Registry) Registry {
	clone := Registry{Version: registry.Version, Patches: make([]PatchEntry, len(registry.Patches))}
	for index, patch := range registry.Patches {
		clone.Patches[index] = patch
		clone.Patches[index].Scope.Stores = append([]string(nil), patch.Scope.Stores...)
		clone.Patches[index].Changes = append([]PatchChange(nil), patch.Changes...)
		clone.Patches[index].Payloads = append([]PayloadReview(nil), patch.Payloads...)
		clone.Patches[index].VendorBases = append([]VendorBase(nil), patch.VendorBases...)
		clone.Patches[index].ValidationEvidence = append([]EvidenceRef(nil), patch.ValidationEvidence...)
	}
	return clone
}

func inspectPatchStructure(patch PatchEntry) []Finding {
	findings := []Finding{}
	if err := validateStoreScope(patch.Scope, "patch"); err != nil {
		findings = append(findings, newFinding(FindingPatchScopeInvalid, patch.ID, "error"))
	}
	strategyInvalid := patch.Placement == "" && !oneOf(patch.UpgradeStrategy, "three-way-rebase", "replace-after-review", "additive-review")
	placementInvalid := patch.Placement != "" && !oneOf(patch.Placement, PlacementOverlayReplacement, PlacementDirectSource)
	if strings.TrimSpace(patch.Reason) == "" || !oneOf(patch.Risk, "low", "medium", "high", "critical") ||
		strategyInvalid || placementInvalid || strings.TrimSpace(patch.ExitCondition) == "" {
		findings = append(findings, newFinding(FindingPatchStructureInvalid, patch.ID, "error"))
	}
	if len(patch.ValidationEvidence) == 0 {
		findings = append(findings, newFinding(FindingReviewEvidenceMissing, patch.ID, "error"))
	}
	evidencePaths := map[string]struct{}{}
	for _, ref := range patch.ValidationEvidence {
		if _, duplicate := evidencePaths[ref.Path]; duplicate {
			findings = append(findings, newFinding(FindingPatchStructureInvalid, ref.Path, "error"))
		}
		evidencePaths[ref.Path] = struct{}{}
	}
	for _, payload := range patch.Payloads {
		if validateThemePath(payload.Path) != nil {
			findings = append(findings, newFinding(FindingPatchStructureInvalid, payload.Path, "error"))
		}
	}
	for _, base := range patch.VendorBases {
		if validateThemePath(base.Path) != nil || validateVendorTreePath(base.Locator.TreePath) != nil {
			findings = append(findings, newFinding(FindingPatchStructureInvalid, base.Path, "error"))
		}
	}
	return findings
}

func validateGlobalRegistryIdentity(registry Registry) error {
	patchIDs := map[string]struct{}{}
	owners := map[string]string{}
	for _, patch := range registry.Patches {
		if _, duplicate := patchIDs[patch.ID]; duplicate {
			return fmt.Errorf("duplicate patch id %q", patch.ID)
		}
		patchIDs[patch.ID] = struct{}{}
		for _, payload := range patch.Payloads {
			if owner, duplicate := owners[payload.Path]; duplicate {
				return fmt.Errorf("duplicate owner for payload %q: %s and %s", payload.Path, owner, patch.ID)
			}
			owners[payload.Path] = patch.ID
		}
	}
	return nil
}

func validateSelectionSnapshot(selection SelectionSnapshot) error {
	sets := []struct {
		label  string
		values []string
	}{
		{label: "selected", values: selection.Selected},
		{label: "excluded", values: selection.Excluded},
		{label: "scope-excluded", values: selection.ScopeExcluded},
	}
	owner := map[string]string{}
	for _, set := range sets {
		for _, path := range set.values {
			if err := validateThemePath(path); err != nil {
				return fmt.Errorf("%s selection: %w", set.label, err)
			}
			if prior, duplicate := owner[path]; duplicate {
				return fmt.Errorf("selection path %q appears in both %s and %s", path, prior, set.label)
			}
			owner[path] = set.label
		}
	}
	return nil
}

func scopeContainsStore(scope StoreScope, store string) bool {
	if scope.AllStores {
		return true
	}
	for _, candidate := range scope.Stores {
		if candidate == store {
			return true
		}
	}
	return false
}

func newFinding(code, path, severity string) Finding {
	return Finding{Severity: severity, Code: code, Path: path, Message: findingMessage(code)}
}

func findingMessage(code string) string {
	messages := map[string]string{
		FindingReviewEvidenceMissing:     "patch review evidence is missing",
		FindingReviewEvidenceInvalid:     "patch review evidence is invalid",
		FindingValidationEvidenceMissing: "nested validation evidence is missing",
		FindingValidationEvidenceInvalid: "nested validation evidence is invalid",
		FindingPatchScopeInvalid:         "patch scope exceeds manifest scope",
		FindingPatchStructureInvalid:     "patch structure is invalid",
		FindingPartialSelection:          "patch payload selection is partial",
		FindingRetiredPayloadSelected:    "retired patch is selected",
		FindingRetiredPayloadResidue:     "retired payload residue exists",
		FindingVendorLocatorInvalid:      "reviewed vendor locator is invalid",
		FindingPayloadLocatorInvalid:     "reviewed payload locator is invalid",
		FindingActivePayloadMissing:      "active payload is missing",
		FindingActivePayloadUnsafe:       "active payload is not a safe regular file",
		FindingCurrentVendorUnsafe:       "current vendor path is not a safe regular file",
		FindingStoreRuntimeConflict:      "store runtime code conflicts with registered overlay",
		FindingVendorPathMissing:         "current vendor path is missing",
		FindingVendorContentDrift:        "current vendor bytes differ from reviewed bytes",
		FindingAdditiveVendorCollision:   "vendor now contains an additive payload path",
		FindingPayloadContentDrift:       "current payload bytes differ from reviewed bytes",
	}
	if message, ok := messages[code]; ok {
		return message
	}
	return "patch evaluation finding"
}

func stableFindings(findings []Finding) []Finding {
	byKey := map[string]Finding{}
	for _, finding := range findings {
		key := finding.Severity + "\x00" + finding.Code + "\x00" + finding.Path + "\x00" + finding.Message
		byKey[key] = finding
	}
	result := make([]Finding, 0, len(byKey))
	for _, finding := range byKey {
		result = append(result, finding)
	}
	sort.Slice(result, func(left, right int) bool {
		leftRank, rightRank := findingRank(result[left].Code), findingRank(result[right].Code)
		if leftRank != rightRank {
			return leftRank < rightRank
		}
		if result[left].Path != result[right].Path {
			return result[left].Path < result[right].Path
		}
		if result[left].Code != result[right].Code {
			return result[left].Code < result[right].Code
		}
		if result[left].Severity != result[right].Severity {
			return result[left].Severity < result[right].Severity
		}
		return result[left].Message < result[right].Message
	})
	return result
}

// StableFindings applies the evaluator's canonical finding de-duplication and
// ordering for downstream reports that must preserve evaluator parity.
func StableFindings(findings []Finding) []Finding {
	return stableFindings(append([]Finding(nil), findings...))
}

func findingRank(code string) int {
	order := []string{
		FindingReviewEvidenceMissing,
		FindingReviewEvidenceInvalid,
		FindingValidationEvidenceMissing,
		FindingValidationEvidenceInvalid,
		FindingPatchScopeInvalid,
		FindingPatchStructureInvalid,
		FindingPartialSelection,
		FindingRetiredPayloadSelected,
		FindingRetiredPayloadResidue,
		FindingVendorLocatorInvalid,
		FindingPayloadLocatorInvalid,
		FindingActivePayloadMissing,
		FindingActivePayloadUnsafe,
		FindingCurrentVendorUnsafe,
		FindingStoreRuntimeConflict,
		FindingVendorPathMissing,
		FindingVendorContentDrift,
		FindingAdditiveVendorCollision,
		FindingPayloadContentDrift,
	}
	for index, candidate := range order {
		if candidate == code {
			return index
		}
	}
	return len(order)
}

func hasErrorFinding(findings []Finding) bool {
	for _, finding := range findings {
		if finding.Severity == "error" {
			return true
		}
	}
	return false
}

func cloneAssessment(value PatchAssessment) PatchAssessment {
	clone := value
	if value.EffectiveState != nil {
		state := *value.EffectiveState
		clone.EffectiveState = &state
	}
	clone.ReviewedVendorHashes = cloneStringMap(value.ReviewedVendorHashes)
	clone.CurrentVendorHashes = cloneStringMap(value.CurrentVendorHashes)
	clone.ReviewedPayloadHashes = cloneStringMap(value.ReviewedPayloadHashes)
	clone.CurrentPayloadHashes = cloneStringMap(value.CurrentPayloadHashes)
	clone.Findings = append([]Finding(nil), value.Findings...)
	return clone
}

func cloneStringMap(values map[string]string) map[string]string {
	clone := make(map[string]string, len(values))
	for key, value := range values {
		clone[key] = value
	}
	return clone
}

func cloneSnapshots(values []FileSnapshot) []FileSnapshot {
	clone := make([]FileSnapshot, len(values))
	for index, snapshot := range values {
		clone[index] = snapshot
		clone[index].Bytes = append([]byte(nil), snapshot.Bytes...)
	}
	return clone
}

func isAllowedStoreDataPath(path string) bool {
	if path == "config/settings_data.json" {
		return true
	}
	if strings.HasPrefix(path, "sections/") && !strings.Contains(strings.TrimPrefix(path, "sections/"), "/") && strings.HasSuffix(path, ".json") {
		return true
	}
	if strings.HasPrefix(path, "locales/") && !strings.Contains(strings.TrimPrefix(path, "locales/"), "/") && strings.HasSuffix(path, ".json") {
		return true
	}
	return strings.HasPrefix(path, "templates/") && strings.HasSuffix(path, ".json")
}

type currentFileRoot struct {
	root       *os.Root
	path       string
	identity   os.FileInfo
	label      string
	beforeRead func()
}

func newCurrentFileRoot(path, label string) (*currentFileRoot, error) {
	abs, err := filepath.Abs(path)
	if err != nil {
		return nil, err
	}
	expected, err := os.Lstat(abs)
	if err != nil {
		return nil, fmt.Errorf("inspect %s: %w", label, err)
	}
	if expected.Mode()&os.ModeSymlink != 0 || !expected.IsDir() {
		return nil, fmt.Errorf("%s must be a non-symlink directory", label)
	}
	root, err := os.OpenRoot(abs)
	if err != nil {
		return nil, fmt.Errorf("open %s: %w", label, err)
	}
	opened, err := root.Stat(".")
	if err != nil {
		root.Close()
		return nil, fmt.Errorf("inspect opened %s: %w", label, err)
	}
	current, err := os.Lstat(abs)
	if err != nil {
		root.Close()
		return nil, fmt.Errorf("reinspect %s: %w", label, err)
	}
	if current.Mode()&os.ModeSymlink != 0 || !current.IsDir() || !os.SameFile(expected, opened) || !os.SameFile(opened, current) {
		root.Close()
		return nil, fmt.Errorf("%s changed during open", label)
	}
	return &currentFileRoot{root: root, path: abs, identity: opened, label: label}, nil
}

func (reader *currentFileRoot) Close() error {
	return reader.root.Close()
}

func (reader *currentFileRoot) Read(relativePath string) (FileSnapshot, bool, error) {
	if err := reader.validateIdentity(); err != nil {
		return FileSnapshot{}, false, err
	}
	localPath := filepath.FromSlash(relativePath)
	expected, exists, err := reader.inspectOptional(localPath)
	if err != nil || !exists {
		return FileSnapshot{}, exists, err
	}
	file, err := reader.root.Open(localPath)
	if err != nil {
		return FileSnapshot{}, false, fmt.Errorf("open %s path %q: %w", reader.label, relativePath, err)
	}
	defer file.Close()
	opened, err := file.Stat()
	if err != nil {
		return FileSnapshot{}, false, fmt.Errorf("inspect opened %s path %q: %w", reader.label, relativePath, err)
	}
	if !opened.Mode().IsRegular() || !os.SameFile(expected, opened) {
		return FileSnapshot{}, false, fmt.Errorf("%s path %q changed during open or is not regular", reader.label, relativePath)
	}
	if reader.beforeRead != nil {
		reader.beforeRead()
	}
	body, err := io.ReadAll(file)
	if err != nil {
		return FileSnapshot{}, false, fmt.Errorf("read %s path %q: %w", reader.label, relativePath, err)
	}
	current, exists, err := reader.inspectOptional(localPath)
	if err != nil || !exists || !os.SameFile(opened, current) {
		if err != nil {
			return FileSnapshot{}, false, err
		}
		return FileSnapshot{}, false, fmt.Errorf("%s path %q changed during read", reader.label, relativePath)
	}
	if err := reader.validateIdentity(); err != nil {
		return FileSnapshot{}, false, err
	}
	return FileSnapshot{Path: filepath.ToSlash(relativePath), SHA256: digestSHA256(body), Bytes: body}, true, nil
}

func (reader *currentFileRoot) validateIdentity() error {
	current, err := os.Lstat(reader.path)
	if err != nil || current.Mode()&os.ModeSymlink != 0 || !current.IsDir() || !os.SameFile(reader.identity, current) {
		return fmt.Errorf("%w: %s", errCurrentRootIdentityChanged, reader.label)
	}
	return nil
}

func (reader *currentFileRoot) inspectOptional(localPath string) (os.FileInfo, bool, error) {
	parts := strings.Split(filepath.ToSlash(localPath), "/")
	current := ""
	parent := "."
	var final os.FileInfo
	for index, part := range parts {
		if part == "" || part == "." || part == ".." {
			return nil, false, fmt.Errorf("%s path is not canonical", reader.label)
		}
		exact, folded, err := inspectExactRootEntry(reader.root, parent, part)
		if err != nil {
			if os.IsNotExist(err) {
				return nil, false, nil
			}
			return nil, false, fmt.Errorf("inspect %s directory %q: %w", reader.label, filepath.ToSlash(parent), err)
		}
		if !exact {
			if folded {
				return nil, false, fmt.Errorf("%s path component %q has non-exact spelling", reader.label, part)
			}
			return nil, false, nil
		}
		current = filepath.Join(current, filepath.FromSlash(part))
		info, err := reader.root.Lstat(current)
		if os.IsNotExist(err) {
			return nil, false, nil
		}
		if err != nil {
			return nil, false, fmt.Errorf("inspect %s path %q: %w", reader.label, filepath.ToSlash(current), err)
		}
		if info.Mode()&os.ModeSymlink != 0 {
			return nil, false, fmt.Errorf("%s path component %q must not be a symlink", reader.label, filepath.ToSlash(current))
		}
		if index < len(parts)-1 && !info.IsDir() {
			return nil, false, fmt.Errorf("%s path component %q must be a directory", reader.label, filepath.ToSlash(current))
		}
		parent = current
		final = info
	}
	if final == nil || !final.Mode().IsRegular() {
		return nil, false, fmt.Errorf("%s path must be a regular file", reader.label)
	}
	return final, true, nil
}
