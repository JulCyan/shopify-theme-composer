package e2e

import (
	"bytes"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestInstalledDefaultStarter(t *testing.T) {
	// This path intentionally bypasses fixture.invoke: that helper supplies a
	// minimal theme to unrelated workflow tests, while users get Folio by default.
	exe := binary(t)
	outside := t.TempDir()
	root := filepath.Join(outside, "my-storefront")
	emptyPath := t.TempDir()
	run := func(args ...string) map[string]any {
		t.Helper()
		cmd := exec.Command(exe, append([]string{"--json", "--root", root}, args...)...)
		cmd.Dir = outside
		cmd.Env = append(os.Environ(), "PATH="+emptyPath)
		var stdout, stderr bytes.Buffer
		cmd.Stdout, cmd.Stderr = &stdout, &stderr
		if err := cmd.Run(); err != nil {
			t.Fatalf("%v: %s, %s: %v", args, stdout.Bytes(), stderr.Bytes(), err)
		}
		var result map[string]any
		if err := json.Unmarshal(stdout.Bytes(), &result); err != nil {
			t.Fatal(err)
		}
		return result
	}
	initialized := run("init")
	if initialized["starter"] != "folio" || initialized["guide"] != "COMPOSER.md" {
		t.Fatalf("unexpected starter result: %+v", initialized)
	}
	run("check")
	run("build")
	for _, name := range []string{"layout/theme.liquid", "config/settings_schema.json", "assets/base.css", "templates/product.json"} {
		source, err := os.ReadFile(filepath.Join(root, "theme", name))
		built, buildErr := os.ReadFile(filepath.Join(root, "dist/alpha", name))
		if err != nil || buildErr != nil || !bytes.Equal(source, built) {
			t.Fatalf("Folio source/build mismatch at %s: %v, %v", name, err, buildErr)
		}
	}
	const customization = ":root { --scaffold-example: 1; }\n"
	put(t, filepath.Join(root, "overlays/assets/scaffold-example.css"), customization)
	run("check")
	run("build")
	data, err := os.ReadFile(filepath.Join(root, "dist/alpha/assets/scaffold-example.css"))
	if err != nil || string(data) != customization {
		t.Fatalf("customization did not survive independent build: %s, %v", data, err)
	}
	for _, name := range []string{"COMPOSER.md", "COMPOSER-PATCHES.md", "FOLIO-LICENSE.txt"} {
		if _, err := os.Stat(filepath.Join(root, name)); err != nil {
			t.Fatalf("installed starter omitted %s: %v", name, err)
		}
	}
	verifyStarterBackfill(t, root, run, "folio", customization)
}

func TestInstalledImportedStarter(t *testing.T) {
	exe := binary(t)
	outside := t.TempDir()
	root := filepath.Join(outside, "own-storefront")
	input := filepath.Join(outside, "own-theme")
	if err := os.CopyFS(input, os.DirFS("../../tests/testdata/minimal-theme")); err != nil {
		t.Fatal(err)
	}
	emptyPath := t.TempDir()
	run := func(args ...string) map[string]any {
		t.Helper()
		cmd := exec.Command(exe, append([]string{"--json", "--root", root}, args...)...)
		cmd.Dir = outside
		cmd.Env = append(os.Environ(), "PATH="+emptyPath)
		var stdout, stderr bytes.Buffer
		cmd.Stdout, cmd.Stderr = &stdout, &stderr
		if err := cmd.Run(); err != nil {
			t.Fatalf("%v: %s, %s: %v", args, stdout.Bytes(), stderr.Bytes(), err)
		}
		var result map[string]any
		if err := json.Unmarshal(stdout.Bytes(), &result); err != nil {
			t.Fatal(err)
		}
		return result
	}
	initialized := run("init", "--from", input)
	if initialized["starter"] != "import" {
		t.Fatalf("custom theme was replaced by default Folio: %+v", initialized)
	}
	// The import is a copy: a moved original theme must not become a dependency.
	if err := os.Rename(input, input+"-moved"); err != nil {
		t.Fatal(err)
	}
	run("check")
	run("build")
	const customization = ":root { --own-theme-customization: 1; }\n"
	put(t, filepath.Join(root, "overlays/assets/scaffold-example.css"), customization)
	run("build")
	if _, err := os.Stat(filepath.Join(root, "FOLIO-LICENSE.txt")); !os.IsNotExist(err) {
		t.Fatalf("own theme gained a Folio attribution: %v", err)
	}
	verifyStarterBackfill(t, root, run, "import", customization)
}

func verifyStarterBackfill(t *testing.T, root string, run func(...string) map[string]any, starter, customization string) {
	t.Helper()
	const templatePath = "templates/index.json"
	read := func(name string) []byte {
		t.Helper()
		data, err := os.ReadFile(filepath.Join(root, name))
		if err != nil {
			t.Fatal(err)
		}
		return data
	}
	vendor := read("theme/" + templatePath)
	if !bytes.Equal(vendor, read("stores/alpha/"+templatePath)) {
		t.Fatal("initial project did not establish the store JSON owner")
	}
	// Follow the generated guide without copying any files by hand.
	_, example, hasExample := strings.Cut(string(read("COMPOSER.md")), "```yaml\n")
	store, _, fenced := strings.Cut(example, "```")
	if !hasExample || !fenced {
		t.Fatal("missing second store example in the generated guide")
	}
	hash := run("source")["shared_data_sha256"].(string)
	if starter == "folio" && !strings.Contains(string(read("COMPOSER-PATCHES.md")), "shared_data_sha256: "+hash+"\n") {
		t.Fatal("patch example must pin the current Folio shared data")
	}
	put(t, filepath.Join(root, "composer.yaml"), withSharedData(string(read("composer.yaml"))+store, hash))
	run("store", "init", "--store", "second")
	if _, err := os.Stat(filepath.Join(root, "stores/second")); !os.IsNotExist(err) {
		t.Fatalf("preview changed the new store: %v", err)
	}
	run("store", "init", "--store", "second", "--execute")
	if !bytes.Equal(vendor, read("stores/second/"+templatePath)) {
		t.Fatal("second store did not receive its own template")
	}
	run("check", "--store", "second")
	const base = "snapshots/second/base/theme"
	const candidate = "snapshots/second/edited/theme"
	run("build", "--store", "second", "--out", base)
	run("build", "--store", "second", "--out", candidate)
	var edited map[string]any
	if err := json.Unmarshal(read(candidate+"/"+templatePath), &edited); err != nil {
		t.Fatal(err)
	}
	sections := edited["sections"].(map[string]any)
	settings := map[string]any{}
	if starter == "folio" {
		banner := sections["cover"].(map[string]any)
		blocks := banner["blocks"].(map[string]any)
		settings = blocks["heading"].(map[string]any)["settings"].(map[string]any)
	} else {
		settings = sections["welcome"].(map[string]any)["settings"].(map[string]any)
	}
	const incomingHeading = "Independent editor backfill"
	settings["heading"] = incomingHeading
	body, err := json.MarshalIndent(edited, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	put(t, filepath.Join(root, candidate, templatePath), string(body)+"\n")
	planned := run("backfill", "plan", "--store", "second", "--origin", "snapshot", "--base", base, "--candidate", candidate)
	if planned["local_snapshot"] != true {
		t.Fatalf("offline fixture was represented as a Shopify observation: %+v", planned)
	}
	plan := planned["plan"].(string)
	shown := run("backfill", "show", "--store", "second", "--plan", plan)
	found := false
	for _, raw := range shown["paths"].([]any) {
		entry := raw.(map[string]any)
		if entry["path"] == templatePath {
			found = true
			if entry["status"] != "accepted" || entry["destination"] != "stores/second/"+templatePath {
				t.Fatalf("Editor candidate was not assigned to the selected store: %+v", entry)
			}
		}
	}
	if !found {
		t.Fatal("review omitted the edited template")
	}
	applied := run("backfill", "apply", "--store", "second", "--plan", plan)
	if applied["transaction_outcome"] != "committed" || applied["applied"].(map[string]any)["accepted"] != 1.0 {
		t.Fatalf("offline backfill was not committed: %+v", applied)
	}
	for range 2 {
		// Every invocation is a fresh installed process loading the saved project.
		run("store", "init", "--store", "second", "--execute")
		run("check", "--store", "second")
		run("build", "--store", "alpha")
		run("build", "--store", "second")
		if !bytes.Contains(read("dist/second/"+templatePath), []byte(incomingHeading)) {
			t.Fatal("rebuild lost the Editor candidate")
		}
		if !bytes.Equal(read("dist/alpha/"+templatePath), vendor) || !bytes.Equal(read("theme/"+templatePath), vendor) {
			t.Fatal("second store backfill modified vendor or the first store")
		}
		for _, alias := range []string{"alpha", "second"} {
			if string(read("dist/"+alias+"/assets/scaffold-example.css")) != customization {
				t.Fatalf("%s lost the shared customization", alias)
			}
		}
	}
	if !strings.Contains(string(read("COMPOSER.md")), "--backflow apply") {
		t.Fatal("independent project lost its development entry point")
	}
}
