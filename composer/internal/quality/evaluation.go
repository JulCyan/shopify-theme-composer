package quality

import (
	"fmt"
	"path"
	"reflect"
	"regexp"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/patchregistry"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themefs"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/thememetadata"
)

var (
	governancePatchIDPattern = regexp.MustCompile(`^[a-z0-9]+(?:-[a-z0-9]+)*$`)
	governanceSHA256Pattern  = regexp.MustCompile(`^[a-f0-9]{64}$`)
)

func ValidateDeliverableEvaluation(evaluation overlay.EvaluationReport) error {
	if err := ValidateEvaluationSemantics(evaluation); err != nil {
		return err
	}
	if evaluation.Purpose != overlay.PurposeDeploy {
		return fmt.Errorf("deploy governance requires purpose=deploy, got %q", evaluation.Purpose)
	}
	if evaluation.ReviewIntent != nil {
		return fmt.Errorf("deploy governance forbids review intent")
	}
	if !evaluation.Deliverable || evaluation.MaterializedRootSHA256 == nil ||
		evaluation.MaterializedRootHashAlgorithm != overlay.ThemeTreeHashAlgorithm {
		return fmt.Errorf("deploy governance requires a deliverable materialized %s evaluation", overlay.ThemeTreeHashAlgorithm)
	}
	for _, finding := range evaluation.Findings {
		if finding.Severity == "error" {
			return fmt.Errorf("deploy evaluation contains blocking finding %q", finding.Code)
		}
	}
	for _, patch := range evaluation.Patches {
		if patch.EffectiveState != nil && *patch.EffectiveState == patchregistry.StateInvalid {
			return fmt.Errorf("deploy evaluation contains invalid patch %q", patch.PatchID)
		}
		if patch.DeclaredState == "active" && patch.Applicable &&
			(patch.EffectiveState == nil || *patch.EffectiveState != patchregistry.StateReady) {
			return fmt.Errorf("deploy evaluation contains non-ready applicable patch %q", patch.PatchID)
		}
		if patch.DeclaredState == "active" && patch.Applicable && patch.Selected && !patch.Materialized {
			return fmt.Errorf("deploy evaluation selected applicable patch %q was not materialized", patch.PatchID)
		}
		for _, finding := range patch.Findings {
			if finding.Severity == "error" {
				return fmt.Errorf("deploy evaluation patch %q contains blocking finding %q", patch.PatchID, finding.Code)
			}
		}
	}
	return nil
}

func ValidateEvaluationSemantics(evaluation overlay.EvaluationReport) error {
	if evaluation.GovernanceHashAlgorithm != "composer-governance-json-sha256-v1" || !governanceSHA256Pattern.MatchString(evaluation.ManifestSHA256) || !governanceSHA256Pattern.MatchString(evaluation.RegistrySHA256) || !governanceSHA256Pattern.MatchString(evaluation.RemoteOwnedPolicySHA256) {
		return fmt.Errorf("overlay governance identities are missing or invalid")
	}
	if !safepath.IsSafeSegment(evaluation.ThemeKey) {
		return fmt.Errorf("overlay theme identity is invalid")
	}

	if evaluation.SchemaVersion != 1 && evaluation.SchemaVersion != 2 {
		return fmt.Errorf("overlay evaluation schemaVersion must be 1 or 2")
	}
	if !safepath.IsSafeSegment(evaluation.Store) {
		return fmt.Errorf("overlay evaluation store is unsafe")
	}
	if evaluation.ManifestSchemaVersion != 2 || !governancePatchIDPattern.MatchString(evaluation.ManifestID) {
		return fmt.Errorf("overlay evaluation manifest identity is invalid")
	}
	if evaluation.IncludeMode != "all" && evaluation.IncludeMode != "selected" {
		return fmt.Errorf("overlay evaluation includeMode is invalid")
	}
	if evaluation.RegistrySchemaVersion != evaluation.SchemaVersion {
		return fmt.Errorf("overlay evaluation registrySchemaVersion must match schemaVersion")
	}
	identity := evaluation.ThemeIdentity
	source := evaluation.SourceDir
	if source == "" {
		source = themecontext.LegacySource
	}
	if strings.TrimSpace(identity.Name) == "" || strings.TrimSpace(identity.Author) == "" || strings.TrimSpace(identity.Version) == "" ||
		!themecontext.ValidSource(source) || identity.SourcePath != path.Join(evaluation.ThemeRoot, source, thememetadata.SchemaPath) || !governanceSHA256Pattern.MatchString(identity.SourceSHA256) {
		return fmt.Errorf("overlay evaluation themeIdentity is invalid")
	}
	if evaluation.MaterializedRootHashAlgorithm != overlay.ThemeTreeHashAlgorithm {
		return fmt.Errorf("overlay evaluation root hash algorithm is invalid")
	}
	if evaluation.MaterializedRootSHA256 != nil && !governanceSHA256Pattern.MatchString(*evaluation.MaterializedRootSHA256) {
		return fmt.Errorf("overlay evaluation root SHA-256 is invalid")
	}

	if evaluation.SelectedFiles == nil || evaluation.ExcludedFiles == nil || evaluation.ScopeExcludedFiles == nil ||
		evaluation.Patches == nil || evaluation.Findings == nil {
		return fmt.Errorf("overlay evaluation collection fields must be arrays")
	}
	if err := validateCanonicalPathSet("selectedFiles", evaluation.SelectedFiles); err != nil {
		return err
	}
	if err := validateCanonicalPathSet("excludedFiles", evaluation.ExcludedFiles); err != nil {
		return err
	}
	if err := validateCanonicalPathSet("scopeExcludedFiles", evaluation.ScopeExcludedFiles); err != nil {
		return err
	}
	seenSelection := map[string]string{}
	for _, set := range []struct {
		name  string
		paths []string
	}{{"selectedFiles", evaluation.SelectedFiles}, {"excludedFiles", evaluation.ExcludedFiles}, {"scopeExcludedFiles", evaluation.ScopeExcludedFiles}} {
		for _, candidate := range set.paths {
			if prior, exists := seenSelection[candidate]; exists {
				return fmt.Errorf("overlay evaluation path %q appears in both %s and %s", candidate, prior, set.name)
			}
			seenSelection[candidate] = set.name
		}
	}
	if err := validateFindings("findings", evaluation.Findings); err != nil {
		return err
	}
	seenPatches := map[string]struct{}{}
	payloadOwners := map[string]string{}
	previousPatch := ""
	for index, patch := range evaluation.Patches {
		if !governancePatchIDPattern.MatchString(patch.PatchID) {
			return fmt.Errorf("overlay evaluation patches[%d].patchId is invalid", index)
		}
		if _, exists := seenPatches[patch.PatchID]; exists {
			return fmt.Errorf("overlay evaluation duplicate patch id %q", patch.PatchID)
		}
		if previousPatch != "" && previousPatch >= patch.PatchID {
			return fmt.Errorf("overlay evaluation patches must be sorted by patchId")
		}
		seenPatches[patch.PatchID] = struct{}{}
		previousPatch = patch.PatchID
		if err := validatePatchSemantics(index, patch); err != nil {
			return err
		}
		if evaluation.SchemaVersion == 2 && patch.Placement != patchregistry.PlacementOverlayReplacement && patch.Placement != patchregistry.PlacementDirectSource {
			return fmt.Errorf("overlay evaluation patches[%d].placement is invalid", index)
		}
		if evaluation.SchemaVersion == 1 && patch.Placement != "" {
			return fmt.Errorf("overlay evaluation v1 patches[%d] cannot declare placement", index)
		}
		for payloadPath := range patch.ReviewedPayloadHashes {
			if evaluation.SchemaVersion == 2 && patch.Placement == patchregistry.PlacementDirectSource {
				continue
			}
			if owner, exists := payloadOwners[payloadPath]; exists {
				return fmt.Errorf("overlay evaluation payload %q has duplicate owners %q and %q", payloadPath, owner, patch.PatchID)
			}
			payloadOwners[payloadPath] = patch.PatchID
		}
	}
	for _, patch := range evaluation.Patches {
		if patch.DeclaredState != "active" {
			continue
		}
		if evaluation.SchemaVersion == 2 && patch.Placement == patchregistry.PlacementDirectSource {
			if patch.Selected || patch.Materialized {
				return fmt.Errorf("overlay evaluation direct-src patch %q cannot be selected or materialized by overlay selection", patch.PatchID)
			}
			continue
		}
		selectedCount := 0
		selectionKind := ""
		for payloadPath := range patch.ReviewedPayloadHashes {
			kind, exists := seenSelection[payloadPath]
			if !exists {
				return fmt.Errorf("overlay evaluation active payload %q is absent from manifest selection", payloadPath)
			}
			if selectionKind == "" {
				selectionKind = kind
			} else if selectionKind != kind {
				return fmt.Errorf("overlay evaluation patch %q has partial or mixed selection", patch.PatchID)
			}
			if kind == "selectedFiles" {
				selectedCount++
			}
		}
		selected := selectedCount == len(patch.ReviewedPayloadHashes)
		if patch.Selected != selected {
			return fmt.Errorf("overlay evaluation patch %q selected state does not match payload paths", patch.PatchID)
		}
		if evaluation.Deliverable && evaluation.Purpose == overlay.PurposeDeploy {
			shouldMaterialize := patch.Applicable && patch.Selected && patch.EffectiveState != nil && *patch.EffectiveState == patchregistry.StateReady
			if patch.Materialized != shouldMaterialize {
				return fmt.Errorf("overlay evaluation patch %q materialized state does not match deploy selection", patch.PatchID)
			}
		}
	}
	if evaluation.SchemaVersion == 1 {
		for selectedPath := range seenSelection {
			if _, exists := payloadOwners[selectedPath]; !exists {
				return fmt.Errorf("overlay evaluation manifest path %q has no patch owner", selectedPath)
			}
		}
	}
	if evaluation.ReviewIntent != nil {
		if strings.TrimSpace(*evaluation.ReviewIntent) == "" ||
			(evaluation.Purpose != overlay.PurposeCheck && evaluation.Purpose != overlay.PurposeBuild && evaluation.Purpose != overlay.PurposeDev) || evaluation.Deliverable {
			return fmt.Errorf("overlay evaluation reviewIntent combination is invalid")
		}
	}
	if evaluation.Deliverable {
		if evaluation.ReviewIntent != nil || evaluation.MaterializedRootSHA256 == nil || hasErrorFinding(evaluation.Findings) {
			return fmt.Errorf("deliverable overlay evaluation has invalid top-level state")
		}
	}
	return nil
}

func validatePatchSemantics(index int, patch overlay.PatchEvaluation) error {
	prefix := fmt.Sprintf("overlay evaluation patches[%d]", index)
	if patch.DeclaredState != "active" && patch.DeclaredState != "retired" {
		return fmt.Errorf("%s.declaredState is invalid", prefix)
	}
	if patch.EffectiveState != nil && *patch.EffectiveState != patchregistry.StateReady &&
		*patch.EffectiveState != patchregistry.StateReviewRequired && *patch.EffectiveState != patchregistry.StateInvalid {
		return fmt.Errorf("%s.effectiveState is invalid", prefix)
	}
	for label, values := range map[string]map[string]string{
		"reviewedVendorHashes": patch.ReviewedVendorHashes, "currentVendorHashes": patch.CurrentVendorHashes,
		"reviewedPayloadHashes": patch.ReviewedPayloadHashes, "currentPayloadHashes": patch.CurrentPayloadHashes,
	} {
		if values == nil {
			return fmt.Errorf("%s.%s must be an object", prefix, label)
		}
		if err := validateHashMap(prefix+"."+label, values); err != nil {
			return err
		}
	}
	if len(patch.ReviewedPayloadHashes) == 0 {
		return fmt.Errorf("%s.reviewedPayloadHashes must not be empty", prefix)
	}
	if err := validateFindings(prefix+".findings", patch.Findings); err != nil {
		return err
	}
	hasError := hasErrorFinding(patch.Findings)
	if patch.DeclaredState == "active" {
		if patch.EffectiveState == nil {
			return fmt.Errorf("%s active patch requires effectiveState", prefix)
		}
		switch *patch.EffectiveState {
		case patchregistry.StateReady:
			if len(patch.Findings) != 0 {
				return fmt.Errorf("%s ready patch must not contain findings", prefix)
			}
			if !reflect.DeepEqual(patch.ReviewedVendorHashes, patch.CurrentVendorHashes) ||
				!reflect.DeepEqual(patch.ReviewedPayloadHashes, patch.CurrentPayloadHashes) {
				return fmt.Errorf("%s ready patch reviewed/current hashes must match exactly", prefix)
			}
		case patchregistry.StateReviewRequired:
			if len(patch.Findings) == 0 || hasError {
				return fmt.Errorf("%s review-required patch requires only non-blocking findings", prefix)
			}
			if !sameHashMapKeys(patch.ReviewedPayloadHashes, patch.CurrentPayloadHashes) {
				return fmt.Errorf("%s review-required patch payload key sets must match", prefix)
			}
		case patchregistry.StateInvalid:
			if !hasError {
				return fmt.Errorf("%s invalid patch requires an error finding", prefix)
			}
		}
		if *patch.EffectiveState != patchregistry.StateInvalid && len(patch.CurrentPayloadHashes) == 0 {
			return fmt.Errorf("%s ready or review-required patch requires current payload hashes", prefix)
		}
	} else {
		if patch.Applicable || patch.Materialized {
			return fmt.Errorf("%s retired patch cannot be applicable or materialized", prefix)
		}
		if patch.EffectiveState == nil {
			if patch.Selected || len(patch.CurrentPayloadHashes) != 0 || len(patch.Findings) != 0 {
				return fmt.Errorf("%s historical retired patch contains current state", prefix)
			}
		} else if *patch.EffectiveState != patchregistry.StateInvalid || !hasError {
			return fmt.Errorf("%s retired patch effectiveState must be null or invalid", prefix)
		}
	}
	if patch.EffectiveState != nil && *patch.EffectiveState == patchregistry.StateInvalid && patch.Materialized {
		return fmt.Errorf("%s invalid patch cannot be materialized", prefix)
	}
	if (!patch.Applicable || !patch.Selected) && patch.Materialized {
		return fmt.Errorf("%s non-applicable or unselected patch cannot be materialized", prefix)
	}
	if patch.Materialized {
		if patch.DeclaredState != "active" || patch.EffectiveState == nil ||
			(*patch.EffectiveState != patchregistry.StateReady && *patch.EffectiveState != patchregistry.StateReviewRequired) {
			return fmt.Errorf("%s materialized state is invalid", prefix)
		}
	}
	return nil
}

func sameHashMapKeys(left, right map[string]string) bool {
	if len(left) != len(right) {
		return false
	}
	for key := range left {
		if _, exists := right[key]; !exists {
			return false
		}
	}
	return true
}

func validateCanonicalPathSet(label string, values []string) error {
	previous := ""
	for index, value := range values {
		if !ValidThemePath(value) {
			return fmt.Errorf("overlay evaluation %s[%d] is not a canonical Shopify path", label, index)
		}
		if previous != "" && previous >= value {
			return fmt.Errorf("overlay evaluation %s must be sorted and unique", label)
		}
		previous = value
	}
	return nil
}

func ValidThemePath(value string) bool {
	if value == "" || strings.Contains(value, `\`) || path.IsAbs(value) || path.Clean(value) != value {
		return false
	}
	parts := strings.Split(value, "/")
	if len(parts) < 2 || !themefs.IsAllowedRootDir(parts[0]) {
		return false
	}
	for _, segment := range parts[1:] {
		if !safepath.IsPathSegment(segment) || strings.HasPrefix(segment, ".") {
			return false
		}
	}
	return true
}

func validateHashMap(label string, values map[string]string) error {
	for key, value := range values {
		if !ValidThemePath(key) || !governanceSHA256Pattern.MatchString(value) {
			return fmt.Errorf("%s contains an invalid path or SHA-256", label)
		}
	}
	return nil
}

func validateFindings(label string, findings []patchregistry.Finding) error {
	if findings == nil {
		return fmt.Errorf("%s must be an array", label)
	}
	for index, finding := range findings {
		if (finding.Severity != "warning" && finding.Severity != "error") ||
			strings.TrimSpace(finding.Code) == "" || strings.TrimSpace(finding.Message) == "" {
			return fmt.Errorf("%s[%d] is invalid", label, index)
		}
	}
	return nil
}

func hasErrorFinding(findings []patchregistry.Finding) bool {
	for _, finding := range findings {
		if finding.Severity == "error" {
			return true
		}
	}
	return false
}

// ValidateFrozenEvaluation validates the same canonical frozen deployment
// contract without creating a second runtime transaction for a caller's journal.
func ValidateFrozenEvaluation(evaluation overlay.EvaluationReport, files []overlay.FrozenFile) error {
	if err := ValidateDeliverableEvaluation(evaluation); err != nil {
		return err
	}
	hash, err := overlay.HashThemeFiles(files)
	if err != nil {
		return err
	}
	if evaluation.MaterializedRootSHA256 == nil || hash != *evaluation.MaterializedRootSHA256 {
		return fmt.Errorf("frozen deploy files do not match evaluation")
	}
	return nil
}
