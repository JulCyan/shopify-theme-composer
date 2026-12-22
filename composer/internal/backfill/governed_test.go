package backfill

import (
	"bytes"
	"context"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func TestSnapshotSchemaWritesSharedSourceButDefersLocale(t *testing.T) {
	for _, source := range []string{"theme", "src", "vendor-base"} {
		t.Run(source, func(t *testing.T) { checkSnapshotSource(t, source) })
	}
}

func checkSnapshotSource(t *testing.T, source string) {
	t.Helper()
	p := fixture(t)
	if source != "theme" {
		if err := os.Rename(filepath.Join(p.Root, "theme"), filepath.Join(p.Root, source)); err != nil {
			t.Fatal(err)
		}
		cfg := bytes.Replace(content(t, p, project.ConfigName), []byte("source: theme"), []byte("source: "+source), 1)
		write(t, p, project.ConfigName, string(cfg))
		write(t, p, "theme/config/settings_schema.json", "must not change")
	}
	const schema = "config/settings_schema.json"
	const locale = "locales/en.default.json"
	const beforeSchema = `[{"name":"theme_info","theme_name":"Example","theme_author":"Example","theme_version":"1.0.0"},{"name":"Before"}]`
	const afterSchema = `[{"name":"theme_info","theme_name":"Example","theme_author":"Example","theme_version":"1.0.0"},{"name":"After"}]`
	write(t, p, source+"/"+schema, beforeSchema)
	write(t, p, source+"/"+locale, `{"hello":"Before"}`)
	p = testutil.ConfirmFixtureSource(t, p.ConfigRoot)
	before := tree(schema, beforeSchema)
	before[locale] = tree(locale, `{"hello":"Before"}`)[locale]
	after := tree(schema, afterSchema)
	after[locale] = tree(locale, `{"hello":"After"}`)[locale]
	in := Inputs{Origin: Origin{Kind: "snapshot", BaseRef: "local/snapshots/alpha/base/theme", Cursor: "local/snapshots/alpha/candidate/theme"}, Base: before, Candidate: after}
	pl, err := Plan(context.Background(), p, "alpha", in)
	if err != nil {
		t.Fatal(err)
	}
	if pl.Origin.Kind != "dev-snapshot" || len(pl.Entries) != 2 ||
		pl.Entries[0].Status != "accepted" || pl.Entries[0].Destination != source+"/"+schema ||
		pl.Entries[1].Status == "accepted" {
		t.Fatalf("snapshot decisions: %+v", pl)
	}
	result, err := Apply(context.Background(), p, "alpha", pl, in)
	if err != nil || result.Outcome != Committed {
		t.Fatalf("apply: %+v %v", result, err)
	}
	if source != "theme" && string(content(t, p, "theme/"+schema)) != "must not change" {
		t.Fatal("wrote to unselected theme")
	}
	beta, err := theme.Compose(p, "beta")
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Contains(beta.Tree[schema].Bytes, []byte("After")) ||
		string(beta.Tree[locale].Bytes) != `{"hello":"Before"}` {
		t.Fatalf("rebuild beta: %q %q", beta.Tree[schema].Bytes, beta.Tree[locale].Bytes)
	}
}

func TestSnapshotPreservesLocalJSONOrderingAndDisjointEdits(t *testing.T) {
	p := fixture(t)
	write(t, p, "stores/alpha/"+settings, `{"z":1,"a":3}`)
	in := Inputs{
		Origin: Origin{Kind: "snapshot", BaseRef: "local/snapshots/alpha/base/theme", Cursor: "local/snapshots/alpha/candidate/theme"},
		Base:   tree(settings, `{"z":1,"a":1}`), Candidate: tree(settings, `{"a":1,"z":2}`),
	}
	pl, err := Plan(context.Background(), p, "alpha", in)
	if err != nil {
		t.Fatal(err)
	}
	if len(pl.Entries) != 1 || pl.Entries[0].Status != "accepted" {
		t.Fatalf("decisions: %+v", pl.Entries)
	}
	body := pl.Entries[0].Content
	if bytes.Index(body, []byte(`"z": 2`)) < 0 || bytes.Index(body, []byte(`"a": 3`)) < bytes.Index(body, []byte(`"z": 2`)) {
		t.Fatalf("JSON order or local edit lost: %s", body)
	}
}

func TestConnectorDisallowsUnprovenSnapshotTrees(t *testing.T) {
	p := fixture(t)
	in := Inputs{
		Origin: Origin{Kind: "connector", BaseRef: "local/snapshots/alpha/base/theme", Cursor: "local/snapshots/alpha/candidate/theme"},
		Base:   theme.Tree{}, Candidate: theme.Tree{},
	}
	if _, err := Plan(context.Background(), p, "alpha", in); err == nil {
		t.Fatal("connector accepted arbitrary observations as history")
	}
}

func TestLegacyFrozenPlanRemainsAvailableForAudit(t *testing.T) {
	p := fixture(t)
	const old = `{"version":1,"project":"alpha","scope":"old","store":"alpha","origin":{"kind":"snapshot","base_ref":"local/base","cursor":"local/candidate"},"base":"","current":"","candidate":"","source":"","layers":"","store_after":"","config":"","entries":[],"digest":""}`
	sum := fsutil.Hash([]byte(old))
	raw := bytes.Replace([]byte(old), []byte(`"digest":""`), []byte(`"digest":"`+sum+`"`), 1)
	pl, err := DecodePlan(raw)
	if err != nil || pl.Digest != sum || pl.Origin.Kind != "snapshot" {
		t.Fatalf("legacy audit: %+v %v", pl, err)
	}
	if _, err := Apply(context.Background(), p, "alpha", pl, Inputs{}); err == nil {
		t.Fatal("legacy plan was applied")
	}
	if _, err := RecoverPlan(context.Background(), p, "alpha", sum, &pl); err == nil {
		t.Fatal("legacy plan was recovered")
	}
}

func TestSnapshotFreezesNestedThemeOwnerAndWorkspace(t *testing.T) {
	p := fixture(t)
	root := p.Root
	themeRoot := filepath.Join(root, "themes", "sample")
	if err := os.MkdirAll(themeRoot, 0755); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"theme", "overlays", "stores"} {
		if err := os.Rename(filepath.Join(root, name), filepath.Join(themeRoot, name)); err != nil {
			t.Fatal(err)
		}
	}
	config := bytes.Replace(content(t, p, project.ConfigName), []byte("key: default"), []byte("key: sample"), 1)
	config = bytes.Replace(config, []byte("root: ."), []byte("root: themes/sample"), 1)
	write(t, p, project.ConfigName, string(config))
	p, err := project.Load(root)
	if err != nil {
		t.Fatal(err)
	}
	write(t, p, "stores/alpha/"+settings, `{"number":1}`)
	in := Inputs{
		Origin: Origin{Kind: DevSnapshot, BaseRef: "local/snapshots/alpha/base/theme", Cursor: "local/snapshots/alpha/candidate/theme"},
		Base:   tree(settings, `{"number":1}`), Candidate: tree(settings, `{"number":2}`),
	}
	pl, err := Plan(context.Background(), p, "alpha", in)
	if err != nil {
		t.Fatal(err)
	}
	if pl.Theme.Key != "sample" || pl.Theme.Root != "themes/sample" ||
		pl.Entries[0].Owner.SourcePath != "themes/sample/stores/alpha/"+settings {
		t.Fatalf("nested freeze: %+v %+v", pl.Theme, pl.Entries[0].Owner)
	}
	if result, err := Apply(context.Background(), p, "alpha", pl, in); err != nil || result.Outcome != Committed {
		t.Fatalf("nested apply: %+v %v", result, err)
	}
	if _, err := os.Stat(filepath.Join(root, "stores", "alpha", settings)); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("write escaped nested theme: %v", err)
	}
}

func TestConnectorWindowFreezesProvenanceAndWritesByOwner(t *testing.T) {
	ctx := context.Background()
	p := fixture(t)
	write(t, p, project.ConfigName, `version: 2
project: alpha
stores:
  alpha:
    domain: example.myshopify.com
    connector:
      remote: origin
      branch: connected
      theme_id: "91"
  beta:
    domain: beta-example.myshopify.com
`)
	write(t, p, "theme/"+settings, `{"z":1,"local":3}`)
	p = testutil.ConfirmFixtureSource(t, p.ConfigRoot)
	gitFixture(t, p.Root, "init", "-b", "source")
	gitFixture(t, p.Root, "add", "composer.yaml", "theme", "overlays")
	gitFixture(t, p.Root, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-m", "local source")

	connected := project.Project{Root: t.TempDir()}
	gitFixture(t, connected.Root, "init", "-b", "connected")
	write(t, connected, settings, `{"z":1,"local":1}`)
	write(t, connected, schemaPath, themeIdentity)
	write(t, connected, "assets/fixture.js", "vendor")
	gitFixture(t, connected.Root, "add", ".")
	gitFixture(t, connected.Root, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-m", "artifact")
	base := gitFixture(t, connected.Root, "rev-parse", "HEAD")

	const locale = "locales/fr-CA.json"
	write(t, connected, settings, `{"z":2,"local":1}`)
	write(t, connected, schemaPath, `[{"name":"theme_info","theme_name":"Example","theme_author":"Example","theme_version":"1.0.0"},{"name":"Candidate"}]`)
	write(t, connected, "assets/fixture.js", "editor")
	write(t, connected, locale, `{"hello":"Bonjour"}`)
	gitFixture(t, connected.Root, "add", ".")
	gitFixture(t, connected.Root, "-c", "user.name=shopify[bot]", "-c",
		"user.email=79544226+shopify[bot]@users.noreply.github.com", "commit", "-m", "editor change")
	head := gitFixture(t, connected.Root, "rev-parse", "HEAD")
	gitFixture(t, p.Root, "fetch", connected.Root, "refs/heads/connected:refs/heads/connected-observation")

	binding := fsutil.Hash([]byte("fixture Connector binding"))
	in := Inputs{Origin: Origin{
		Kind: ConnectorHistory, BaseRef: binding + "/" + base, Cursor: binding + "/" + head,
		Target: &runstate.Target{Store: "alpha", Domain: "example.myshopify.com", ID: "91", Context: "fixture", Role: "unpublished"},
	}}
	pl, err := Plan(ctx, p, "alpha", in)
	if err != nil {
		t.Fatal(err)
	}
	if pl.History == nil || pl.History.CursorCommit != base || pl.History.HeadCommit != head ||
		len(pl.History.PathProvenance) != 4 || pl.History.RemoteWrite || pl.Blocked != "" {
		t.Fatalf("history freeze: %+v", pl)
	}
	got := map[string]Entry{}
	for _, entry := range pl.Entries {
		got[entry.Path] = entry
	}
	if got[settings].Status != "accepted" || got[settings].Destination != "stores/alpha/"+settings ||
		got[locale].Status != "accepted" || got[locale].Destination != "overlays/"+locale ||
		got[schemaPath].Status != "deferred" || got["assets/fixture.js"].Status != "deferred" {
		t.Fatalf("unexpected ownership: %+v", got)
	}
	result, err := Apply(ctx, p, "alpha", pl, in)
	if err != nil || result.Outcome != Committed || result.Accepted != 2 || result.Deferred != 2 {
		t.Fatalf("Connector apply: %+v %v", result, err)
	}
	if applied := content(t, p, "stores/alpha/"+settings); !bytes.Contains(applied, []byte(`"z": 2`)) ||
		!bytes.Contains(applied, []byte(`"local": 3`)) {
		t.Fatalf("lost Connector or local change: %s", applied)
	}
	beta, err := theme.Compose(p, "beta")
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Contains(beta.Tree[locale].Bytes, []byte("Bonjour")) ||
		string(beta.Tree[settings].Bytes) != `{"z":1,"local":3}` ||
		string(beta.Tree[schemaPath].Bytes) != themeIdentity {
		t.Fatalf("shared locale or isolation incorrect: %+v", beta.Tree)
	}
}

func gitFixture(t *testing.T, root string, args ...string) string {
	t.Helper()
	cmd := exec.Command("git", args...)
	cmd.Dir = root
	body, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("git %q: %v: %s", args, err, body)
	}
	return strings.TrimSpace(string(body))
}
