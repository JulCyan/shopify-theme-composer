package patchregistry

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestLoadAcceptsRegistryV1AndRejectsStrictWireViolations(t *testing.T) {
	path := writeJSONFile(t, t.TempDir(), "patches.json", map[string]any{
		"version": 1,
		"patches": []any{},
	})
	registry, err := Load(path)
	if err != nil {
		t.Fatalf("Load() error = %v", err)
	}
	if registry.Version != 1 || len(registry.Patches) != 0 {
		t.Fatalf("registry = %+v, want empty v1", registry)
	}

	tests := []struct {
		name string
		body string
		want string
	}{
		{name: "wrong version", body: `{"version":3,"patches":[]}`, want: "version"},
		{name: "wrong key case", body: `{"Version":1,"patches":[]}`, want: "unknown field"},
		{name: "duplicate key", body: `{"version":1,"version":1,"patches":[]}`, want: "duplicate field"},
		{name: "unknown field", body: `{"version":1,"patches":[],"ready":true}`, want: "unknown field"},
		{name: "missing patches", body: `{"version":1}`, want: "missing required"},
		{name: "null patches", body: `{"version":1,"patches":null}`, want: "must not be null"},
		{name: "trailing json", body: `{"version":1,"patches":[]} 1`, want: "trailing JSON"},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "patches.json")
			if err := os.WriteFile(path, []byte(tt.body), 0o644); err != nil {
				t.Fatal(err)
			}
			_, err := Load(path)
			if err == nil || !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("Load() error = %v, want %q", err, tt.want)
			}
		})
	}
}

func TestLoadRejectsNestedSchemaViolations(t *testing.T) {
	tests := []struct {
		name   string
		mutate func(map[string]any)
		want   string
	}{
		{
			name: "persisted effective state",
			mutate: func(root map[string]any) {
				firstPatch(root)["effectiveState"] = "ready"
			},
			want: "unknown field",
		},
		{
			name: "missing payload locator",
			mutate: func(root map[string]any) {
				delete(firstPayload(root), "locator")
			},
			want: "missing required",
		},
		{
			name: "unsafe payload path",
			mutate: func(root map[string]any) {
				firstPayload(root)["path"] = "../sections/main-product.liquid"
			},
			want: "canonical Shopify path",
		},
		{
			name: "bad reviewed hash",
			mutate: func(root map[string]any) {
				firstPayload(root)["reviewedSha256"] = "abc"
			},
			want: "SHA-256",
		},
		{
			name: "empty payloads",
			mutate: func(root map[string]any) {
				firstPatch(root)["payloads"] = []any{}
			},
			want: "payloads",
		},
		{
			name: "empty evidence",
			mutate: func(root map[string]any) {
				firstPatch(root)["validationEvidence"] = []any{}
			},
			want: "validationEvidence",
		},
		{
			name: "blank reason",
			mutate: func(root map[string]any) {
				firstPatch(root)["reason"] = "   "
			},
			want: "reason",
		},
		{
			name: "ambiguous scope",
			mutate: func(root map[string]any) {
				firstPatch(root)["scope"] = map[string]any{"stores": []any{"alpha"}, "allStores": true}
			},
			want: "scope",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newRegistryFixture(t, "active", true)
			root := readJSONObject(t, fixture.RegistryPath)
			tt.mutate(root)
			path := writeJSONFile(t, fixture.ProjectRoot, "mutated-patches.json", root)
			_, err := Load(path)
			if err == nil || !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("Load() error = %v, want %q", err, tt.want)
			}
		})
	}
}

func TestLoadRejectsRegistryNestedWireParity(t *testing.T) {
	tests := []struct {
		name   string
		mutate func(map[string]any)
		want   string
	}{
		{name: "null risk", mutate: func(root map[string]any) { firstPatch(root)["risk"] = nil }, want: "must not be null"},
		{name: "wrong risk type", mutate: func(root map[string]any) { firstPatch(root)["risk"] = true }, want: "cannot unmarshal"},
		{name: "invalid declared state", mutate: func(root map[string]any) { firstPatch(root)["declaredState"] = "ready" }, want: "declaredState"},
		{name: "invalid risk", mutate: func(root map[string]any) { firstPatch(root)["risk"] = "severe" }, want: "risk is invalid"},
		{name: "invalid strategy", mutate: func(root map[string]any) { firstPatch(root)["upgradeStrategy"] = "copy" }, want: "upgradeStrategy"},
		{name: "symbolic payload oid", mutate: func(root map[string]any) { firstPayload(root)["locator"].(map[string]any)["objectId"] = "HEAD" }, want: "full Git object id"},
		{name: "symbolic vendor revision", mutate: func(root map[string]any) {
			firstPatch(root)["vendorBases"].([]any)[0].(map[string]any)["locator"].(map[string]any)["revision"] = "HEAD"
		}, want: "full Git object id"},
		{name: "duplicate scope store", mutate: func(root map[string]any) {
			firstPatch(root)["scope"].(map[string]any)["stores"] = []any{"alpha", "alpha"}
		}, want: "duplicate store"},
		{name: "empty scope store", mutate: func(root map[string]any) { firstPatch(root)["scope"].(map[string]any)["stores"] = []any{""} }, want: "empty store"},
		{name: "duplicate evidence ref", mutate: func(root map[string]any) {
			refs := firstPatch(root)["validationEvidence"].([]any)
			firstPatch(root)["validationEvidence"] = append(refs, deepCloneMap(refs[0].(map[string]any)))
		}, want: "duplicate evidence ref"},
		{name: "duplicate evidence path", mutate: func(root map[string]any) {
			refs := firstPatch(root)["validationEvidence"].([]any)
			second := deepCloneMap(refs[0].(map[string]any))
			second["sha256"] = strings.Repeat("f", 64)
			firstPatch(root)["validationEvidence"] = append(refs, second)
		}, want: "duplicate evidence path"},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newRegistryFixture(t, "active", true)
			root := readJSONObject(t, fixture.RegistryPath)
			tt.mutate(root)
			_, err := Load(writeJSONFile(t, fixture.ProjectRoot, "mutated-patches.json", root))
			if err == nil || !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("Load() error = %v, want %q", err, tt.want)
			}
		})
	}

	t.Run("wrong case nested key", func(t *testing.T) {
		fixture := newRegistryFixture(t, "active", true)
		body, err := os.ReadFile(fixture.RegistryPath)
		if err != nil {
			t.Fatal(err)
		}
		body = []byte(strings.Replace(string(body), `"risk": "critical"`, `"Risk": "critical"`, 1))
		path := filepath.Join(fixture.ProjectRoot, "wrong-case-patches.json")
		writeBytes(t, path, body)
		if _, err := Load(path); err == nil || !strings.Contains(err.Error(), "unknown field") {
			t.Fatalf("Load() error = %v, want nested exact-case rejection", err)
		}
	})

	t.Run("duplicate nested key", func(t *testing.T) {
		fixture := newRegistryFixture(t, "active", true)
		body, err := os.ReadFile(fixture.RegistryPath)
		if err != nil {
			t.Fatal(err)
		}
		body = []byte(strings.Replace(string(body), `"risk": "critical",`, "\"risk\": \"critical\",\n      \"risk\": \"critical\",", 1))
		path := filepath.Join(fixture.ProjectRoot, "duplicate-patches.json")
		writeBytes(t, path, body)
		if _, err := Load(path); err == nil || !strings.Contains(err.Error(), "duplicate field") {
			t.Fatalf("Load() error = %v, want nested duplicate rejection", err)
		}
	})
}

func TestValidateAcceptsActiveReplacementAndBuildsOwnerIndex(t *testing.T) {
	fixture := newRegistryFixture(t, "active", true)
	registry := mustLoadRegistry(t, fixture.RegistryPath)
	validated, err := Validate(registry, ValidationOptions{
		Context:       testThemeContext(fixture.ProjectRoot),
		ManifestScope: StoreScope{Stores: []string{"alpha"}},
		Selection:     SelectionSnapshot{Selected: []string{fixture.PayloadPath}},
	})
	if err != nil {
		t.Fatalf("Validate() error = %v", err)
	}
	if got := validated.OwnerByPayload[fixture.PayloadPath]; got != "main-product-b2" {
		t.Fatalf("owner = %q, want main-product-b2", got)
	}
	if len(validated.Entries) != 1 {
		t.Fatalf("entries = %d, want 1", len(validated.Entries))
	}
}

func TestValidateRevalidatesTypedRegistryAndReturnsIndependentSnapshot(t *testing.T) {
	fixture := newRegistryFixture(t, "active", true)
	options := ValidationOptions{
		Context:       testThemeContext(fixture.ProjectRoot),
		ManifestScope: StoreScope{Stores: []string{"alpha"}},
		Selection:     SelectionSnapshot{Selected: []string{fixture.PayloadPath}},
	}

	invalid := mustLoadRegistry(t, fixture.RegistryPath)
	invalid.Patches[0].ID = ""
	if _, err := Validate(invalid, options); err == nil || !strings.Contains(err.Error(), "kebab-case") {
		t.Fatalf("Validate(direct invalid Registry) error = %v, want structural rejection", err)
	}
	invalid = mustLoadRegistry(t, fixture.RegistryPath)
	invalid.Patches[0].Risk = "severe"
	if _, err := Validate(invalid, options); err == nil || !strings.Contains(err.Error(), "risk is invalid") {
		t.Fatalf("Validate(direct invalid risk) error = %v, want structural rejection", err)
	}

	registry := mustLoadRegistry(t, fixture.RegistryPath)
	validated, err := Validate(registry, options)
	if err != nil {
		t.Fatalf("Validate() error = %v", err)
	}
	originalPath := validated.Registry.Patches[0].Payloads[0].Path
	originalHash := validated.Entries[0].Payloads[0].ReviewedSHA256

	registry.Patches[0].Payloads[0].Path = "sections/mutated-input.liquid"
	if got := validated.Registry.Patches[0].Payloads[0].Path; got != originalPath {
		t.Fatalf("validated registry aliases input: path = %q, want %q", got, originalPath)
	}
	if got := validated.Entries[0].Payloads[0].Path; got != originalPath {
		t.Fatalf("validated entries alias input: path = %q, want %q", got, originalPath)
	}
	if got := validated.OwnerByPayload[originalPath]; got != "main-product-b2" {
		t.Fatalf("owner snapshot changed after input mutation: %q", got)
	}
	if _, exists := validated.OwnerByPayload["sections/mutated-input.liquid"]; exists {
		t.Fatal("owner snapshot unexpectedly contains mutated input path")
	}

	validated.Registry.Patches[0].Payloads[0].ReviewedSHA256 = strings.Repeat("f", 64)
	if got := validated.Entries[0].Payloads[0].ReviewedSHA256; got != originalHash {
		t.Fatalf("validated views alias each other: hash = %q, want %q", got, originalHash)
	}
}

func TestValidateRejectsDuplicateIdentityOwnerScopeAndPartialSelection(t *testing.T) {
	tests := []struct {
		name    string
		mutate  func(map[string]any)
		scope   StoreScope
		selects []string
		want    string
	}{
		{
			name: "duplicate patch id",
			mutate: func(root map[string]any) {
				patches := root["patches"].([]any)
				patches = append(patches, deepCloneMap(patches[0].(map[string]any)))
				root["patches"] = patches
			},
			scope: StoreScope{Stores: []string{"alpha"}},
			want:  "duplicate patch id",
		},
		{
			name: "duplicate payload owner",
			mutate: func(root map[string]any) {
				patches := root["patches"].([]any)
				second := deepCloneMap(patches[0].(map[string]any))
				second["id"] = "second-owner"
				patches = append(patches, second)
				root["patches"] = patches
			},
			scope: StoreScope{Stores: []string{"alpha"}},
			want:  "duplicate owner",
		},
		{
			name:   "patch scope outside manifest",
			mutate: func(map[string]any) {},
			scope:  StoreScope{Stores: []string{"beta"}},
			want:   "manifest scope",
		},
		{
			name: "partial multi-file selection",
			mutate: func(root map[string]any) {
				patch := firstPatch(root)
				payload := deepCloneMap(firstPayload(root))
				payload["path"] = "snippets/paired.liquid"
				patch["payloads"] = append(patch["payloads"].([]any), payload)
				base := deepCloneMap(patch["vendorBases"].([]any)[0].(map[string]any))
				base["path"] = "snippets/paired.liquid"
				base["locator"].(map[string]any)["treePath"] = "theme/snippets/paired.liquid"
				patch["vendorBases"] = append(patch["vendorBases"].([]any), base)
			},
			scope:   StoreScope{Stores: []string{"alpha"}},
			selects: []string{"sections/main-product.liquid"},
			want:    "partial selection",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newRegistryFixture(t, "active", true)
			root := readJSONObject(t, fixture.RegistryPath)
			tt.mutate(root)
			registry, loadErr := Load(writeJSONFile(t, fixture.ProjectRoot, "mutated-patches.json", root))
			if loadErr != nil {
				if strings.Contains(loadErr.Error(), tt.want) {
					return
				}
				t.Fatalf("Load() error = %v, want %q", loadErr, tt.want)
			}
			selected := tt.selects
			if selected == nil {
				selected = []string{fixture.PayloadPath}
			}
			_, err := Validate(registry, ValidationOptions{
				Context:       testThemeContext(fixture.ProjectRoot),
				ManifestScope: tt.scope,
				Selection:     SelectionSnapshot{Selected: selected},
			})
			if err == nil || !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("Validate() error = %v, want %q", err, tt.want)
			}
		})
	}
}

func TestValidateRejectsEvidenceBytesMapsCalendarAndNestedHash(t *testing.T) {
	tests := []struct {
		name   string
		mutate func(t *testing.T, fixture registryFixture, root map[string]any)
		want   string
	}{
		{
			name: "review evidence bytes mismatch",
			mutate: func(_ *testing.T, _ registryFixture, root map[string]any) {
				firstEvidence(root)["sha256"] = strings.Repeat("d", 64)
			},
			want: "evidence SHA-256",
		},
		{
			name: "review evidence map mismatch",
			mutate: func(t *testing.T, fixture registryFixture, root map[string]any) {
				review := readJSONObject(t, fixture.ReviewPath)
				review["patchId"] = "other-patch"
				body := marshalJSON(t, review)
				if err := os.WriteFile(fixture.ReviewPath, body, 0o644); err != nil {
					t.Fatal(err)
				}
				firstEvidence(root)["sha256"] = sha256Hex(body)
			},
			want: "patch id",
		},
		{
			name: "invalid reviewedAt calendar",
			mutate: func(t *testing.T, fixture registryFixture, root map[string]any) {
				review := readJSONObject(t, fixture.ReviewPath)
				review["reviewedAt"] = "2026-02-31T25:61:61Z"
				body := marshalJSON(t, review)
				if err := os.WriteFile(fixture.ReviewPath, body, 0o644); err != nil {
					t.Fatal(err)
				}
				firstEvidence(root)["sha256"] = sha256Hex(body)
			},
			want: "reviewedAt",
		},
		{
			name: "nested validation hash mismatch",
			mutate: func(t *testing.T, fixture registryFixture, _ map[string]any) {
				if err := os.WriteFile(fixture.NestedEvidencePath, []byte("changed\n"), 0o644); err != nil {
					t.Fatal(err)
				}
			},
			want: "nested evidence SHA-256",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newRegistryFixture(t, "active", true)
			root := readJSONObject(t, fixture.RegistryPath)
			tt.mutate(t, fixture, root)
			registry := mustLoadRegistry(t, writeJSONFile(t, fixture.ProjectRoot, "mutated-patches.json", root))
			_, err := Validate(registry, ValidationOptions{
				Context:       testThemeContext(fixture.ProjectRoot),
				ManifestScope: StoreScope{Stores: []string{"alpha"}},
				Selection:     SelectionSnapshot{Selected: []string{fixture.PayloadPath}},
			})
			if err == nil || !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("Validate() error = %v, want %q", err, tt.want)
			}
		})
	}
}

func TestValidateRejectsPatchReviewEvidenceWireParity(t *testing.T) {
	tests := []struct {
		name   string
		mutate func(map[string]any)
		want   string
	}{
		{name: "wrong case root field", mutate: func(review map[string]any) { review["Result"] = review["result"]; delete(review, "result") }, want: "unknown field"},
		{name: "unknown root field", mutate: func(review map[string]any) { review["extra"] = true }, want: "unknown field"},
		{name: "missing root field", mutate: func(review map[string]any) { delete(review, "reviewer") }, want: "missing required"},
		{name: "null root field", mutate: func(review map[string]any) { review["reviewer"] = nil }, want: "must not be null"},
		{name: "wrong map type", mutate: func(review map[string]any) { review["reviewedPayloadHashes"] = []any{} }, want: "JSON object"},
		{name: "empty payload locator map", mutate: func(review map[string]any) { review["reviewedPayloadLocators"] = map[string]any{} }, want: "locator map must not be empty"},
		{name: "symbolic payload locator", mutate: func(review map[string]any) {
			locators := review["reviewedPayloadLocators"].(map[string]any)
			locators["sections/main-product.liquid"].(map[string]any)["objectId"] = "HEAD"
		}, want: "full Git object id"},
		{name: "empty payload hash map", mutate: func(review map[string]any) { review["reviewedPayloadHashes"] = map[string]any{} }, want: "hash map must not be empty"},
		{name: "empty validations", mutate: func(review map[string]any) { review["validations"] = []any{} }, want: "validations must not be empty"},
		{name: "non approved review", mutate: func(review map[string]any) { review["result"] = "rejected" }, want: "must be approved"},
		{name: "failed validation", mutate: func(review map[string]any) { review["validations"].([]any)[0].(map[string]any)["result"] = "fail" }, want: "validation result must be pass"},
		{name: "invalid validation kind", mutate: func(review map[string]any) { review["validations"].([]any)[0].(map[string]any)["kind"] = "lint" }, want: "validation kind is invalid"},
		{name: "wrong case validation key", mutate: func(review map[string]any) {
			validation := review["validations"].([]any)[0].(map[string]any)
			validation["Result"] = validation["result"]
			delete(validation, "result")
		}, want: "unknown field"},
		{name: "null nested evidence", mutate: func(review map[string]any) { review["validations"].([]any)[0].(map[string]any)["evidence"] = nil }, want: "JSON object"},
		{name: "blank reviewer", mutate: func(review map[string]any) { review["reviewer"] = "  " }, want: "reviewer"},
		{name: "non UTC reviewedAt", mutate: func(review map[string]any) { review["reviewedAt"] = "2026-01-10T12:00:00+08:00" }, want: "reviewedAt"},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newRegistryFixture(t, "active", true)
			root := readJSONObject(t, fixture.RegistryPath)
			review := readJSONObject(t, fixture.ReviewPath)
			tt.mutate(review)
			body := marshalJSON(t, review)
			writeBytes(t, fixture.ReviewPath, body)
			firstEvidence(root)["sha256"] = sha256Hex(body)
			registry := mustLoadRegistry(t, writeJSONFile(t, fixture.ProjectRoot, "mutated-patches.json", root))
			_, err := Validate(registry, validationOptionsForFixture(fixture))
			if err == nil || !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("Validate() error = %v, want %q", err, tt.want)
			}
		})
	}

	for _, tt := range []struct {
		name   string
		mutate func(string) string
		want   string
	}{
		{name: "duplicate root field", mutate: func(body string) string {
			return strings.Replace(body, `"result": "approved",`, "\"result\": \"approved\",\n  \"result\": \"approved\",", 1)
		}, want: "duplicate field"},
		{name: "trailing json", mutate: func(body string) string { return body + " true" }, want: "trailing JSON"},
	} {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newRegistryFixture(t, "active", true)
			root := readJSONObject(t, fixture.RegistryPath)
			body, err := os.ReadFile(fixture.ReviewPath)
			if err != nil {
				t.Fatal(err)
			}
			mutated := []byte(tt.mutate(string(body)))
			writeBytes(t, fixture.ReviewPath, mutated)
			firstEvidence(root)["sha256"] = sha256Hex(mutated)
			registry := mustLoadRegistry(t, writeJSONFile(t, fixture.ProjectRoot, "mutated-patches.json", root))
			_, err = Validate(registry, validationOptionsForFixture(fixture))
			if err == nil || !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("Validate() error = %v, want %q", err, tt.want)
			}
		})
	}
}

func TestReviewMapValidationUsesStableSortedPathOrder(t *testing.T) {
	hashRaw := json.RawMessage(`{"snippets/z.liquid":"bad","assets/a.css":"bad"}`)
	locatorRaw := json.RawMessage(`{"snippets/z.liquid":{"kind":"git-blob","objectId":"HEAD"},"assets/a.css":{"kind":"git-blob","objectId":"HEAD"}}`)
	for index := 0; index < 50; index++ {
		if _, err := parseHashMap(hashRaw, true); err == nil || !strings.Contains(err.Error(), `"assets/a.css"`) {
			t.Fatalf("parseHashMap() iteration %d error = %v, want first sorted path", index, err)
		}
		if _, err := parseLocatorMap(locatorRaw); err == nil || !strings.Contains(err.Error(), `"assets/a.css"`) {
			t.Fatalf("parseLocatorMap() iteration %d error = %v, want first sorted path", index, err)
		}
	}
}

func TestReplacementRelationshipErrorUsesPayloadOrder(t *testing.T) {
	patch := PatchEntry{
		ID:              "stable-order",
		UpgradeStrategy: "three-way-rebase",
		Payloads: []PayloadReview{
			{Path: "snippets/z.liquid"},
			{Path: "assets/a.css"},
		},
	}
	for index := 0; index < 50; index++ {
		if err := validatePatchRelationships(patch); err == nil || !strings.Contains(err.Error(), `"snippets/z.liquid"`) {
			t.Fatalf("validatePatchRelationships() iteration %d error = %v, want payload order", index, err)
		}
	}
}

func TestValidateRejectsEvidenceSymlinkEscape(t *testing.T) {
	fixture := newRegistryFixture(t, "active", true)
	root := readJSONObject(t, fixture.RegistryPath)
	body, err := os.ReadFile(fixture.ReviewPath)
	if err != nil {
		t.Fatal(err)
	}
	outside := filepath.Join(t.TempDir(), "review.json")
	if err := os.WriteFile(outside, body, 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(fixture.ReviewPath); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, fixture.ReviewPath); err != nil {
		t.Skipf("symlink unsupported: %v", err)
	}
	firstEvidence(root)["sha256"] = sha256Hex(body)
	registry := mustLoadRegistry(t, writeJSONFile(t, fixture.ProjectRoot, "mutated-patches.json", root))
	_, err = Validate(registry, ValidationOptions{
		Context:       testThemeContext(fixture.ProjectRoot),
		ManifestScope: StoreScope{Stores: []string{"alpha"}},
		Selection:     SelectionSnapshot{Selected: []string{fixture.PayloadPath}},
	})
	if err == nil || !strings.Contains(err.Error(), "symlink") {
		t.Fatalf("Validate() error = %v, want symlink rejection", err)
	}
}

func TestEvidenceReaderPinsProjectRootAcrossPathReplacement(t *testing.T) {
	parent := t.TempDir()
	project := filepath.Join(parent, "project")
	originalBody := []byte("original evidence\n")
	writeBytes(t, filepath.Join(project, "specs", "evidence", "proof.json"), originalBody)

	reader, err := newEvidenceReader(project, "theme")
	if err != nil {
		t.Fatalf("newEvidenceReader() error = %v", err)
	}
	defer reader.Close()

	moved := filepath.Join(parent, "project-moved")
	if err := os.Rename(project, moved); err != nil {
		t.Fatal(err)
	}
	outside := filepath.Join(parent, "outside")
	writeBytes(t, filepath.Join(outside, "specs", "evidence", "proof.json"), []byte("hostile replacement\n"))
	if err := os.Symlink(outside, project); err != nil {
		t.Skipf("symlink unsupported: %v", err)
	}

	body, err := reader.Read("specs/evidence/proof.json")
	if err != nil {
		t.Fatalf("Read() error = %v", err)
	}
	if string(body) != string(originalBody) {
		t.Fatalf("Read() = %q, want pinned original bytes %q", body, originalBody)
	}
}

func TestEvidenceReaderRejectsPathReplacementDuringRead(t *testing.T) {
	project := t.TempDir()
	target := filepath.Join(project, "specs", "evidence", "proof.json")
	writeBytes(t, target, []byte("approved bytes\n"))
	reader, err := newEvidenceReader(project, "theme")
	if err != nil {
		t.Fatal(err)
	}
	defer reader.Close()
	var hookErr error
	reader.beforeRead = func() {
		moved := target + ".moved"
		if err := os.Rename(target, moved); err != nil {
			hookErr = err
			return
		}
		hookErr = os.WriteFile(target, []byte("replacement bytes\n"), 0o644)
	}
	_, err = reader.Read("specs/evidence/proof.json")
	if hookErr != nil {
		t.Fatal(hookErr)
	}
	if err == nil || !strings.Contains(err.Error(), "changed during read") {
		t.Fatalf("Read() error = %v, want post-read identity rejection", err)
	}
}

func TestValidateRejectsNestedEvidenceSymlinkAndNonRegularFile(t *testing.T) {
	t.Run("nested directory symlink", func(t *testing.T) {
		fixture := newRegistryFixture(t, "active", true)
		root := readJSONObject(t, fixture.RegistryPath)
		reviewBody, err := os.ReadFile(fixture.ReviewPath)
		if err != nil {
			t.Fatal(err)
		}
		outside := filepath.Join(t.TempDir(), "outside")
		writeBytes(t, filepath.Join(outside, "review.json"), reviewBody)
		if err := os.Remove(fixture.ReviewPath); err != nil {
			t.Fatal(err)
		}
		if err := os.Remove(fixture.NestedEvidencePath); err != nil {
			t.Fatal(err)
		}
		if err := os.Remove(filepath.Dir(fixture.ReviewPath)); err != nil {
			t.Fatal(err)
		}
		if err := os.Symlink(outside, filepath.Dir(fixture.ReviewPath)); err != nil {
			t.Skipf("symlink unsupported: %v", err)
		}
		firstEvidence(root)["sha256"] = sha256Hex(reviewBody)
		registry := mustLoadRegistry(t, writeJSONFile(t, fixture.ProjectRoot, "mutated-patches.json", root))
		_, err = Validate(registry, validationOptionsForFixture(fixture))
		if err == nil || !strings.Contains(err.Error(), "symlink") {
			t.Fatalf("Validate() error = %v, want nested symlink rejection", err)
		}
	})

	t.Run("final directory", func(t *testing.T) {
		fixture := newRegistryFixture(t, "active", true)
		root := readJSONObject(t, fixture.RegistryPath)
		if err := os.Remove(fixture.ReviewPath); err != nil {
			t.Fatal(err)
		}
		if err := os.Mkdir(fixture.ReviewPath, 0o755); err != nil {
			t.Fatal(err)
		}
		registry := mustLoadRegistry(t, writeJSONFile(t, fixture.ProjectRoot, "mutated-patches.json", root))
		_, err := Validate(registry, validationOptionsForFixture(fixture))
		if err == nil || !strings.Contains(err.Error(), "regular file") {
			t.Fatalf("Validate() error = %v, want regular file rejection", err)
		}
	})
}

func TestValidateRequiresEveryReviewEvidenceReference(t *testing.T) {
	fixture := newRegistryFixture(t, "active", true)
	root := readJSONObject(t, fixture.RegistryPath)
	reviewBody, err := os.ReadFile(fixture.ReviewPath)
	if err != nil {
		t.Fatal(err)
	}
	secondRel := "reviews/evidence/second-review.json"
	writeBytes(t, filepath.Join(fixture.ProjectRoot, filepath.FromSlash(secondRel)), reviewBody)
	patch := firstPatch(root)
	patch["validationEvidence"] = append(patch["validationEvidence"].([]any), map[string]any{
		"path": secondRel, "sha256": sha256Hex(reviewBody),
	})
	registry := mustLoadRegistry(t, writeJSONFile(t, fixture.ProjectRoot, "mutated-patches.json", root))
	if _, err := Validate(registry, validationOptionsForFixture(fixture)); err != nil {
		t.Fatalf("Validate(two valid review refs) error = %v", err)
	}

	second := readJSONObject(t, filepath.Join(fixture.ProjectRoot, filepath.FromSlash(secondRel)))
	second["result"] = "rejected"
	secondBody := marshalJSON(t, second)
	writeBytes(t, filepath.Join(fixture.ProjectRoot, filepath.FromSlash(secondRel)), secondBody)
	patch["validationEvidence"].([]any)[1].(map[string]any)["sha256"] = sha256Hex(secondBody)
	registry = mustLoadRegistry(t, writeJSONFile(t, fixture.ProjectRoot, "mutated-patches.json", root))
	_, err = Validate(registry, validationOptionsForFixture(fixture))
	if err == nil || !strings.Contains(err.Error(), "must be approved") {
		t.Fatalf("Validate() error = %v, want second evidence semantic failure", err)
	}
}

func TestValidateRejectsNestedValidationEvidenceSymlinkAndNonRegular(t *testing.T) {
	tests := []struct {
		name  string
		setup func(t *testing.T, fixture registryFixture, nestedRel string)
		want  string
	}{
		{
			name: "final symlink",
			setup: func(t *testing.T, fixture registryFixture, nestedRel string) {
				outside := filepath.Join(t.TempDir(), "proof.json")
				writeBytes(t, outside, []byte("nested proof\n"))
				target := filepath.Join(fixture.ProjectRoot, filepath.FromSlash(nestedRel))
				if err := os.Symlink(outside, target); err != nil {
					t.Skipf("symlink unsupported: %v", err)
				}
			},
			want: "symlink",
		},
		{
			name: "parent symlink",
			setup: func(t *testing.T, fixture registryFixture, nestedRel string) {
				outside := filepath.Join(t.TempDir(), "outside")
				writeBytes(t, filepath.Join(outside, "proof.json"), []byte("nested proof\n"))
				parent := filepath.Dir(filepath.Join(fixture.ProjectRoot, filepath.FromSlash(nestedRel)))
				if err := os.Remove(parent); err != nil {
					t.Fatal(err)
				}
				if err := os.Symlink(outside, parent); err != nil {
					t.Skipf("symlink unsupported: %v", err)
				}
			},
			want: "symlink",
		},
		{
			name: "final directory",
			setup: func(t *testing.T, fixture registryFixture, nestedRel string) {
				target := filepath.Join(fixture.ProjectRoot, filepath.FromSlash(nestedRel))
				if err := os.Mkdir(target, 0o755); err != nil {
					t.Fatal(err)
				}
			},
			want: "regular file",
		},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			fixture := newRegistryFixture(t, "active", true)
			root := readJSONObject(t, fixture.RegistryPath)
			review := readJSONObject(t, fixture.ReviewPath)
			nestedRel := "reviews/nested-link/proof.json"
			nestedBody := []byte("nested proof\n")
			review["validations"].([]any)[0].(map[string]any)["evidence"] = map[string]any{
				"path": nestedRel, "sha256": sha256Hex(nestedBody),
			}
			reviewBody := marshalJSON(t, review)
			writeBytes(t, fixture.ReviewPath, reviewBody)
			firstEvidence(root)["sha256"] = sha256Hex(reviewBody)
			if err := os.MkdirAll(filepath.Dir(filepath.Join(fixture.ProjectRoot, filepath.FromSlash(nestedRel))), 0o755); err != nil {
				t.Fatal(err)
			}
			tt.setup(t, fixture, nestedRel)
			registry := mustLoadRegistry(t, writeJSONFile(t, fixture.ProjectRoot, "mutated-patches.json", root))
			_, err := Validate(registry, validationOptionsForFixture(fixture))
			if err == nil || !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("Validate() error = %v, want %q", err, tt.want)
			}
		})
	}
}

func TestValidateRetiredHistoryRejectsResidueAndSelection(t *testing.T) {
	fixture := newRegistryFixture(t, "retired", false)
	registry := mustLoadRegistry(t, fixture.RegistryPath)
	options := ValidationOptions{
		Context:       testThemeContext(fixture.ProjectRoot),
		ManifestScope: StoreScope{AllStores: true},
		Selection:     SelectionSnapshot{},
	}
	if _, err := Validate(registry, options); err != nil {
		t.Fatalf("historical Validate() error = %v", err)
	}

	if err := os.MkdirAll(filepath.Dir(filepath.Join(fixture.OverlayRoot, fixture.PayloadPath)), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(fixture.OverlayRoot, fixture.PayloadPath), []byte("residue"), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := Validate(registry, options); err == nil || !strings.Contains(err.Error(), "retired payload residue") {
		t.Fatalf("residue error = %v", err)
	}
	if err := os.Remove(filepath.Join(fixture.OverlayRoot, fixture.PayloadPath)); err != nil {
		t.Fatal(err)
	}
	options.Selection.Selected = []string{fixture.PayloadPath}
	if _, err := Validate(registry, options); err == nil || !strings.Contains(err.Error(), "retired patch") {
		t.Fatalf("selection error = %v", err)
	}
}

type registryFixture struct {
	ProjectRoot        string
	OverlayRoot        string
	RegistryPath       string
	ReviewPath         string
	NestedEvidencePath string
	PayloadPath        string
}

func newRegistryFixture(t *testing.T, state string, replacement bool) registryFixture {
	t.Helper()
	project := t.TempDir()
	overlayRoot := filepath.Join(project, "overlays")
	if err := os.MkdirAll(overlayRoot, 0o755); err != nil {
		t.Fatal(err)
	}
	payloadPath := "sections/main-product.liquid"
	patchID := "main-product-b2"
	stores := []any{"alpha"}
	allStores := false
	if state == "retired" {
		payloadPath = "snippets/retired-example.liquid"
		patchID = "retired-patch"
		stores = []any{}
		allStores = true
	}
	nestedRel := "specs/evidence/validation.json"
	nestedBody := []byte("{\"status\":\"pass\"}\n")
	nestedPath := filepath.Join(project, filepath.FromSlash(nestedRel))
	writeBytes(t, nestedPath, nestedBody)

	payloadHash := strings.Repeat("a", 64)
	payloadOID := strings.Repeat("2", 40)
	vendorHashes := map[string]any{}
	vendorBases := []any{}
	strategy := "additive-review"
	if replacement {
		vendorHashes[payloadPath] = strings.Repeat("b", 64)
		vendorBases = []any{map[string]any{
			"path": payloadPath,
			"locator": map[string]any{
				"kind": "git-object", "revision": strings.Repeat("1", 40), "treePath": "theme/" + payloadPath,
			},
			"reviewedSha256": strings.Repeat("b", 64),
		}}
		strategy = "three-way-rebase"
	}
	review := map[string]any{
		"schemaVersion":        1,
		"patchId":              patchID,
		"result":               "approved",
		"reviewedVendorHashes": vendorHashes,
		"reviewedPayloadLocators": map[string]any{
			payloadPath: map[string]any{"kind": "git-blob", "objectId": payloadOID},
		},
		"reviewedPayloadHashes": map[string]any{payloadPath: payloadHash},
		"validations": []any{map[string]any{
			"kind":     "test",
			"evidence": map[string]any{"path": nestedRel, "sha256": sha256Hex(nestedBody)},
			"result":   "pass",
		}},
		"reviewer":   "fixture-reviewer",
		"reviewedAt": "2026-01-10T04:00:00Z",
	}
	reviewRel := "specs/evidence/review.json"
	reviewBody := marshalJSON(t, review)
	reviewPath := filepath.Join(project, filepath.FromSlash(reviewRel))
	writeBytes(t, reviewPath, reviewBody)

	registry := map[string]any{
		"version": 1,
		"patches": []any{map[string]any{
			"id":            patchID,
			"declaredState": state,
			"scope":         map[string]any{"stores": stores, "allStores": allStores},
			"reason":        "Auditable patch reason",
			"risk":          "critical",
			"payloads": []any{map[string]any{
				"path":           payloadPath,
				"locator":        map[string]any{"kind": "git-blob", "objectId": payloadOID},
				"reviewedSha256": payloadHash,
			}},
			"vendorBases":        vendorBases,
			"upgradeStrategy":    strategy,
			"validationEvidence": []any{map[string]any{"path": reviewRel, "sha256": sha256Hex(reviewBody)}},
			"exitCondition":      "Vendor capability replaces the customization.",
		}},
	}
	registryPath := writeJSONFile(t, overlayRoot, "patches.json", registry)
	return registryFixture{
		ProjectRoot: project, OverlayRoot: overlayRoot, RegistryPath: registryPath,
		ReviewPath: reviewPath, NestedEvidencePath: nestedPath, PayloadPath: payloadPath,
	}
}

func mustLoadRegistry(t *testing.T, path string) Registry {
	t.Helper()
	registry, err := Load(path)
	if err != nil {
		t.Fatalf("Load(%s) error = %v", path, err)
	}
	return registry
}

func validationOptionsForFixture(fixture registryFixture) ValidationOptions {
	return ValidationOptions{
		Context:       testThemeContext(fixture.ProjectRoot),
		ManifestScope: StoreScope{Stores: []string{"alpha"}},
		Selection:     SelectionSnapshot{Selected: []string{fixture.PayloadPath}},
	}
}

func firstPatch(root map[string]any) map[string]any {
	return root["patches"].([]any)[0].(map[string]any)
}

func firstPayload(root map[string]any) map[string]any {
	return firstPatch(root)["payloads"].([]any)[0].(map[string]any)
}

func firstEvidence(root map[string]any) map[string]any {
	return firstPatch(root)["validationEvidence"].([]any)[0].(map[string]any)
}

func readJSONObject(t *testing.T, path string) map[string]any {
	t.Helper()
	body, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var value map[string]any
	if err := json.Unmarshal(body, &value); err != nil {
		t.Fatal(err)
	}
	return value
}

func deepCloneMap(value map[string]any) map[string]any {
	body, _ := json.Marshal(value)
	var clone map[string]any
	_ = json.Unmarshal(body, &clone)
	return clone
}

func writeJSONFile(t *testing.T, root, relative string, value any) string {
	t.Helper()
	path := filepath.Join(root, filepath.FromSlash(relative))
	writeBytes(t, path, marshalJSON(t, value))
	return path
}

func marshalJSON(t *testing.T, value any) []byte {
	t.Helper()
	body, err := json.MarshalIndent(value, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	return append(body, '\n')
}

func writeBytes(t *testing.T, path string, body []byte) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, body, 0o644); err != nil {
		t.Fatal(err)
	}
}

func sha256Hex(body []byte) string {
	sum := sha256.Sum256(body)
	return hex.EncodeToString(sum[:])
}
