package delivery

import (
	"context"
	"fmt"
	"reflect"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/quality"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func (s scope) managed(tree theme.Tree) theme.Tree {
	files := make(theme.Tree, len(tree))
	for name, file := range tree {
		if !s.policy.Match(name) {
			files[name] = file
		}
	}
	return files
}

func frozenFiles(tree theme.Tree) []overlay.FrozenFile {
	files := make([]overlay.FrozenFile, 0, len(tree))
	for _, name := range theme.Paths(tree) {
		file := tree[name]
		files = append(files, overlay.FrozenFile{Path: name, Bytes: file.Bytes, Mode: overlay.GitFileModeFromFileMode(file.Mode)})
	}
	return files
}

func (s scope) qualityOptions(p DeploymentPlan) quality.ThemeCheckOptions {
	base := p.Remote.tree()
	if p.Connector != nil {
		base = p.GitBaseline.tree()
	}
	config := quality.DefaultThemeCheckConfig()
	if p.ThemeCheckConfig != nil {
		config = p.ThemeCheckConfig.Bytes
	}
	return quality.ThemeCheckOptions{
		Root: s.p.Root, CandidateFiles: frozenFiles(p.Artifact.tree()), BaselineFiles: frozenFiles(s.managed(base)),
		Config: config, Runner: s.checkRunner,
	}
}

func (s scope) evaluateQuality(ctx context.Context, p DeploymentPlan) (quality.ThemeCheckEvidence, error) {
	return quality.EvaluateFrozenThemeCheck(ctx, s.qualityOptions(p))
}

func (s scope) verifyQuality(ctx context.Context, p DeploymentPlan) error {
	if err := quality.VerifyFrozenThemeCheck(ctx, s.qualityOptions(p), *p.Quality); err != nil {
		return fmt.Errorf("%w: %v", ErrConflict, err)
	}
	// Absolute sandbox paths in the CLI's raw output may differ across runs.
	// Compare the normalized offenses, file digests and effective ratchet.
	current, err := s.evaluateQuality(ctx, p)
	if err != nil {
		return fmt.Errorf("%w: %v", ErrConflict, err)
	}
	if current.Tool != p.Quality.Tool || !reflect.DeepEqual(current.Candidate, p.Quality.Candidate) ||
		!reflect.DeepEqual(current.Baseline, p.Quality.Baseline) || !reflect.DeepEqual(current.Ratchet, p.Quality.Ratchet) {
		return fmt.Errorf("%w: current Theme Check findings differ from reviewed plan", ErrConflict)
	}
	return nil
}
