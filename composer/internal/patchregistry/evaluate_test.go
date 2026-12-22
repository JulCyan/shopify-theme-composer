package patchregistry

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"sync"
	"testing"
)

func TestEvaluatorDerivesReadyAndFreezesPayloadSnapshots(t *testing.T) {
	fixture := newEvaluationFixture(t)
	result := fixture.evaluate(t)
	assessment := singleAssessment(t, result)
	if got := stateValue(assessment.EffectiveState); got != string(StateReady) {
		t.Fatalf("state = %q, want ready; findings=%+v", got, assessment.Findings)
	}
	if !assessment.Applicable || !assessment.Selected || len(assessment.Findings) != 0 {
		t.Fatalf("ready assessment = %+v", assessment)
	}
	if assessment.CurrentVendorHashes[fixture.payloadPath] != sha256Hex(fixture.vendorBody) {
		t.Fatalf("current vendor hashes = %+v", assessment.CurrentVendorHashes)
	}
	if assessment.CurrentPayloadHashes[fixture.payloadPath] != sha256Hex(fixture.payloadBody) {
		t.Fatalf("current payload hashes = %+v", assessment.CurrentPayloadHashes)
	}

	snapshots := result.PayloadSnapshots()
	if len(snapshots) != 1 || snapshots[0].Path != fixture.payloadPath || string(snapshots[0].Bytes) != string(fixture.payloadBody) {
		t.Fatalf("payload snapshots = %+v", snapshots)
	}
	snapshots[0].Bytes[0] = 'X'
	snapshots[0].SHA256 = strings.Repeat("f", 64)
	assessment.CurrentPayloadHashes[fixture.payloadPath] = strings.Repeat("f", 64)
	if err := os.WriteFile(fixture.payloadFile, []byte("changed after evaluation\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	again := result.PayloadSnapshots()
	if string(again[0].Bytes) != string(fixture.payloadBody) || again[0].SHA256 != sha256Hex(fixture.payloadBody) {
		t.Fatalf("result snapshot aliases caller or filesystem: %+v", again[0])
	}
	if got := result.Assessments()[0].CurrentPayloadHashes[fixture.payloadPath]; got != sha256Hex(fixture.payloadBody) {
		t.Fatalf("assessment aliases caller: %q", got)
	}
}

func TestEvaluatorV2DirectSourceRequiresPairedMarkerAndReadsCurrentSource(t *testing.T) {
	for _, tt := range []struct {
		name      string
		body      []byte
		wantState EffectiveState
		wantCode  string
	}{
		{
			name:      "paired marker",
			body:      []byte("{% comment %} composer-patch:main-product-b2:begin {% endcomment %}\n{% render 'theme-extension' %}\n{% comment %} composer-patch:main-product-b2:end {% endcomment %}\n"),
			wantState: StateReady,
		},
		{
			name:      "missing end marker",
			body:      []byte("{% comment %} composer-patch:main-product-b2:begin {% endcomment %}\n{% render 'theme-extension' %}\n"),
			wantState: StateInvalid,
			wantCode:  "direct_source_marker_invalid",
		},
	} {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newEvaluationFixture(t)
			writeBytes(t, fixture.vendorFile, tt.body)
			if err := os.Remove(fixture.payloadFile); err != nil {
				t.Fatal(err)
			}
			oid := strings.TrimSpace(runGitTest(t, fixture.projectRoot, "hash-object", "-w", "theme/"+fixture.payloadPath))
			patch := &fixture.registry.Patches[0]
			patch.Placement = PlacementDirectSource
			patch.Scope = StoreScope{AllStores: true}
			patch.Changes = []PatchChange{{
				Path: fixture.payloadPath,
				OldVendor: PatchAnchor{Locator: GitAnchorLocator{
					Kind: patch.VendorBases[0].Locator.Kind, Revision: patch.VendorBases[0].Locator.Revision, TreePath: patch.VendorBases[0].Locator.TreePath,
				}, SHA256: patch.VendorBases[0].ReviewedSHA256},
				CurrentPatched: PatchAnchor{Locator: GitAnchorLocator{Kind: "git-blob", ObjectID: oid}, SHA256: sha256Hex(tt.body)},
			}}
			patch.Payloads[0].Locator.ObjectID = oid
			patch.Payloads[0].ReviewedSHA256 = sha256Hex(tt.body)
			fixture.registry.Version = 2
			fixture.options.ManifestScope = StoreScope{AllStores: true}
			fixture.options.Selection = SelectionSnapshot{}
			fixture.rewriteReview(t)

			assessment := singleAssessment(t, fixture.evaluate(t))
			if got := stateValue(assessment.EffectiveState); got != string(tt.wantState) {
				t.Fatalf("state = %q, want %s; findings=%+v", got, tt.wantState, assessment.Findings)
			}
			if tt.wantCode != "" && !slices.Contains(findingCodes(assessment.Findings), tt.wantCode) {
				t.Fatalf("finding codes = %v, want %s", findingCodes(assessment.Findings), tt.wantCode)
			}
			if assessment.CurrentPayloadHashes[fixture.payloadPath] != sha256Hex(tt.body) {
				t.Fatalf("current patched hashes = %+v", assessment.CurrentPayloadHashes)
			}
		})
	}
}

func TestEvaluatorV2RetiredDirectSourceRequiresVendorRestoration(t *testing.T) {
	for _, tt := range []struct {
		name      string
		restored  bool
		wantState string
		wantCode  string
	}{
		{name: "patched source residue", restored: false, wantState: string(StateInvalid), wantCode: FindingRetiredPayloadResidue},
		{name: "restored vendor bytes", restored: true, wantState: ""},
	} {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newEvaluationFixture(t)
			patched := []byte("{% comment %} composer-patch:main-product-b2:begin {% endcomment %}\n{% render 'theme-extension' %}\n{% comment %} composer-patch:main-product-b2:end {% endcomment %}\n")
			writeBytes(t, fixture.vendorFile, patched)
			oid := strings.TrimSpace(runGitTest(t, fixture.projectRoot, "hash-object", "-w", "theme/"+fixture.payloadPath))
			if tt.restored {
				writeBytes(t, fixture.vendorFile, fixture.vendorBody)
			}
			if err := os.Remove(fixture.payloadFile); err != nil {
				t.Fatal(err)
			}

			patch := &fixture.registry.Patches[0]
			patch.DeclaredState = "retired"
			patch.Placement = PlacementDirectSource
			patch.Scope = StoreScope{AllStores: true}
			patch.Changes = []PatchChange{{
				Path: fixture.payloadPath,
				OldVendor: PatchAnchor{Locator: GitAnchorLocator{
					Kind: patch.VendorBases[0].Locator.Kind, Revision: patch.VendorBases[0].Locator.Revision, TreePath: patch.VendorBases[0].Locator.TreePath,
				}, SHA256: patch.VendorBases[0].ReviewedSHA256},
				CurrentPatched: PatchAnchor{Locator: GitAnchorLocator{Kind: "git-blob", ObjectID: oid}, SHA256: sha256Hex(patched)},
			}}
			patch.Payloads[0].Locator.ObjectID = oid
			patch.Payloads[0].ReviewedSHA256 = sha256Hex(patched)
			fixture.registry.Version = 2
			fixture.options.ManifestScope = StoreScope{AllStores: true}
			fixture.options.Selection = SelectionSnapshot{}
			fixture.rewriteReview(t)

			assessment := singleAssessment(t, fixture.evaluate(t))
			if got := stateValue(assessment.EffectiveState); got != tt.wantState {
				t.Fatalf("state = %q, want %q; findings=%+v", got, tt.wantState, assessment.Findings)
			}
			if tt.wantCode != "" && !slices.Contains(findingCodes(assessment.Findings), tt.wantCode) {
				t.Fatalf("finding codes = %v, want %s", findingCodes(assessment.Findings), tt.wantCode)
			}
		})
	}
}

func TestEvaluatorV2RejectsLegacyReviewEvidence(t *testing.T) {
	fixture := newEvaluationFixture(t)
	patch := &fixture.registry.Patches[0]
	patch.Placement = PlacementOverlayReplacement
	patch.Changes = []PatchChange{{
		Path: fixture.payloadPath,
		OldVendor: PatchAnchor{Locator: GitAnchorLocator{
			Kind: patch.VendorBases[0].Locator.Kind, Revision: patch.VendorBases[0].Locator.Revision, TreePath: patch.VendorBases[0].Locator.TreePath,
		}, SHA256: patch.VendorBases[0].ReviewedSHA256},
		CurrentPatched: PatchAnchor{Locator: GitAnchorLocator{
			Kind: patch.Payloads[0].Locator.Kind, ObjectID: patch.Payloads[0].Locator.ObjectID,
		}, SHA256: patch.Payloads[0].ReviewedSHA256},
	}}
	fixture.registry.Version = 2
	fixture.rewriteReview(t)
	body, err := os.ReadFile(fixture.reviewFile)
	if err != nil {
		t.Fatal(err)
	}
	body = []byte(strings.Replace(string(body), `"schemaVersion": 2`, `"schemaVersion": 1`, 1))
	writeBytes(t, fixture.reviewFile, body)
	patch.ValidationEvidence[0].SHA256 = sha256Hex(body)

	assessment := singleAssessment(t, fixture.evaluate(t))
	if got := stateValue(assessment.EffectiveState); got != string(StateInvalid) ||
		!slices.Contains(findingCodes(assessment.Findings), FindingReviewEvidenceInvalid) {
		t.Fatalf("legacy v1 evidence accepted by v2 registry: %+v", assessment)
	}
}

func TestEvaluatorV2OverlayReplacementRequiresMarkerForTextDelta(t *testing.T) {
	fixture := newEvaluationFixture(t)
	patch := &fixture.registry.Patches[0]
	patch.Placement = PlacementOverlayReplacement
	patch.Changes = []PatchChange{{
		Path: fixture.payloadPath,
		OldVendor: PatchAnchor{Locator: GitAnchorLocator{
			Kind: patch.VendorBases[0].Locator.Kind, Revision: patch.VendorBases[0].Locator.Revision, TreePath: patch.VendorBases[0].Locator.TreePath,
		}, SHA256: patch.VendorBases[0].ReviewedSHA256},
		CurrentPatched: PatchAnchor{Locator: GitAnchorLocator{
			Kind: patch.Payloads[0].Locator.Kind, ObjectID: patch.Payloads[0].Locator.ObjectID,
		}, SHA256: patch.Payloads[0].ReviewedSHA256},
	}}
	fixture.registry.Version = 2
	fixture.rewriteReview(t)

	assessment := singleAssessment(t, fixture.evaluate(t))
	if got := stateValue(assessment.EffectiveState); got != string(StateInvalid) ||
		!slices.Contains(findingCodes(assessment.Findings), FindingOverlayPatchMarkerInvalid) {
		t.Fatalf("unmarked replacement assessment = %+v", assessment)
	}

	marked := []byte("{% comment %} composer-patch:main-product-b2:begin {% endcomment %}\ncustomization\n{% comment %} composer-patch:main-product-b2:end {% endcomment %}\n")
	writeBytes(t, fixture.payloadFile, marked)
	oid := strings.TrimSpace(runGitTest(t, fixture.projectRoot, "hash-object", "-w", "overlays/"+fixture.payloadPath))
	patch.Payloads[0].Locator.ObjectID = oid
	patch.Payloads[0].ReviewedSHA256 = sha256Hex(marked)
	patch.Changes[0].CurrentPatched = PatchAnchor{Locator: GitAnchorLocator{Kind: "git-blob", ObjectID: oid}, SHA256: sha256Hex(marked)}
	fixture.rewriteReview(t)
	assessment = singleAssessment(t, fixture.evaluate(t))
	if got := stateValue(assessment.EffectiveState); got != string(StateReady) {
		t.Fatalf("marked replacement state = %q; findings=%+v", got, assessment.Findings)
	}
}

func TestEvaluatorDerivesReviewRequiredForCurrentDriftAndVendorAbsence(t *testing.T) {
	tests := []struct {
		name       string
		mutate     func(t *testing.T, fixture *evaluationFixture)
		wantCodes  []string
		missingMap string
	}{
		{
			name: "vendor drift",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				writeBytes(t, fixture.vendorFile, []byte("new vendor bytes\n"))
			},
			wantCodes: []string{FindingVendorContentDrift},
		},
		{
			name: "payload drift",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				writeBytes(t, fixture.payloadFile, []byte("new payload bytes\x00\r\n"))
			},
			wantCodes: []string{FindingPayloadContentDrift},
		},
		{
			name: "both drift",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				writeBytes(t, fixture.vendorFile, []byte("new vendor bytes\n"))
				writeBytes(t, fixture.payloadFile, []byte("new payload bytes\n"))
			},
			wantCodes: []string{FindingVendorContentDrift, FindingPayloadContentDrift},
		},
		{
			name: "vendor deletion or rename away",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				if err := os.Rename(fixture.vendorFile, filepath.Join(filepath.Dir(fixture.vendorFile), "renamed.liquid")); err != nil {
					t.Fatal(err)
				}
			},
			wantCodes:  []string{FindingVendorPathMissing},
			missingMap: "vendor",
		},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newEvaluationFixture(t)
			tt.mutate(t, fixture)
			assessment := singleAssessment(t, fixture.evaluate(t))
			if got := stateValue(assessment.EffectiveState); got != string(StateReviewRequired) {
				t.Fatalf("state = %q, want review-required; findings=%+v", got, assessment.Findings)
			}
			if got := findingCodes(assessment.Findings); !reflect.DeepEqual(got, tt.wantCodes) {
				t.Fatalf("finding codes = %v, want %v", got, tt.wantCodes)
			}
			if tt.missingMap == "vendor" {
				if _, ok := assessment.CurrentVendorHashes[fixture.payloadPath]; ok {
					t.Fatalf("missing vendor unexpectedly has current hash: %+v", assessment.CurrentVendorHashes)
				}
			}
		})
	}
}

func TestEvaluatorDerivesAdditiveReadyThenCollision(t *testing.T) {
	for _, collision := range []bool{false, true} {
		name := "source absent"
		if collision {
			name = "source collision"
		}
		t.Run(name, func(t *testing.T) {
			fixture := newEvaluationFixture(t)
			fixture.makeAdditive(t)
			if collision {
				writeBytes(t, filepath.Join(fixture.projectRoot, "theme", filepath.FromSlash(fixture.payloadPath)), fixture.payloadBody)
			}
			assessment := singleAssessment(t, fixture.evaluate(t))
			if !collision {
				if got := stateValue(assessment.EffectiveState); got != string(StateReady) || len(assessment.Findings) != 0 || len(assessment.CurrentVendorHashes) != 0 {
					t.Fatalf("additive absent assessment = %+v", assessment)
				}
				return
			}
			if got := stateValue(assessment.EffectiveState); got != string(StateReviewRequired) {
				t.Fatalf("state = %q, want review-required", got)
			}
			if got := findingCodes(assessment.Findings); !reflect.DeepEqual(got, []string{FindingAdditiveVendorCollision}) {
				t.Fatalf("finding codes = %v", got)
			}
			if assessment.CurrentVendorHashes[fixture.payloadPath] != sha256Hex(fixture.payloadBody) {
				t.Fatalf("collision hash = %+v", assessment.CurrentVendorHashes)
			}
		})
	}

	t.Run("unsafe additive source", func(t *testing.T) {
		fixture := newEvaluationFixture(t)
		fixture.makeAdditive(t)
		outside := filepath.Join(t.TempDir(), "additive.liquid")
		writeBytes(t, outside, fixture.payloadBody)
		sourcePath := filepath.Join(fixture.projectRoot, "theme", filepath.FromSlash(fixture.payloadPath))
		if err := os.MkdirAll(filepath.Dir(sourcePath), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.Symlink(outside, sourcePath); err != nil {
			t.Skipf("symlink unsupported: %v", err)
		}
		assessment := singleAssessment(t, fixture.evaluate(t))
		if got := stateValue(assessment.EffectiveState); got != string(StateInvalid) {
			t.Fatalf("state = %q, want invalid", got)
		}
		if got := findingCodes(assessment.Findings); !reflect.DeepEqual(got, []string{FindingCurrentVendorUnsafe}) {
			t.Fatalf("finding codes = %v", got)
		}
	})
}

func TestEvaluatorHandlesMixedMultiFilePatchAndInputOrderDeterministically(t *testing.T) {
	fixture := newEvaluationFixture(t)
	fixture.addAdditivePayload(t, "snippets/additive.liquid", []byte{0xff, 0x00, '\r', '\n', 'x'})
	first := fixture.evaluate(t)
	assessment := singleAssessment(t, first)
	if got := stateValue(assessment.EffectiveState); got != string(StateReady) || len(assessment.Findings) != 0 {
		t.Fatalf("mixed patch assessment = %+v", assessment)
	}
	if len(first.PayloadSnapshots()) != 2 {
		t.Fatalf("payload snapshots = %+v", first.PayloadSnapshots())
	}

	patch := &fixture.registry.Patches[0]
	for left, right := 0, len(patch.Payloads)-1; left < right; left, right = left+1, right-1 {
		patch.Payloads[left], patch.Payloads[right] = patch.Payloads[right], patch.Payloads[left]
	}
	fixture.rewriteReview(t)
	second := fixture.evaluate(t)
	if !reflect.DeepEqual(first.Assessments(), second.Assessments()) || !reflect.DeepEqual(first.PayloadSnapshots(), second.PayloadSnapshots()) {
		t.Fatalf("reversed input changed result\nfirst=%s\nsecond=%s", sortedJSON(first.Assessments()), sortedJSON(second.Assessments()))
	}

	writeBytes(t, filepath.Join(fixture.projectRoot, "theme", "snippets", "additive.liquid"), []byte("new vendor collision\n"))
	assessment = singleAssessment(t, fixture.evaluate(t))
	if got := stateValue(assessment.EffectiveState); got != string(StateReviewRequired) {
		t.Fatalf("mixed collision state = %q", got)
	}
	if got := findingCodes(assessment.Findings); !reflect.DeepEqual(got, []string{FindingAdditiveVendorCollision}) {
		t.Fatalf("mixed collision findings = %v", got)
	}
}

func TestEvaluatorDerivesInvalidForCurrentPayloadAndStoreRuntimeConflict(t *testing.T) {
	tests := []struct {
		name      string
		mutate    func(t *testing.T, fixture *evaluationFixture)
		wantCodes []string
	}{
		{
			name: "active payload missing",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				if err := os.Remove(fixture.payloadFile); err != nil {
					t.Fatal(err)
				}
			},
			wantCodes: []string{FindingActivePayloadMissing},
		},
		{
			name: "active payload symlink",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				outside := filepath.Join(t.TempDir(), "payload.liquid")
				writeBytes(t, outside, fixture.payloadBody)
				if err := os.Remove(fixture.payloadFile); err != nil {
					t.Fatal(err)
				}
				if err := os.Symlink(outside, fixture.payloadFile); err != nil {
					t.Skipf("symlink unsupported: %v", err)
				}
			},
			wantCodes: []string{FindingActivePayloadUnsafe},
		},
		{
			name: "active payload directory",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				if err := os.Remove(fixture.payloadFile); err != nil {
					t.Fatal(err)
				}
				if err := os.Mkdir(fixture.payloadFile, 0o755); err != nil {
					t.Fatal(err)
				}
			},
			wantCodes: []string{FindingActivePayloadUnsafe},
		},
		{
			name: "active payload parent symlink",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				outside := t.TempDir()
				writeBytes(t, filepath.Join(outside, "main-product.liquid"), fixture.payloadBody)
				if err := os.Remove(fixture.payloadFile); err != nil {
					t.Fatal(err)
				}
				parent := filepath.Dir(fixture.payloadFile)
				if err := os.Remove(parent); err != nil {
					t.Fatal(err)
				}
				if err := os.Symlink(outside, parent); err != nil {
					t.Skipf("symlink unsupported: %v", err)
				}
			},
			wantCodes: []string{FindingActivePayloadUnsafe},
		},
		{
			name: "current vendor symlink",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				outside := filepath.Join(t.TempDir(), "vendor.liquid")
				writeBytes(t, outside, fixture.vendorBody)
				if err := os.Remove(fixture.vendorFile); err != nil {
					t.Fatal(err)
				}
				if err := os.Symlink(outside, fixture.vendorFile); err != nil {
					t.Skipf("symlink unsupported: %v", err)
				}
			},
			wantCodes: []string{FindingCurrentVendorUnsafe},
		},
		{
			name: "store runtime conflict",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				writeBytes(t, filepath.Join(fixture.projectRoot, "stores", fixture.store, filepath.FromSlash(fixture.payloadPath)), []byte("store runtime code\n"))
			},
			wantCodes: []string{FindingStoreRuntimeConflict},
		},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newEvaluationFixture(t)
			tt.mutate(t, fixture)
			assessment := singleAssessment(t, fixture.evaluate(t))
			if got := stateValue(assessment.EffectiveState); got != string(StateInvalid) {
				t.Fatalf("state = %q, want invalid; findings=%+v", got, assessment.Findings)
			}
			if got := findingCodes(assessment.Findings); !reflect.DeepEqual(got, tt.wantCodes) {
				t.Fatalf("finding codes = %v, want %v", got, tt.wantCodes)
			}
		})
	}

	t.Run("allowed store template json", func(t *testing.T) {
		fixture := newEvaluationFixture(t)
		fixture.movePayload(t, "templates/product.custom.json")
		fixture.registry.Patches[0].VendorBases = []VendorBase{}
		fixture.registry.Patches[0].UpgradeStrategy = "additive-review"
		fixture.rewriteReview(t)
		writeBytes(t, filepath.Join(fixture.projectRoot, "stores", fixture.store, filepath.FromSlash(fixture.payloadPath)), []byte(`{"sections":{}}`))
		assessment := singleAssessment(t, fixture.evaluate(t))
		if got := stateValue(assessment.EffectiveState); got != string(StateReady) {
			t.Fatalf("state = %q, want ready; findings=%+v", got, assessment.Findings)
		}
	})

	t.Run("allowed direct store locale json", func(t *testing.T) {
		if !isAllowedStoreDataPath("locales/en.default.json") {
			t.Fatal("direct store locale JSON must use the routine store-data owner contract")
		}
		for _, path := range []string{"locales/nested/en.json", "locales/en.default.liquid", "locales"} {
			if isAllowedStoreDataPath(path) {
				t.Fatalf("isAllowedStoreDataPath(%q) = true, want false", path)
			}
		}
	})
}

func TestEvaluatorDerivesInvalidForImmutableLocatorsAndEvidenceOnColdStart(t *testing.T) {
	tests := []struct {
		name      string
		mutate    func(t *testing.T, fixture *evaluationFixture)
		wantCodes []string
	}{
		{
			name: "vendor commit missing",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				fixture.registry.Patches[0].VendorBases[0].Locator.Revision = strings.Repeat("f", 40)
			},
			wantCodes: []string{FindingVendorLocatorInvalid},
		},
		{
			name: "vendor revision wrong object type",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				fixture.registry.Patches[0].VendorBases[0].Locator.Revision = fixture.registry.Patches[0].Payloads[0].Locator.ObjectID
			},
			wantCodes: []string{FindingVendorLocatorInvalid},
		},
		{
			name: "vendor tree path mismatch",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				fixture.registry.Patches[0].VendorBases[0].Locator.TreePath = "theme/sections/other.liquid"
			},
			wantCodes: []string{FindingVendorLocatorInvalid},
		},
		{
			name: "vendor reviewed hash mismatch",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				fixture.registry.Patches[0].VendorBases[0].ReviewedSHA256 = strings.Repeat("f", 64)
				fixture.rewriteReview(t)
			},
			wantCodes: []string{FindingVendorLocatorInvalid, FindingVendorContentDrift},
		},
		{
			name: "payload blob missing",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				fixture.registry.Patches[0].Payloads[0].Locator.ObjectID = strings.Repeat("f", 40)
				fixture.rewriteReview(t)
			},
			wantCodes: []string{FindingPayloadLocatorInvalid},
		},
		{
			name: "payload wrong object type",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				commit := strings.TrimSpace(runGitTest(t, fixture.projectRoot, "rev-parse", "HEAD"))
				fixture.registry.Patches[0].Payloads[0].Locator.ObjectID = commit
				fixture.rewriteReview(t)
			},
			wantCodes: []string{FindingPayloadLocatorInvalid},
		},
		{
			name: "payload reviewed hash mismatch",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				fixture.registry.Patches[0].Payloads[0].ReviewedSHA256 = strings.Repeat("f", 64)
				fixture.rewriteReview(t)
			},
			wantCodes: []string{FindingPayloadLocatorInvalid, FindingPayloadContentDrift},
		},
		{
			name: "review evidence missing",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				if err := os.Remove(fixture.reviewFile); err != nil {
					t.Fatal(err)
				}
			},
			wantCodes: []string{FindingReviewEvidenceMissing},
		},
		{
			name: "nested evidence missing",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				if err := os.Remove(fixture.validationFile); err != nil {
					t.Fatal(err)
				}
			},
			wantCodes: []string{FindingValidationEvidenceMissing},
		},
		{
			name: "review evidence byte hash mismatch",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				writeBytes(t, fixture.reviewFile, []byte("changed review bytes\n"))
			},
			wantCodes: []string{FindingReviewEvidenceInvalid},
		},
		{
			name: "review evidence schema invalid",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				body := []byte("{}\n")
				writeBytes(t, fixture.reviewFile, body)
				fixture.registry.Patches[0].ValidationEvidence[0].SHA256 = sha256Hex(body)
			},
			wantCodes: []string{FindingReviewEvidenceInvalid},
		},
		{
			name: "nested validation hash mismatch",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				writeBytes(t, fixture.validationFile, []byte("changed nested bytes\n"))
			},
			wantCodes: []string{FindingValidationEvidenceInvalid},
		},
		{
			name: "review map stale",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				fixture.registry.Patches[0].Payloads[0].ReviewedSHA256 = strings.Repeat("e", 64)
			},
			wantCodes: []string{FindingReviewEvidenceInvalid, FindingPayloadLocatorInvalid, FindingPayloadContentDrift},
		},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newEvaluationFixture(t)
			tt.mutate(t, fixture)
			assessment := singleAssessment(t, fixture.evaluate(t))
			if got := stateValue(assessment.EffectiveState); got != string(StateInvalid) {
				t.Fatalf("state = %q, want invalid; findings=%+v", got, assessment.Findings)
			}
			if got := findingCodes(assessment.Findings); !reflect.DeepEqual(got, tt.wantCodes) {
				t.Fatalf("finding codes = %v, want %v", got, tt.wantCodes)
			}
		})
	}
}

func TestEvaluatorCollectsEveryReviewAndNestedEvidenceFailure(t *testing.T) {
	fixture := newEvaluationFixture(t)
	if err := os.Remove(fixture.validationFile); err != nil {
		t.Fatal(err)
	}
	fixture.registry.Patches[0].ValidationEvidence = append(fixture.registry.Patches[0].ValidationEvidence, EvidenceRef{
		Path: "specs/evaluator/missing-review.json", SHA256: strings.Repeat("f", 64),
	})
	assessment := singleAssessment(t, fixture.evaluate(t))
	if got := stateValue(assessment.EffectiveState); got != string(StateInvalid) {
		t.Fatalf("state = %q, want invalid", got)
	}
	want := []string{FindingReviewEvidenceMissing, FindingValidationEvidenceMissing}
	if got := findingCodes(assessment.Findings); !reflect.DeepEqual(got, want) {
		t.Fatalf("finding codes = %v, want every AND failure %v", got, want)
	}
}

func TestEvaluatorMapsPatchLocalStructuralProblemsToInvalid(t *testing.T) {
	tests := []struct {
		name      string
		mutate    func(*evaluationFixture)
		wantCodes []string
	}{
		{
			name: "invalid risk",
			mutate: func(fixture *evaluationFixture) {
				fixture.registry.Patches[0].Risk = "severe"
			},
			wantCodes: []string{FindingPatchStructureInvalid},
		},
		{
			name: "empty evidence refs",
			mutate: func(fixture *evaluationFixture) {
				fixture.registry.Patches[0].ValidationEvidence = []EvidenceRef{}
			},
			wantCodes: []string{FindingReviewEvidenceMissing},
		},
		{
			name: "invalid patch scope",
			mutate: func(fixture *evaluationFixture) {
				fixture.registry.Patches[0].Scope = StoreScope{}
			},
			wantCodes: []string{FindingPatchScopeInvalid},
		},
		{
			name: "duplicate review evidence path",
			mutate: func(fixture *evaluationFixture) {
				fixture.registry.Patches[0].ValidationEvidence = append(
					fixture.registry.Patches[0].ValidationEvidence,
					fixture.registry.Patches[0].ValidationEvidence[0],
				)
			},
			wantCodes: []string{FindingPatchStructureInvalid},
		},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newEvaluationFixture(t)
			tt.mutate(fixture)
			assessment := singleAssessment(t, fixture.evaluate(t))
			if got := stateValue(assessment.EffectiveState); got != string(StateInvalid) {
				t.Fatalf("state = %q, want invalid", got)
			}
			if got := findingCodes(assessment.Findings); !reflect.DeepEqual(got, tt.wantCodes) {
				t.Fatalf("finding codes = %v, want %v", got, tt.wantCodes)
			}
		})
	}
}

func TestEvaluatorInvalidDominatesReviewRequiredAndOutputIsDeterministic(t *testing.T) {
	fixture := newEvaluationFixture(t)
	if err := os.Remove(fixture.payloadFile); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(fixture.vendorFile); err != nil {
		t.Fatal(err)
	}
	first := fixture.evaluate(t)
	assessment := singleAssessment(t, first)
	if got := stateValue(assessment.EffectiveState); got != string(StateInvalid) {
		t.Fatalf("state = %q, want invalid", got)
	}
	if got := findingCodes(assessment.Findings); !reflect.DeepEqual(got, []string{FindingActivePayloadMissing, FindingVendorPathMissing}) {
		t.Fatalf("finding codes = %v", got)
	}
	for index := 0; index < 20; index++ {
		result := fixture.evaluate(t)
		if !reflect.DeepEqual(result.Assessments(), first.Assessments()) || !reflect.DeepEqual(result.PayloadSnapshots(), first.PayloadSnapshots()) {
			t.Fatalf("evaluation %d is not deterministic", index)
		}
	}
}

func TestEvaluatorSortsMultiplePatchesIndependentOfRegistryOrder(t *testing.T) {
	fixture := newEvaluationFixture(t)
	fixture.addSecondPatch(t)
	first := fixture.evaluate(t)
	assessments := first.Assessments()
	if len(assessments) != 2 || assessments[0].PatchID != "main-product-b2" || assessments[1].PatchID != "second-patch" {
		t.Fatalf("assessment order = %+v", assessments)
	}
	fixture.registry.Patches[0], fixture.registry.Patches[1] = fixture.registry.Patches[1], fixture.registry.Patches[0]
	second := fixture.evaluate(t)
	if !reflect.DeepEqual(first.Assessments(), second.Assessments()) || !reflect.DeepEqual(first.PayloadSnapshots(), second.PayloadSnapshots()) {
		t.Fatalf("registry order changed evaluation\nfirst=%s\nsecond=%s", sortedJSON(first.Assessments()), sortedJSON(second.Assessments()))
	}
}

func TestEvaluatorComputesNonApplicableAndRetiredHistoricalState(t *testing.T) {
	fixture := newEvaluationFixture(t)
	fixture.registry.Patches[0].Scope = StoreScope{Stores: []string{"beta"}}
	fixture.options.ManifestScope = StoreScope{AllStores: true}
	assessment := singleAssessment(t, fixture.evaluate(t))
	if assessment.Applicable || stateValue(assessment.EffectiveState) != string(StateReady) {
		t.Fatalf("non-applicable assessment = %+v", assessment)
	}

	fixture = newEvaluationFixture(t)
	fixture.registry.Patches[0].DeclaredState = "retired"
	fixture.options.Selection.Selected = nil
	if err := os.Remove(fixture.payloadFile); err != nil {
		t.Fatal(err)
	}
	assessment = singleAssessment(t, fixture.evaluate(t))
	if assessment.Applicable || assessment.Selected || assessment.EffectiveState != nil || len(assessment.Findings) != 0 {
		t.Fatalf("retired historical assessment = %+v", assessment)
	}
}

func TestEvaluatorDerivesInvalidForRetiredIntegrityFailures(t *testing.T) {
	tests := []struct {
		name      string
		mutate    func(t *testing.T, fixture *evaluationFixture)
		wantCodes []string
	}{
		{
			name: "payload residue",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				fixture.options.Selection.Selected = nil
			},
			wantCodes: []string{FindingRetiredPayloadResidue},
		},
		{
			name: "still selected",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				if err := os.Remove(fixture.payloadFile); err != nil {
					t.Fatal(err)
				}
			},
			wantCodes: []string{FindingRetiredPayloadSelected},
		},
		{
			name: "review evidence missing",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				fixture.options.Selection.Selected = nil
				if err := os.Remove(fixture.payloadFile); err != nil {
					t.Fatal(err)
				}
				if err := os.Remove(fixture.reviewFile); err != nil {
					t.Fatal(err)
				}
			},
			wantCodes: []string{FindingReviewEvidenceMissing},
		},
		{
			name: "payload locator invalid",
			mutate: func(t *testing.T, fixture *evaluationFixture) {
				fixture.options.Selection.Selected = nil
				if err := os.Remove(fixture.payloadFile); err != nil {
					t.Fatal(err)
				}
				fixture.registry.Patches[0].Payloads[0].Locator.ObjectID = strings.Repeat("f", 40)
				fixture.rewriteReview(t)
			},
			wantCodes: []string{FindingPayloadLocatorInvalid},
		},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newEvaluationFixture(t)
			fixture.registry.Patches[0].DeclaredState = "retired"
			tt.mutate(t, fixture)
			assessment := singleAssessment(t, fixture.evaluate(t))
			if got := stateValue(assessment.EffectiveState); got != string(StateInvalid) {
				t.Fatalf("state = %q, want invalid", got)
			}
			if got := findingCodes(assessment.Findings); !reflect.DeepEqual(got, tt.wantCodes) {
				t.Fatalf("finding codes = %v, want %v", got, tt.wantCodes)
			}
		})
	}
}

func TestEvaluatorReportsPartialSelectionOfRetiredPatchAsSelected(t *testing.T) {
	fixture := newEvaluationFixture(t)
	secondPath := "snippets/retired-second.liquid"
	fixture.addAdditivePayload(t, secondPath, []byte("retired second payload\n"))
	fixture.registry.Patches[0].DeclaredState = "retired"
	fixture.options.Selection.Selected = []string{fixture.payloadPath}
	if err := os.Remove(fixture.payloadFile); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(filepath.Join(fixture.projectRoot, "overlays", filepath.FromSlash(secondPath))); err != nil {
		t.Fatal(err)
	}

	assessment := singleAssessment(t, fixture.evaluate(t))
	if assessment.Selected {
		t.Fatalf("partial retired patch unexpectedly marked fully selected: %+v", assessment)
	}
	want := []string{FindingPartialSelection, FindingRetiredPayloadSelected}
	if got := findingCodes(assessment.Findings); !reflect.DeepEqual(got, want) {
		t.Fatalf("finding codes = %v, want %v", got, want)
	}
}

func TestEvaluatorTreatsRepositoryIdentityChangeAsRunFailure(t *testing.T) {
	fixture := newEvaluationFixture(t)
	evaluator, err := NewEvaluator(context.Background(), testThemeContext(fixture.projectRoot))
	if err != nil {
		t.Fatal(err)
	}
	defer evaluator.Close()
	moved := fixture.projectRoot + "-moved"
	if err := os.Rename(fixture.projectRoot, moved); err != nil {
		t.Fatal(err)
	}
	_ = newGitObjectFixtureAt(t, fixture.projectRoot, "sha1")
	result, err := evaluator.Evaluate(context.Background(), fixture.registry, fixture.options)
	if err == nil || !strings.Contains(err.Error(), "repository identity changed") {
		t.Fatalf("Evaluate() error = %v, want repository identity failure", err)
	}
	if len(result.Assessments()) != 0 || len(result.PayloadSnapshots()) != 0 {
		t.Fatalf("failed evaluation returned partial result: %+v", result)
	}
}

func TestEvaluatorTreatsSourceAndOverlayRootReplacementAsRunFailure(t *testing.T) {
	for _, rootName := range []string{"theme", "overlays"} {
		t.Run(rootName, func(t *testing.T) {
			fixture := newEvaluationFixture(t)
			evaluator, err := NewEvaluator(context.Background(), testThemeContext(fixture.projectRoot))
			if err != nil {
				t.Fatal(err)
			}
			defer evaluator.Close()
			root := filepath.Join(fixture.projectRoot, rootName)
			moved := root + "-moved"
			if err := os.Rename(root, moved); err != nil {
				t.Fatal(err)
			}
			if err := os.Mkdir(root, 0o755); err != nil {
				t.Fatal(err)
			}
			if rootName == "theme" {
				writeBytes(t, filepath.Join(root, filepath.FromSlash(fixture.payloadPath)), fixture.vendorBody)
			} else {
				writeBytes(t, filepath.Join(root, filepath.FromSlash(fixture.payloadPath)), fixture.payloadBody)
			}
			result, err := evaluator.Evaluate(context.Background(), fixture.registry, fixture.options)
			if err == nil || !strings.Contains(err.Error(), "root identity changed") {
				t.Fatalf("Evaluate() error = %v, want %s root identity failure", err, rootName)
			}
			if len(result.Assessments()) != 0 || len(result.PayloadSnapshots()) != 0 {
				t.Fatalf("failed evaluation returned partial result: %+v", result)
			}
		})
	}
}

func TestEvaluatorRejectsCancelledContextWithoutPartialResult(t *testing.T) {
	fixture := newEvaluationFixture(t)
	evaluator, err := NewEvaluator(context.Background(), testThemeContext(fixture.projectRoot))
	if err != nil {
		t.Fatal(err)
	}
	defer evaluator.Close()
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	result, err := evaluator.Evaluate(ctx, fixture.registry, fixture.options)
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("Evaluate() error = %v, want context canceled", err)
	}
	if len(result.Assessments()) != 0 || len(result.PayloadSnapshots()) != 0 {
		t.Fatalf("cancelled evaluation returned partial result: %+v", result)
	}
}

func TestEvaluatorRejectsCancellationDuringLastPatchWithoutPartialResult(t *testing.T) {
	fixture := newEvaluationFixture(t)
	evaluator, err := NewEvaluator(context.Background(), testThemeContext(fixture.projectRoot))
	if err != nil {
		t.Fatal(err)
	}
	defer evaluator.Close()
	ctx, cancel := context.WithCancel(context.Background())
	evaluator.overlay.beforeRead = cancel
	result, err := evaluator.Evaluate(ctx, fixture.registry, fixture.options)
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("Evaluate() error = %v, want context canceled", err)
	}
	if len(result.Assessments()) != 0 || len(result.PayloadSnapshots()) != 0 {
		t.Fatalf("cancelled evaluation returned partial result: %+v", result)
	}
}

func TestEvaluatorRejectsEvaluateAfterClose(t *testing.T) {
	fixture := newEvaluationFixture(t)
	evaluator, err := NewEvaluator(context.Background(), testThemeContext(fixture.projectRoot))
	if err != nil {
		t.Fatal(err)
	}
	if err := evaluator.Close(); err != nil {
		t.Fatal(err)
	}
	result, err := evaluator.Evaluate(context.Background(), fixture.registry, fixture.options)
	if !errors.Is(err, ErrEvaluatorClosed) {
		t.Fatalf("Evaluate() error = %v, want ErrEvaluatorClosed", err)
	}
	if len(result.Assessments()) != 0 || len(result.PayloadSnapshots()) != 0 {
		t.Fatalf("closed evaluator returned partial result: %+v", result)
	}
	if err := evaluator.Close(); err != nil {
		t.Fatalf("second Close() error = %v, want idempotent", err)
	}
}

func TestEvaluatorSupportsConcurrentReadOnlyEvaluation(t *testing.T) {
	fixture := newEvaluationFixture(t)
	evaluator, err := NewEvaluator(context.Background(), testThemeContext(fixture.projectRoot))
	if err != nil {
		t.Fatal(err)
	}
	defer evaluator.Close()

	const workers = 8
	results := make([]EvaluationResult, workers)
	errorsByWorker := make([]error, workers)
	start := make(chan struct{})
	var wait sync.WaitGroup
	wait.Add(workers)
	for index := 0; index < workers; index++ {
		go func(index int) {
			defer wait.Done()
			<-start
			results[index], errorsByWorker[index] = evaluator.Evaluate(context.Background(), fixture.registry, fixture.options)
		}(index)
	}
	close(start)
	wait.Wait()

	for index, err := range errorsByWorker {
		if err != nil {
			t.Fatalf("Evaluate() worker %d error = %v", index, err)
		}
		if !reflect.DeepEqual(results[0].Assessments(), results[index].Assessments()) ||
			!reflect.DeepEqual(results[0].PayloadSnapshots(), results[index].PayloadSnapshots()) {
			t.Fatalf("worker %d result differs from worker 0", index)
		}
	}
}

type evaluationFixture struct {
	projectRoot    string
	store          string
	payloadPath    string
	vendorFile     string
	payloadFile    string
	reviewFile     string
	validationFile string
	vendorBody     []byte
	payloadBody    []byte
	registry       Registry
	options        EvaluateOptions
}

func newEvaluationFixture(t *testing.T) *evaluationFixture {
	t.Helper()
	project := filepath.Join(t.TempDir(), "project")
	gitFixture := newGitObjectFixtureAt(t, project, "sha1")
	payloadPath := "sections/main-product.liquid"
	payloadBody := []byte{'o', 'v', 'e', 'r', 'l', 'a', 'y', '\r', '\n', 0x00, 0xff, 't', 'a', 'i', 'l', '\n'}
	payloadFile := filepath.Join(project, "overlays", filepath.FromSlash(payloadPath))
	writeBytes(t, payloadFile, payloadBody)
	if err := os.MkdirAll(filepath.Join(project, "stores", "alpha"), 0o755); err != nil {
		t.Fatal(err)
	}
	runGitTest(t, project, "add", "overlays/sections/main-product.liquid")
	runGitTest(t, project, "commit", "-m", "add reviewed overlay payload")
	payloadOID := strings.TrimSpace(runGitTest(t, project, "rev-parse", "HEAD:overlays/sections/main-product.liquid"))
	validationRel := "specs/evaluator/validation.json"
	validationBody := []byte("{\"status\":\"pass\"}\n")
	validationFile := filepath.Join(project, filepath.FromSlash(validationRel))
	writeBytes(t, validationFile, validationBody)

	fixture := &evaluationFixture{
		projectRoot:    project,
		store:          "alpha",
		payloadPath:    payloadPath,
		vendorFile:     filepath.Join(project, "theme", filepath.FromSlash(payloadPath)),
		payloadFile:    payloadFile,
		validationFile: validationFile,
		vendorBody:     append([]byte(nil), gitFixture.Content...),
		payloadBody:    payloadBody,
		registry: Registry{Version: 1, Patches: []PatchEntry{{
			ID: "main-product-b2", DeclaredState: "active",
			Scope:  StoreScope{Stores: []string{"alpha"}},
			Reason: "evaluation fixture", Risk: "critical",
			Payloads:        []PayloadReview{{Path: payloadPath, Locator: GitBlobLocator{Kind: "git-blob", ObjectID: payloadOID}, ReviewedSHA256: sha256Hex(payloadBody)}},
			VendorBases:     []VendorBase{{Path: payloadPath, Locator: GitObjectLocator{Kind: "git-object", Revision: gitFixture.Commit, TreePath: "theme/" + payloadPath}, ReviewedSHA256: gitFixture.ContentSHA256}},
			UpgradeStrategy: "three-way-rebase", ExitCondition: "vendor replaces customization",
		}}},
		options: EvaluateOptions{
			Store:         "alpha",
			ManifestScope: StoreScope{Stores: []string{"alpha"}},
			Selection:     SelectionSnapshot{Selected: []string{payloadPath}},
		},
	}
	fixture.rewriteReview(t)
	return fixture
}

func (fixture *evaluationFixture) evaluate(t *testing.T) EvaluationResult {
	t.Helper()
	evaluator, err := NewEvaluator(context.Background(), testThemeContext(fixture.projectRoot))
	if err != nil {
		t.Fatalf("NewEvaluator() error = %v", err)
	}
	defer evaluator.Close()
	result, err := evaluator.Evaluate(context.Background(), fixture.registry, fixture.options)
	if err != nil {
		t.Fatalf("Evaluate() error = %v", err)
	}
	return result
}

func (fixture *evaluationFixture) rewriteReview(t *testing.T) {
	t.Helper()
	patch := &fixture.registry.Patches[0]
	ref := fixture.writeReviewForPatch(t, patch, "specs/evaluator/review.json")
	fixture.reviewFile = filepath.Join(fixture.projectRoot, filepath.FromSlash(ref.Path))
	patch.ValidationEvidence = []EvidenceRef{ref}
}

func (fixture *evaluationFixture) writeReviewForPatch(t *testing.T, patch *PatchEntry, reviewRel string) EvidenceRef {
	t.Helper()
	vendorHashes := map[string]any{}
	for _, base := range patch.VendorBases {
		vendorHashes[base.Path] = base.ReviewedSHA256
	}
	payloadLocators := map[string]any{}
	payloadHashes := map[string]any{}
	for _, payload := range patch.Payloads {
		payloadLocators[payload.Path] = map[string]any{"kind": payload.Locator.Kind, "objectId": payload.Locator.ObjectID}
		payloadHashes[payload.Path] = payload.ReviewedSHA256
	}
	validationBody, err := os.ReadFile(fixture.validationFile)
	if err != nil {
		t.Fatal(err)
	}
	schemaVersion := 1
	if patch.Placement != "" {
		schemaVersion = 2
	}
	review := map[string]any{
		"schemaVersion": schemaVersion, "patchId": patch.ID, "result": "approved",
		"reviewedVendorHashes":    vendorHashes,
		"reviewedPayloadLocators": payloadLocators,
		"reviewedPayloadHashes":   payloadHashes,
		"validations": []any{map[string]any{
			"kind": "test", "evidence": map[string]any{"path": "specs/evaluator/validation.json", "sha256": sha256Hex(validationBody)}, "result": "pass",
		}},
		"reviewer": "evaluator fixture", "reviewedAt": "2026-01-11T05:00:00Z",
	}
	body := marshalJSON(t, review)
	writeBytes(t, filepath.Join(fixture.projectRoot, filepath.FromSlash(reviewRel)), body)
	return EvidenceRef{Path: reviewRel, SHA256: sha256Hex(body)}
}

func (fixture *evaluationFixture) makeAdditive(t *testing.T) {
	t.Helper()
	fixture.movePayload(t, "snippets/additive.liquid")
	fixture.registry.Patches[0].VendorBases = []VendorBase{}
	fixture.registry.Patches[0].UpgradeStrategy = "additive-review"
	fixture.rewriteReview(t)
}

func (fixture *evaluationFixture) movePayload(t *testing.T, targetPath string) {
	t.Helper()
	oldPath := fixture.payloadFile
	newPath := filepath.Join(fixture.projectRoot, "overlays", filepath.FromSlash(targetPath))
	writeBytes(t, newPath, fixture.payloadBody)
	if oldPath != newPath {
		if err := os.Remove(oldPath); err != nil {
			t.Fatal(err)
		}
	}
	runGitTest(t, fixture.projectRoot, "add", "-A", "overlays")
	runGitTest(t, fixture.projectRoot, "commit", "-m", "move evaluated payload")
	oid := strings.TrimSpace(runGitTest(t, fixture.projectRoot, "rev-parse", "HEAD:overlays/"+targetPath))
	fixture.payloadPath = targetPath
	fixture.payloadFile = newPath
	fixture.registry.Patches[0].Payloads = []PayloadReview{{Path: targetPath, Locator: GitBlobLocator{Kind: "git-blob", ObjectID: oid}, ReviewedSHA256: sha256Hex(fixture.payloadBody)}}
	if len(fixture.registry.Patches[0].VendorBases) > 0 {
		fixture.registry.Patches[0].VendorBases[0].Path = targetPath
		fixture.registry.Patches[0].VendorBases[0].Locator.TreePath = "theme/" + targetPath
	}
	fixture.options.Selection.Selected = []string{targetPath}
	fixture.rewriteReview(t)
}

func (fixture *evaluationFixture) addAdditivePayload(t *testing.T, path string, body []byte) {
	t.Helper()
	file := filepath.Join(fixture.projectRoot, "overlays", filepath.FromSlash(path))
	writeBytes(t, file, body)
	runGitTest(t, fixture.projectRoot, "add", "overlays/"+path)
	runGitTest(t, fixture.projectRoot, "commit", "-m", "add mixed additive payload")
	oid := strings.TrimSpace(runGitTest(t, fixture.projectRoot, "rev-parse", "HEAD:overlays/"+path))
	fixture.registry.Patches[0].UpgradeStrategy = "additive-review"
	fixture.registry.Patches[0].Payloads = append(fixture.registry.Patches[0].Payloads, PayloadReview{
		Path: path, Locator: GitBlobLocator{Kind: "git-blob", ObjectID: oid}, ReviewedSHA256: sha256Hex(body),
	})
	fixture.options.Selection.Selected = append(fixture.options.Selection.Selected, path)
	fixture.rewriteReview(t)
}

func (fixture *evaluationFixture) addSecondPatch(t *testing.T) {
	t.Helper()
	path := "snippets/second.liquid"
	body := []byte("second patch payload\n")
	file := filepath.Join(fixture.projectRoot, "overlays", filepath.FromSlash(path))
	writeBytes(t, file, body)
	runGitTest(t, fixture.projectRoot, "add", "overlays/"+path)
	runGitTest(t, fixture.projectRoot, "commit", "-m", "add second patch payload")
	oid := strings.TrimSpace(runGitTest(t, fixture.projectRoot, "rev-parse", "HEAD:overlays/"+path))
	patch := PatchEntry{
		ID: "second-patch", DeclaredState: "active",
		Scope:  StoreScope{Stores: []string{fixture.store}},
		Reason: "second patch", Risk: "low",
		Payloads:    []PayloadReview{{Path: path, Locator: GitBlobLocator{Kind: "git-blob", ObjectID: oid}, ReviewedSHA256: sha256Hex(body)}},
		VendorBases: []VendorBase{}, UpgradeStrategy: "additive-review", ExitCondition: "second patch exits",
	}
	patch.ValidationEvidence = []EvidenceRef{fixture.writeReviewForPatch(t, &patch, "specs/evaluator/review-second.json")}
	fixture.registry.Patches = append(fixture.registry.Patches, patch)
	fixture.options.Selection.Selected = append(fixture.options.Selection.Selected, path)
}

func singleAssessment(t *testing.T, result EvaluationResult) PatchAssessment {
	t.Helper()
	assessments := result.Assessments()
	if len(assessments) != 1 {
		t.Fatalf("assessments = %d, want 1: %+v", len(assessments), assessments)
	}
	return assessments[0]
}

func findingCodes(findings []Finding) []string {
	codes := make([]string, len(findings))
	for index, finding := range findings {
		codes[index] = finding.Code
	}
	return codes
}

func stateValue(state *EffectiveState) string {
	if state == nil {
		return ""
	}
	return string(*state)
}

func sortedJSON(value any) string {
	body, _ := json.Marshal(value)
	var decoded any
	_ = json.Unmarshal(body, &decoded)
	body, _ = json.Marshal(decoded)
	return string(body)
}
