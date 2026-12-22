package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/dev"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func TestReviewLoaderBindsSelectedFilename(t *testing.T) {
	p := reviewFixture(t)
	a := app{p: p, alias: "alpha"}
	makePlan := func(ref string) backfill.BackfillPlan {
		t.Helper()
		v, e := backfill.Plan(context.Background(), p, "alpha", backfill.Inputs{Origin: backfill.Origin{Kind: "snapshot", BaseRef: "local/snapshots/alpha/base/theme", Cursor: "local/snapshots/alpha/" + ref + "/theme"}, Base: theme.Tree{}, Candidate: theme.Tree{}})
		if e != nil {
			t.Fatal(e)
		}
		return v
	}
	selected, other := makePlan("one"), makePlan("two")
	file, e := a.saveReview(selected)
	if e != nil {
		t.Fatal(e)
	}
	b, e := json.Marshal(other)
	if e != nil {
		t.Fatal(e)
	}
	watcher := filepath.Join(".composer/dev/alpha/example/reviews", selected.Digest+".json")
	for _, arg := range []string{file, watcher} {
		name := filepath.Join(p.Root, arg)
		if e = os.MkdirAll(filepath.Dir(name), 0700); e != nil {
			t.Fatal(e)
		}
		if e = os.WriteFile(name, b, 0600); e != nil {
			t.Fatal(e)
		}
	}
	for _, arg := range []string{selected.Digest, file, watcher} {
		if _, e = a.loadReview(arg); e == nil || problem(e, "test").exit != 3 {
			t.Errorf("未拒绝与所选摘要不符的记录 %s: %v", arg, e)
		}
	}
}

func reviewFixture(t *testing.T) project.Project {
	t.Helper()
	p, err := project.Init(project.InitOptions{Root: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	if err := fsutil.MkdirAll(p.Root, "theme/layout", 0755); err != nil {
		t.Fatal(err)
	}
	if err := fsutil.AtomicCreate(p.Root, "theme/layout/theme.liquid", []byte("layout"), 0644); err != nil {
		t.Fatal(err)
	}
	file := filepath.Join(p.Root, "theme", "config", "settings_schema.json")
	if err := os.MkdirAll(filepath.Dir(file), 0755); err != nil {
		t.Fatal(err)
	}
	const schema = `[{"name":"theme_info","theme_name":"Example","theme_author":"Example","theme_version":"1.0.0"}]`
	if err := os.WriteFile(file, []byte(schema), 0644); err != nil {
		t.Fatal(err)
	}
	return p
}

func TestSnapshotReviewShowsOwnerAndAppliesWithoutShopify(t *testing.T) {
	p := reviewFixture(t)
	t.Setenv("PATH", t.TempDir())
	const settings = "config/settings_data.json"
	for directory, input := range map[string]string{
		"snapshots/alpha/base/theme": `{"z":1,"a":1}`, "snapshots/alpha/edited/theme": `{"a":1,"z":2}`, "stores/alpha": `{"z":1,"a":3}`,
	} {
		file := filepath.Join(p.Root, directory, settings)
		if err := os.MkdirAll(filepath.Dir(file), 0755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(file, []byte(input), 0644); err != nil {
			t.Fatal(err)
		}
	}
	run := func(args ...string) map[string]any {
		t.Helper()
		var stdout, stderr bytes.Buffer
		args = append(args, "--root", p.Root, "--json")
		if code := Run(context.Background(), args, &stdout, &stderr); code != 0 {
			t.Fatalf("exit %d: %s %s", code, stdout.String(), stderr.String())
		}
		var out map[string]any
		if err := json.Unmarshal(stdout.Bytes(), &out); err != nil {
			t.Fatal(err)
		}
		return out
	}
	pl := run("backfill", "plan", "--origin", "snapshot", "--base", "snapshots/alpha/base/theme", "--candidate", "snapshots/alpha/edited/theme")
	digest := pl["plan"].(string)
	shown := run("backfill", "show", "--plan", digest)
	entry := shown["paths"].([]any)[0].(map[string]any)
	if shown["schema"] != float64(2) || entry["destination"] != "stores/alpha/"+settings ||
		entry["owner"].(map[string]any)["layer"] != "stores" {
		t.Fatalf("review did not show governed owner: %+v", shown)
	}
	applied := run("backfill", "apply", "--plan", digest)
	if applied["transaction_outcome"] != "committed" {
		t.Fatalf("apply %v", applied)
	}
	got, err := os.ReadFile(filepath.Join(p.Root, "stores", "alpha", settings))
	if err != nil || !bytes.Contains(got, []byte("\"z\": 2,\n  \"a\": 3")) {
		t.Fatalf("applied bytes: %s: %v", got, err)
	}
}

func TestShowPendingReviewByDigest(t *testing.T) {
	p := secondStore(t)
	const name = "config/settings_data.json"
	before := []byte(`{"value":1}`)
	if err := fsutil.AtomicWrite(p.Root, "stores/alpha/"+name, before, 0644); err != nil {
		t.Fatal(err)
	}
	pl, err := backfill.Plan(t.Context(), p, "alpha", backfill.Inputs{
		Origin: backfill.Origin{Kind: backfill.ActiveDev, BaseRef: "start", Cursor: "observed",
			Target: &runstate.Target{Store: "alpha", Domain: p.Config.Stores["alpha"].Domain, ID: "91", Context: "preview", Role: "development"}},
		Base:      theme.Tree{name: {Bytes: before, Mode: 0644}},
		Candidate: theme.Tree{name: {Bytes: []byte(`{"value":2}`), Mode: 0644}},
	})
	if err != nil {
		t.Fatal(err)
	}
	const pending = ".composer/backfill/alpha/pending.json"
	normal := ".composer/backfill/alpha/plans/" + pl.Digest + ".json"
	body, err := json.Marshal(map[string]any{"version": 1, "plan": pl.Digest, "attempt": "interrupted", "pending": pl})
	if err != nil {
		t.Fatal(err)
	}
	write := func(name string, data []byte) {
		t.Helper()
		if err := fsutil.MkdirAll(p.Root, path.Dir(name), 0700); err != nil {
			t.Fatal(err)
		}
		if err := fsutil.AtomicWrite(p.Root, name, data, 0600); err != nil {
			t.Fatal(err)
		}
	}
	show := func(store, selector string) (int, map[string]any) {
		t.Helper()
		return initCommand(t, p.Root, "backfill", "show", "--store", store, "--plan", selector)
	}
	write(pending, body)
	if code, out := initCommand(t, p.Root, "build", "--store", "second"); code != 3 || out["code"] != "pending_backfill" {
		t.Fatalf("build with interrupted writes returned %d/%v", code, out["code"])
	}
	code, out := show("alpha", pl.Digest)
	if code != 0 || out["plan"] != pl.Digest || out["audit_only"] != true || out["counts"].(map[string]any)["accepted"] != float64(1) {
		t.Fatalf("cannot review interrupted dev plan: %v", out)
	}
	if raw, err := fsutil.ReadFile(p.Root, pending); err != nil || !bytes.Equal(raw, body) {
		t.Fatalf("review changed pending transaction: %v", err)
	}
	for _, command := range []string{"backfill apply", "backfill recover"} {
		a := app{p: p, alias: "alpha", o: options{name: command}}
		if _, err := a.readReview(pl.Digest); !errors.Is(err, fs.ErrNotExist) {
			t.Fatalf("%s used the read-only fallback: %v", command, err)
		}
	}
	for _, bad := range []struct{ store, selector string }{
		{"second", pl.Digest}, {"alpha", fsutil.Hash([]byte("different"))}, {"alpha", normal},
	} {
		if code, result := show(bad.store, bad.selector); code == 0 || result["paths"] != nil {
			t.Errorf("exposed unrelated plan for %v: %v", bad, result)
		}
	}
	write(pending, bytes.Replace(body, []byte(`"cursor":"observed"`), []byte(`"cursor":"tampered"`), 1))
	if code, _ := show("alpha", pl.Digest); code == 0 {
		t.Error("accepted invalid embedded checksum")
	}
	write(pending, body)
	write(normal, []byte("{}"))
	if code, _ := show("alpha", pl.Digest); code == 0 {
		t.Error("invalid normal file fell through to pending plan")
	}
	data, err := json.Marshal(pl)
	if err != nil {
		t.Fatal(err)
	}
	write(normal, data)
	if code, result := show("alpha", pl.Digest); code != 0 || result["audit_only"] != nil {
		t.Errorf("normal plan lost precedence: %v", result)
	}
}

func TestApplyEvidenceSeparatesCancellationFromDurability(t *testing.T) {
	p, e := project.Init(project.InitOptions{Root: t.TempDir()})
	if e != nil {
		t.Fatal(e)
	}
	a := app{p: p, alias: "alpha"}
	for _, v := range []struct {
		outcome backfill.WriteOutcome
		status  runstate.Status
		counts  bool
	}{
		{backfill.RolledBack, runstate.Failed, false}, {backfill.Unconfirmed, runstate.Incomplete, false}, {backfill.CommittedCleanupPending, runstate.Incomplete, true},
	} {
		t.Run(string(v.outcome), func(t *testing.T) {
			r, e := a.start("backfill-apply", "", "", nil)
			if e != nil {
				t.Fatal(e)
			}
			ctx, cancel := context.WithCancel(t.Context())
			cancel()
			out, e := finishBackfill(ctx, r, object{}, backfill.ApplyResult{Outcome: v.outcome, Accepted: 2}, errors.New("local transaction error"))
			i := problem(e, "test")
			if i.exit != 130 || r.Manifest.Status != v.status || i.next != r.Manifest.NextAction || r.Manifest.NextAction == "" {
				t.Fatal(i, r.Manifest)
			}
			b, e := readEvidence(r, "backfill.json")
			if e != nil {
				t.Fatal(e)
			}
			var proof map[string]any
			if e = json.Unmarshal(b, &proof); e != nil {
				t.Fatal(e)
			}
			if proof["transaction_outcome"] != string(v.outcome) || (out["applied"] != nil) != v.counts || (proof["applied"] != nil) != v.counts {
				t.Fatal(out, proof)
			}
		})
	}
}

func TestWatcherMixedBackflowNextAction(t *testing.T) {
	pl := backfill.BackfillPlan{Digest: "sample", Entries: []backfill.Entry{{Path: "config/settings_data.json", Status: "accepted"}, {Path: "assets/edit.js", Status: "rejected"}}}
	out := devFacts(dev.Result{Plan: pl, Applied: &backfill.ApplyResult{Accepted: 1, Rejected: 1}})
	if out["next_action"] == nil {
		t.Fatal("missing mixed watcher next action")
	}
}
