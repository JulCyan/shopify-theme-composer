package runstate

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
)

func fixture(t *testing.T) project.Project {
	t.Helper()
	p, err := project.Init(project.InitOptions{Root: t.TempDir(), Stores: map[string]project.Store{"alpha": {Domain: "example.myshopify.com"}, "beta": {Domain: "beta.myshopify.com"}}})
	if err != nil {
		t.Fatal(err)
	}
	return p
}

func TestRunLifecycleAndEvidence(t *testing.T) {
	t.Parallel()
	p := fixture(t)
	run, err := Create(p, Options{Command: "build", Store: "alpha", Context: "default", InputDigest: fsutil.Hash([]byte("build-input"))})
	if err != nil {
		t.Fatal(err)
	}
	if run.Manifest.Status != Planned {
		t.Fatalf("initial status = %s", run.Manifest.Status)
	}
	if err := run.Finish(Succeeded, "", ""); err == nil {
		t.Fatal("finished a planned run")
	}
	out := filepath.Join(p.Root, "export")
	if _, err := Export(p, "alpha", run.Manifest.ID, out); err == nil {
		t.Fatal("exported nonterminal run")
	}
	if err := run.Start(); err != nil {
		t.Fatal(err)
	}
	if err := run.RecordStep(Step{Name: "compose", Status: Succeeded}); err != nil {
		t.Fatal(err)
	}
	if err := run.AddEvidence("summary/result.txt", []byte("verified")); err != nil {
		t.Fatal(err)
	}
	if err := run.Finish(Succeeded, "", ""); err != nil {
		t.Fatal(err)
	}
	if err := run.RecordStep(Step{Name: "late", Status: Succeeded}); err == nil {
		t.Fatal("mutated terminal run")
	}
	loaded, err := Load(p, "alpha", run.Manifest.ID)
	if err != nil || loaded.Manifest.Status != Succeeded || len(loaded.Manifest.Steps) != 1 {
		t.Fatalf("Load = %#v, %v", loaded, err)
	}
	if _, err := Load(p, "beta", run.Manifest.ID); err == nil {
		t.Fatal("loaded run for another store")
	}
	otherProject := fixture(t)
	if _, err := Load(otherProject, "alpha", run.Manifest.ID); err == nil {
		t.Fatal("loaded run for another project")
	}
	list, err := List(p, "alpha")
	if err != nil || len(list) != 1 || list[0].ID != run.Manifest.ID {
		t.Fatalf("List = %#v, %v", list, err)
	}
	evidence, err := Export(p, "alpha", run.Manifest.ID, out)
	if err != nil || len(evidence.Files) != 1 {
		t.Fatalf("Export = %#v, %v", evidence, err)
	}
	data, err := os.ReadFile(filepath.Join(out, "evidence", "summary", "result.txt"))
	if err != nil || string(data) != "verified" {
		t.Fatalf("exported data = %q, %v", data, err)
	}
	if err := os.WriteFile(filepath.Join(run.Dir(), "evidence", "summary", "result.txt"), []byte("tampered"), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := Export(p, "alpha", run.Manifest.ID, filepath.Join(p.Root, "damaged-export")); err == nil {
		t.Fatal("exported damaged evidence")
	}
}

func TestRunPathAndLock(t *testing.T) {
	t.Parallel()
	p := fixture(t)
	run, err := Create(p, Options{Command: "dev", Store: "alpha", Context: "default"})
	if err != nil {
		t.Fatal(err)
	}
	unlock, err := AcquireLock(p, "alpha", "default", "123")
	if err != nil {
		t.Fatal(err)
	}
	defer unlock()
	if _, err := AcquireLock(p, "alpha", "default", "123"); !errors.Is(err, ErrLocked) {
		t.Fatalf("lock contention = %v", err)
	}
	other, err := AcquireLock(p, "beta", "default", "123")
	if err != nil {
		t.Fatal(err)
	}
	defer other()
	if err := run.Start(); err != nil {
		t.Fatal(err)
	}
	if err := run.AddEvidence("../outside.txt", []byte("bad")); err == nil {
		t.Fatal("accepted escaping evidence path")
	}
	if err := run.AddEvidence("valid.txt", []byte("good")); err != nil {
		t.Fatal(err)
	}
	if err := run.Finish(Incomplete, "readback unknown", "inspect target"); err != nil {
		t.Fatal(err)
	}
	evidence := filepath.Join(run.Dir(), "evidence", "valid.txt")
	if err := os.Rename(evidence, evidence+".moved"); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(evidence+".moved", evidence); err != nil {
		t.Fatal(err)
	}
	if _, err := Export(p, "alpha", run.Manifest.ID, filepath.Join(p.Root, "export")); err == nil {
		t.Fatal("export followed symlink")
	}
}

func TestRunRejectsCopiedAndDamagedManifest(t *testing.T) {
	t.Parallel()
	p := fixture(t)
	run, err := Create(p, Options{Command: "target-create", Store: "alpha"})
	if err != nil {
		t.Fatal(err)
	}
	if err := run.Start(); err != nil {
		t.Fatal(err)
	}
	target := Target{Store: "alpha", Domain: "example.myshopify.com", ID: "123", Role: "unpublished", Context: "default"}
	badTarget := target
	badTarget.Role = "live"
	if err := run.BindTarget(badTarget); err == nil {
		t.Fatal("bound a Live theme")
	}
	if err := run.BindTarget(target); err != nil {
		t.Fatal(err)
	}
	badTarget = target
	badTarget.ID = "124"
	if err := run.BindTarget(badTarget); err == nil {
		t.Fatal("replaced exact target")
	}
	if err := run.RecordStep(Step{Name: "inspect", Status: Running}); err != nil {
		t.Fatal(err)
	}
	if err := run.Finish(Succeeded, "", ""); err == nil {
		t.Fatal("succeeded with a running step")
	}
	if err := run.RecordStep(Step{Name: "inspect", Status: Succeeded}); err != nil {
		t.Fatal(err)
	}
	if err := run.Finish(Succeeded, "", ""); err != nil {
		t.Fatal(err)
	}
	name := filepath.Join(run.Dir(), "manifest.json")
	data, err := os.ReadFile(name)
	if err != nil {
		t.Fatal(err)
	}
	other := fixture(t)
	other.Config.Project = p.Config.Project
	for _, tt := range []struct {
		name  string
		root  project.Project
		store string
	}{
		{"another store", p, "beta"},
		{"another worktree", other, "alpha"},
	} {
		t.Run(tt.name, func(t *testing.T) {
			dir := filepath.Join(tt.root.Root, ".composer", "runs", tt.store, run.Manifest.ID)
			if err := os.MkdirAll(dir, 0o700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(dir, "manifest.json"), data, 0o600); err != nil {
				t.Fatal(err)
			}
			if _, err := Load(tt.root, tt.store, run.Manifest.ID); err == nil {
				t.Fatal("accepted a copied manifest in another run scope")
			}
		})
	}
	for _, tt := range []struct{ name, prefix string }{
		{"duplicate version", `{"version":1,`},
		{"case alias", `{"Version":1,`},
	} {
		t.Run(tt.name, func(t *testing.T) {
			if err := os.WriteFile(name, append([]byte(tt.prefix), data[1:]...), 0o600); err != nil {
				t.Fatal(err)
			}
			if _, err := Export(p, "alpha", run.Manifest.ID, filepath.Join(p.Root, "damaged")); err == nil {
				t.Fatal("exported an invalid manifest")
			}
			if _, err := os.Stat(filepath.Join(p.Root, "damaged")); !os.IsNotExist(err) {
				t.Fatalf("failed export left output: %v", err)
			}
		})
	}
}

func TestHistorySurvivesStoreRetargeting(t *testing.T) {
	t.Parallel()
	p := fixture(t)
	options := Options{Command: "dev", Store: "alpha", Context: "default", Target: &Target{Store: "alpha", Context: "default", Domain: "example.myshopify.com", ID: "123", Role: "development"}}
	finished, err := Create(p, options)
	if err != nil {
		t.Fatal(err)
	}
	if err := finished.Start(); err != nil {
		t.Fatal(err)
	}
	if err := finished.Finish(Succeeded, "", ""); err != nil {
		t.Fatal(err)
	}
	running, err := Create(p, options)
	if err != nil {
		t.Fatal(err)
	}
	if err := running.Start(); err != nil {
		t.Fatal(err)
	}
	configPath := filepath.Join(p.Root, "composer.yaml")
	data, err := os.ReadFile(configPath)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(configPath, []byte(strings.Replace(string(data), "example.myshopify.com", "replacement.myshopify.com", 1)), 0o644); err != nil {
		t.Fatal(err)
	}
	updated, err := project.Load(p.Root)
	if err != nil {
		t.Fatal(err)
	}
	loaded, err := Load(updated, "alpha", finished.Manifest.ID)
	if err != nil || loaded.Manifest.Target.Domain != "example.myshopify.com" {
		t.Fatalf("historical target not preserved: %v, %v", loaded, err)
	}
	if list, err := List(updated, "alpha"); err != nil || len(list) != 2 {
		t.Fatalf("history unavailable: %v, %v", list, err)
	}
	if _, err := Export(updated, "alpha", finished.Manifest.ID, filepath.Join(updated.Root, "archive")); err != nil {
		t.Fatal(err)
	}
	if err := running.RecordStep(Step{Name: "write", Status: Running}); err == nil {
		t.Error("a handle created before retargeting could continue an old target action")
	}
	active, err := Load(updated, "alpha", running.Manifest.ID)
	if err != nil {
		t.Fatal(err)
	}
	if err := active.ValidateTarget(); err == nil {
		t.Error("historical run validation accepted a different current store domain")
	}
	if err := active.Finish(Incomplete, "store domain changed", "review the original target"); err != nil {
		t.Fatalf("could not close obsolete run as incomplete: %v", err)
	}
}

func TestExportToExplicitIndependentDirectory(t *testing.T) {
	t.Parallel()
	parent := t.TempDir()
	p, err := project.Init(project.InitOptions{Root: filepath.Join(parent, "project")})
	if err != nil {
		t.Fatal(err)
	}
	run, err := Create(p, Options{Command: "build", Store: "alpha"})
	if err != nil {
		t.Fatal(err)
	}
	if err := run.Start(); err != nil {
		t.Fatal(err)
	}
	if err := run.AddEvidence("verified.txt", []byte("proof")); err != nil {
		t.Fatal(err)
	}
	if err := run.Finish(Succeeded, "", ""); err != nil {
		t.Fatal(err)
	}
	out := filepath.Join(parent, "archive")
	if _, err := Export(p, "alpha", run.Manifest.ID, out); err != nil {
		t.Fatal(err)
	}
	evidence := filepath.Join(out, "evidence", "verified.txt")
	if _, err := Export(p, "alpha", run.Manifest.ID, out); err == nil {
		t.Error("overwrote an existing archive")
	}
	actual, err := os.ReadFile(evidence)
	if err != nil || string(actual) != "proof" {
		t.Fatalf("existing archive changed: %q, %v", actual, err)
	}
	link := filepath.Join(parent, "linked")
	if err := os.Symlink(out, link); err != nil {
		t.Fatal(err)
	}
	for _, forbidden := range []string{
		filepath.Join(link, "nested"),
		filepath.Join(p.Root, "theme", "nested"),
		filepath.Join(p.Root, ".composer", "nested"),
		filepath.Join(p.Root, "dist", "nested"),
	} {
		if _, err := Export(p, "alpha", run.Manifest.ID, forbidden); err == nil {
			t.Errorf("exported into protected destination %q", forbidden)
		}
	}
}

func TestOrphanedEvidenceBlocksFinishAndExportUntilReconciled(t *testing.T) {
	t.Parallel()
	p := fixture(t)
	run, err := Create(p, Options{Command: "build", Store: "alpha"})
	if err != nil {
		t.Fatal(err)
	}
	if err := run.Start(); err != nil {
		t.Fatal(err)
	}
	writeOrphan := func(name string) {
		t.Helper()
		dir := filepath.Join(run.Dir(), "evidence")
		if err := os.MkdirAll(dir, 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, name), []byte("orphan"), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	writeOrphan("interrupted.txt")
	if err := run.Finish(Succeeded, "", ""); err == nil {
		t.Error("finished with an unregistered evidence file")
	}
	reloaded, err := Load(p, "alpha", run.Manifest.ID)
	if err != nil || reloaded.Manifest.Status != Running {
		t.Fatalf("failed finish persisted a terminal run: %v, %v", reloaded, err)
	}
	if err := reloaded.AddEvidence("interrupted.txt", []byte("orphan")); err != nil {
		t.Fatal(err)
	}
	if err := reloaded.Finish(Succeeded, "", ""); err != nil {
		t.Fatal(err)
	}
	out := filepath.Join(p.Root, "archive")
	writeOrphan("late.txt")
	if _, err := Export(p, "alpha", reloaded.Manifest.ID, out); err == nil {
		t.Fatal("exported an archive omitting an unregistered disk file")
	}
	if _, err := os.Stat(out); !os.IsNotExist(err) {
		t.Fatalf("failed export created output: %v", err)
	}
}

func TestEvidenceDirectorySpellingAndLegacyManifest(t *testing.T) {
	t.Parallel()
	p := fixture(t)
	run, err := Create(p, Options{Command: "build", Store: "alpha"})
	if err != nil {
		t.Fatal(err)
	}
	if err := run.Start(); err != nil {
		t.Fatal(err)
	}
	firstName, secondName := "caf\u00e9/first.txt", "cafe\u0301/second.txt"
	if err := run.AddEvidence(firstName, []byte("proof one")); err != nil {
		t.Fatal(err)
	}
	if err := run.AddEvidence(secondName, []byte("proof two")); err != nil {
		t.Fatal(err)
	}
	evidenceRoot := filepath.Join(run.Dir(), "evidence")
	firstDir, err := os.Stat(filepath.Dir(filepath.Join(evidenceRoot, firstName)))
	if err != nil {
		t.Fatal(err)
	}
	secondDir, err := os.Stat(filepath.Dir(filepath.Join(evidenceRoot, secondName)))
	if err != nil {
		t.Fatal(err)
	}
	if os.SameFile(firstDir, secondDir) {
		if filepath.Dir(run.Manifest.Evidence[0].Path) != filepath.Dir(run.Manifest.Evidence[1].Path) {
			t.Error("new registrations used different spellings for one disk directory")
		}
		// Persist the distinct path spelling accepted by versions before this fix.
		legacy := run.Manifest
		legacy.Evidence[1].Path = secondName
		if err := writeManifest(run.Dir(), manifestName, legacy); err != nil {
			t.Fatal(err)
		}
	}
	reloaded, err := Load(p, "alpha", run.Manifest.ID)
	if err != nil {
		t.Fatal(err)
	}
	if err := reloaded.AddEvidence(secondName, []byte("proof two")); err != nil {
		t.Fatalf("could not retry the original registration: %v", err)
	}
	if len(reloaded.Manifest.Evidence) != 2 {
		t.Fatalf("evidence retry added an entry: %#v", reloaded.Manifest.Evidence)
	}
	if err := reloaded.Finish(Succeeded, "", ""); err != nil {
		t.Fatal(err)
	}
	out := filepath.Join(p.Root, "archive")
	archive, err := Export(p, "alpha", run.Manifest.ID, out)
	if err != nil {
		t.Fatal(err)
	}
	if len(archive.Files) != 2 {
		t.Fatalf("export omitted an evidence file: %#v", archive.Files)
	}
	if os.SameFile(firstDir, secondDir) && filepath.Dir(archive.Files[0].Path) != filepath.Dir(archive.Files[1].Path) {
		t.Fatalf("archive paths did not use the one directory spelling on disk: %#v", archive.Files)
	}
	for i, entry := range archive.Files {
		data, err := os.ReadFile(filepath.Join(out, "evidence", filepath.FromSlash(entry.Path)))
		if want := []string{"proof one", "proof two"}[i]; err != nil || string(data) != want {
			t.Fatalf("%q = %q, %v", entry.Path, data, err)
		}
	}
}

func TestDuplicateEvidenceDiskIdentityIsRejected(t *testing.T) {
	t.Parallel()
	p := fixture(t)
	run, err := Create(p, Options{Command: "build", Store: "alpha"})
	if err != nil {
		t.Fatal(err)
	}
	if err := run.Start(); err != nil {
		t.Fatal(err)
	}
	data := []byte("one disk file")
	if err := run.AddEvidence("original.txt", data); err != nil {
		t.Fatal(err)
	}
	evidenceRoot := filepath.Join(run.Dir(), "evidence")
	if err := os.Link(filepath.Join(evidenceRoot, "original.txt"), filepath.Join(evidenceRoot, "alias.txt")); err != nil {
		t.Fatal(err)
	}
	if err := run.AddEvidence("alias.txt", data); err == nil {
		t.Error("registered the same disk file as two different entries")
	}
	legacy := run.Manifest
	alias := legacy.Evidence[0]
	alias.Path = "alias.txt"
	legacy.Evidence = []EvidenceFile{legacy.Evidence[0], alias}
	if err := writeManifest(run.Dir(), manifestName, legacy); err != nil {
		t.Fatal(err)
	}
	if err := run.Finish(Succeeded, "", ""); err == nil {
		t.Error("finished with duplicate evidence disk identities in the manifest")
	}
	legacy.Status = Succeeded
	if err := writeManifest(run.Dir(), manifestName, legacy); err != nil {
		t.Fatal(err)
	}
	if _, err := Export(p, "alpha", run.Manifest.ID, filepath.Join(p.Root, "archive")); err == nil {
		t.Error("exported one disk file as two evidence entries")
	}
}

func TestRecordPreviouslyStartedStepAfterRetarget(t *testing.T) {
	t.Parallel()
	p := fixture(t)
	run, err := Create(p, Options{Command: "dev", Store: "alpha", Context: "default", Target: &Target{Store: "alpha", Context: "default", Domain: "example.myshopify.com", ID: "123", Role: "development"}})
	if err != nil {
		t.Fatal(err)
	}
	if err := run.Start(); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"sync", "readback"} {
		if err := run.RecordStep(Step{Name: name, Status: Running}); err != nil {
			t.Fatal(err)
		}
	}
	configPath := filepath.Join(p.Root, "composer.yaml")
	data, err := os.ReadFile(configPath)
	if err != nil {
		t.Fatal(err)
	}
	updated := strings.Replace(string(data), "example.myshopify.com", "replacement.myshopify.com", 1)
	if err := os.WriteFile(configPath, []byte(updated), 0o644); err != nil {
		t.Fatal(err)
	}
	for _, forbidden := range []Step{
		{Name: "sync", Status: Running},
		{Name: "new-write", Status: Running},
		{Name: "unstarted-result", Status: Succeeded},
	} {
		if err := run.RecordStep(forbidden); err == nil {
			t.Errorf("recorded a step that requires current target validation: %+v", forbidden)
		}
	}
	for _, observed := range []Step{
		{Name: "sync", Status: Succeeded, Detail: "observed sync success"},
		{Name: "readback", Status: Failed, Detail: "observed readback failure"},
	} {
		if err := run.RecordStep(observed); err != nil {
			t.Errorf("could not record an observed terminal result: %v", err)
		}
	}
	if err := run.Finish(Failed, "readback failed", "inspect the original theme"); err != nil {
		t.Fatal(err)
	}
	loaded, err := Load(p, "alpha", run.Manifest.ID)
	if err != nil {
		t.Fatal(err)
	}
	if steps := loaded.Manifest.Steps; len(steps) != 2 || steps[0].Status != Succeeded || steps[1].Status != Failed {
		t.Fatalf("observed results were not preserved: %+v", steps)
	}
}

func TestEvidenceRequiresExplicitZeroSize(t *testing.T) {
	p := fixture(t)
	r, err := Create(p, Options{Command: "check", Store: "alpha"})
	if err != nil {
		t.Fatal(err)
	}
	if err = r.Start(); err != nil {
		t.Fatal(err)
	}
	if err = r.AddEvidence("empty.txt", nil); err != nil {
		t.Fatal(err)
	}
	where := filepath.Join(r.Dir(), manifestName)
	data, err := os.ReadFile(where)
	if err != nil {
		t.Fatal(err)
	}
	var obj map[string]any
	if err = json.Unmarshal(data, &obj); err != nil {
		t.Fatal(err)
	}
	row := obj["evidence"].([]any)[0].(map[string]any)
	for _, missing := range []bool{true, false} {
		if missing {
			delete(row, "size")
		} else {
			row["size"] = nil
		}
		changed, _ := json.Marshal(obj)
		if err = os.WriteFile(where, changed, 0600); err != nil {
			t.Fatal(err)
		}
		if _, err = Load(p, "alpha", r.Manifest.ID); err == nil {
			t.Fatalf("accepted invalid size, missing=%v", missing)
		}
	}
}
