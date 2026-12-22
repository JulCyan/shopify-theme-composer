package patchregistry

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestLoadPatchRegistryV2Replacement(t *testing.T) {
	root := t.TempDir()
	path := filepath.Join(root, "patches.json")
	body := `{
  "version": 2,
  "patches": [{
    "id": "theme-layout-hook",
    "declaredState": "active",
    "placement": "overlay-replacement",
    "scope": {"stores": [], "allStores": true},
    "reason": "Expose the shared extension hook.",
    "risk": "high",
    "changes": [{
      "path": "layout/theme.liquid",
      "oldVendor": {
        "locator": {"kind": "git-object", "revision": "` + strings.Repeat("1", 40) + `", "treePath": "theme/layout/theme.liquid"},
        "sha256": "` + strings.Repeat("a", 64) + `"
      },
      "currentPatched": {
        "locator": {"kind": "git-blob", "objectId": "` + strings.Repeat("2", 40) + `"},
        "sha256": "` + strings.Repeat("b", 64) + `"
      }
    }],
    "validationEvidence": [{"path": "specs/evidence/review.json", "sha256": "` + strings.Repeat("c", 64) + `"}],
    "exitCondition": "Vendor exposes an equivalent hook."
  }]
}`
	if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}

	registry, err := Load(path)
	if err != nil {
		t.Fatalf("Load() error = %v", err)
	}
	if registry.Version != 2 || len(registry.Patches) != 1 {
		t.Fatalf("registry = %+v", registry)
	}
	patch := registry.Patches[0]
	if patch.Placement != PlacementOverlayReplacement || len(patch.Changes) != 1 {
		t.Fatalf("patch = %+v", patch)
	}
	if len(patch.Payloads) != 1 || len(patch.VendorBases) != 1 {
		t.Fatalf("normalized compatibility views = payloads:%+v vendorBases:%+v", patch.Payloads, patch.VendorBases)
	}
}

func TestLoadPatchRegistryV2RejectsDirectSrcWithoutAllStores(t *testing.T) {
	root := t.TempDir()
	path := filepath.Join(root, "patches.json")
	body := `{
  "version": 2,
  "patches": [{
    "id": "theme-layout-hook",
    "declaredState": "active",
    "placement": "direct-src",
    "scope": {"stores": ["alpha"], "allStores": false},
    "reason": "Expose the shared extension hook.",
    "risk": "high",
    "changes": [{
      "path": "layout/theme.liquid",
      "oldVendor": {
        "locator": {"kind": "git-object", "revision": "` + strings.Repeat("1", 40) + `", "treePath": "theme/layout/theme.liquid"},
        "sha256": "` + strings.Repeat("a", 64) + `"
      },
      "currentPatched": {
        "locator": {"kind": "git-blob", "objectId": "` + strings.Repeat("2", 40) + `"},
        "sha256": "` + strings.Repeat("b", 64) + `"
      }
    }],
    "validationEvidence": [{"path": "specs/evidence/review.json", "sha256": "` + strings.Repeat("c", 64) + `"}],
    "exitCondition": "Vendor exposes an equivalent hook."
  }]
}`
	if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}

	_, err := Load(path)
	if err == nil || !strings.Contains(err.Error(), "allStores") {
		t.Fatalf("Load() error = %v, want allStores rejection", err)
	}
}

func TestLoadPatchRegistryV2RejectsDirectSrcJSON(t *testing.T) {
	root := t.TempDir()
	path := filepath.Join(root, "patches.json")
	body := `{
  "version": 2,
  "patches": [{
    "id": "settings-hook",
    "declaredState": "active",
    "placement": "direct-src",
    "scope": {"stores": [], "allStores": true},
    "reason": "Invalid JSON source mutation.",
    "risk": "high",
    "changes": [{
      "path": "config/settings_schema.json",
      "oldVendor": {
        "locator": {"kind": "git-object", "revision": "` + strings.Repeat("1", 40) + `", "treePath": "theme/config/settings_schema.json"},
        "sha256": "` + strings.Repeat("a", 64) + `"
      },
      "currentPatched": {
        "locator": {"kind": "git-blob", "objectId": "` + strings.Repeat("2", 40) + `"},
        "sha256": "` + strings.Repeat("b", 64) + `"
      }
    }],
    "validationEvidence": [{"path": "specs/evidence/review.json", "sha256": "` + strings.Repeat("c", 64) + `"}],
    "exitCondition": "Never."
  }]
}`
	if err := os.WriteFile(path, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}

	_, err := Load(path)
	if err == nil || !strings.Contains(err.Error(), "direct-src") {
		t.Fatalf("Load() error = %v, want direct-src JSON rejection", err)
	}
}
