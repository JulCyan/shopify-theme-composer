package backfill

import (
	"bytes"
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func TestSnapshot(t *testing.T) {
	p := fixture(t)
	ctx := context.Background()
	src := tree("assets/binary.dat", "\x00\xff\n")
	src[settings] = theme.File{Mode: 0600, Bytes: []byte(`/* baseline */{"n":1}`), Owner: theme.OwnerRemote, SourcePath: settings}
	ref := "refs/heads/alpha"
	if err := SaveSnapshot(ctx, p, "alpha", ref, src); err != nil {
		t.Fatal(err)
	}
	if err := SaveSnapshot(ctx, p, "alpha", ref, src); err != nil {
		t.Fatal(err)
	}
	got, err := LoadSnapshot(ctx, p, "alpha", ref)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got["assets/binary.dat"].Bytes, []byte{0, 255, 10}) || !bytes.Equal(got[settings].Bytes, src[settings].Bytes) || got[settings].Mode != 0600 {
		t.Fatalf("payload lost: %+v", got)
	}
	if _, err := LoadSnapshot(ctx, p, "beta", ref); err == nil {
		t.Fatal("cross-store snapshot accepted")
	}
	delete(src, settings)
	if err := SaveSnapshot(ctx, p, "alpha", ref, src); err == nil {
		t.Fatal("snapshot reference rebound to different content")
	}
	files, err := filepath.Glob(filepath.Join(p.Root, ".composer/backfill/alpha/snapshots/*.json"))
	if err != nil || len(files) != 1 {
		t.Fatalf("snapshot files %v %v", files, err)
	}
	data, err := os.ReadFile(files[0])
	if err != nil {
		t.Fatal(err)
	}
	modified := bytes.Replace(data, []byte("AP8K"), []byte("ABAK"), 1)
	if bytes.Equal(modified, data) {
		t.Fatal("fixture payload missing")
	}
	if err := os.WriteFile(files[0], modified, 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := LoadSnapshot(ctx, p, "alpha", ref); err == nil {
		t.Fatal("modified snapshot bytes accepted")
	}
}

func TestDecodePlan(t *testing.T) {
	p := fixture(t)
	in := inputs(tree(settings, "{}"), tree(settings, `{"n":95}`))
	write(t, p, "theme/"+settings, "{}")
	p = testutil.ConfirmFixtureSource(t, p.ConfigRoot)
	plan, err := Plan(context.Background(), p, "alpha", in)
	if err != nil {
		t.Fatal(err)
	}
	raw, err := json.Marshal(plan)
	if err != nil {
		t.Fatal(err)
	}
	out, err := DecodePlan(raw)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(out.Entries[0].Content, []byte("{\n  \"n\": 95\n}\n")) || out.Digest != plan.Digest {
		t.Fatal("serialized plan lost payload or checksum")
	}
	for _, edit := range []func(BackfillPlan) BackfillPlan{
		func(p BackfillPlan) BackfillPlan { p.Entries[0].Destination = "theme/" + settings; return p },
		func(p BackfillPlan) BackfillPlan { p.Entries[0].Content = []byte("{}"); return p },
		func(p BackfillPlan) BackfillPlan { p.Version++; return p },
	} {
		copy, err := DecodePlan(raw)
		if err != nil {
			t.Fatal(err)
		}
		b, err := json.Marshal(edit(copy))
		if err != nil {
			t.Fatal(err)
		}
		if _, err := DecodePlan(b); err == nil {
			t.Fatal("modified plan accepted")
		}
	}
}

func TestSnapshotRejectsReboundStoreAlias(t *testing.T) {
	p := fixture(t)
	ctx := context.Background()
	if err := SaveSnapshot(ctx, p, "alpha", "baseline", tree(settings, "{}")); err != nil {
		t.Fatal(err)
	}
	// Construct a second synthetic binding from the fixture's existing domain.
	original := content(t, p, "composer.yaml")
	b := original
	domain := p.Config.Stores["alpha"].Domain
	b = bytes.Replace(b, []byte(domain), []byte("beta-"+domain), 1)
	write(t, p, "composer.yaml", string(b))
	if _, err := LoadSnapshot(ctx, p, "alpha", "baseline"); err == nil {
		t.Fatal("previous domain's snapshot accepted after alias rebinding")
	}
	if err := SaveSnapshot(ctx, p, "alpha", "baseline", tree(settings, `{"new":true}`)); err != nil {
		t.Fatalf("new store could not use its own reference: %v", err)
	}
	got, err := LoadSnapshot(ctx, p, "alpha", "baseline")
	if err != nil || string(got[settings].Bytes) != `{"new":true}` {
		t.Fatalf("new store snapshot: %v", err)
	}
	write(t, p, "composer.yaml", string(original))
	got, err = LoadSnapshot(ctx, p, "alpha", "baseline")
	if err != nil || string(got[settings].Bytes) != "{}" {
		t.Fatalf("old store snapshot lost: %v", err)
	}
}
