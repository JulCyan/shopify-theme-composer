package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"os"
	"path/filepath"
	"testing"
)

func TestPatchCommandsReportGovernanceWithoutMaterializing(t *testing.T) {
	from := t.TempDir()
	for name, content := range map[string]string{
		"layout/theme.liquid":         "{{ content_for_header }}{{ content_for_layout }}",
		"config/settings_schema.json": `[{"name":"theme_info","theme_name":"Example","theme_author":"Example","theme_version":"1.0"}]`,
	} {
		file := filepath.Join(from, name)
		if err := os.MkdirAll(filepath.Dir(file), 0755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(file, []byte(content), 0644); err != nil {
			t.Fatal(err)
		}
	}
	p, err := project.Init(project.InitOptions{Root: t.TempDir(), From: from})
	if err != nil {
		t.Fatal(err)
	}
	run := func(args ...string) (map[string]any, int) {
		t.Helper()
		var out, log bytes.Buffer
		args = append(args, "--root", p.ConfigRoot, "--json")
		code := Run(context.Background(), args, &out, &log)
		var result map[string]any
		if err := json.Unmarshal(out.Bytes(), &result); err != nil {
			t.Fatalf("%s: %v", out.String(), err)
		}
		return result, code
	}
	result, code := run("patch", "list")
	if code != 0 || result["preflight"] != "ready" {
		t.Fatalf("%d %#v", code, result)
	}
	if _, err := os.Stat(filepath.Join(p.Root, ".composer")); !os.IsNotExist(err) {
		t.Fatalf("read-only patch command created runtime: %v", err)
	}
	file := filepath.Join(p.Root, "overlays/layout/theme.liquid")
	if err := os.MkdirAll(filepath.Dir(file), 0755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(file, []byte("unregistered replacement"), 0644); err != nil {
		t.Fatal(err)
	}
	result, code = run("patch", "check")
	if code != 3 || result["evaluation"] == nil {
		t.Fatalf("blocked governance not inspectable: %d %#v", code, result)
	}
	result, code = run("patch", "show", "--id", "missing")
	if code == 0 {
		t.Fatalf("unknown patch accepted: %#v", result)
	}
}
