package backfillplan

import (
	"bytes"
	"os"
	"path/filepath"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
)

// Materialize a planner fixture only. The production writer and recovery tests
// live in backfill; history planning has no independent Git-apply executor.
func prepareFixture(opts Options) (Report, error) {
	prepared, err := Prepare(opts)
	if err != nil {
		return Report{}, err
	}
	report := prepared.Report()
	if !opts.Apply {
		return report, nil
	}
	if err := prepared.ApplyError(); err != nil {
		return report, err
	}
	if err := prepared.VerifyPreimages(); err != nil {
		return report, err
	}
	for _, w := range prepared.MaterializedWrites() {
		if w.BeforeExists && bytes.Equal(w.Content, w.BeforeContent) && w.Mode == w.BeforeMode {
			continue
		}
		name := filepath.Join(prepared.root, w.TargetPath)
		if err := os.MkdirAll(filepath.Dir(name), 0755); err != nil {
			return report, err
		}
		mode, err := overlay.GitFileModePermissions(w.Mode)
		if err != nil {
			return report, err
		}
		if err := os.WriteFile(name, w.Content, mode); err != nil {
			return report, err
		}
	}
	return report, nil
}
