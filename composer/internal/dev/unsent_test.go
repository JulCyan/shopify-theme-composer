//go:build darwin || linux

package dev

import (
	"encoding/json"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func TestUnsentReceiptRemovesOnlyExactIndexedWitness(t *testing.T) {
	for _, tc := range []string{"verified", "unindexed", "tampered", "wrong intent", "wrong path", "wrong target", "wrong preimage", "wrong postimage", "possible writer", "contradictory outcomes"} {
		t.Run(tc, func(t *testing.T) {
			f := setup(t)
			const name = "assets/base.css"
			target := runstate.Target{Store: "alpha", Domain: "example.myshopify.com", Context: f.o.Context, ID: "42", Role: "development"}
			s, err := selectScope(f.p, f.client, f.o)
			if err != nil {
				t.Fatal(err)
			}
			before := theme.Tree{name: {Bytes: []byte("A"), Mode: 0644}}
			after := theme.Tree{name: {Bytes: []byte("B"), Mode: 0644}}
			run, err := runstate.Create(f.p, runstate.Options{Store: s.store, Context: s.context, Command: "dev", Target: &target})
			if err != nil {
				t.Fatal(err)
			}
			if err = run.Start(); err != nil {
				t.Fatal(err)
			}
			intent := remoteIntent{Version: 1, Attempt: 1, Run: run.Manifest.ID, Target: target, Policy: s.policy.SHA256(), Source: fsutil.Hash(nil),
				Before: s.ref(target.ID, "candidate", theme.RawDigest(before)), After: s.ref(target.ID, "upload", theme.RawDigest(after)), Selected: []string{name}}
			if err = s.saveTree(t.Context(), intent.Before, before); err != nil {
				t.Fatal(err)
			}
			if err = s.saveTree(t.Context(), intent.After, after); err != nil {
				t.Fatal(err)
			}
			if tc == "wrong target" {
				intent.Target.ID = "43"
			}
			if tc == "wrong path" {
				intent.Selected = []string{"assets/other.css"}
			}
			body, err := json.Marshal(intent)
			if err != nil {
				t.Fatal(err)
			}
			id := fsutil.Hash(body)
			prefix := "uploads/" + id
			if err = run.AddEvidence(prefix+"-intent.json", body); err != nil {
				t.Fatal(err)
			}
			witness := sentVersion{Run: run.Manifest.ID, Intent: id, Before: contentID(before, name), Content: contentID(after, name)}
			if tc == "wrong preimage" {
				witness.Before = "absent"
			}
			if tc == "wrong postimage" {
				witness.Content = fsutil.Hash([]byte("other"))
			}
			receipt := unsentReceipt{id, "not_sent"}
			if tc == "wrong intent" {
				receipt.Intent = fsutil.Hash([]byte("other intent"))
			}
			body, err = json.Marshal(receipt)
			if err != nil {
				t.Fatal(err)
			}
			file := prefix + "-not-sent.json"
			switch tc {
			case "unindexed":
				write(t, filepath.Join(run.Dir(), "evidence", file), string(body))
			case "possible writer": // No unstarted proof was registered.
			default:
				if err = run.AddEvidence(file, body); err != nil {
					t.Fatal(err)
				}
			}
			if tc == "tampered" {
				write(t, filepath.Join(run.Dir(), "evidence", file), strings.Replace(string(body), "not_sent", "not_senx", 1))
			}
			if tc == "possible writer" || tc == "contradictory outcomes" {
				if err = run.AddEvidence(prefix+"-readback.json", []byte(`{"upload_response":"unconfirmed"}`)); err != nil {
					t.Fatal(err)
				}
			}
			older := sentVersion{Run: "older", Before: "absent", Content: fsutil.Hash([]byte("older"))}
			later := sentVersion{Run: "later", Before: "absent", Content: fsutil.Hash([]byte("later"))}
			original := []sentVersion{older, witness, later}
			const other = "assets/other.css"
			base := theme.RawDigest(before)
			b := binding{Base: base, Target: target, Sent: map[string][]sentVersion{name: slices.Clone(original), other: {older}}}
			removed, err := s.retractUnsent(t.Context(), &b)
			if b.Base != base || !slices.Equal(b.Sent[other], []sentVersion{older}) {
				t.Fatal("touched base or unrelated path")
			}
			if tc == "verified" {
				if err != nil || !removed || !slices.Equal(b.Sent[name], []sentVersion{older, later}) {
					t.Fatal("failed exact rollback", b.Sent, err)
				}
				if again, err := s.retractUnsent(t.Context(), &b); err != nil || again {
					t.Fatal("duplicate rollback", err)
				}
			} else if removed || !slices.Equal(b.Sent[name], original) {
				t.Fatal("unproven receipt changed queue", b.Sent, err)
			}
		})
	}
}
