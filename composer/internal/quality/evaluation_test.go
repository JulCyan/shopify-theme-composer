package quality

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/patchregistry"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themeenv"
)

// Use the same frozen composition path as delivery.Service.
func deploymentEvaluation(t *testing.T, root string) overlay.EvaluationReport {
	t.Helper()
	p, err := project.Load(root)
	if err != nil {
		t.Fatal(err)
	}
	b, err := theme.ComposeForPurpose(t.Context(), p, "alpha", overlay.PurposeDeploy)
	if err != nil {
		t.Fatal(err)
	}
	if err := ValidateDeliverableEvaluation(b.Evaluation); err != nil {
		t.Fatal(err)
	}
	return b.Evaluation
}

func TestValidateDeliverableEvaluationRejectsLegacyV1ArtifactIdentity(t *testing.T) {
	tmp := testutil.Root(t)
	project := filepath.Join(tmp, "project")

	writeProject(t, project)

	evaluation := deploymentEvaluation(t, project)
	legacy := evaluation
	legacy.MaterializedRootHashAlgorithm = "theme-tree-sha256-v1"

	if err := ValidateDeliverableEvaluation(legacy); err == nil {
		t.Fatal("deploy governance accepted legacy v1 artifact identity for a current deploy")
	}
}

func TestDeployEvaluationSemanticValidatorRejectsSchemaEquivalentDrift(t *testing.T) {
	project := filepath.Join(testutil.Root(t), "project")

	writeProject(t, project)
	evaluation := deploymentEvaluation(t, project)
	ready := patchregistry.StateReady
	hash := strings.Repeat("0", 64)
	evaluation.SelectedFiles = []string{"sections/a.liquid"}
	evaluation.Patches = []overlay.PatchEvaluation{{
		PatchID: "test-patch", DeclaredState: "active", EffectiveState: &ready,
		Applicable: true, Selected: true, Materialized: true,
		ReviewedVendorHashes: map[string]string{}, CurrentVendorHashes: map[string]string{},
		ReviewedPayloadHashes: map[string]string{"sections/a.liquid": hash},
		CurrentPayloadHashes:  map[string]string{"sections/a.liquid": hash},
		Findings:              []patchregistry.Finding{},
	}}

	tests := []struct {
		name   string
		mutate func(*overlay.EvaluationReport)
	}{
		{name: "source path drift", mutate: func(value *overlay.EvaluationReport) { value.SourceDir = "another-base" }},
		{name: "nil selected array", mutate: func(value *overlay.EvaluationReport) { value.SelectedFiles = nil }},
		{name: "duplicate selected path", mutate: func(value *overlay.EvaluationReport) {
			value.SelectedFiles = append(value.SelectedFiles, value.SelectedFiles[0])
		}},
		{name: "duplicate patch id", mutate: func(value *overlay.EvaluationReport) {
			value.Patches = append(value.Patches, value.Patches[0])
		}},
		{name: "unknown effective state", mutate: func(value *overlay.EvaluationReport) {
			state := patchregistry.EffectiveState("future")
			value.Patches[0].EffectiveState = &state
		}},
		{name: "retired applicable", mutate: func(value *overlay.EvaluationReport) {
			value.Patches[0].DeclaredState = "retired"
			value.Patches[0].Applicable = true
		}},
		{name: "nil hash map", mutate: func(value *overlay.EvaluationReport) {
			value.Patches[0].CurrentPayloadHashes = nil
		}},
		{name: "ready without current payload", mutate: func(value *overlay.EvaluationReport) {
			value.Patches[0].CurrentPayloadHashes = map[string]string{}
		}},
		{name: "ready payload hash drift", mutate: func(value *overlay.EvaluationReport) {
			value.Patches[0].CurrentPayloadHashes["sections/a.liquid"] = strings.Repeat("1", 64)
		}},
		{name: "ready vendor hash drift", mutate: func(value *overlay.EvaluationReport) {
			value.Patches[0].ReviewedVendorHashes["sections/a.liquid"] = strings.Repeat("0", 64)
			value.Patches[0].CurrentVendorHashes["sections/a.liquid"] = strings.Repeat("1", 64)
		}},
		{name: "unowned selected path", mutate: func(value *overlay.EvaluationReport) {
			value.SelectedFiles = append(value.SelectedFiles, "snippets/unowned.liquid")
		}},
		{name: "payload key absent from selection", mutate: func(value *overlay.EvaluationReport) {
			value.Patches[0].ReviewedPayloadHashes = map[string]string{"sections/b.liquid": hash}
			value.Patches[0].CurrentPayloadHashes = map[string]string{"sections/b.liquid": hash}
		}},
		{name: "selected applicable not materialized", mutate: func(value *overlay.EvaluationReport) {
			value.Patches[0].Materialized = false
		}},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			value := cloneEvaluationForTest(t, evaluation)
			tt.mutate(&value)
			if err := ValidateDeliverableEvaluation(value); err == nil {
				t.Fatal("validateDeliverableEvaluation accepted semantic drift")
			}
		})
	}
}

func TestDeployEvaluationV2AllowsUnownedManagedAdditives(t *testing.T) {
	project := filepath.Join(testutil.Root(t), "project")

	writeProject(t, project)
	writeFile(t, filepath.Join(project, "overlays", "patches.json"), `{"version":2,"patches":[]}`)
	writeFile(t, filepath.Join(project, "overlays", "snippets", "additive.liquid"), "additive")

	evaluation := deploymentEvaluation(t, project)
	if err := ValidateDeliverableEvaluation(evaluation); err != nil {
		t.Fatalf("v2 managed additive rejected: %v", err)
	}

	drifted := cloneEvaluationForTest(t, evaluation)
	drifted.SchemaVersion = 1
	drifted.RegistrySchemaVersion = 1
	if err := ValidateDeliverableEvaluation(drifted); err == nil || !strings.Contains(err.Error(), "no patch owner") {
		t.Fatalf("v1 unowned selected path error = %v, want owner rejection", err)
	}
}

func cloneEvaluationForTest(t *testing.T, value overlay.EvaluationReport) overlay.EvaluationReport {
	t.Helper()
	body, err := json.Marshal(value)
	if err != nil {
		t.Fatal(err)
	}
	var clone overlay.EvaluationReport
	if err := json.Unmarshal(body, &clone); err != nil {
		t.Fatal(err)
	}
	return clone
}

func writeProject(t *testing.T, project string) {
	t.Helper()
	writeFile(t, filepath.Join(project, "theme", "layout", "theme.liquid"), "theme")
	writeFile(t, filepath.Join(project, "theme", "config", "settings_schema.json"), `[{"name":"theme_info","theme_name":"Fixture Theme","theme_author":"Fixture Author","theme_version":"3.4.5"}]`)
	writeFile(t, filepath.Join(project, "theme", "templates", "product.json"), `{"sections":{},"order":[],"source":true}`)
	writeFile(t, filepath.Join(project, "stores", "alpha", "templates", "product.json"), `{"sections":{},"order":[],"store":true}`)
	writeFile(t, filepath.Join(project, "composer.yaml"), storeRegistryYAML())
	writeOverlayManifest(t, project)
	writeFile(t, filepath.Join(project, "overlays", "patches.json"), `{"version":1,"patches":[]}`)
	command := themeenv.GitCommandContext(t.Context(), "init", "-q")
	command.Dir = project
	if output, err := command.CombinedOutput(); err != nil {
		t.Fatalf("git init: %v: %s", err, output)
	}
}

func writeOverlayManifest(t *testing.T, project string) {
	t.Helper()
	writeFile(t, filepath.Join(project, "overlays", "manifest.json"), `{
	  "version": 2,
	  "id": "overlay-runtime-alpha",
	  "includeMode": "all",
	  "includes": [],
	  "excludes": [],
	  "stores": ["alpha"],
	  "allStores": false
}`)
}

func storeRegistryYAML() string {
	return `version: 2
project: fixture
remote_owned_patterns:
- assets/remote-*
- '**/remoteapp*'
- '**/external-*'
- templates/*.remoteapp*
stores:
  alpha:
    domain: alpha.myshopify.com
`
}

func writeFile(t *testing.T, path string, content string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(content), 0o644); err != nil {
		t.Fatal(err)
	}
}
