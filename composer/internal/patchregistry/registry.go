package patchregistry

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"reflect"
	"regexp"
	"sort"
	"strings"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
)

var (
	patchIDPattern      = regexp.MustCompile(`^[a-z0-9]+(?:-[a-z0-9]+)*$`)
	themePathPattern    = regexp.MustCompile(`^(assets|blocks|config|layout|locales|sections|snippets|templates)/[A-Za-z0-9_@+-][A-Za-z0-9._@+-]*(/[A-Za-z0-9_@+-][A-Za-z0-9._@+-]*)*$`)
	evidencePathPattern = regexp.MustCompile(`^(?:\.composer/reviews|[A-Za-z0-9_@+-][A-Za-z0-9._@+-]*)/[A-Za-z0-9_@+-][A-Za-z0-9._@+-]*(/[A-Za-z0-9_@+-][A-Za-z0-9._@+-]*)*$`)
	sha256Pattern       = regexp.MustCompile(`^[a-f0-9]{64}$`)
	objectIDPattern     = regexp.MustCompile(`^([0-9a-f]{40}|[0-9a-f]{64})$`)
	reviewedAtPattern   = regexp.MustCompile(`^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z$`)
)

type Registry struct {
	Version int          `json:"version"`
	Patches []PatchEntry `json:"patches"`
}

type PatchEntry struct {
	ID                 string          `json:"id"`
	DeclaredState      string          `json:"declaredState"`
	Placement          string          `json:"placement,omitempty"`
	Scope              StoreScope      `json:"scope"`
	Reason             string          `json:"reason"`
	Risk               string          `json:"risk"`
	Changes            []PatchChange   `json:"changes,omitempty"`
	Payloads           []PayloadReview `json:"payloads"`
	VendorBases        []VendorBase    `json:"vendorBases"`
	UpgradeStrategy    string          `json:"upgradeStrategy,omitempty"`
	ValidationEvidence []EvidenceRef   `json:"validationEvidence"`
	ExitCondition      string          `json:"exitCondition"`
}

const (
	PlacementOverlayReplacement = "overlay-replacement"
	PlacementDirectSource       = "direct-src"
)

type PatchChange struct {
	Path           string      `json:"path"`
	OldVendor      PatchAnchor `json:"oldVendor"`
	CurrentPatched PatchAnchor `json:"currentPatched"`
}

type PatchAnchor struct {
	Locator GitAnchorLocator `json:"locator"`
	SHA256  string           `json:"sha256"`
}

// GitAnchorLocator is the union used by registry v2 anchors. Old vendor
// anchors use git-object fields; current patched anchors use objectId.
type GitAnchorLocator struct {
	Kind     string `json:"kind"`
	Revision string `json:"revision,omitempty"`
	TreePath string `json:"treePath,omitempty"`
	ObjectID string `json:"objectId,omitempty"`
}

type StoreScope struct {
	Stores    []string `json:"stores"`
	AllStores bool     `json:"allStores"`
}

type PayloadReview struct {
	Path           string         `json:"path"`
	Locator        GitBlobLocator `json:"locator"`
	ReviewedSHA256 string         `json:"reviewedSha256"`
}

type VendorBase struct {
	Path           string           `json:"path"`
	Locator        GitObjectLocator `json:"locator"`
	ReviewedSHA256 string           `json:"reviewedSha256"`
}

type GitBlobLocator struct {
	Kind     string `json:"kind"`
	ObjectID string `json:"objectId"`
}

type GitObjectLocator struct {
	Kind     string `json:"kind"`
	Revision string `json:"revision"`
	TreePath string `json:"treePath"`
}

type EvidenceRef struct {
	Path   string `json:"path"`
	SHA256 string `json:"sha256"`
}

type ValidationRef struct {
	Kind     string      `json:"kind"`
	Evidence EvidenceRef `json:"evidence"`
	Result   string      `json:"result"`
}

type PatchReviewEvidence struct {
	SchemaVersion           int                       `json:"schemaVersion"`
	PatchID                 string                    `json:"patchId"`
	Result                  string                    `json:"result"`
	ReviewedVendorHashes    map[string]string         `json:"reviewedVendorHashes"`
	ReviewedPayloadLocators map[string]GitBlobLocator `json:"reviewedPayloadLocators"`
	ReviewedPayloadHashes   map[string]string         `json:"reviewedPayloadHashes"`
	Validations             []ValidationRef           `json:"validations"`
	Reviewer                string                    `json:"reviewer"`
	ReviewedAt              string                    `json:"reviewedAt"`
}

type SelectionSnapshot struct {
	Selected      []string
	Excluded      []string
	ScopeExcluded []string
}

type ValidationOptions struct {
	Context       themecontext.Context
	ManifestScope StoreScope
	Selection     SelectionSnapshot
}

type ValidatedRegistry struct {
	Registry       Registry
	Entries        []PatchEntry
	OwnerByPayload map[string]string
}

func Load(path string) (Registry, error) {
	body, err := readStableRegularFile(path, "patch registry")
	if err != nil {
		return Registry{}, err
	}
	return Parse(body)
}

// Parse validates an in-memory patch registry with the same rules as Load.
func Parse(body []byte) (Registry, error) {
	return parseRegistry(body)
}

func parseRegistry(body []byte) (Registry, error) {
	fields, err := decodeExactObject(body, []string{"version", "patches"})
	if err != nil {
		return Registry{}, fmt.Errorf("parse patch registry: %w", err)
	}
	versionRaw, err := requiredRaw(fields, "version")
	if err != nil {
		return Registry{}, err
	}
	patchesRaw, err := requiredRaw(fields, "patches")
	if err != nil {
		return Registry{}, err
	}
	var version int
	if err := decodeNonNull(versionRaw, &version, "version"); err != nil {
		return Registry{}, err
	}
	if version != 1 && version != 2 {
		return Registry{}, fmt.Errorf("patch registry version must be 1 or 2")
	}
	items, err := decodeRawArray(patchesRaw, "patches")
	if err != nil {
		return Registry{}, err
	}
	patches := make([]PatchEntry, 0, len(items))
	for index, item := range items {
		var patch PatchEntry
		if version == 2 {
			patch, err = parsePatchEntryV2(item)
		} else {
			patch, err = parsePatchEntry(item)
		}
		if err != nil {
			return Registry{}, fmt.Errorf("patches[%d]: %w", index, err)
		}
		patches = append(patches, patch)
	}
	registry := Registry{Version: version, Patches: patches}
	if err := validateGlobalRegistryIdentity(registry); err != nil {
		return Registry{}, err
	}
	return registry, nil
}

func parsePatchEntryV2(raw json.RawMessage) (PatchEntry, error) {
	fields, err := decodeExactObject(raw, []string{
		"id", "declaredState", "placement", "scope", "reason", "risk", "changes",
		"validationEvidence", "exitCondition",
	})
	if err != nil {
		return PatchEntry{}, err
	}
	for _, field := range []string{"id", "declaredState", "placement", "scope", "reason", "risk", "changes", "validationEvidence", "exitCondition"} {
		if _, err := requiredRaw(fields, field); err != nil {
			return PatchEntry{}, err
		}
	}
	var patch PatchEntry
	if err := decodeNonNull(fields["id"], &patch.ID, "id"); err != nil {
		return PatchEntry{}, err
	}
	if !patchIDPattern.MatchString(patch.ID) {
		return PatchEntry{}, fmt.Errorf("id must be kebab-case")
	}
	if err := decodeNonNull(fields["declaredState"], &patch.DeclaredState, "declaredState"); err != nil {
		return PatchEntry{}, err
	}
	if !oneOf(patch.DeclaredState, "active", "retired") {
		return PatchEntry{}, fmt.Errorf("declaredState must be active or retired")
	}
	if err := decodeNonNull(fields["placement"], &patch.Placement, "placement"); err != nil {
		return PatchEntry{}, err
	}
	if !oneOf(patch.Placement, PlacementOverlayReplacement, PlacementDirectSource) {
		return PatchEntry{}, fmt.Errorf("placement must be overlay-replacement or direct-src")
	}
	patch.Scope, err = parseStoreScope(fields["scope"])
	if err != nil {
		return PatchEntry{}, err
	}
	if patch.Placement == PlacementDirectSource && !patch.Scope.AllStores {
		return PatchEntry{}, fmt.Errorf("direct-src patch requires allStores=true")
	}
	if err := decodeNonNull(fields["reason"], &patch.Reason, "reason"); err != nil || strings.TrimSpace(patch.Reason) == "" {
		return PatchEntry{}, fmt.Errorf("reason must contain non-whitespace text")
	}
	if err := decodeNonNull(fields["risk"], &patch.Risk, "risk"); err != nil {
		return PatchEntry{}, err
	}
	if !oneOf(patch.Risk, "low", "medium", "high", "critical") {
		return PatchEntry{}, fmt.Errorf("risk is invalid")
	}
	patch.Changes, err = parsePatchChanges(fields["changes"], patch.Placement)
	if err != nil {
		return PatchEntry{}, err
	}
	for _, change := range patch.Changes {
		patch.VendorBases = append(patch.VendorBases, VendorBase{
			Path:           change.Path,
			Locator:        GitObjectLocator{Kind: change.OldVendor.Locator.Kind, Revision: change.OldVendor.Locator.Revision, TreePath: change.OldVendor.Locator.TreePath},
			ReviewedSHA256: change.OldVendor.SHA256,
		})
		patch.Payloads = append(patch.Payloads, PayloadReview{
			Path:           change.Path,
			Locator:        GitBlobLocator{Kind: change.CurrentPatched.Locator.Kind, ObjectID: change.CurrentPatched.Locator.ObjectID},
			ReviewedSHA256: change.CurrentPatched.SHA256,
		})
	}
	patch.ValidationEvidence, err = parseEvidenceRefs(fields["validationEvidence"], true)
	if err != nil {
		return PatchEntry{}, fmt.Errorf("validationEvidence: %w", err)
	}
	if err := decodeNonNull(fields["exitCondition"], &patch.ExitCondition, "exitCondition"); err != nil || strings.TrimSpace(patch.ExitCondition) == "" {
		return PatchEntry{}, fmt.Errorf("exitCondition must contain non-whitespace text")
	}
	return patch, nil
}

func parsePatchChanges(raw json.RawMessage, placement string) ([]PatchChange, error) {
	items, err := decodeRawArray(raw, "changes")
	if err != nil {
		return nil, err
	}
	if len(items) == 0 {
		return nil, fmt.Errorf("changes must contain at least one item")
	}
	changes := make([]PatchChange, 0, len(items))
	seen := map[string]struct{}{}
	for index, item := range items {
		fields, err := decodeExactObject(item, []string{"path", "oldVendor", "currentPatched"})
		if err != nil {
			return nil, fmt.Errorf("changes[%d]: %w", index, err)
		}
		for _, field := range []string{"path", "oldVendor", "currentPatched"} {
			if _, err := requiredRaw(fields, field); err != nil {
				return nil, fmt.Errorf("changes[%d]: %w", index, err)
			}
		}
		var change PatchChange
		if err := decodeNonNull(fields["path"], &change.Path, "path"); err != nil {
			return nil, err
		}
		if err := validateThemePath(change.Path); err != nil {
			return nil, err
		}
		if _, duplicate := seen[change.Path]; duplicate {
			return nil, fmt.Errorf("duplicate change path %q", change.Path)
		}
		seen[change.Path] = struct{}{}
		if placement == PlacementDirectSource && !directSourcePathAllowed(change.Path) {
			return nil, fmt.Errorf("direct-src path %q must be comment-capable text", change.Path)
		}
		change.OldVendor, err = parsePatchAnchor(fields["oldVendor"], true, change.Path)
		if err != nil {
			return nil, fmt.Errorf("changes[%d].oldVendor: %w", index, err)
		}
		change.CurrentPatched, err = parsePatchAnchor(fields["currentPatched"], false, change.Path)
		if err != nil {
			return nil, fmt.Errorf("changes[%d].currentPatched: %w", index, err)
		}
		changes = append(changes, change)
	}
	return changes, nil
}

func parsePatchAnchor(raw json.RawMessage, vendor bool, path string) (PatchAnchor, error) {
	fields, err := decodeExactObject(raw, []string{"locator", "sha256"})
	if err != nil {
		return PatchAnchor{}, err
	}
	for _, field := range []string{"locator", "sha256"} {
		if _, err := requiredRaw(fields, field); err != nil {
			return PatchAnchor{}, err
		}
	}
	var anchor PatchAnchor
	if err := decodeNonNull(fields["sha256"], &anchor.SHA256, "sha256"); err != nil || !sha256Pattern.MatchString(anchor.SHA256) {
		return PatchAnchor{}, fmt.Errorf("sha256 must be a lowercase SHA-256")
	}
	if vendor {
		locator, err := parseObjectLocator(fields["locator"])
		if err != nil {
			return PatchAnchor{}, err
		}
		if !strings.HasSuffix(locator.TreePath, "/"+path) {
			return PatchAnchor{}, fmt.Errorf("vendor locator treePath must match change path")
		}
		anchor.Locator = GitAnchorLocator{Kind: locator.Kind, Revision: locator.Revision, TreePath: locator.TreePath}
	} else {
		locator, err := parseBlobLocator(fields["locator"])
		if err != nil {
			return PatchAnchor{}, err
		}
		anchor.Locator = GitAnchorLocator{Kind: locator.Kind, ObjectID: locator.ObjectID}
	}
	return anchor, nil
}

func directSourcePathAllowed(path string) bool {
	extension := filepath.Ext(path)
	return extension == ".liquid" || extension == ".js" || extension == ".css" || extension == ".scss"
}

func Validate(registry Registry, options ValidationOptions) (ValidatedRegistry, error) {
	normalized, err := cloneRegistry(registry)
	if err != nil {
		return ValidatedRegistry{}, fmt.Errorf("validate patch registry structure: %w", err)
	}
	if err := validateStoreScope(options.ManifestScope, "manifest"); err != nil {
		return ValidatedRegistry{}, err
	}
	if err := options.Context.Validate(); err != nil {
		return ValidatedRegistry{}, err
	}
	projectRoot, overlayRoot, err := validateRoots(options.Context.ThemeRoot, options.Context.OverlayRoot())
	if err != nil {
		return ValidatedRegistry{}, err
	}
	evidence, err := newEvidenceReader(projectRoot, options.Context.SourceDir)
	if err != nil {
		return ValidatedRegistry{}, err
	}
	defer evidence.Close()

	patchIDs := make(map[string]struct{}, len(normalized.Patches))
	for _, patch := range normalized.Patches {
		if _, duplicate := patchIDs[patch.ID]; duplicate {
			return ValidatedRegistry{}, fmt.Errorf("duplicate patch id %q", patch.ID)
		}
		patchIDs[patch.ID] = struct{}{}
	}

	owners := map[string]string{}
	for _, patch := range normalized.Patches {
		for _, payload := range patch.Payloads {
			if owner, duplicate := owners[payload.Path]; duplicate {
				return ValidatedRegistry{}, fmt.Errorf("duplicate owner for payload %q: %s and %s", payload.Path, owner, patch.ID)
			}
			owners[payload.Path] = patch.ID
		}
	}

	selected := stringSet(options.Selection.Selected)
	for _, patch := range normalized.Patches {
		if err := validateScopeSubset(patch, options.ManifestScope); err != nil {
			return ValidatedRegistry{}, err
		}
		if err := validatePatchRelationships(patch); err != nil {
			return ValidatedRegistry{}, err
		}
		selectedCount := 0
		for _, payload := range patch.Payloads {
			if _, ok := selected[payload.Path]; ok {
				selectedCount++
			}
		}
		if selectedCount > 0 && selectedCount < len(patch.Payloads) {
			return ValidatedRegistry{}, fmt.Errorf("patch %q has partial selection", patch.ID)
		}
		if patch.DeclaredState == "retired" {
			if selectedCount > 0 {
				return ValidatedRegistry{}, fmt.Errorf("retired patch %q must not be selected", patch.ID)
			}
			for _, payload := range patch.Payloads {
				path := filepath.Join(overlayRoot, filepath.FromSlash(payload.Path))
				if _, err := os.Lstat(path); err == nil {
					return ValidatedRegistry{}, fmt.Errorf("retired payload residue %q for patch %q", payload.Path, patch.ID)
				} else if !os.IsNotExist(err) {
					return ValidatedRegistry{}, fmt.Errorf("inspect retired payload %q: %w", payload.Path, err)
				}
			}
		}
		if err := validatePatchEvidence(evidence, patch); err != nil {
			return ValidatedRegistry{}, err
		}
	}

	registrySnapshot, err := cloneRegistry(normalized)
	if err != nil {
		return ValidatedRegistry{}, fmt.Errorf("snapshot validated registry: %w", err)
	}
	entriesSnapshot, err := cloneRegistry(normalized)
	if err != nil {
		return ValidatedRegistry{}, fmt.Errorf("snapshot validated entries: %w", err)
	}
	ownerSnapshot := make(map[string]string, len(owners))
	for path, owner := range owners {
		ownerSnapshot[path] = owner
	}
	return ValidatedRegistry{Registry: registrySnapshot, Entries: entriesSnapshot.Patches, OwnerByPayload: ownerSnapshot}, nil
}

func cloneRegistry(registry Registry) (Registry, error) {
	body, err := json.Marshal(registry)
	if err != nil {
		return Registry{}, err
	}
	return parseRegistry(body)
}

func (registry Registry) MarshalJSON() ([]byte, error) {
	if registry.Version == 2 {
		type patchEntryV2Wire struct {
			ID                 string        `json:"id"`
			DeclaredState      string        `json:"declaredState"`
			Placement          string        `json:"placement"`
			Scope              StoreScope    `json:"scope"`
			Reason             string        `json:"reason"`
			Risk               string        `json:"risk"`
			Changes            []PatchChange `json:"changes"`
			ValidationEvidence []EvidenceRef `json:"validationEvidence"`
			ExitCondition      string        `json:"exitCondition"`
		}
		wire := struct {
			Version int                `json:"version"`
			Patches []patchEntryV2Wire `json:"patches"`
		}{Version: 2, Patches: make([]patchEntryV2Wire, len(registry.Patches))}
		for index, patch := range registry.Patches {
			wire.Patches[index] = patchEntryV2Wire{
				ID: patch.ID, DeclaredState: patch.DeclaredState, Placement: patch.Placement,
				Scope: patch.Scope, Reason: patch.Reason, Risk: patch.Risk, Changes: patch.Changes,
				ValidationEvidence: patch.ValidationEvidence, ExitCondition: patch.ExitCondition,
			}
		}
		body, err := json.Marshal(wire)
		if err != nil {
			return nil, err
		}
		return body, nil
	}
	type registryWire Registry
	body, err := json.Marshal(registryWire(registry))
	if err != nil {
		return nil, err
	}
	return body, nil
}

func parsePatchEntry(raw json.RawMessage) (PatchEntry, error) {
	fields, err := decodeExactObject(raw, []string{
		"id", "declaredState", "scope", "reason", "risk", "payloads", "vendorBases",
		"upgradeStrategy", "validationEvidence", "exitCondition",
	})
	if err != nil {
		return PatchEntry{}, err
	}
	required := []string{"id", "declaredState", "scope", "reason", "risk", "payloads", "vendorBases", "upgradeStrategy", "validationEvidence", "exitCondition"}
	for _, field := range required {
		if _, err := requiredRaw(fields, field); err != nil {
			return PatchEntry{}, err
		}
	}

	var patch PatchEntry
	if err := decodeNonNull(fields["id"], &patch.ID, "id"); err != nil {
		return PatchEntry{}, err
	}
	if !patchIDPattern.MatchString(patch.ID) {
		return PatchEntry{}, fmt.Errorf("id must be kebab-case")
	}
	if err := decodeNonNull(fields["declaredState"], &patch.DeclaredState, "declaredState"); err != nil {
		return PatchEntry{}, err
	}
	if patch.DeclaredState != "active" && patch.DeclaredState != "retired" {
		return PatchEntry{}, fmt.Errorf("declaredState must be active or retired")
	}
	patch.Scope, err = parseStoreScope(fields["scope"])
	if err != nil {
		return PatchEntry{}, err
	}
	if err := decodeNonNull(fields["reason"], &patch.Reason, "reason"); err != nil {
		return PatchEntry{}, err
	}
	if strings.TrimSpace(patch.Reason) == "" {
		return PatchEntry{}, fmt.Errorf("reason must contain non-whitespace text")
	}
	if err := decodeNonNull(fields["risk"], &patch.Risk, "risk"); err != nil {
		return PatchEntry{}, err
	}
	if !oneOf(patch.Risk, "low", "medium", "high", "critical") {
		return PatchEntry{}, fmt.Errorf("risk is invalid")
	}
	patch.Payloads, err = parsePayloads(fields["payloads"])
	if err != nil {
		return PatchEntry{}, err
	}
	patch.VendorBases, err = parseVendorBases(fields["vendorBases"])
	if err != nil {
		return PatchEntry{}, err
	}
	if err := decodeNonNull(fields["upgradeStrategy"], &patch.UpgradeStrategy, "upgradeStrategy"); err != nil {
		return PatchEntry{}, err
	}
	if !oneOf(patch.UpgradeStrategy, "three-way-rebase", "replace-after-review", "additive-review") {
		return PatchEntry{}, fmt.Errorf("upgradeStrategy is invalid")
	}
	patch.ValidationEvidence, err = parseEvidenceRefs(fields["validationEvidence"], true)
	if err != nil {
		return PatchEntry{}, fmt.Errorf("validationEvidence: %w", err)
	}
	if err := decodeNonNull(fields["exitCondition"], &patch.ExitCondition, "exitCondition"); err != nil {
		return PatchEntry{}, err
	}
	if strings.TrimSpace(patch.ExitCondition) == "" {
		return PatchEntry{}, fmt.Errorf("exitCondition must contain non-whitespace text")
	}
	return patch, nil
}

func parseStoreScope(raw json.RawMessage) (StoreScope, error) {
	fields, err := decodeExactObject(raw, []string{"stores", "allStores"})
	if err != nil {
		return StoreScope{}, fmt.Errorf("scope: %w", err)
	}
	storesRaw, err := requiredRaw(fields, "stores")
	if err != nil {
		return StoreScope{}, fmt.Errorf("scope: %w", err)
	}
	allRaw, err := requiredRaw(fields, "allStores")
	if err != nil {
		return StoreScope{}, fmt.Errorf("scope: %w", err)
	}
	var stores []string
	if err := decodeNonNull(storesRaw, &stores, "stores"); err != nil {
		return StoreScope{}, fmt.Errorf("scope: %w", err)
	}
	var allStores bool
	if err := decodeNonNull(allRaw, &allStores, "allStores"); err != nil {
		return StoreScope{}, fmt.Errorf("scope: %w", err)
	}
	scope := StoreScope{Stores: stores, AllStores: allStores}
	if err := validateStoreScope(scope, "patch"); err != nil {
		return StoreScope{}, err
	}
	return scope, nil
}

func validateStoreScope(scope StoreScope, label string) error {
	if scope.AllStores && len(scope.Stores) != 0 {
		return fmt.Errorf("%s scope is ambiguous", label)
	}
	if !scope.AllStores && len(scope.Stores) == 0 {
		return fmt.Errorf("%s scope requires stores", label)
	}
	seen := map[string]struct{}{}
	for _, store := range scope.Stores {
		if store == "" {
			return fmt.Errorf("%s scope contains empty store", label)
		}
		if _, duplicate := seen[store]; duplicate {
			return fmt.Errorf("%s scope contains duplicate store %q", label, store)
		}
		seen[store] = struct{}{}
	}
	return nil
}

func parsePayloads(raw json.RawMessage) ([]PayloadReview, error) {
	items, err := decodeRawArray(raw, "payloads")
	if err != nil {
		return nil, err
	}
	if len(items) == 0 {
		return nil, fmt.Errorf("payloads must contain at least one item")
	}
	payloads := make([]PayloadReview, 0, len(items))
	for index, item := range items {
		fields, err := decodeExactObject(item, []string{"path", "locator", "reviewedSha256"})
		if err != nil {
			return nil, fmt.Errorf("payloads[%d]: %w", index, err)
		}
		for _, field := range []string{"path", "locator", "reviewedSha256"} {
			if _, err := requiredRaw(fields, field); err != nil {
				return nil, fmt.Errorf("payloads[%d]: %w", index, err)
			}
		}
		var payload PayloadReview
		if err := decodeNonNull(fields["path"], &payload.Path, "path"); err != nil {
			return nil, err
		}
		if err := validateThemePath(payload.Path); err != nil {
			return nil, err
		}
		payload.Locator, err = parseBlobLocator(fields["locator"])
		if err != nil {
			return nil, err
		}
		if err := decodeNonNull(fields["reviewedSha256"], &payload.ReviewedSHA256, "reviewedSha256"); err != nil {
			return nil, err
		}
		if !sha256Pattern.MatchString(payload.ReviewedSHA256) {
			return nil, fmt.Errorf("reviewedSha256 must be a lowercase SHA-256")
		}
		payloads = append(payloads, payload)
	}
	return payloads, nil
}

func parseVendorBases(raw json.RawMessage) ([]VendorBase, error) {
	items, err := decodeRawArray(raw, "vendorBases")
	if err != nil {
		return nil, err
	}
	bases := make([]VendorBase, 0, len(items))
	for index, item := range items {
		fields, err := decodeExactObject(item, []string{"path", "locator", "reviewedSha256"})
		if err != nil {
			return nil, fmt.Errorf("vendorBases[%d]: %w", index, err)
		}
		for _, field := range []string{"path", "locator", "reviewedSha256"} {
			if _, err := requiredRaw(fields, field); err != nil {
				return nil, fmt.Errorf("vendorBases[%d]: %w", index, err)
			}
		}
		var base VendorBase
		if err := decodeNonNull(fields["path"], &base.Path, "path"); err != nil {
			return nil, err
		}
		if err := validateThemePath(base.Path); err != nil {
			return nil, err
		}
		base.Locator, err = parseObjectLocator(fields["locator"])
		if err != nil {
			return nil, err
		}
		if err := decodeNonNull(fields["reviewedSha256"], &base.ReviewedSHA256, "reviewedSha256"); err != nil {
			return nil, err
		}
		if !sha256Pattern.MatchString(base.ReviewedSHA256) {
			return nil, fmt.Errorf("reviewedSha256 must be a lowercase SHA-256")
		}
		bases = append(bases, base)
	}
	return bases, nil
}

func parseBlobLocator(raw json.RawMessage) (GitBlobLocator, error) {
	fields, err := decodeExactObject(raw, []string{"kind", "objectId"})
	if err != nil {
		return GitBlobLocator{}, fmt.Errorf("payload locator: %w", err)
	}
	for _, field := range []string{"kind", "objectId"} {
		if _, err := requiredRaw(fields, field); err != nil {
			return GitBlobLocator{}, fmt.Errorf("payload locator: %w", err)
		}
	}
	var locator GitBlobLocator
	if err := decodeNonNull(fields["kind"], &locator.Kind, "kind"); err != nil {
		return GitBlobLocator{}, err
	}
	if err := decodeNonNull(fields["objectId"], &locator.ObjectID, "objectId"); err != nil {
		return GitBlobLocator{}, err
	}
	if locator.Kind != "git-blob" {
		return GitBlobLocator{}, fmt.Errorf("payload locator kind must be git-blob")
	}
	if !objectIDPattern.MatchString(locator.ObjectID) {
		return GitBlobLocator{}, fmt.Errorf("payload locator objectId must be a full Git object id")
	}
	return locator, nil
}

func parseObjectLocator(raw json.RawMessage) (GitObjectLocator, error) {
	fields, err := decodeExactObject(raw, []string{"kind", "revision", "treePath"})
	if err != nil {
		return GitObjectLocator{}, fmt.Errorf("vendor locator: %w", err)
	}
	for _, field := range []string{"kind", "revision", "treePath"} {
		if _, err := requiredRaw(fields, field); err != nil {
			return GitObjectLocator{}, fmt.Errorf("vendor locator: %w", err)
		}
	}
	var locator GitObjectLocator
	if err := decodeNonNull(fields["kind"], &locator.Kind, "kind"); err != nil {
		return GitObjectLocator{}, err
	}
	if err := decodeNonNull(fields["revision"], &locator.Revision, "revision"); err != nil {
		return GitObjectLocator{}, err
	}
	if err := decodeNonNull(fields["treePath"], &locator.TreePath, "treePath"); err != nil {
		return GitObjectLocator{}, err
	}
	if locator.Kind != "git-object" {
		return GitObjectLocator{}, fmt.Errorf("vendor locator kind must be git-object")
	}
	if !objectIDPattern.MatchString(locator.Revision) {
		return GitObjectLocator{}, fmt.Errorf("vendor locator revision must be a full Git object id")
	}
	if validateVendorTreePath(locator.TreePath) != nil {
		return GitObjectLocator{}, fmt.Errorf("vendor locator treePath must be a canonical theme source path")
	}
	return locator, nil
}

func parseEvidenceRefs(raw json.RawMessage, requireNonEmpty bool) ([]EvidenceRef, error) {
	items, err := decodeRawArray(raw, "evidence refs")
	if err != nil {
		return nil, err
	}
	if requireNonEmpty && len(items) == 0 {
		return nil, fmt.Errorf("must contain at least one evidence ref")
	}
	refs := make([]EvidenceRef, 0, len(items))
	seenItems := map[string]struct{}{}
	seenPaths := map[string]struct{}{}
	for index, item := range items {
		ref, err := parseEvidenceRef(item)
		if err != nil {
			return nil, fmt.Errorf("evidence[%d]: %w", index, err)
		}
		key := ref.Path + "\x00" + ref.SHA256
		if _, duplicate := seenItems[key]; duplicate {
			return nil, fmt.Errorf("duplicate evidence ref %q", ref.Path)
		}
		if _, duplicate := seenPaths[ref.Path]; duplicate {
			return nil, fmt.Errorf("duplicate evidence path %q", ref.Path)
		}
		seenItems[key] = struct{}{}
		seenPaths[ref.Path] = struct{}{}
		refs = append(refs, ref)
	}
	return refs, nil
}

func parseEvidenceRef(raw json.RawMessage) (EvidenceRef, error) {
	fields, err := decodeExactObject(raw, []string{"path", "sha256"})
	if err != nil {
		return EvidenceRef{}, err
	}
	for _, field := range []string{"path", "sha256"} {
		if _, err := requiredRaw(fields, field); err != nil {
			return EvidenceRef{}, err
		}
	}
	var ref EvidenceRef
	if err := decodeNonNull(fields["path"], &ref.Path, "path"); err != nil {
		return EvidenceRef{}, err
	}
	if err := decodeNonNull(fields["sha256"], &ref.SHA256, "sha256"); err != nil {
		return EvidenceRef{}, err
	}
	if !validEvidencePath(ref.Path) {
		return EvidenceRef{}, fmt.Errorf("evidence path %q must be a canonical theme-relative review path", ref.Path)
	}
	if !sha256Pattern.MatchString(ref.SHA256) {
		return EvidenceRef{}, fmt.Errorf("evidence sha256 must be a lowercase SHA-256")
	}
	return ref, nil
}

// ParseReviewEvidence parses the same governed evidence wire format used during evaluation.
func ParseReviewEvidence(body []byte) (PatchReviewEvidence, error) {
	return parsePatchReviewEvidence(body)
}

func parsePatchReviewEvidence(body []byte) (PatchReviewEvidence, error) {
	fields, err := decodeExactObject(body, []string{
		"schemaVersion", "patchId", "result", "reviewedVendorHashes", "reviewedPayloadLocators",
		"reviewedPayloadHashes", "validations", "reviewer", "reviewedAt",
	})
	if err != nil {
		return PatchReviewEvidence{}, err
	}
	for _, field := range []string{"schemaVersion", "patchId", "result", "reviewedVendorHashes", "reviewedPayloadLocators", "reviewedPayloadHashes", "validations", "reviewer", "reviewedAt"} {
		if _, err := requiredRaw(fields, field); err != nil {
			return PatchReviewEvidence{}, err
		}
	}
	var evidence PatchReviewEvidence
	if err := decodeNonNull(fields["schemaVersion"], &evidence.SchemaVersion, "schemaVersion"); err != nil {
		return PatchReviewEvidence{}, err
	}
	if evidence.SchemaVersion != 1 && evidence.SchemaVersion != 2 {
		return PatchReviewEvidence{}, fmt.Errorf("schemaVersion must be 1 or 2")
	}
	if err := decodeNonNull(fields["patchId"], &evidence.PatchID, "patchId"); err != nil {
		return PatchReviewEvidence{}, err
	}
	if !patchIDPattern.MatchString(evidence.PatchID) {
		return PatchReviewEvidence{}, fmt.Errorf("patchId must be kebab-case")
	}
	if err := decodeNonNull(fields["result"], &evidence.Result, "result"); err != nil {
		return PatchReviewEvidence{}, err
	}
	if evidence.Result != "approved" {
		return PatchReviewEvidence{}, fmt.Errorf("review result must be approved")
	}
	evidence.ReviewedVendorHashes, err = parseHashMap(fields["reviewedVendorHashes"], false)
	if err != nil {
		return PatchReviewEvidence{}, err
	}
	evidence.ReviewedPayloadLocators, err = parseLocatorMap(fields["reviewedPayloadLocators"])
	if err != nil {
		return PatchReviewEvidence{}, err
	}
	evidence.ReviewedPayloadHashes, err = parseHashMap(fields["reviewedPayloadHashes"], true)
	if err != nil {
		return PatchReviewEvidence{}, err
	}
	evidence.Validations, err = parseValidations(fields["validations"])
	if err != nil {
		return PatchReviewEvidence{}, err
	}
	if err := decodeNonNull(fields["reviewer"], &evidence.Reviewer, "reviewer"); err != nil {
		return PatchReviewEvidence{}, err
	}
	if strings.TrimSpace(evidence.Reviewer) == "" {
		return PatchReviewEvidence{}, fmt.Errorf("reviewer must contain non-whitespace text")
	}
	if err := decodeNonNull(fields["reviewedAt"], &evidence.ReviewedAt, "reviewedAt"); err != nil {
		return PatchReviewEvidence{}, err
	}
	if !reviewedAtPattern.MatchString(evidence.ReviewedAt) {
		return PatchReviewEvidence{}, fmt.Errorf("reviewedAt must be strict UTC RFC3339 seconds")
	}
	parsed, err := time.Parse("2006-01-02T15:04:05Z", evidence.ReviewedAt)
	if err != nil || parsed.UTC().Format("2006-01-02T15:04:05Z") != evidence.ReviewedAt {
		return PatchReviewEvidence{}, fmt.Errorf("reviewedAt is not a valid UTC calendar timestamp")
	}
	return evidence, nil
}

func parseHashMap(raw json.RawMessage, requireNonEmpty bool) (map[string]string, error) {
	fields, err := decodeExactObject(raw, nil)
	if err != nil {
		return nil, err
	}
	if requireNonEmpty && len(fields) == 0 {
		return nil, fmt.Errorf("reviewed payload hash map must not be empty")
	}
	result := make(map[string]string, len(fields))
	for _, path := range sortedRawKeys(fields) {
		value := fields[path]
		if err := validateThemePath(path); err != nil {
			return nil, err
		}
		var hash string
		if err := decodeNonNull(value, &hash, path); err != nil {
			return nil, err
		}
		if !sha256Pattern.MatchString(hash) {
			return nil, fmt.Errorf("hash for %q must be a lowercase SHA-256", path)
		}
		result[path] = hash
	}
	return result, nil
}

func parseLocatorMap(raw json.RawMessage) (map[string]GitBlobLocator, error) {
	fields, err := decodeExactObject(raw, nil)
	if err != nil {
		return nil, err
	}
	if len(fields) == 0 {
		return nil, fmt.Errorf("reviewed payload locator map must not be empty")
	}
	result := make(map[string]GitBlobLocator, len(fields))
	for _, path := range sortedRawKeys(fields) {
		value := fields[path]
		if err := validateThemePath(path); err != nil {
			return nil, err
		}
		locator, err := parseBlobLocator(value)
		if err != nil {
			return nil, fmt.Errorf("locator for %q: %w", path, err)
		}
		result[path] = locator
	}
	return result, nil
}

func parseValidations(raw json.RawMessage) ([]ValidationRef, error) {
	items, err := decodeRawArray(raw, "validations")
	if err != nil {
		return nil, err
	}
	if len(items) == 0 {
		return nil, fmt.Errorf("validations must not be empty")
	}
	validations := make([]ValidationRef, 0, len(items))
	for index, item := range items {
		fields, err := decodeExactObject(item, []string{"kind", "evidence", "result"})
		if err != nil {
			return nil, fmt.Errorf("validations[%d]: %w", index, err)
		}
		for _, field := range []string{"kind", "evidence", "result"} {
			if _, err := requiredRaw(fields, field); err != nil {
				return nil, err
			}
		}
		var validation ValidationRef
		if err := decodeNonNull(fields["kind"], &validation.Kind, "kind"); err != nil {
			return nil, err
		}
		if !oneOf(validation.Kind, "test", "theme-check", "behavior-smoke", "design-review", "readback", "other") {
			return nil, fmt.Errorf("validation kind is invalid")
		}
		validation.Evidence, err = parseEvidenceRef(fields["evidence"])
		if err != nil {
			return nil, err
		}
		if err := decodeNonNull(fields["result"], &validation.Result, "result"); err != nil {
			return nil, err
		}
		if validation.Result != "pass" {
			return nil, fmt.Errorf("validation result must be pass")
		}
		validations = append(validations, validation)
	}
	return validations, nil
}

func validateRoots(projectRoot, overlayRoot string) (string, string, error) {
	projectAbs, err := filepath.Abs(projectRoot)
	if err != nil {
		return "", "", err
	}
	projectInfo, err := os.Lstat(projectAbs)
	if err != nil {
		return "", "", fmt.Errorf("inspect project root: %w", err)
	}
	if projectInfo.Mode()&os.ModeSymlink != 0 || !projectInfo.IsDir() {
		return "", "", fmt.Errorf("project root must be a non-symlink directory")
	}
	overlayAbs, err := filepath.Abs(overlayRoot)
	if err != nil {
		return "", "", err
	}
	if !safepath.IsSubpath(projectAbs, overlayAbs) {
		return "", "", fmt.Errorf("overlay root must stay inside project root")
	}
	if err := safepath.RejectSymlinksBelow(projectAbs, overlayAbs, "overlay root"); err != nil {
		return "", "", err
	}
	overlayInfo, err := os.Lstat(overlayAbs)
	if err != nil {
		return "", "", fmt.Errorf("inspect overlay root: %w", err)
	}
	if overlayInfo.Mode()&os.ModeSymlink != 0 || !overlayInfo.IsDir() {
		return "", "", fmt.Errorf("overlay root must be a non-symlink directory")
	}
	projectCanonical, err := safepath.CanonicalAbs(projectAbs)
	if err != nil {
		return "", "", err
	}
	overlayCanonical, err := safepath.CanonicalAbs(overlayAbs)
	if err != nil {
		return "", "", err
	}
	if !safepath.IsSubpath(projectCanonical, overlayCanonical) {
		return "", "", fmt.Errorf("overlay root escapes canonical project root")
	}
	return projectAbs, overlayAbs, nil
}

func validateScopeSubset(patch PatchEntry, manifest StoreScope) error {
	if manifest.AllStores {
		return nil
	}
	if patch.Scope.AllStores {
		return fmt.Errorf("patch %q all-store scope exceeds manifest scope", patch.ID)
	}
	allowed := stringSet(manifest.Stores)
	for _, store := range patch.Scope.Stores {
		if _, ok := allowed[store]; !ok {
			return fmt.Errorf("patch %q store %q is outside manifest scope", patch.ID, store)
		}
	}
	return nil
}

func validatePatchRelationships(patch PatchEntry) error {
	payloadPaths := map[string]struct{}{}
	for _, payload := range patch.Payloads {
		if _, duplicate := payloadPaths[payload.Path]; duplicate {
			return fmt.Errorf("patch %q has duplicate payload path %q", patch.ID, payload.Path)
		}
		payloadPaths[payload.Path] = struct{}{}
	}
	basePaths := map[string]struct{}{}
	for _, base := range patch.VendorBases {
		if _, duplicate := basePaths[base.Path]; duplicate {
			return fmt.Errorf("patch %q has duplicate vendor base %q", patch.ID, base.Path)
		}
		if _, ok := payloadPaths[base.Path]; !ok {
			return fmt.Errorf("patch %q has orphan vendor base %q", patch.ID, base.Path)
		}
		basePaths[base.Path] = struct{}{}
	}
	if patch.UpgradeStrategy != "additive-review" {
		for _, payload := range patch.Payloads {
			if _, ok := basePaths[payload.Path]; !ok {
				return fmt.Errorf("replacement patch %q lacks vendor base for %q", patch.ID, payload.Path)
			}
		}
	}
	return nil
}

func validatePatchEvidence(reader *evidenceReader, patch PatchEntry) error {
	issues := inspectPatchEvidence(reader, patch)
	if len(issues) > 0 {
		return issues[0].Err
	}
	return nil
}

type patchEvidenceIssue struct {
	Code string
	Path string
	Err  error
}

func inspectPatchEvidence(reader *evidenceReader, patch PatchEntry) []patchEvidenceIssue {
	wantVendor := map[string]string{}
	for _, base := range patch.VendorBases {
		wantVendor[base.Path] = base.ReviewedSHA256
	}
	wantPayloadLocators := map[string]GitBlobLocator{}
	wantPayloadHashes := map[string]string{}
	for _, payload := range patch.Payloads {
		wantPayloadLocators[payload.Path] = payload.Locator
		wantPayloadHashes[payload.Path] = payload.ReviewedSHA256
	}
	issues := []patchEvidenceIssue{}
	for _, ref := range patch.ValidationEvidence {
		body, err := reader.Read(ref.Path)
		if err != nil {
			code := FindingReviewEvidenceInvalid
			if errors.Is(err, os.ErrNotExist) {
				code = FindingReviewEvidenceMissing
			}
			issues = append(issues, patchEvidenceIssue{Code: code, Path: ref.Path, Err: fmt.Errorf("patch %q evidence %q: %w", patch.ID, ref.Path, err)})
			continue
		}
		if actual := digestSHA256(body); actual != ref.SHA256 {
			issues = append(issues, patchEvidenceIssue{Code: FindingReviewEvidenceInvalid, Path: ref.Path, Err: fmt.Errorf("patch %q evidence SHA-256 mismatch for %q", patch.ID, ref.Path)})
			continue
		}
		evidence, err := parsePatchReviewEvidence(body)
		if err != nil {
			issues = append(issues, patchEvidenceIssue{Code: FindingReviewEvidenceInvalid, Path: ref.Path, Err: fmt.Errorf("patch %q review evidence %q: %w", patch.ID, ref.Path, err)})
			continue
		}
		expectedEvidenceVersion := 1
		if patch.Placement != "" {
			expectedEvidenceVersion = 2
		}
		if evidence.SchemaVersion != expectedEvidenceVersion {
			issues = append(issues, patchEvidenceIssue{Code: FindingReviewEvidenceInvalid, Path: ref.Path, Err: fmt.Errorf("patch %q registry/review evidence version mismatch", patch.ID)})
		}
		if evidence.PatchID != patch.ID {
			issues = append(issues, patchEvidenceIssue{Code: FindingReviewEvidenceInvalid, Path: ref.Path, Err: fmt.Errorf("patch id mismatch in review evidence %q", ref.Path)})
		}
		if !reflect.DeepEqual(evidence.ReviewedVendorHashes, wantVendor) {
			issues = append(issues, patchEvidenceIssue{Code: FindingReviewEvidenceInvalid, Path: ref.Path, Err: fmt.Errorf("reviewed vendor hash map mismatch for patch %q", patch.ID)})
		}
		if !reflect.DeepEqual(evidence.ReviewedPayloadLocators, wantPayloadLocators) {
			issues = append(issues, patchEvidenceIssue{Code: FindingReviewEvidenceInvalid, Path: ref.Path, Err: fmt.Errorf("reviewed payload locator map mismatch for patch %q", patch.ID)})
		}
		if !reflect.DeepEqual(evidence.ReviewedPayloadHashes, wantPayloadHashes) {
			issues = append(issues, patchEvidenceIssue{Code: FindingReviewEvidenceInvalid, Path: ref.Path, Err: fmt.Errorf("reviewed payload hash map mismatch for patch %q", patch.ID)})
		}
		for _, validation := range evidence.Validations {
			nested, err := reader.Read(validation.Evidence.Path)
			if err != nil {
				code := FindingValidationEvidenceInvalid
				if errors.Is(err, os.ErrNotExist) {
					code = FindingValidationEvidenceMissing
				}
				issues = append(issues, patchEvidenceIssue{Code: code, Path: validation.Evidence.Path, Err: fmt.Errorf("patch %q nested evidence %q: %w", patch.ID, validation.Evidence.Path, err)})
				continue
			}
			if actual := digestSHA256(nested); actual != validation.Evidence.SHA256 {
				issues = append(issues, patchEvidenceIssue{Code: FindingValidationEvidenceInvalid, Path: validation.Evidence.Path, Err: fmt.Errorf("patch %q nested evidence SHA-256 mismatch for %q", patch.ID, validation.Evidence.Path)})
			}
		}
	}
	sort.SliceStable(issues, func(left, right int) bool {
		leftRank, rightRank := findingRank(issues[left].Code), findingRank(issues[right].Code)
		if leftRank != rightRank {
			return leftRank < rightRank
		}
		if issues[left].Path != issues[right].Path {
			return issues[left].Path < issues[right].Path
		}
		return issues[left].Err.Error() < issues[right].Err.Error()
	})
	return issues
}

type evidenceReader struct {
	sourceDir  string
	root       *os.Root
	beforeRead func()
}

func newEvidenceReader(projectRoot, source string) (*evidenceReader, error) {
	projectAbs, err := filepath.Abs(projectRoot)
	if err != nil {
		return nil, err
	}
	expected, err := os.Lstat(projectAbs)
	if err != nil {
		return nil, fmt.Errorf("inspect evidence root: %w", err)
	}
	if expected.Mode()&os.ModeSymlink != 0 || !expected.IsDir() {
		return nil, fmt.Errorf("evidence root must be a non-symlink directory")
	}
	root, err := os.OpenRoot(projectAbs)
	if err != nil {
		return nil, fmt.Errorf("open evidence root: %w", err)
	}
	opened, err := root.Stat(".")
	if err != nil {
		root.Close()
		return nil, fmt.Errorf("inspect opened evidence root: %w", err)
	}
	current, err := os.Lstat(projectAbs)
	if err != nil {
		root.Close()
		return nil, fmt.Errorf("reinspect evidence root: %w", err)
	}
	if current.Mode()&os.ModeSymlink != 0 || !current.IsDir() || !os.SameFile(expected, opened) || !os.SameFile(opened, current) {
		root.Close()
		return nil, fmt.Errorf("evidence root changed during open")
	}
	return &evidenceReader{root: root, sourceDir: source}, nil
}

func (reader *evidenceReader) Close() error {
	return reader.root.Close()
}

func (reader *evidenceReader) Read(relativePath string) ([]byte, error) {
	dir, _, _ := strings.Cut(relativePath, "/")
	if !validEvidencePath(relativePath) || safepath.PathKey(dir) == safepath.PathKey(reader.sourceDir) {
		return nil, fmt.Errorf("invalid evidence path %q", relativePath)
	}
	localPath := filepath.FromSlash(relativePath)
	expected, err := reader.inspectPath(localPath)
	if err != nil {
		return nil, err
	}
	file, err := reader.root.Open(localPath)
	if err != nil {
		return nil, fmt.Errorf("open evidence: %w", err)
	}
	defer file.Close()
	opened, err := file.Stat()
	if err != nil {
		return nil, fmt.Errorf("inspect opened evidence: %w", err)
	}
	if !opened.Mode().IsRegular() || !os.SameFile(expected, opened) {
		return nil, fmt.Errorf("evidence changed during open or is not a regular file")
	}
	if reader.beforeRead != nil {
		reader.beforeRead()
	}
	body, err := io.ReadAll(file)
	if err != nil {
		return nil, fmt.Errorf("read evidence: %w", err)
	}
	current, err := reader.inspectPath(localPath)
	if err != nil {
		return nil, err
	}
	if !os.SameFile(opened, current) {
		return nil, fmt.Errorf("evidence changed during read")
	}
	return body, nil
}

func (reader *evidenceReader) inspectPath(localPath string) (os.FileInfo, error) {
	parts := strings.Split(filepath.ToSlash(localPath), "/")
	current := ""
	parent := "."
	var final os.FileInfo
	for index, part := range parts {
		exact, folded, err := inspectExactRootEntry(reader.root, parent, part)
		if err != nil {
			return nil, fmt.Errorf("inspect evidence directory %q: %w", filepath.ToSlash(parent), err)
		}
		if !exact {
			if folded {
				return nil, fmt.Errorf("evidence path component %q has non-exact spelling", part)
			}
			return nil, fmt.Errorf("inspect evidence path %q: %w", filepath.ToSlash(filepath.Join(current, part)), fs.ErrNotExist)
		}
		current = filepath.Join(current, filepath.FromSlash(part))
		info, err := reader.root.Lstat(current)
		if err != nil {
			return nil, fmt.Errorf("inspect evidence path %q: %w", filepath.ToSlash(current), err)
		}
		if info.Mode()&os.ModeSymlink != 0 {
			return nil, fmt.Errorf("evidence path component %q must not be a symlink", filepath.ToSlash(current))
		}
		if index < len(parts)-1 && !info.IsDir() {
			return nil, fmt.Errorf("evidence path component %q must be a directory", filepath.ToSlash(current))
		}
		parent = current
		final = info
	}
	if final == nil || !final.Mode().IsRegular() {
		return nil, fmt.Errorf("evidence must be a regular file")
	}
	return final, nil
}

func inspectExactRootEntry(root *os.Root, parent, name string) (exact, folded bool, err error) {
	entries, err := fs.ReadDir(root.FS(), parent)
	if err != nil {
		return false, false, err
	}
	for _, entry := range entries {
		if entry.Name() == name {
			return true, false, nil
		}
		if strings.EqualFold(entry.Name(), name) {
			folded = true
		}
	}
	return false, folded, nil
}

func readStableRegularFile(path, label string) ([]byte, error) {
	expected, err := os.Lstat(path)
	if err != nil {
		return nil, fmt.Errorf("open %s: %w", label, err)
	}
	if expected.Mode()&os.ModeSymlink != 0 {
		return nil, fmt.Errorf("%s must not be a symlink", label)
	}
	if !expected.Mode().IsRegular() {
		return nil, fmt.Errorf("%s must be a regular file", label)
	}
	file, err := os.Open(path)
	if err != nil {
		return nil, fmt.Errorf("open %s: %w", label, err)
	}
	defer file.Close()
	opened, err := file.Stat()
	if err != nil {
		return nil, err
	}
	if !opened.Mode().IsRegular() || !os.SameFile(expected, opened) {
		return nil, fmt.Errorf("%s changed during open or is not regular", label)
	}
	body, err := io.ReadAll(file)
	if err != nil {
		return nil, fmt.Errorf("read %s: %w", label, err)
	}
	return body, nil
}

func decodeExactObject(raw []byte, allowed []string) (map[string]json.RawMessage, error) {
	decoder := json.NewDecoder(bytes.NewReader(raw))
	start, err := decoder.Token()
	if err != nil {
		return nil, err
	}
	if delimiter, ok := start.(json.Delim); !ok || delimiter != '{' {
		return nil, fmt.Errorf("must be a JSON object")
	}
	var allowedSet map[string]struct{}
	if allowed != nil {
		allowedSet = make(map[string]struct{}, len(allowed))
		for _, field := range allowed {
			allowedSet[field] = struct{}{}
		}
	}
	fields := map[string]json.RawMessage{}
	for decoder.More() {
		token, err := decoder.Token()
		if err != nil {
			return nil, err
		}
		field, ok := token.(string)
		if !ok {
			return nil, fmt.Errorf("field name must be a string")
		}
		if allowedSet != nil {
			if _, ok := allowedSet[field]; !ok {
				return nil, fmt.Errorf("unknown field %q", field)
			}
		}
		if _, duplicate := fields[field]; duplicate {
			return nil, fmt.Errorf("duplicate field %q", field)
		}
		var value json.RawMessage
		if err := decoder.Decode(&value); err != nil {
			return nil, err
		}
		fields[field] = value
	}
	if _, err := decoder.Token(); err != nil {
		return nil, err
	}
	var trailing any
	if err := decoder.Decode(&trailing); err != io.EOF {
		if err == nil {
			return nil, fmt.Errorf("trailing JSON values")
		}
		return nil, fmt.Errorf("trailing JSON values: %w", err)
	}
	return fields, nil
}

func requiredRaw(fields map[string]json.RawMessage, field string) (json.RawMessage, error) {
	value, ok := fields[field]
	if !ok {
		return nil, fmt.Errorf("missing required field %q", field)
	}
	return value, nil
}

func decodeNonNull(raw json.RawMessage, destination any, field string) error {
	if bytes.Equal(bytes.TrimSpace(raw), []byte("null")) {
		return fmt.Errorf("field %q must not be null", field)
	}
	if err := json.Unmarshal(raw, destination); err != nil {
		return fmt.Errorf("field %q: %w", field, err)
	}
	return nil
}

func decodeRawArray(raw json.RawMessage, field string) ([]json.RawMessage, error) {
	var items []json.RawMessage
	if err := decodeNonNull(raw, &items, field); err != nil {
		return nil, err
	}
	return items, nil
}

func validateThemePath(path string) error {
	if !themePathPattern.MatchString(path) || filepath.IsAbs(path) || filepath.ToSlash(filepath.Clean(filepath.FromSlash(path))) != path {
		return fmt.Errorf("path %q must be a canonical Shopify path", path)
	}
	return nil
}

func stringSet(values []string) map[string]struct{} {
	set := make(map[string]struct{}, len(values))
	for _, value := range values {
		set[value] = struct{}{}
	}
	return set
}

func sortedRawKeys(values map[string]json.RawMessage) []string {
	keys := make([]string, 0, len(values))
	for key := range values {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	return keys
}

func oneOf(value string, allowed ...string) bool {
	for _, candidate := range allowed {
		if value == candidate {
			return true
		}
	}
	return false
}

func digestSHA256(body []byte) string {
	sum := sha256.Sum256(body)
	return hex.EncodeToString(sum[:])
}

func validEvidencePath(path string) bool {
	if !evidencePathPattern.MatchString(path) {
		return false
	}
	for _, root := range []string{themecontext.DefaultSource + "/", themecontext.LegacySource + "/", "overlays/", "stores/", "dist/", ".runtime/"} {
		if strings.HasPrefix(path, root) {
			return false
		}
	}
	for _, segment := range strings.Split(path, "/") {
		lower := strings.ToLower(segment)
		if segment == "." || segment == ".." || (strings.HasPrefix(segment, ".") && segment != ".composer") {
			return false
		}
		for _, forbidden := range []string{"secret", "credential", "token", "cookie"} {
			if strings.Contains(lower, forbidden) {
				return false
			}
		}
	}
	return true
}

// Git-relative theme directory prefixes may contain spaces or Unicode. The
// suffix remains a Shopify-relative source path; Resolver binds the prefix to
// the exact selected theme before any immutable blob is accepted.
func validateVendorTreePath(treePath string) error {
	parts := strings.Split(treePath, "/")
	for _, part := range parts {
		if !safepath.IsPathSegment(part) {
			return fmt.Errorf("vendor tree path contains an unsafe segment")
		}
	}
	for index, part := range parts {
		if themecontext.ValidSource(part) && themePathPattern.MatchString(strings.Join(parts[index+1:], "/")) {
			return nil
		}
	}
	return fmt.Errorf("vendor tree path must contain a canonical theme source path")
}
