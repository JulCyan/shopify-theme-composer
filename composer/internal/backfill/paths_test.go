package backfill

import (
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
)

func TestStoreAndSharedOwnershipByOrigin(t *testing.T) {
	policy, err := pathpolicy.New([]string{"templates/protected.json"})
	if err != nil {
		t.Fatal(err)
	}
	const store = "stores/alpha"
	for _, tc := range []struct{ path, snapshot, runtime string }{
		{"config/settings_data.json", "stores/alpha/config/settings_data.json", "stores/alpha/config/settings_data.json"},
		{"config/settings_schema.json", "theme/config/settings_schema.json", ""},
		{"locales/fr.json", "", ""},
		{"templates/customers/account.json", "stores/alpha/templates/customers/account.json", "stores/alpha/templates/customers/account.json"},
		{"templates/metaobject/book.json", "stores/alpha/templates/metaobject/book.json", "stores/alpha/templates/metaobject/book.json"},
		{"templates/index.context.ca.json", "stores/alpha/templates/index.context.ca.json", "stores/alpha/templates/index.context.ca.json"},
		{"templates/nested/no.json", "", ""},
		{"templates/protected.json", "", ""},
		{"templates/../config/settings_data.json", "", ""},
		{"sections/header-group.json", "stores/alpha/sections/header-group.json", "stores/alpha/sections/header-group.json"},
		{"sections/header-group.context.ca.json", "", ""},
		{"assets/example.json", "", ""},
		{"sections/test.liquid", "", ""},
	} {
		t.Run(tc.path, func(t *testing.T) {
			snapshot := classifySnapshotPath(tc.path, store, "theme", policy)
			active := ClassifyRuntimePath(tc.path, store, policy)
			if snapshot.TargetPath != tc.snapshot || active.TargetPath != tc.runtime {
				t.Fatalf("snapshot %+v, active %+v", snapshot, active)
			}
			if active.IsRemoteOwnedPreserve() != (tc.path == "templates/protected.json") {
				t.Fatal(active)
			}
		})
	}
}
