//go:build darwin || linux

package dev

import (
	"context"
	"encoding/json"
	"errors"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

const sharedSchema = "config/settings_schema.json"

// Model a process that stopped after publishing the shared part of a snapshot.
// The transaction package separately tests recovery with real inode witnesses.
func interruptSchemaBackfill(t *testing.T, p project.Project, alias string) string {
	t.Helper()
	name := filepath.Join(p.Root, "theme", sharedSchema)
	before := contents(name)
	after := strings.TrimSuffix(before, "]") + `,{"name":"Interrupted"}]`
	plan, err := backfill.Plan(t.Context(), p, alias, backfill.Inputs{
		Origin:    backfill.Origin{Kind: backfill.DevSnapshot, BaseRef: "local/snapshots/" + alias + "/base/theme", Cursor: "local/snapshots/" + alias + "/candidate/theme"},
		Base:      theme.Tree{sharedSchema: {Bytes: []byte(before), Mode: 0644}},
		Candidate: theme.Tree{sharedSchema: {Bytes: []byte(after), Mode: 0644}},
	})
	if err != nil || len(plan.Entries) != 1 || plan.Entries[0].Status != "accepted" || plan.Entries[0].Destination != "theme/"+sharedSchema {
		t.Fatalf("expected an accepted shared schema, got %+v, %v", plan.Entries, err)
	}
	journal, err := json.Marshal(map[string]any{
		"version": 1, "plan": plan.Digest, "attempt": "interrupted", "pending": plan,
	})
	if err != nil {
		t.Fatal(err)
	}
	write(t, filepath.Join(p.Root, project.StateDir, "backfill", alias, "pending.json"), string(journal))
	write(t, name, string(plan.Entries[0].Content))
	return plan.Digest
}

func twoStoreFixture(t *testing.T) fixture {
	t.Helper()
	f := setup(t)
	write(t, filepath.Join(f.p.Root, "stores/beta/templates/index.json"), `{"sections":{},"order":[],"value":1}`)
	f.p = f.changeConfig(t, func(cfg *project.Config) {
		cfg.Stores["beta"] = project.Store{Domain: "beta.myshopify.com"}
	})
	return f
}

func TestDevelopmentRejectsInterruptedBackfillBeforeCreation(t *testing.T) {
	f := twoStoreFixture(t)
	digest := interruptSchemaBackfill(t, f.p, "beta")
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	f.o.Preview, f.o.Port = "remote", 0
	f.o.OnReady = func(Result) { cancel() }
	r, err := Run(ctx, f.p, f.client, f.o)
	log := contents(filepath.Join(f.remote, "log"))
	var blocked *backfill.PendingJournalError
	if r.Ready || !errors.As(err, &blocked) || blocked.Store != "beta" || blocked.Plan != digest || log != "" {
		t.Fatalf("development must stop before contacting the target, ready=%t err=%v calls=%q", r.Ready, err, log)
	}
}

func TestNativeWatchRejectsInterruptedBackfill(t *testing.T) {
	for _, editorSave := range []bool{false, true} {
		name := "rebuild"
		if editorSave {
			name = "editor"
		}
		t.Run(name, func(t *testing.T) {
			f, w := nativeFixtureFrom(t, twoStoreFixture(t))
			before := contents(filepath.Join(w.dir, sharedSchema))
			ctx, cancel := context.WithTimeout(t.Context(), 4*time.Second)
			defer cancel()
			var digest string
			err := w.watchNative(ctx, func() error {
				// Inject the interruption after the initial observation, before
				// the next Editor event or source rebuild.
				digest = interruptSchemaBackfill(t, f.p, "beta")
				if editorSave {
					write(t, filepath.Join(w.dir, "templates/index.json"), `{"sections":{},"order":[],"value":2}`)
				}
				return nil
			}, nil)
			var blocked *backfill.PendingJournalError
			if !errors.As(err, &blocked) || blocked.Store != "beta" || blocked.Plan != digest {
				t.Fatalf("missing recovery store: %v", err)
			}
			if contents(filepath.Join(w.dir, sharedSchema)) != before || contents(filepath.Join(f.p.Root, "stores/alpha/templates/index.json")) != `{"sections":{},"order":[],"value":1}` {
				t.Fatal("unsettled source was published or changed")
			}
			if editorSave && contents(filepath.Join(w.dir, "templates/index.json")) != `{"sections":{},"order":[],"value":2}` {
				t.Fatal("Editor save was lost while blocking the interrupted transaction")
			}
		})
	}
}
