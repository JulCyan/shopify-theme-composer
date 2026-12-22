package backfill

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func ready(t *testing.T) (project.Project, Inputs, BackfillPlan) {
	t.Helper()
	p := fixture(t)
	write(t, p, "theme/"+settings, `{"text":1}`)
	write(t, p, "stores/alpha/"+settings, `{"text":1}`)
	write(t, p, "theme/templates/index.json", `{"sections":{},"order":[],"name":"alpha"}`)
	write(t, p, "theme/assets/app.js", "old")
	p = testutil.ConfirmFixtureSource(t, p.ConfigRoot)
	build, err := theme.Compose(p, "alpha")
	if err != nil {
		t.Fatal(err)
	}
	candidate := tree(settings, `{"text":2}`)
	candidate[schemaPath] = build.Tree[schemaPath]
	candidate["layout/theme.liquid"] = build.Tree["layout/theme.liquid"]
	candidate["templates/index.json"] = theme.File{Bytes: []byte(`{"sections":{},"order":[],"name":"beta"}`), Mode: 0644}
	candidate["assets/app.js"] = theme.File{Bytes: []byte("new"), Mode: 0644}
	in := inputs(build.Tree, candidate)
	in.Origin.Target = &runstate.Target{Store: "alpha", Domain: "example.myshopify.com", ID: "91", Context: "alpha", Role: "development"}
	pl, err := Plan(context.Background(), p, "alpha", in)
	if err != nil {
		t.Fatal(err)
	}
	return p, in, pl
}

func content(t *testing.T, p project.Project, name string) []byte {
	t.Helper()
	b, err := os.ReadFile(filepath.Join(p.Root, name))
	if err != nil {
		t.Fatal(err)
	}
	return b
}

func TestApplyAndReplay(t *testing.T) {
	p, in, pl := ready(t)
	ctx := context.Background()
	result, err := Apply(ctx, p, "alpha", pl, in)
	if err != nil || result.Accepted != 2 || result.Rejected != 1 || result.Replayed {
		t.Fatalf("%+v, %v", result, err)
	}
	dest := "stores/alpha/" + settings
	updated := content(t, p, dest)
	if !bytes.Contains(updated, []byte(`"text": 2`)) || !bytes.Contains(content(t, p, "stores/alpha/templates/index.json"), []byte(`"name": "beta"`)) {
		t.Fatal("accepted changes missing")
	}
	if string(content(t, p, "theme/"+settings)) != `{"text":1}` || string(content(t, p, "theme/assets/app.js")) != "old" {
		t.Fatal("shared source modified")
	}
	info, err := os.Stat(filepath.Join(p.Root, dest))
	if err != nil {
		t.Fatal(err)
	}
	result, err = Apply(ctx, p, "alpha", pl, in)
	if err != nil || !result.Replayed {
		t.Fatalf("replay %+v %v", result, err)
	}
	again, err := os.Stat(filepath.Join(p.Root, dest))
	if err != nil {
		t.Fatal(err)
	}
	if !os.SameFile(info, again) {
		t.Fatal("replay rewrote the file")
	}
	write(t, p, "theme/assets/app.js", "edited")
	if _, err := Apply(ctx, p, "alpha", pl, in); err == nil {
		t.Fatal("replay ignored new source drift")
	}
}

func TestApplyPreflight(t *testing.T) {
	for _, kind := range []string{"base", "candidate", "source", "target file", "domain", "target context", "cursor", "cross store", "destination", "content", "symlink"} {
		t.Run(kind, func(t *testing.T) {
			p, in, pl := ready(t)
			alias := "alpha"
			switch kind {
			case "base":
				delete(in.Base, "assets/app.js")
			case "candidate":
				delete(in.Candidate, "assets/app.js")
			case "source":
				write(t, p, "theme/"+settings, `{"hidden":true}`)
			case "target file":
				write(t, p, "stores/alpha/templates/index.json", `{"manual":true}`)
			case "domain":
				in.Origin.Target.Domain = ""
			case "target context":
				in.Origin.Target.Context = "beta"
			case "cursor":
				in.Origin.BaseRef = "later"
			case "cross store":
				alias = "beta"
			case "destination":
				pl.Entries[1].Destination = "stores/beta/" + settings
				pl.Digest, _ = pl.checksum()
			case "content":
				pl.Entries[1].Content = []byte(`{"fake":true}`)
				pl.Digest, _ = pl.checksum()
			case "symlink":
				err := os.Symlink(t.TempDir(), filepath.Join(p.Root, "stores/alpha/templates"))
				if err != nil {
					t.Fatal(err)
				}
			}
			if _, err := Apply(context.Background(), p, alias, pl, in); err == nil {
				t.Fatal("unsafe apply succeeded")
			}
			if got := string(content(t, p, "stores/alpha/"+settings)); got != `{"text":1}` {
				t.Fatalf("partial write: %s", got)
			}
		})
	}
}

func TestApplyTransactionRecovery(t *testing.T) {
	for _, kind := range []string{"error", "crash", "cancel"} {
		t.Run(kind, func(t *testing.T) {
			p, in, pl := ready(t)
			ctx, cancel := context.WithCancel(context.Background())
			defer cancel()
			var calls int
			first := func(p project.Project, e operation) error {
				calls++
				if calls == 2 {
					switch kind {
					case "error":
						return errors.New("second write unavailable")
					case "crash":
						panic("simulated abrupt interruption")
					}
				}
				if err := writeEntry(p, e); err != nil {
					return err
				}
				if kind == "cancel" {
					cancel()
				}
				return nil
			}
			func() {
				if kind == "crash" {
					defer func() {
						if recovered := recover(); recovered != "simulated abrupt interruption" {
							t.Fatalf("crash %v", recovered)
						}
					}()
				}
				if _, err := apply(ctx, p, "alpha", pl, in, first); err == nil {
					t.Fatal("failed batch reported success")
				}
			}()
			if kind != "crash" {
				if got := string(content(t, p, "stores/alpha/"+settings)); got != `{"text":1}` {
					t.Fatalf("first item not restored: %s", got)
				}
				if _, err := os.Stat(filepath.Join(p.Root, "stores/alpha/templates/index.json")); !errors.Is(err, os.ErrNotExist) {
					t.Fatal("second item leaked")
				}
			}
			if _, err := Apply(context.Background(), p, "alpha", pl, in); err != nil {
				t.Fatal(err)
			}
			if !bytes.Contains(content(t, p, "stores/alpha/"+settings), []byte(`"text": 2`)) {
				t.Fatal("recovery did not complete")
			}
		})
	}
}

func TestApplyStoreFileDeletion(t *testing.T) {
	p := fixture(t)
	write(t, p, "stores/alpha/"+settings, "{}")
	in := inputs(tree(settings, "{}"), theme.Tree{})
	pl, err := Plan(context.Background(), p, "alpha", in)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := Apply(context.Background(), p, "alpha", pl, in); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(p.Root, "stores/alpha/"+settings)); !errors.Is(err, os.ErrNotExist) {
		t.Fatal("store-only file still exists")
	}
}

func TestApplyMidBatchSourceDrift(t *testing.T) {
	p, in, pl := ready(t)
	writeWithDrift := func(p project.Project, e operation) error {
		if err := writeEntry(p, e); err != nil {
			return err
		}
		write(t, p, "theme/"+settings, `{"manual":"preserve"}`)
		return nil
	}
	if _, err := apply(context.Background(), p, "alpha", pl, in, writeWithDrift); err == nil {
		t.Fatal("source edited during batch was included in successful receipt")
	}
	if got := string(content(t, p, "theme/"+settings)); got != `{"manual":"preserve"}` {
		t.Fatal("external edit lost")
	}
	if got := string(content(t, p, "stores/alpha/"+settings)); got != `{"text":1}` {
		t.Fatal("batch was not rolled back")
	}
}

func TestRecoverAfterProcessExit(t *testing.T) {
	if root := os.Getenv("COMPOSER_TEST_BACKFILL_EXIT_ROOT"); root != "" {
		p, err := project.Load(root)
		if err != nil {
			t.Fatal(err)
		}
		in := inputs(tree(settings, `{"v":1}`), tree(settings, `{"v":2}`))
		pl, err := Plan(context.Background(), p, "alpha", in)
		if err != nil {
			t.Fatal(err)
		}
		_, err = apply(context.Background(), p, "alpha", pl, in, func(p project.Project, e operation) error {
			if err := writeEntry(p, e); err != nil {
				return err
			}
			os.Exit(23)
			return nil
		})
		t.Fatalf("child should terminate during local write: %v", err)
	}
	p := fixture(t)
	write(t, p, "stores/alpha/"+settings, `{"v":1}`)
	cmd := exec.Command(os.Args[0], "-test.run=^TestRecoverAfterProcessExit$")
	cmd.Env = append(os.Environ(), "COMPOSER_TEST_BACKFILL_EXIT_ROOT="+p.Root)
	b, err := cmd.CombinedOutput()
	var exit *exec.ExitError
	if !errors.As(err, &exit) || exit.ExitCode() != 23 {
		t.Fatalf("unexpected subprocess result: %v %s", err, b)
	}
	if !bytes.Contains(content(t, p, "stores/alpha/"+settings), []byte(`"v": 2`)) {
		t.Fatal("subprocess did not leave a real pending write")
	}
	pending, err := PendingJournals(p)
	if err != nil || len(pending) != 1 || pending[0].Store != "alpha" || pending[0].Plan == "" {
		t.Fatalf("pending status after exit: %+v %v", pending, err)
	}
	var blocked *PendingJournalError
	if release, err := AcquireSourceRead(t.Context(), p); err == nil {
		release()
		t.Fatal("interrupted output became available to other stores")
	} else if !errors.As(err, &blocked) || blocked.PendingJournal != pending[0] {
		t.Fatalf("source guard did not identify the journal: %v", err)
	}
	if !bytes.Contains(content(t, p, "stores/alpha/"+settings), []byte(`"v": 2`)) {
		t.Fatal("source guard implicitly recovered an interrupted transaction")
	}
	if err := Recover(context.Background(), p, "alpha"); err != nil {
		t.Fatal(err)
	}
	if got := string(content(t, p, "stores/alpha/"+settings)); got != `{"v":1}` {
		t.Fatalf("missing rollback without caller plan: %s", got)
	}
	if err := Recover(context.Background(), p, "alpha"); err != nil {
		t.Fatal(err)
	}
	release, err := AcquireSourceRead(t.Context(), p)
	if err != nil {
		t.Fatalf("source guard after explicit recovery: %v", err)
	}
	release()
}

func TestConcurrentApplyAndPendingTargetChange(t *testing.T) {
	p, in, pl := ready(t)
	var first bool
	if _, err := apply(context.Background(), p, "alpha", pl, in, func(p project.Project, e operation) error {
		if !first {
			first = true
			if _, err := Apply(context.Background(), p, "alpha", pl, in); !errors.Is(err, runstate.ErrLocked) {
				t.Fatalf("overlapping apply: %v", err)
			}
		}
		return writeEntry(p, e)
	}); err != nil {
		t.Fatal(err)
	}

	p, in, pl = ready(t)
	func() {
		defer func() { _ = recover() }()
		_, _ = apply(context.Background(), p, "alpha", pl, in, func(p project.Project, e operation) error {
			if err := writeEntry(p, e); err != nil {
				return err
			}
			panic("pending")
		})
	}()
	afterCrash := content(t, p, "stores/alpha/"+settings)
	in.Origin.Target.Context = "beta"
	if _, err := Apply(context.Background(), p, "alpha", pl, in); err == nil {
		t.Fatal("changed input target was accepted")
	}
	if !bytes.Equal(content(t, p, "stores/alpha/"+settings), afterCrash) {
		t.Fatal("changed target triggered writes before validation")
	}
	write(t, p, "stores/alpha/"+settings, `{"manual":true}`)
	if err := Recover(context.Background(), p, "alpha"); err == nil {
		t.Fatal("unrelated edit should require review")
	}
	if got := string(content(t, p, "stores/alpha/"+settings)); got != `{"manual":true}` {
		t.Fatal("recovery overwrote unrelated edit")
	}
}

func TestApplyRefusesConcurrentDestinationCreation(t *testing.T) {
	p, in, pl := ready(t)
	_, err := apply(context.Background(), p, "alpha", pl, in, func(p project.Project, e operation) error {
		if e.Path == "templates/index.json" {
			write(t, p, e.Destination, `{"manual":true}`)
		}
		return writeEntry(p, e)
	})
	if err == nil {
		t.Fatal("overwrote concurrently created target")
	}
	if got := string(content(t, p, "stores/alpha/templates/index.json")); got != `{"manual":true}` {
		t.Fatal("external creation lost")
	}
	if got := string(content(t, p, "stores/alpha/"+settings)); got != `{"text":1}` {
		t.Fatal("partial accepted write")
	}
}

func TestApplyReloadsChangedStoreBinding(t *testing.T) {
	p, in, pl := ready(t)
	b := content(t, p, "composer.yaml")
	replaced := bytes.Replace(b, []byte("example.myshopify.com"), []byte("rebound.myshopify.com"), 1)
	write(t, p, "composer.yaml", string(replaced))
	live, err := project.Load(p.Root)
	if err != nil || live.Config.Stores["alpha"].Domain != "rebound.myshopify.com" {
		t.Fatalf("invalid fixture %v", err)
	}
	if _, err := Apply(context.Background(), p, "alpha", pl, in); err == nil {
		t.Fatal("stale project handle hid changed store binding")
	}
	if got := string(content(t, p, "stores/alpha/"+settings)); got != `{"text":1}` {
		t.Fatal("old binding written")
	}
}

func TestTransactionRefusesIdenticalForeignCreate(t *testing.T) {
	p, in, pl := ready(t)
	var foreign os.FileInfo
	_, err := apply(context.Background(), p, "alpha", pl, in, func(p project.Project, e operation) error {
		if e.Before == nil {
			write(t, p, e.Destination, string(e.Content))
			var err error
			foreign, err = os.Stat(filepath.Join(p.Root, e.Destination))
			if err != nil {
				t.Fatal(err)
			}
		}
		return writeEntry(p, e)
	})
	if err == nil {
		t.Fatal("expected exclusive create failure")
	}
	got, err := os.Stat(filepath.Join(p.Root, "stores/alpha/templates/index.json"))
	if err != nil || !os.SameFile(got, foreign) {
		t.Fatalf("rollback removed or replaced another writer's identical file: %v", err)
	}
	if string(content(t, p, "stores/alpha/"+settings)) != `{"text":1}` {
		t.Fatal("earlier applied item not rolled back")
	}
}

func TestRecoverSkipsUnattemptedItem(t *testing.T) {
	p, in, pl := ready(t)
	func() {
		defer func() {
			if recover() != "stop" {
				t.Fatal("unexpected interruption")
			}
		}()
		_, _ = apply(context.Background(), p, "alpha", pl, in, func(p project.Project, e operation) error {
			if err := writeEntry(p, e); err != nil {
				t.Fatal(err)
			}
			panic("stop")
		})
	}()
	last := pl.Entries[len(pl.Entries)-1]
	write(t, p, last.Destination, string(last.Content))
	name := filepath.Join(p.Root, last.Destination)
	before, err := os.Stat(name)
	if err != nil {
		t.Fatal(err)
	}
	if err := Recover(context.Background(), p, "alpha"); err != nil {
		t.Fatal(err)
	}
	got, err := os.Stat(name)
	if err != nil || !os.SameFile(got, before) {
		t.Fatalf("recovery changed unattempted destination: %v", err)
	}
	if string(content(t, p, "stores/alpha/"+settings)) != `{"text":1}` {
		t.Fatal("first change not restored")
	}
}

func TestRecoverPreservesIdenticalReplacementWithUnknownOwner(t *testing.T) {
	p, in, pl := ready(t)
	var name string
	func() {
		defer func() {
			if recover() != "stop" {
				t.Fatal("unexpected interruption")
			}
		}()
		_, _ = apply(context.Background(), p, "alpha", pl, in, func(p project.Project, e operation) error {
			if err := writeEntry(p, e); err != nil {
				t.Fatal(err)
			}
			name = filepath.Join(p.Root, e.Destination)
			foreign := name + ".external"
			if err := os.WriteFile(foreign, e.Content, e.Mode); err != nil {
				t.Fatal(err)
			}
			if err := os.Rename(foreign, name); err != nil {
				t.Fatal(err)
			}
			panic("stop")
		})
	}()
	before, err := os.Stat(name)
	if err != nil {
		t.Fatal(err)
	}
	if err := Recover(context.Background(), p, "alpha"); err == nil {
		t.Fatal("unknown owner treated as successful rollback")
	}
	got, err := os.Stat(name)
	if err != nil || !os.SameFile(got, before) {
		t.Fatalf("recovery modified unrelated replacement: %v", err)
	}
}

func TestFreshPlanAfterCompleteRevert(t *testing.T) {
	p, in, pl := ready(t)
	ctx := context.Background()
	if _, err := Apply(ctx, p, "alpha", pl, in); err != nil {
		t.Fatal(err)
	}
	write(t, p, "stores/alpha/"+settings, `{"text":1}`)
	if err := os.Remove(filepath.Join(p.Root, "stores/alpha/templates/index.json")); err != nil {
		t.Fatal(err)
	}
	again, err := Plan(ctx, p, "alpha", in)
	if err != nil {
		t.Fatal(err)
	}
	if again.Digest != pl.Digest {
		t.Fatal("same complete input must produce same plan")
	}
	res, err := Apply(ctx, p, "alpha", again, in)
	if err != nil || res.Replayed {
		t.Fatalf("fresh attempt after full revert: %+v %v", res, err)
	}
	if res, err = Apply(ctx, p, "alpha", again, in); err != nil || !res.Replayed {
		t.Fatalf("unchanged replay: %+v %v", res, err)
	}
}

func TestRecoverInterruptedRollbackMove(t *testing.T) {
	p, in, pl := ready(t)
	func() {
		defer func() {
			if recover() != "stop" {
				t.Fatal("unexpected interruption")
			}
		}()
		_, _ = apply(context.Background(), p, "alpha", pl, in, func(p project.Project, op operation) error {
			if err := writeEntry(p, op); err != nil {
				t.Fatal(err)
			}
			if err := os.Rename(filepath.Join(p.Root, op.Destination), filepath.Join(p.Root, op.witness+".undo")); err != nil {
				t.Fatal(err)
			}
			panic("stop")
		})
	}()
	if err := Recover(context.Background(), p, "alpha"); err != nil {
		t.Fatal(err)
	}
	if string(content(t, p, "stores/alpha/"+settings)) != `{"text":1}` {
		t.Fatal("interrupted rollback did not restore original")
	}
}

func TestRecoverMissingWitness(t *testing.T) {
	p, in, pl := ready(t)
	func() {
		defer func() {
			if recover() != "stop" {
				t.Fatal("unexpected interruption")
			}
		}()
		_, _ = apply(context.Background(), p, "alpha", pl, in, func(p project.Project, op operation) error {
			if err := writeEntry(p, op); err != nil {
				t.Fatal(err)
			}
			if err := os.Remove(filepath.Join(p.Root, op.witness)); err != nil {
				t.Fatal(err)
			}
			panic("stop")
		})
	}()
	if err := Recover(context.Background(), p, "alpha"); err == nil {
		t.Fatal("lost evidence treated as untouched")
	}
	if !bytes.Contains(content(t, p, "stores/alpha/"+settings), []byte(`"text": 2`)) {
		t.Fatal("unknown write modified")
	}
}

func TestRecoverNewAttemptWithOldReceipt(t *testing.T) {
	p, in, pl := ready(t)
	ctx := context.Background()
	if _, err := Apply(ctx, p, "alpha", pl, in); err != nil {
		t.Fatal(err)
	}
	write(t, p, "stores/alpha/"+settings, `{"text":1}`)
	if err := os.Remove(filepath.Join(p.Root, "stores/alpha/templates/index.json")); err != nil {
		t.Fatal(err)
	}
	func() {
		defer func() {
			if recover() != "stop" {
				t.Fatal("new attempt never started")
			}
		}()
		_, _ = apply(ctx, p, "alpha", pl, in, func(p project.Project, op operation) error {
			if err := writeEntry(p, op); err != nil {
				t.Fatal(err)
			}
			panic("stop")
		})
	}()
	if err := Recover(ctx, p, "alpha"); err != nil {
		t.Fatal(err)
	}
	if string(content(t, p, "stores/alpha/"+settings)) != `{"text":1}` {
		t.Fatal("old receipt committed interrupted new attempt")
	}
}

func TestRecoverLostStartedMarker(t *testing.T) {
	for _, tc := range []string{"same inode", "foreign inode", "both missing", "stale frontier"} {
		t.Run(tc, func(t *testing.T) {
			p, in, pl := ready(t)
			var touched operation
			func() {
				defer func() {
					if recover() != "stop" {
						t.Fatal("unexpected interruption")
					}
				}()
				_, _ = apply(context.Background(), p, "alpha", pl, in, func(p project.Project, op operation) error {
					if err := writeEntry(p, op); err != nil {
						t.Fatal(err)
					}
					touched = op
					panic("stop")
				})
			}()
			if err := os.Remove(filepath.Join(p.Root, touched.witness+".started")); err != nil {
				t.Fatal(err)
			}
			dest := filepath.Join(p.Root, touched.Destination)
			switch tc {
			case "stale frontier":
				name := filepath.Join(p.Root, filepath.Dir(touched.witness), "progress.json")
				b, err := os.ReadFile(name)
				if err != nil {
					t.Fatal(err)
				}
				replaced := bytes.Replace(b, []byte(`"started":1`), []byte(`"started":0`), 1)
				if bytes.Equal(b, replaced) {
					t.Fatal("test could not perturb frontier")
				}
				if err := os.WriteFile(name, replaced, 0600); err != nil {
					t.Fatal(err)
				}
			case "foreign inode":
				if err := os.WriteFile(dest+".new", touched.Content, touched.Mode); err != nil {
					t.Fatal(err)
				}
				if err := os.Rename(dest+".new", dest); err != nil {
					t.Fatal(err)
				}
			case "both missing":
				if err := os.Remove(filepath.Join(p.Root, touched.witness)); err != nil {
					t.Fatal(err)
				}
			}
			err := Recover(context.Background(), p, "alpha")
			if tc == "same inode" || tc == "stale frontier" {
				if err != nil || string(content(t, p, touched.Destination)) != `{"text":1}` {
					t.Fatalf("owned published item not recovered: %v", err)
				}
				return
			}
			if err == nil {
				t.Fatal("uncertain recovery returned success")
			}
			if !bytes.Equal(content(t, p, touched.Destination), touched.Content) {
				t.Fatal("unknown destination modified")
			}
			if _, err := os.Stat(filepath.Join(p.Root, stateDir("alpha"), "pending.json")); err != nil {
				t.Fatal("pending evidence lost")
			}
		})
	}
}

func TestRecoverCommittedPendingChecksChangedOutputs(t *testing.T) {
	p, in, pl := ready(t)
	ctx := context.Background()
	var pending []byte
	pendingName := stateDir("alpha") + "/pending.json"
	if _, err := apply(ctx, p, "alpha", pl, in, func(p project.Project, op operation) error {
		pending = content(t, p, pendingName)
		return writeEntry(p, op)
	}); err != nil {
		t.Fatal(err)
	}
	// Replay the durable boundary immediately after receipt publication.
	write(t, p, pendingName, string(pending))
	receiptName := stateDir("alpha") + "/receipts/" + pl.Digest + ".json"
	receipt := content(t, p, receiptName)
	write(t, p, "stores/alpha/templates/index.json", `{"manual":true}`)
	if err := Recover(ctx, p, "alpha"); err == nil {
		t.Fatal("committed output drift reported as successful recovery")
	}
	if !bytes.Equal(content(t, p, pendingName), pending) || !bytes.Equal(content(t, p, receiptName), receipt) {
		t.Fatal("recovery discarded committed evidence")
	}
	if string(content(t, p, "stores/alpha/templates/index.json")) != `{"manual":true}` {
		t.Fatal("manual change lost")
	}
	last := pl.Entries[len(pl.Entries)-1]
	write(t, p, last.Destination, string(last.Content))
	if outcome, err := RecoverPlan(ctx, p, "alpha", pl.Digest, &pl); err != nil || outcome != "committed_cleanup" {
		t.Fatalf("committed cleanup outcome=%s err=%v", outcome, err)
	}
	if _, err := os.Stat(filepath.Join(p.Root, pendingName)); !errors.Is(err, os.ErrNotExist) {
		t.Fatal("verified pending journal was not cleaned")
	}
	if !bytes.Equal(content(t, p, receiptName), receipt) {
		t.Fatal("verified recovery discarded receipt")
	}
	write(t, p, pendingName, string(pending))
	write(t, p, last.Destination, `{"sections":{},"order":[],"manual":true}`)
	if _, err := Apply(ctx, p, "alpha", pl, in); err == nil {
		t.Fatal("stale plan accepted partially changed outputs")
	}
	if !bytes.Equal(content(t, p, pendingName), pending) {
		t.Fatal("stale apply discarded committed evidence")
	}
	next, err := Plan(ctx, p, "alpha", in)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := Apply(ctx, p, "alpha", next, in); err != nil {
		t.Fatalf("fresh plan blocked by committed pending: %v", err)
	}
	if !bytes.Equal(content(t, p, receiptName), receipt) {
		t.Fatal("fresh plan overwrote independent earlier receipt")
	}
}

func TestRecoverSkipsConfirmedFailedWriteAfterEarlierConflict(t *testing.T) {
	p, in, pl := ready(t)
	ctx := context.Background()
	_, err := apply(ctx, p, "alpha", pl, in, func(p project.Project, op operation) error {
		if op.Before != nil {
			return writeEntry(p, op)
		}
		write(t, p, "stores/alpha/"+settings, `{"manual":true}`)
		write(t, p, op.Destination, string(op.Content))
		return writeEntry(p, op)
	})
	if err == nil {
		t.Fatal("batch should have failed")
	}
	write(t, p, "stores/alpha/"+settings, `{"text":1}`)
	if err := Recover(ctx, p, "alpha"); err != nil {
		t.Fatalf("confirmed no-write blocked recovery: %v", err)
	}
	if !bytes.Contains(content(t, p, "stores/alpha/templates/index.json"), []byte(`"name": "beta"`)) {
		t.Fatal("concurrent creation lost")
	}
}

// Interleave an editor's atomic save after preflight and immediately before
// the production publication primitive, for both replacement and deletion.
func TestPublishRetainsRacingEditorSave(t *testing.T) {
	for _, deleting := range []bool{false, true} {
		p := fixture(t)
		destination := "stores/alpha/" + settings
		write(t, p, destination, `{"v":1}`)
		candidate := tree(settings, `{"v":2}`)
		if deleting {
			delete(candidate, settings)
		}
		in := inputs(tree(settings, `{"v":1}`), candidate)
		pl, err := Plan(t.Context(), p, "alpha", in)
		if err != nil {
			t.Fatal(err)
		}
		const editor = `{"editor":"only copy"}`
		var attempt string
		r, err := apply(t.Context(), p, "alpha", pl, in, func(p project.Project, op operation) error {
			if err := verifyFile(p, op.Destination, op.Before); err != nil {
				t.Fatal(err)
			}
			root, err := os.OpenRoot(p.Root)
			if err != nil {
				t.Fatal(err)
			}
			defer root.Close()
			attempt = filepath.Dir(op.witness)
			write(t, p, "editor.new", editor)
			if err := root.Rename("editor.new", op.Destination); err != nil {
				t.Fatal(err)
			}
			return op.publish(p, root)
		})
		if err == nil || r.Outcome != Unconfirmed {
			t.Errorf("delete=%v outcome=%+v err=%v", deleting, r, err)
		}
		if got, err := os.ReadFile(filepath.Join(p.Root, destination)); err != nil || string(got) != editor {
			t.Errorf("editor destination lost: %s %v", got, err)
		}
		matches, _ := filepath.Glob(filepath.Join(p.Root, attempt, "*"))
		found := false
		for _, m := range matches {
			b, _ := os.ReadFile(m)
			if string(b) == editor {
				found = true
			}
		}
		if !found {
			t.Error("captured editor witness lost")
		}
		if err := Recover(t.Context(), p, "alpha"); err == nil {
			t.Error("recovery discarded conflict")
		}
	}
}

func TestRecoveryOfLegacyUpdateAndLostCapture(t *testing.T) {
	for _, legacy := range []bool{false, true} {
		p, in, pl := ready(t)
		var moved operation
		func() {
			defer func() {
				if recover() != "stop" {
					t.Fatal("interruption missing")
				}
			}()
			_, _ = apply(t.Context(), p, "alpha", pl, in, func(p project.Project, op operation) error {
				if e := writeEntry(p, op); e != nil {
					t.Fatal(e)
				}
				moved = op
				panic("stop")
			})
		}()
		// A v1 replace left the candidate and its witness, without an exchanged original.
		if err := os.Remove(filepath.Join(p.Root, moved.original())); err != nil {
			t.Fatal(err)
		}
		if legacy {
			name := stateDir("alpha") + "/pending.json"
			var j map[string]json.RawMessage
			if err := json.Unmarshal(content(t, p, name), &j); err != nil {
				t.Fatal(err)
			}
			delete(j, "captured_original")
			b, _ := json.Marshal(j)
			write(t, p, name, string(b))
		}
		outcome, err := RecoverPlan(t.Context(), p, "alpha", pl.Digest, nil)
		if legacy {
			if err != nil || outcome != "rolled_back" || string(content(t, p, moved.Destination)) != `{"text":1}` {
				t.Fatal(outcome, err)
			}
		} else if err == nil || outcome != "conflict" || !bytes.Equal(content(t, p, moved.Destination), moved.Content) {
			t.Fatal(outcome, err)
		}
	}
}

// Between rollback's ownership check and quarantine rename, an editor can
// replace the name. A process exit then leaves that foreign inode in .undo.
func TestRecoverReattachesForeignUndoAfterCrash(t *testing.T) {
	const original = `{"v":1}`
	const editor = `{"latest":"editor"}`
	const later = `{"another":"save"}`
	inputs := inputs(tree(settings, original), tree(settings, `{"v":2}`))
	if root := os.Getenv("COMPOSER_TEST_UNDO_EXIT"); root != "" {
		p, err := project.Load(root)
		if err != nil {
			t.Fatal(err)
		}
		pl, err := Plan(t.Context(), p, "alpha", inputs)
		if err != nil {
			t.Fatal(err)
		}
		_, e := apply(t.Context(), p, "alpha", pl, inputs, func(p project.Project, op operation) error {
			if e := writeEntry(p, op); e != nil {
				return e
			}
			write(t, p, "editor.new", editor)
			root, e := os.OpenRoot(p.Root)
			if e != nil {
				return e
			}
			defer root.Close()
			if e := root.Rename("editor.new", op.Destination); e != nil {
				return e
			}
			if e := root.Rename(op.Destination, op.witness+".undo"); e != nil {
				return e
			}
			os.Exit(28)
			return nil
		})
		t.Fatalf("child missed rollback interruption: %v", e)
	}
	for _, occupied := range []bool{false, true} {
		p := fixture(t)
		dest := "stores/alpha/" + settings
		write(t, p, dest, original)
		pl, e := Plan(t.Context(), p, "alpha", inputs)
		if e != nil {
			t.Fatal(e)
		}
		cmd := exec.CommandContext(t.Context(), os.Args[0], "-test.run=^TestRecoverReattachesForeignUndoAfterCrash$")
		cmd.Env = append(os.Environ(), "COMPOSER_TEST_UNDO_EXIT="+p.Root)
		output, e := cmd.CombinedOutput()
		var exit *exec.ExitError
		if !errors.As(e, &exit) || exit.ExitCode() != 28 {
			t.Fatalf("child %v %s", e, output)
		}
		found, e := filepath.Glob(filepath.Join(p.Root, stateDir("alpha"), "attempts", "*", "*.file.undo"))
		if e != nil || len(found) != 1 {
			t.Fatal(found, e)
		}
		want := editor
		if occupied {
			write(t, p, dest, later)
			want = later
		}
		for range 2 {
			outcome, e := RecoverPlan(t.Context(), p, "alpha", pl.Digest, nil)
			if e == nil || outcome != "conflict" {
				t.Fatal(outcome, e)
			}
			if got := string(content(t, p, dest)); got != want {
				t.Fatalf("destination=%s expected=%s", got, want)
			}
			if b, e := os.ReadFile(found[0]); e != nil || string(b) != editor {
				t.Fatal("lost undo witness", string(b), e)
			}
		}
		// The operator retains both external versions and deliberately restores
		// the reviewed original. A later recovery can now close the transaction.
		if e := os.Rename(found[0], filepath.Join(p.Root, "preserved-editor")); e != nil {
			t.Fatal(e)
		}
		if e := os.Rename(filepath.Join(p.Root, dest), filepath.Join(p.Root, "preserved-destination")); e != nil {
			t.Fatal(e)
		}
		write(t, p, dest, original)
		outcome, e := RecoverPlan(t.Context(), p, "alpha", pl.Digest, &pl)
		if e != nil || outcome != "rolled_back" {
			t.Fatal(outcome, e)
		}
		outcome, e = RecoverPlan(t.Context(), p, "alpha", pl.Digest, &pl)
		if e != nil || outcome != "no_pending" {
			t.Fatal(outcome, e)
		}
		if string(content(t, p, "preserved-editor")) != editor || string(content(t, p, "preserved-destination")) != want {
			t.Fatal("manual copies lost")
		}
	}
}
