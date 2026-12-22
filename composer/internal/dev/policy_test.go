//go:build darwin || linux

package dev

import (
	"context"
	"errors"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
	"gopkg.in/yaml.v3"
)

func (f fixture) changeConfig(t *testing.T, change func(*project.Config)) project.Project {
	t.Helper()
	p, err := project.Load(f.p.ConfigRoot)
	if err != nil {
		t.Fatal(err)
	}
	change(&p.Config)
	if len(p.Config.Stores) > 1 && p.Config.Theme.SharedData == "" {
		p.Config.Theme.SharedData, _, err = theme.InspectSource(t.Context(), p)
		if err != nil {
			t.Fatal(err)
		}
	}
	b, err := yaml.Marshal(p.Config)
	if err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(p.ConfigRoot, project.ConfigName), string(b))
	p, err = project.Load(p.ConfigRoot)
	if err != nil {
		t.Fatal(err)
	}
	return p
}
func TestPolicyMigrationPreservesIndependentCopiesAndEditorBaseline(t *testing.T) {
	f := setup(t)
	f.o.Preview = "remote"
	f.o.Port = 0
	f.o.Backflow = "apply"
	plan := func() (PolicyPlan, error) {
		return PlanPolicy(t.Context(), f.p, f.client, f.o, []string{"assets/base*.css"})
	}
	if _, err := plan(); err == nil {
		t.Fatal("accepted unbound context")
	}
	_, stop := f.start(t)
	if _, err := plan(); !errors.Is(err, runstate.ErrLocked) {
		stop()
		t.Fatalf("active context: %v", err)
	}
	stop()
	local := filepath.Join(f.p.Root, "theme/assets/base.css")
	remote := filepath.Join(f.remote, "tree/assets/base.css")
	write(t, local, "before-local")
	write(t, remote, "before-remote")
	write(t, filepath.Join(f.remote, "tree/templates/index.json"), `{"sections":{},"order":[],"value":9}`)
	pl, err := plan()
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(pl.StorePatterns, []string{"assets/base*.css"}) {
		t.Fatal(pl.StorePatterns)
	}
	f.p = f.changeConfig(t, func(c *project.Config) {
		s := c.Stores["alpha"]
		s.RemoteOwnedPatterns = pl.StorePatterns
		c.Stores["alpha"] = s
	})
	apply := func() error { return ApplyPolicy(t.Context(), f.p, f.client, f.o, pl) }
	write(t, remote, "drift")
	if err := apply(); err == nil {
		t.Fatal("accepted remote drift")
	}
	write(t, remote, "before-remote")
	write(t, local, "drift")
	if err := apply(); err == nil {
		t.Fatal("accepted local drift")
	}
	write(t, local, "before-local")
	if err := apply(); err != nil {
		t.Fatal(err)
	}
	if err := apply(); err != nil {
		t.Fatal(err)
	}
	if contents(remote) != "before-remote" || contents(local) != "before-local" {
		t.Fatal("migration changed independent content")
	}
	_, stop = f.start(t)
	defer stop()
	waitFor(t, func() bool {
		return strings.Contains(contents(filepath.Join(f.p.Root, "stores/alpha/templates/index.json")), "9")
	})
	write(t, filepath.Join(f.p.Root, "theme/assets/base-new.css"), "protected")
	if err = os.Remove(local); err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(f.p.Root, "theme/assets/control.css"), "sync")
	waitFor(t, func() bool { return contents(filepath.Join(f.remote, "tree/assets/control.css")) == "sync" })
	if _, err = os.Stat(filepath.Join(f.remote, "tree/assets/base-new.css")); !errors.Is(err, os.ErrNotExist) || contents(remote) != "before-remote" {
		t.Fatal("protected create/delete uploaded")
	}
}
func TestPolicyMigrationGuards(t *testing.T) {
	f := setup(t)
	f.o.Preview = "remote"
	f.o.Port = 0
	// The create reply is lost, then the ordinary bootstrap independently
	// verifies the uploaded content and binds the target.
	write(t, filepath.Join(f.remote, "unknown"), "1")
	_, stop := f.start(t)
	stop()
	s, err := selectScope(f.p, f.client, f.o)
	if err != nil {
		t.Fatal(err)
	}
	b, err := s.binding()
	if err != nil {
		t.Fatal(err)
	}
	plan := func() error {
		_, e := PlanPolicy(context.Background(), f.p, f.client, f.o, []string{"assets/new.css"})
		return e
	}
	run, err := runstate.Create(f.p, runstate.Options{Store: "alpha", Context: f.o.Context, Command: "dev", InputDigest: b.Base})
	if err != nil {
		t.Fatal(err)
	}
	if err := run.Start(); err != nil {
		t.Fatal(err)
	}
	if err := plan(); err == nil {
		t.Fatal("accepted a stopped but unrecovered running manifest")
	}
	if err := run.Finish(runstate.Incomplete, "test interruption", "inspect"); err != nil {
		t.Fatal(err)
	}
	if err := plan(); err != nil {
		t.Fatal("a historical incomplete run blocked an idle binding", err)
	}
	journal := filepath.Join(f.p.Root, project.StateDir, "backfill", "former", "pending.json")
	write(t, journal, "{}")
	if err := plan(); err == nil {
		t.Fatal("accepted pending journal in another store")
	}
	if err := os.Remove(journal); err != nil {
		t.Fatal(err)
	}
	b.Sent = map[string][]sentVersion{"assets/base.css": {{Run: "test", Content: "absent", Before: "absent"}}}
	if err := s.saveBinding(b); err != nil {
		t.Fatal(err)
	}
	if err := plan(); err == nil {
		t.Fatal("accepted unknown explicit upload")
	}
	b.Sent = nil
	if err := s.saveBinding(b); err != nil {
		t.Fatal(err)
	}
	attempt := filepath.Join(f.p.Root, project.StateDir, "backfill", "alpha", "attempts", "orphan")
	write(t, filepath.Join(attempt, "progress.json"), "{}")
	if err := plan(); err == nil {
		t.Fatal("accepted orphan transaction")
	}
}

func TestPolicyContractAndRecovery(t *testing.T) {
	f := setup(t)
	// This fixture deliberately begins with source ownership, then introduces
	// a byte-identical store layer to verify owner drift invalidates the plan.
	if err := os.Remove(filepath.Join(f.p.Root, "stores/alpha/templates/index.json")); err != nil {
		t.Fatal(err)
	}
	f.p = f.changeConfig(t, func(c *project.Config) {
		sel := c.Stores["alpha"]
		sel.RemoteOwnedPatterns = []string{"assets/existing.*"}
		c.Stores["alpha"] = sel
		c.Stores["beta"] = project.Store{Domain: "beta.myshopify.com", Theme: c.Theme.Key, Data: "stores/beta"}
	})
	f.o.Preview, f.o.Port = "remote", 0
	bootstrap, stop := f.start(t)
	stop()
	s, err := selectScope(f.p, f.client, f.o)
	if err != nil {
		t.Fatal(err)
	}
	old, err := s.binding()
	if err != nil {
		t.Fatal(err)
	}
	other, err := selectScope(f.p, f.client, Options{Store: "alpha", Context: "second"})
	if err != nil {
		t.Fatal(err)
	}
	target := old.Target
	target.Context = other.name
	target.ID = "43"
	if err := os.MkdirAll(filepath.Join(f.p.Root, other.dir), 0700); err != nil {
		t.Fatal(err)
	}
	if err := other.bind(t.Context(), target, theme.Tree{}); err != nil {
		t.Fatal(err)
	}
	plan := func() PolicyPlan {
		pl, e := PlanPolicy(t.Context(), f.p, f.client, f.o, []string{"templates/index.json"})
		if e != nil {
			t.Fatal(e)
		}
		return pl
	}
	pl := plan()
	if !slices.Equal(pl.OtherContexts, []string{"second"}) {
		t.Fatal(pl.OtherContexts)
	}
	if _, err := LoadPolicy(f.p, "beta", pl.File()); err == nil {
		t.Fatal("cross-store plan path accepted")
	}
	if _, err := LoadPolicy(f.p, "alpha", filepath.Join(f.p.Root, pl.File())); err != nil {
		t.Fatal(err)
	}
	good := func(c *project.Config) {
		sel := c.Stores["alpha"]
		sel.RemoteOwnedPatterns = pl.StorePatterns
		c.Stores["alpha"] = sel
	}
	oldConfig := f.p.Config
	for _, tc := range []struct {
		name   string
		change func(*project.Config)
	}{
		{"release", func(c *project.Config) {
			sel := c.Stores["alpha"]
			sel.RemoteOwnedPatterns = []string{"templates/index.json"}
			c.Stores["alpha"] = sel
		}},
		{"changed global", func(c *project.Config) { c.RemoteOwnedPatterns = []string{"assets/global-*"} }},
		{"other store", func(c *project.Config) { sel := c.Stores["beta"]; sel.ThemeID = "333"; c.Stores["beta"] = sel }},
		{"target domain", func(c *project.Config) {
			sel := c.Stores["alpha"]
			sel.Domain = "changed.myshopify.com"
			c.Stores["alpha"] = sel
		}},
		{"auth alias", func(c *project.Config) { sel := c.Stores["alpha"]; sel.AuthAlias = "other"; c.Stores["alpha"] = sel }},
		{"theme", func(c *project.Config) {
			c.Theme.Key = "other"
			for k, sel := range c.Stores {
				sel.Theme = "other"
				c.Stores[k] = sel
			}
		}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			p := f.changeConfig(t, func(c *project.Config) {
				*c = oldConfig
				c.Stores = maps.Clone(oldConfig.Stores)
				good(c)
				tc.change(c)
			})
			if err := ApplyPolicy(t.Context(), p, f.client, f.o, pl); err == nil {
				t.Fatal("accepted unrelated or destructive config edit")
			}
		})
	}
	f.p = f.changeConfig(t, func(c *project.Config) { *c = oldConfig; c.Stores = maps.Clone(oldConfig.Stores); good(c) })
	s, err = selectScope(f.p, f.client, f.o)
	if err != nil {
		t.Fatal(err)
	}
	rival, err := selectScope(f.p, f.client, Options{Store: "alpha", Context: "second"})
	if err != nil {
		t.Fatal(err)
	}
	if _, err = rival.binding(); err == nil {
		t.Fatal("another context silently migrated")
	}
	run, err := runstate.Load(f.p, "alpha", bootstrap.RunID)
	if err != nil {
		t.Fatal(err)
	}
	if err = ValidateObservation(t.Context(), f.p, run.Manifest); err == nil {
		t.Fatal("old run executable after store config change")
	}
	apply := func() error { return ApplyPolicy(t.Context(), f.p, f.client, f.o, pl) }
	layer := filepath.Join(f.p.Root, "stores/alpha/templates/index.json")
	write(t, layer, `{"sections":{},"order":[],"value":1}`)
	if err := apply(); err == nil {
		t.Fatal("same bytes acquired another owner")
	}
	if err := os.Remove(layer); err != nil {
		t.Fatal(err)
	}
	next := old
	next.Rules = s.policy.SHA256()
	next.PolicyPlan = pl.Digest
	rec := policyReceipt{1, pl.Digest, old.Seal, next.checksum(), policyTools(f.o)}
	if err := storePolicyRecord(f.p, s.pendingPolicy(), rec); err != nil {
		t.Fatal(err)
	}
	if _, err := s.binding(); err == nil {
		t.Fatal("ordinary dev accepted prepared migration")
	}
	write(t, filepath.Join(f.remote, "tree/templates/index.json"), `{"sections":{},"order":[],"value":6}`)
	if err := apply(); err == nil {
		t.Fatal("interrupted, unpublished migration ignored later Editor save")
	}
	if _, err := os.Stat(filepath.Join(f.p.Root, s.pendingPolicy())); !errors.Is(err, os.ErrNotExist) {
		t.Fatal("unpublished attempt blocked replanning", err)
	}
	if _, err := os.Stat(filepath.Join(f.p.Root, s.unpublishedPolicyFile(pl, &rec))); err != nil {
		t.Fatal("unpublished attempt was not recorded", err)
	}
	write(t, filepath.Join(f.remote, "tree/templates/index.json"), `{"sections":{},"order":[],"value":1}`)
	if err := storePolicyRecord(f.p, s.pendingPolicy(), rec); err != nil {
		t.Fatal(err)
	}
	if err := apply(); err != nil {
		t.Fatal("resume before binding publication", err)
	}
	// Recreate the durable state immediately following publication and before
	// completion. A new Editor save belongs to the already migrated generation.
	if err := storePolicyRecord(f.p, s.pendingPolicy(), rec); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(filepath.Join(f.p.Root, s.receiptFile(pl))); err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(f.remote, "tree/templates/index.json"), `{"sections":{},"order":[],"value":7}`)
	if _, err := s.binding(); err == nil {
		t.Fatal("ordinary dev bypassed missing receipt")
	}
	if err := apply(); err != nil {
		t.Fatal("resume after binding publication", err)
	}
	receipt, err := s.readPolicyReceipt(s.receiptFile(pl), pl)
	if err != nil || receipt == nil {
		t.Fatal(err)
	}
	if err := apply(); err != nil {
		t.Fatal("repeat completed plan", err)
	}
	// A well-formed digest alone is insufficient evidence of publication.
	receiptPath := filepath.Join(f.p.Root, s.receiptFile(pl))
	original := contents(receiptPath)
	first := "0"
	if receipt.After[0] == '0' {
		first = "1"
	}
	tampered := strings.Replace(original, `"after_binding_sha256":"`+receipt.After, `"after_binding_sha256":"`+first+receipt.After[1:], 1)
	if tampered == original {
		t.Fatal("missing publication checksum in fixture")
	}
	write(t, receiptPath, tampered)
	if err := apply(); err == nil {
		t.Fatal("accepted a completed receipt with a changed publication checksum")
	}
	write(t, receiptPath, original)
	// A later change to baseline is routine. A later policy generation cannot
	// confirm an old receipt even when the declared rules are restored.
	if err := s.saveBase(t.Context(), &next, theme.Tree{}); err != nil {
		t.Fatal(err)
	}
	if err := apply(); err != nil {
		t.Fatal("ordinary baseline advancement", err)
	}
	next.Sent = map[string][]sentVersion{"assets/control.css": {{Run: "new-send", Before: "absent", Content: fsutil.Hash([]byte("pending"))}}}
	if err := s.saveBinding(next); err != nil {
		t.Fatal(err)
	}
	if err := apply(); err == nil {
		t.Fatal("historical confirmation ignored current pending transfer")
	}
	next.Sent = nil
	next.PolicyPlan = fsutil.Hash([]byte("other plan"))
	if err := s.saveBinding(next); err != nil {
		t.Fatal(err)
	}
	if err := apply(); err == nil {
		t.Fatal("old receipt replayed against another generation")
	}
}

func TestMaintenanceIncludesUnboundCreation(t *testing.T) {
	f := setup(t)
	f.p = f.changeConfig(t, func(c *project.Config) {
		c.Stores["beta"] = project.Store{Domain: "beta.myshopify.com", Theme: c.Theme.Key, Data: "stores/beta"}
	})
	alpha, err := selectScope(f.p, f.client, Options{Store: "alpha", Context: "isolated"})
	if err != nil {
		t.Fatal(err)
	}
	beta, err := selectScope(f.p, f.client, Options{Store: "beta", Context: "other"})
	if err != nil {
		t.Fatal(err)
	}
	intent := createIntent{Version: 2, Name: beta.name, Identity: beta.identity, Digest: fsutil.Hash(nil), Run: "unknown-creation", Config: f.p.Config.Digest()}
	if err = storePolicyRecord(f.p, beta.dir+"/create.json", intent); err != nil {
		t.Fatal(err)
	}
	_, _, err = alpha.maintenanceContexts()
	if !errors.Is(err, ErrPolicyMaintenance) || !strings.Contains(err.Error(), "beta/other run unknown-creation") {
		t.Fatal(err)
	}
}
