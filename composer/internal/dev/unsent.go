package dev

import (
	"context"
	"errors"
	"io/fs"
	"slices"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
)

// Independent readback holds the exact target lease. A supervisor can die
// after registering not_sent but before saving its restored binding. Recover
// this fact before treating any coincident remote value as our own upload.
func (s scope) retractUnsent(ctx context.Context, b *binding) (bool, error) {
	attempts := map[string]map[string]bool{}
	for _, queue := range b.Sent {
		for _, w := range queue {
			if w.Intent == "" {
				continue
			}
			if attempts[w.Run] == nil {
				attempts[w.Run] = map[string]bool{}
			}
			attempts[w.Run][w.Intent] = true
		}
	}
	changed := false
	for runID, ids := range attempts {
		run, err := runstate.Load(s.p, s.store, runID)
		if errors.Is(err, fs.ErrNotExist) {
			continue
		}
		if err != nil {
			return false, err
		}
		for id := range ids {
			removed, err := s.retractAttempt(ctx, b, run, id)
			if err != nil {
				return false, err
			}
			changed = changed || removed
		}
	}
	return changed, nil
}

func (s scope) retractAttempt(ctx context.Context, b *binding, run *runstate.Run, id string) (bool, error) {
	prefix := "uploads/" + id
	var registered, readback bool
	for _, ev := range run.Manifest.Evidence {
		switch ev.Path {
		case prefix + "-not-sent.json":
			registered = true
		case prefix + "-readback.json":
			readback = true
		}
	}
	if !registered {
		return false, nil
	}
	if readback {
		return false, errors.New("upload has contradictory outcomes")
	}
	if err := s.verifyUploadRun(run.Manifest, b.Target); err != nil {
		return false, err
	}
	data, err := run.ReadEvidence(prefix + "-not-sent.json")
	if err != nil {
		return false, err
	}
	var receipt unsentReceipt
	if fsutil.DecodeRecord(data, &receipt) != nil || receipt.Intent != id || receipt.Response != "not_sent" {
		return false, errors.New("invalid not-sent upload receipt")
	}
	intent, err := readUploadIntent(run, id)
	if err != nil {
		return false, err
	}
	if err = s.verifyUploadIntent(intent, b.Target); err != nil {
		return false, err
	}
	before, err := s.uploadSnapshot(ctx, b.Target.ID, "candidate", intent.Before)
	if err != nil {
		return false, err
	}
	after, err := s.uploadSnapshot(ctx, b.Target.ID, "upload", intent.After)
	if err != nil {
		return false, err
	}
	changed := false
	for _, name := range intent.Selected {
		want := sentVersion{Run: run.Manifest.ID, Intent: id, Before: contentID(before, name), Content: contentID(after, name)}
		queue := b.Sent[name]
		index := slices.Index(queue, want)
		if index < 0 {
			continue
		}
		if slices.Contains(queue[index+1:], want) {
			return false, errors.New("duplicate witness for not-sent upload")
		}
		queue = slices.Delete(queue, index, index+1)
		if len(queue) == 0 {
			delete(b.Sent, name)
		} else {
			b.Sent[name] = queue
		}
		changed = true
	}
	return changed, nil
}
