package cli

import (
	"bytes"
	"encoding/json"
	"os"
	"path/filepath"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/delivery"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
)

func TestNestedMigrationAuditsLegacyPlansWithoutExecuting(t *testing.T) {
	root := t.TempDir()
	if err := os.MkdirAll(filepath.Join(root, "themes", "current"), 0755); err != nil {
		t.Fatal(err)
	}
	config := "version: 2\nproject: migrated\ntheme: {key: current, root: themes/current}\nstores:\n  alpha: {domain: example.myshopify.com}\n"
	if err := os.WriteFile(filepath.Join(root, project.ConfigName), []byte(config), 0644); err != nil {
		t.Fatal(err)
	}
	p, err := project.Load(root)
	if err != nil {
		t.Fatal(err)
	}
	legacyScope := fsutil.Hash([]byte(p.ConfigRoot + "\x00" + p.Config.Project))
	back := backfill.BackfillPlan{Version: 1, Project: p.Config.Project, Store: "alpha", Scope: legacyScope, Entries: []backfill.Entry{}}
	data, _ := json.Marshal(back)
	back.Digest = fsutil.Hash(data)
	deploy := delivery.DeploymentPlan{Version: 1, Scope: legacyScope, Target: runstate.Target{Store: "alpha", Domain: "example.myshopify.com"}, Remote: delivery.Files{}, FinalTree: delivery.Files{}}
	data, _ = json.Marshal(deploy)
	deploy.Digest = fsutil.Hash(data)
	for _, tc := range []struct {
		name, digest string
		plan         any
	}{
		{"backfill", back.Digest, back}, {"delivery", deploy.Digest, deploy},
	} {
		data, err := json.Marshal(tc.plan)
		if err != nil {
			t.Fatal(err)
		}
		file := filepath.Join(p.ConfigRoot, ".composer", tc.name, "alpha", "plans", tc.digest+".json")
		if err := os.MkdirAll(filepath.Dir(file), 0700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(file, data, 0600); err != nil {
			t.Fatal(err)
		}
		command := tc.name
		if command == "delivery" {
			command = "deploy"
		}
		for _, selector := range []string{tc.digest, file} {
			var out, log bytes.Buffer
			if code := Run(t.Context(), []string{command, "show", "--root", root, "--plan", selector, "--json"}, &out, &log); code != 0 {
				t.Errorf("%s show: exit=%d %s %s", command, code, out.String(), log.String())
				continue
			}
			var result map[string]any
			if err := json.Unmarshal(out.Bytes(), &result); err != nil || result["audit_only"] != true {
				t.Errorf("audit result: %s %v", out.String(), err)
			}
		}
		after, err := os.ReadFile(file)
		if err != nil || !bytes.Equal(data, after) {
			t.Fatal("legacy audit changed", err)
		}
		foreignDigest := ""
		var foreign []byte
		switch record := tc.plan.(type) {
		case backfill.BackfillPlan:
			record.Scope, record.Digest = fsutil.Hash([]byte("another workspace")), ""
			body, _ := json.Marshal(record)
			record.Digest = fsutil.Hash(body)
			foreignDigest, foreign = record.Digest, mustAuditJSON(t, record)
		case delivery.DeploymentPlan:
			record.Scope, record.Digest = fsutil.Hash([]byte("another workspace")), ""
			body, _ := json.Marshal(record)
			record.Digest = fsutil.Hash(body)
			foreignDigest, foreign = record.Digest, mustAuditJSON(t, record)
		}
		foreignPath := filepath.Join(filepath.Dir(file), foreignDigest+".json")
		if err := os.WriteFile(foreignPath, foreign, 0600); err != nil {
			t.Fatal(err)
		}
		var out, log bytes.Buffer
		if code := Run(t.Context(), []string{command, "show", "--root", root, "--plan", foreignPath, "--json"}, &out, &log); code != 3 {
			t.Errorf("foreign legacy record accepted: exit=%d %s %s", code, out.String(), log.String())
		}
	}
	if _, err := (delivery.Service{Project: p}).LoadPlan("alpha", deploy.Digest); err == nil {
		t.Fatal("legacy plan became executable")
	}
}

func mustAuditJSON(t *testing.T, value any) []byte {
	t.Helper()
	body, err := json.Marshal(value)
	if err != nil {
		t.Fatal(err)
	}
	return body
}
