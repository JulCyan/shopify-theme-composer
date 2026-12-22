package cli

import (
	"bytes"
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
)

func TestStatusSeparatesOldSessionsFromCurrentEvidence(t *testing.T) {
	p := reviewFixture(t)
	a := app{p: p, alias: "alpha"}
	stale, err := a.start("dev", "", "sample", nil)
	if err != nil {
		t.Fatal(err)
	}
	latest, err := a.start("dev", "", "sample", nil)
	if err != nil {
		t.Fatal(err)
	}
	if err = latest.AddEvidence("external-failure.json", []byte(`{"source":"native-dev","action":"theme.dev","phase":"stream","category":"external","reason":"polling_exhausted"}`)); err != nil {
		t.Fatal(err)
	}
	if err = latest.Finish(runstate.Incomplete, "external Shopify CLI failure", "verify"); err != nil {
		t.Fatal(err)
	}
	var stdout, stderr bytes.Buffer
	if code := Run(t.Context(), []string{"status", "--root", p.Root}, &stdout, &stderr); code != 0 {
		t.Fatal(code, stderr.String())
	}
	s := stdout.String()
	if strings.Count(s, "\n") > 12 || strings.Contains(s, stale.Manifest.ID) {
		t.Fatalf("default status dumped history (%d bytes)", len(s))
	}
	for _, want := range []string{"sample", "incomplete", "轮询", "run resume --store alpha --run " + latest.Manifest.ID, "--json"} {
		if !strings.Contains(s, want) {
			t.Errorf("missing %q in %s", want, s)
		}
	}
	if code, out := initCommand(t, p.Root, "status"); code != 0 || len(out["runs"].([]any)) != 2 {
		t.Fatal("lost machine-readable history")
	}
}

func TestUnsuccessfulOutputDoesNotClaimDelivery(t *testing.T) {
	p := reviewFixture(t)
	code, out := initCommand(t, p.Root, "build", "--out", "theme")
	if code == 0 || out["out"] != nil {
		t.Fatal("invalid build succeeded")
	}
	e := out["build"].(map[string]any)["evaluation"].(map[string]any)
	if e["deliverable"] != false || e["materializedRootSha256"] != nil {
		t.Fatal("failed build claimed delivery")
	}
	for _, args := range [][]string{{"build", "--review-intent", " "}, {"build", "--review-intent", "review", "--out", "tmp"}, {"store", "init"}} {
		if code, _ := initCommand(t, p.Root, args...); code != 2 {
			t.Errorf("accepted %v", args)
		}
	}
}

func TestPendingJournalRecoveryIsStoreScoped(t *testing.T) {
	j := &backfill.PendingJournalError{PendingJournal: backfill.PendingJournal{Store: "beta", Plan: strings.Repeat("a", 64)}}
	i := problem(j, "dev")
	if i.exit != 3 || !strings.Contains(i.next, "backfill recover --store beta --plan "+j.Plan+" --execute") {
		t.Fatalf("missing recovery command: %+v", i)
	}
	j.Plan = ""
	if i := problem(j, "dev"); strings.Contains(i.next, "--execute") {
		t.Fatalf("unverified journal got a write instruction: %+v", i)
	}
	if i := problem(context.Canceled, "dev"); i.exit != 130 {
		t.Fatal(i)
	}
}

func TestDevStopKeepsPendingAndReviewWithoutDumpingHistory(t *testing.T) {
	m := runstate.Manifest{Store: "alpha", ID: "stop-example", Context: "work", Status: runstate.Succeeded}
	out := object{"run": m, "ready": true, "pending_paths": []string(nil), "review": strings.Repeat("unchanged", 500), "review_file": "plans/example.json"}
	var s bytes.Buffer
	if !writeSummary(&s, "dev", out, context.Canceled, "") || !strings.Contains(s.String(), "已正常停止") || !strings.Contains(s.String(), "plans/example.json") || strings.Contains(s.String(), "unchanged") {
		t.Fatalf("unexpected clean stop: %s", s.String())
	}
	s.Reset()
	m.Status = runstate.Incomplete
	out["run"] = m
	out["pending_paths"] = []string{"templates/index.json"}
	if !writeSummary(&s, "dev", out, context.Canceled, "") || strings.Contains(s.String(), "已正常停止") || !strings.Contains(s.String(), "templates/index.json") || !strings.Contains(s.String(), "run show --store alpha --run stop-example") {
		t.Fatalf("missing pending: %s", s.String())
	}
}

func TestActiveManifestIsOnlyARecord(t *testing.T) {
	var s bytes.Buffer
	data := object{"runs": []runstate.Manifest{{Command: "dev", Store: "alpha", ID: "old", Status: runstate.Running}}}
	if !writeSummary(&s, "status", data, nil, "") || !strings.Contains(s.String(), "未核实进程是否在线") {
		t.Fatal(s.String())
	}
}

func TestStatusDirectsUnconfirmedObservationToSnapshot(t *testing.T) {
	var s bytes.Buffer
	data := object{"runs": []runstate.Manifest{{Version: 2, Command: "dev-observe", Context: "ctx", Store: "alpha", ID: "pending", Status: runstate.Incomplete}}}
	if !writeSummary(&s, "status", data, nil, "") || strings.Contains(s.String(), "run resume") || !strings.Contains(s.String(), "backfill plan --origin snapshot --store alpha --context ctx") {
		t.Fatalf("missing next observation: %s", s.String())
	}
}
func TestStoreInitHintRetainsExplicitProject(t *testing.T) {
	var s, log bytes.Buffer
	p := reviewFixture(t)
	file := filepath.Join(p.Root, "theme/templates/index.json")
	if err := os.MkdirAll(filepath.Dir(file), 0755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(file, []byte(`{"sections":{},"order":[]}`), 0644); err != nil {
		t.Fatal(err)
	}
	if code := Run(t.Context(), []string{"store", "init", "--store", "alpha", "--root", p.ConfigRoot}, &s, &log); code != 0 || !strings.Contains(s.String(), "--root '"+p.ConfigRoot+"'") {
		t.Fatalf("wrong project: %s %s", s.String(), log.String())
	}
}

func TestStoreInitSummaryUsesTemplateBinary(t *testing.T) {
	previous := os.Args
	t.Cleanup(func() { os.Args = previous })
	os.Args = []string{"./.composer/bin/shopify-theme-composer"}
	var s bytes.Buffer
	res := object{"store": "gamma", "proposed_paths": []string{"templates/index.json"}}
	if !writeSummary(&s, "store init", res, nil, "") || !strings.Contains(s.String(), ".composer/bin/shopify-theme-composer store init --store gamma --execute") {
		t.Fatal(s.String())
	}
}
