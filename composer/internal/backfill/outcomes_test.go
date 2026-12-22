package backfill

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
)

func TestTransactionFailureFacts(t *testing.T) {
	for _, kind := range []string{"rolled_back", "unconfirmed", "committed_cleanup_pending"} {
		t.Run(kind, func(t *testing.T) {
			p, in, pl := ready(t)
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			pending := filepath.Join(p.Root, stateDir("alpha"), "pending.json")
			calls := 0
			r, e := apply(ctx, p, "alpha", pl, in, func(p project.Project, op operation) error {
				if e := writeEntry(p, op); e != nil {
					return e
				}
				calls++
				if kind == "committed_cleanup_pending" {
					if calls == 1 {
						if e := os.Rename(pending, pending+".saved"); e != nil {
							t.Fatal(e)
						}
						if e := os.Mkdir(pending, 0700); e != nil {
							t.Fatal(e)
						}
						if e := os.WriteFile(filepath.Join(pending, "held"), nil, 0600); e != nil {
							t.Fatal(e)
						}
					}
				} else {
					if kind == "unconfirmed" {
						write(t, p, op.Destination, `{"external":true}`)
					}
					cancel()
				}
				return nil
			})
			if e == nil {
				t.Fatal("故障未触发")
			}
			if string(r.Outcome) != kind {
				t.Errorf("事务事实 %v，期望 %s", r, kind)
			}
			if kind == "committed_cleanup_pending" {
				if r.Accepted != 2 {
					t.Errorf("回执已存在，丢失计数 %#v", r)
				}
				if _, e = os.Stat(filepath.Join(p.Root, stateDir("alpha"), "receipts", pl.Digest+".json")); e != nil {
					t.Fatal(e)
				}
			} else if !errors.Is(e, context.Canceled) {
				t.Fatal(e)
			}
		})
	}
}
