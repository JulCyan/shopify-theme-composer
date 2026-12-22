package backfill

import (
	"context"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func TestOriginAndBaseProvenance(t *testing.T) {
	p := fixture(t)
	for _, origin := range []Origin{
		{Kind: "dev", BaseRef: "baseline-alpha", Cursor: "next-alpha", Target: inputs(nil, nil).Origin.Target},
		{Kind: "snapshot", BaseRef: "local/snapshots/alpha/baseline/theme", Cursor: "local/snapshots/alpha/candidate/theme"},
	} {
		t.Run(origin.Kind, func(t *testing.T) {
			in := Inputs{Origin: origin, Base: theme.Tree{}, Candidate: theme.Tree{}}
			plan, err := Plan(context.Background(), p, "alpha", in)
			if err != nil {
				t.Fatal(err)
			}
			if plan.Origin.Kind != SourceKind(origin.Kind) || plan.Origin.BaseRef != origin.BaseRef ||
				plan.Origin.Cursor != origin.Cursor || plan.Base != theme.RawDigest(theme.Tree{}) {
				t.Fatalf("provenance lost: %+v", plan)
			}
			in.Origin.BaseRef = ""
			if _, err := Plan(context.Background(), p, "alpha", in); err == nil {
				t.Fatal("missing base provenance accepted")
			}
		})
	}
	in := inputs(theme.Tree{}, theme.Tree{})
	for _, target := range []runstate.Target{
		{Store: "beta", Domain: "example.myshopify.com", ID: "12", Role: "development", Context: "alpha"},
		{Store: "alpha", Domain: "example.myshopify.com", ID: "12", Role: "development"},
		{Store: "alpha", Domain: "example.myshopify.com", ID: "12", Role: "live", Context: "alpha"},
	} {
		in.Origin.Target = &target
		if _, err := Plan(context.Background(), p, "alpha", in); err == nil {
			t.Fatalf("accepted target %+v", target)
		}
	}
	in.Origin.Target = nil
	in.Origin.Kind = "other"
	if _, err := Plan(context.Background(), p, "alpha", in); err == nil {
		t.Fatal("unknown origin accepted")
	}
}
