package e2e

import (
	"os"
	"path/filepath"
	"testing"
)

func TestArgumentsBeforeDependencyProbes(t *testing.T) {
	f := fixture{t, binary(t), t.TempDir(), t.TempDir(), ""}
	f.invoke(0, "init")
	r := f.invoke(3, "init")
	if r["proposed_paths"] == nil {
		t.Fatal(r)
	}
	for _, cmd := range [][]string{{"readback"}, {"deploy", "plan", "--mode", "direct"}, {"backfill", "plan", "--origin", "connector", "--base", "x", "--candidate", "y"}} {
		f.invoke(2, cmd...)
	}
}
func TestExternalDiagnosticsAndTargetDrift(t *testing.T) {
	f := fixture{t, binary(t), t.TempDir(), t.TempDir(), ""}
	f.invoke(0, "init", "--domain", "alpha.myshopify.com")
	script := filepath.Join(f.path, "shopify")
	fakeFixtureTool(t, script, "malformed")
	f.invoke(5, "target", "inspect", "--theme", "101")
	fakeFixtureTool(t, script, "denied")
	r := f.invoke(5, "target", "inspect", "--theme", "101")
	if r["code"] != "permission" {
		t.Fatal(r)
	}
}

func fakeFixtureTool(t *testing.T, file, behavior string) {
	t.Helper()
	body := "#!/bin/sh\nif [ \"$1\" = version ]; then echo 4.9.4; exit 0; fi\n"
	if behavior == "denied" {
		body += "echo 'ACCESS_DENIED private-fixture' >&2; exit 1\n"
	} else {
		body += "echo 'malformed-fixture'\n"
	}
	if e := os.WriteFile(file, []byte(body), 0700); e != nil {
		t.Fatal(e)
	}
}
