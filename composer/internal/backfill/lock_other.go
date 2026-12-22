//go:build !darwin && !linux

package backfill

import "errors"

func lockStore(root, relative string, shared bool) (func() error, error) {
	// Platforms without transaction writers can still check local inputs.
	// The caller validates retained edits and journals before reading.
	if shared {
		return func() error { return nil }, nil
	}
	return nil, errors.New("recoverable backfill transactions require macOS or Linux")
}
