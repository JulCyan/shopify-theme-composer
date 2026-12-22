package backfill

import (
	"path"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themefs"
)

// PathDecision classifies new runtime files and explicit snapshots. Existing
// Editor owners still require the bound owner and preimage checks in devsync.
type PathDecision struct {
	TargetPath string
	Status     string
	Reason     string
}

func (d PathDecision) AcceptedStoreJSONTarget() (string, bool) {
	return d.TargetPath, d.Status == "accepted" && strings.HasPrefix(d.TargetPath, "stores/")
}

func (d PathDecision) IsRemoteOwnedPreserve() bool {
	return d.Status == "rejected" && d.Reason == "remote_owned_preserve"
}

func rejectPath(reason string) PathDecision {
	return PathDecision{Status: "rejected", Reason: reason}
}

// ClassifyRuntimePath never grants automatic schema ownership.
func ClassifyRuntimePath(name, store string, policies ...pathpolicy.Policy) PathDecision {
	decision := classifySnapshotPath(name, store, "", policies...)
	if name == schemaPath && decision.Status == "accepted" {
		return rejectPath("source_theme_review_required")
	}
	return decision
}

func classifyForOrigin(kind, name, store, source string, policies ...pathpolicy.Policy) PathDecision {
	if kind == ActiveDev {
		return ClassifyRuntimePath(name, store, policies...)
	}
	return classifySnapshotPath(name, store, source, policies...)
}

func classifySnapshotPath(name, store, source string, policies ...pathpolicy.Policy) PathDecision {
	if !themefs.ThemePath(name) {
		return rejectPath("unsafe path")
	}
	if !strings.HasSuffix(name, ".json") {
		return rejectPath("non_json_needs_review")
	}
	for _, policy := range policies {
		if policy.Match(name) {
			return rejectPath("remote_owned_preserve")
		}
	}
	var reason string
	switch {
	case name == "config/settings_data.json":
		reason = "store settings data JSON"
	case path.Dir(name) == "sections":
		if strings.Contains(path.Base(name), ".context.") {
			return rejectPath("context_section_group_needs_review")
		}
		reason = "store section group JSON"
	case path.Dir(name) == "templates" || path.Dir(name) == "templates/customers" || path.Dir(name) == "templates/metaobject":
		reason = "store template JSON"
	case name == schemaPath:
		return PathDecision{Status: "accepted", TargetPath: path.Join(source, schemaPath), Reason: "shared theme settings schema"}
	case path.Dir(name) == "locales":
		return rejectPath("locale_needs_review")
	case name == "config/markets.json" || strings.HasPrefix(name, "assets/") || strings.HasPrefix(name, "snippets/"):
		return rejectPath("operational_json_needs_review")
	default:
		return rejectPath("unknown_json_path")
	}
	return PathDecision{Status: "accepted", Reason: reason, TargetPath: path.Join(store, name)}
}
