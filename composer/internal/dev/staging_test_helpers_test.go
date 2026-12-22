package dev

import (
	"context"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

// Recovery fixtures construct historical staging queues directly. Production
// activity uses the native watcher; complete observations occur at lifecycle
// boundaries and in explicit snapshot/recovery operations.
func (w *watcher) tick(ctx context.Context) (*Result, error) {
	before, err := theme.ReadObserved(ctx, w.dir, false)
	if err != nil {
		return nil, err
	}
	r, want, err := w.reconcile(ctx)
	if err != nil {
		return nil, err
	}
	if err = w.stage(ctx, r, before, want); err != nil {
		return nil, err
	}
	return &r, nil
}
