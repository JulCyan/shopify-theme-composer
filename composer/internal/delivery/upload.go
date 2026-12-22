package delivery

import (
	"context"
	"os"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func (s scope) upload(ctx context.Context, p DeploymentPlan, lease *os.File) error {
	if len(p.Changes) == 0 {
		return nil
	}
	dir, clean, err := theme.TemporaryToolInput(ctx, p.Artifact.tree())
	if err != nil {
		return err
	}
	defer clean()

	paths := make([]string, 0, len(p.Changes))
	for _, change := range p.Changes {
		paths = append(paths, change.Path)
	}
	_, err = s.api.PushWithPolicy(ctx, s.store, dir, p.Target.ID, p.Target.Role, shopify.PushScope{
		Lease: lease, Patterns: s.policy.Patterns(), Preserve: p.RemoteOwnedPaths(), Selected: paths,
	})
	return err
}
