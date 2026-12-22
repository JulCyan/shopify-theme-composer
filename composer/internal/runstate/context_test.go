package runstate

import (
	"encoding/json"
	"errors"
	"gopkg.in/yaml.v3"
	"os"
	"path"
	"path/filepath"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
)

func TestRunBindsCurrentThemeAndRejectsLegacyExecution(t *testing.T) {
	p := fixture(t)
	run, err := Create(p, Options{Command: "build", Store: "alpha"})
	if err != nil {
		t.Fatal(err)
	}
	if run.Manifest.Version != 2 {
		t.Errorf("new manifest version = %d", run.Manifest.Version)
	}
	other := p
	other.Config.Theme.Key = "another"
	if _, err := Load(other, "alpha", run.Manifest.ID); err == nil {
		t.Error("loaded run under another theme identity")
	}
	data, err := os.ReadFile(filepath.Join(run.Dir(), manifestName))
	if err != nil {
		t.Fatal(err)
	}
	var legacy map[string]any
	if err := json.Unmarshal(data, &legacy); err != nil {
		t.Fatal(err)
	}
	legacy["version"] = 1
	data, err = json.Marshal(legacy)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(run.Dir(), manifestName), data, 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := Load(p, "alpha", run.Manifest.ID); err == nil {
		t.Error("loaded a legacy run as executable state")
	}
}

func TestPhysicalLocksSpanProjectsAndBootstrapAliases(t *testing.T) {
	p, err := project.Init(project.InitOptions{Root: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	q, err := project.Init(project.InitOptions{Root: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	for _, target := range []string{"", "901012"} {
		first, err := AcquireLock(p, "alpha", "context-scope-test", target)
		if err != nil {
			t.Fatal(err)
		}
		second, err := AcquireLock(q, "alpha", "context-scope-test", target)
		if err == nil {
			_ = second()
			t.Errorf("same physical context/target %q admitted two projects", target)
		} else if !errors.Is(err, ErrLocked) {
			t.Errorf("unexpected contention result: %v", err)
		}
		_ = first()
	}
}

func TestLegacyRunCanOnlyBeAudited(t *testing.T) {
	p := fixture(t)
	r, err := Create(p, Options{Command: "build", Store: "alpha"})
	if err != nil {
		t.Fatal(err)
	}
	m := r.Manifest
	m.Version, m.ThemeKey, m.ThemeRoot = 1, "", ""
	m.Scope = fsutil.Hash([]byte(p.Root + "\x00" + p.Config.Project))
	data, err := json.Marshal(m)
	if err != nil {
		t.Fatal(err)
	}
	oldDir := filepath.Join(p.Root, project.StateDir, "runs", "alpha", m.ID)
	if err := os.MkdirAll(filepath.Dir(oldDir), 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(r.Dir(), oldDir); err != nil {
		t.Fatal(err)
	}
	file := filepath.Join(oldDir, manifestName)
	if err := os.WriteFile(file, data, 0o600); err != nil {
		t.Fatal(err)
	}
	audit, err := ReadAudit(p, "alpha", m.ID)
	if err != nil {
		t.Fatal(err)
	}
	if !audit.Legacy || audit.Manifest.Version != 1 {
		t.Fatalf("legacy audit = %#v", audit)
	}
	if _, err := Load(p, "alpha", m.ID); err == nil {
		t.Fatal("legacy state executable")
	}
	listed, err := List(p, "alpha")
	if err != nil || len(listed) != 0 {
		t.Fatalf("audit list: %#v, %v", listed, err)
	}
	after, err := os.ReadFile(file)
	if err != nil || string(data) != string(after) {
		t.Fatal("audit rewrote legacy state")
	}
}

func TestThemeChangeSeparatesRunNamespaceAndRejectsStaleTarget(t *testing.T) {
	p := fixture(t)
	r, err := Create(p, Options{Command: "dev", Store: "alpha", Context: "isolated", Target: &Target{Store: "alpha", Domain: p.Config.Stores["alpha"].Domain, ID: "992711", Role: "development", Context: "isolated"}})
	if err != nil {
		t.Fatal(err)
	}
	cfg := p.Config
	cfg.Theme.Key = "new-theme"
	for name, store := range cfg.Stores {
		store.Theme = cfg.Theme.Key
		cfg.Stores[name] = store
	}
	body, err := yaml.Marshal(cfg)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(p.ConfigRoot, project.ConfigName), body, 0644); err != nil {
		t.Fatal(err)
	}
	if err := r.ValidateTarget(); err == nil {
		t.Error("stale target identity accepted")
	}
	if release, err := AcquireLock(p, "alpha", "isolated", "992711"); err == nil {
		_ = release()
		t.Error("stale lock identity accepted")
	}
	next, err := project.Load(p.ConfigRoot)
	if err != nil {
		t.Fatal(err)
	}
	runs, err := List(next, "alpha")
	if err != nil || len(runs) != 0 {
		t.Fatalf("new theme namespace: %#v %v", runs, err)
	}
}

func TestActiveLegacyPhysicalAndContextLocksBlockV2(t *testing.T) {
	p := fixture(t)
	for _, target := range []string{"992712", ""} {
		name := path.Join(project.StateDir, "locks", "by-domain", p.Config.Stores["alpha"].Domain, "target-"+target)
		if target == "" {
			name = path.Join(project.StateDir, "locks", "alpha", "context-legacy-context")
		}
		if err := fsutil.MkdirAll(p.Root, path.Dir(name), 0700); err != nil {
			t.Fatal(err)
		}
		old, err := targetLock(p.Root, name)
		if err != nil {
			t.Fatal(err)
		}
		release, err := AcquireLock(p, "alpha", "legacy-context", target)
		if err == nil {
			_ = release()
			t.Error("live v1 lock bypassed")
		} else if !errors.Is(err, ErrLocked) {
			t.Errorf("wrong lock result: %v", err)
		}
		_ = old()
		release, err = AcquireLock(p, "alpha", "legacy-context", target)
		if err != nil {
			t.Fatalf("inactive v1 file blocks upgrade: %v", err)
		}
		_ = release()
	}
}

func TestNestedMigrationPreservesLegacyLeaseAndAuditScope(t *testing.T) {
	p := fixture(t)
	r, err := Create(p, Options{Command: "build", Store: "alpha"})
	if err != nil {
		t.Fatal(err)
	}
	m := r.Manifest
	m.Version, m.ThemeKey, m.ThemeRoot = 1, "", ""
	m.Scope = fsutil.Hash([]byte(p.ConfigRoot + "\x00" + p.Config.Project))
	body, err := json.Marshal(m)
	if err != nil {
		t.Fatal(err)
	}
	old := path.Join(project.StateDir, "runs", "alpha", m.ID, "manifest.json")
	if err := fsutil.MkdirAll(p.ConfigRoot, path.Dir(old), 0700); err != nil {
		t.Fatal(err)
	}
	if err := fsutil.AtomicWrite(p.ConfigRoot, old, body, 0600); err != nil {
		t.Fatal(err)
	}
	cfg := p.Config
	cfg.Theme.Root = "themes/shop"
	if err := os.MkdirAll(filepath.Join(p.ConfigRoot, cfg.Theme.Root), 0755); err != nil {
		t.Fatal(err)
	}
	raw, err := yaml.Marshal(cfg)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(p.ConfigRoot, project.ConfigName), raw, 0644); err != nil {
		t.Fatal(err)
	}
	nested, err := project.Load(p.ConfigRoot)
	if err != nil {
		t.Fatal(err)
	}
	audit, err := ReadAudit(nested, "alpha", m.ID)
	if err != nil || !audit.Legacy {
		t.Errorf("nested legacy audit: %#v %v", audit, err)
	}
	for _, name := range []string{path.Join(project.StateDir, "locks", "by-domain", p.Config.Stores["alpha"].Domain, "target-992719"), path.Join(project.StateDir, "locks", "alpha", "context-migration")} {
		if err := fsutil.MkdirAll(p.ConfigRoot, path.Dir(name), 0700); err != nil {
			t.Fatal(err)
		}
		old, err := targetLock(p.ConfigRoot, name)
		if err != nil {
			t.Fatal(err)
		}
		release, err := AcquireLock(nested, "alpha", "migration", "992719")
		if err == nil {
			_ = release()
			t.Errorf("nested migration bypassed %s", name)
		} else if !errors.Is(err, ErrLocked) {
			t.Error(err)
		}
		_ = old()
	}
}
