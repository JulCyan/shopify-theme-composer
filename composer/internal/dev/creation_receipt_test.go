package dev

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
)

func TestCollisionBeforeCreateCannotAuthorizeNormalization(t *testing.T) {
	f := setup(t)
	ctx := t.Context()
	s, e := selectScope(f.p, f.client, f.o)
	if e != nil {
		t.Fatal(e)
	}
	before := "{\"sections\":{\"x\":{\"type\":\"sample\"}},\"order\":[\"x\"]}"
	after := "{\"sections\":{\"x\":{\"type\":\"sample\",\"settings\":{}}},\"order\":[\"x\"]}"
	write(t, filepath.Join(f.p.Root, "theme/templates/index.json"), before)
	input, digest, e := s.creationInput(ctx)
	if e != nil {
		t.Fatal(e)
	}
	for n, file := range input {
		write(t, filepath.Join(f.remote, "tree", n), string(file.Bytes))
	}
	write(t, filepath.Join(f.remote, "tree/templates/index.json"), after)
	exe := f.client.Runner.Executable
	script := strings.Replace(contents(exe), "list) if", "list) if [ -f \"$r/first-list\" ] && [ ! -f \"$r/name\" ]; then echo alpha > \"$r/name\"; fi; touch \"$r/first-list\"; if", 1)
	write(t, exe, script)
	run, e := runstate.Create(f.p, runstate.Options{Command: "dev", Store: "alpha", Context: s.context, InputDigest: digest})
	if e != nil {
		t.Fatal(e)
	}
	if e = run.Start(); e != nil {
		t.Fatal(e)
	}
	if e = os.MkdirAll(filepath.Join(f.p.Root, s.dir), 0700); e != nil {
		t.Fatal(e)
	}
	r, e := s.resolve(ctx, input, run, ".composer/review")
	if e != nil || r.Target == nil {
		t.Fatal(e, r.Target)
	}
	s.expected = r.Target
	if e = run.BindTarget(*r.Target); e != nil {
		t.Fatal(e)
	}
	e = s.bootstrap(ctx, r, input)
	log := contents(filepath.Join(f.remote, "log"))
	if strings.Contains(log, "push\n") {
		t.Fatal("bad fixture", log)
	}
	if !errors.Is(e, ErrReviewBaseline) {
		t.Fatalf("want baseline review after collision without upload, got %v", e)
	}
	if _, err := os.Stat(filepath.Join(run.Dir(), "evidence", uploadReceiptName)); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("collision produced upload evidence: %v", err)
	}
}
