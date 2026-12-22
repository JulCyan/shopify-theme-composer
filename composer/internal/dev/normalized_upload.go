package dev

import (
	"context"
	"errors"
	"io/fs"
	"path"
	"slices"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

// Exact readback follows the ordinary ordered queue. For a single explicit
// witness, Shopify may also have acknowledged an editor document and removed
// settings absent from its schema. The frozen upload becomes the backfill
// preimage, so a later local edit still participates in the usual three-way plan.
func (s scope) settleNormalized(ctx context.Context, b *binding, base, observed theme.Tree) (bool, error) {
	changed := false
	for name, queue := range b.Sent {
		if len(queue) != 1 || queue[0].Before == "" || !strings.HasPrefix(name, "templates/") && path.Dir(name) != "sections" || path.Ext(name) != ".json" {
			continue
		}
		witness := queue[0]
		value := contentID(observed, name)
		if value == "absent" || witness.Content == "absent" || value == witness.Before || value == witness.Content || contentID(base, name) != witness.Before {
			continue
		}
		uploaded, err := s.acknowledgedInput(ctx, b.Target, name, witness)
		if err != nil {
			return false, err
		}
		if uploaded != nil && editorNormalization(name, uploaded, observed, true) {
			choose(base, uploaded, name)
			delete(b.Sent, name)
			changed = true
		}
	}
	return changed, nil
}

func (s scope) acknowledgedInput(ctx context.Context, target runstate.Target, name string, witness sentVersion) (theme.Tree, error) {
	run, err := runstate.Load(s.p, s.store, witness.Run)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	m := run.Manifest
	if !m.Status.Terminal() {
		return nil, nil
	}
	if err = s.verifyUploadRun(m, target); err != nil {
		return nil, err
	}
	id, intent, err := matchingIntent(run, name, witness.Intent)
	if err != nil || id == "" {
		return nil, err
	}
	if err = s.verifyUploadIntent(intent, target); err != nil {
		return nil, err
	}
	data, err := run.ReadEvidence("uploads/" + id + "-readback.json")
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var receipt remoteOutcome
	if err = fsutil.DecodeRecord(data, &receipt); err != nil {
		return nil, err
	}
	if receipt.Intent != id || len(receipt.Paths) != len(intent.Selected) {
		return nil, errors.New("upload receipt differs from intent")
	}
	for _, selected := range intent.Selected {
		if _, ok := receipt.Paths[selected]; !ok {
			return nil, errors.New("upload receipt omits selected path")
		}
	}
	if receipt.Response != "acknowledged" {
		return nil, nil
	}
	before, err := s.uploadSnapshot(ctx, target.ID, "candidate", intent.Before)
	if err != nil {
		return nil, err
	}
	after, err := s.uploadSnapshot(ctx, target.ID, "upload", intent.After)
	if err != nil {
		return nil, err
	}
	if contentID(before, name) != witness.Before || contentID(after, name) != witness.Content {
		return nil, nil
	}
	return after, nil
}

func (s scope) verifyUploadRun(m runstate.Manifest, target runstate.Target) error {
	if m.Command != "dev" || m.Target == nil || *m.Target != target || m.StoreConfig != s.sel.Digest() || m.Actor != nil && m.Actor.AuthAlias != s.sel.AuthAlias {
		return ErrTargetChanged
	}
	return nil
}

func (s scope) verifyUploadIntent(intent remoteIntent, target runstate.Target) error {
	if intent.Target != target || intent.Policy != s.policy.SHA256() || !fsutil.SHA256(intent.Source) {
		return ErrTargetChanged
	}
	for i, selected := range intent.Selected {
		if !theme.IsThemePath(selected) || s.policy.Match(selected) || i > 0 && selected <= intent.Selected[i-1] {
			return errors.New("invalid selection in frozen upload")
		}
	}
	return nil
}

func (s scope) uploadSnapshot(ctx context.Context, target, kind, ref string) (theme.Tree, error) {
	digest := path.Base(ref)
	if !fsutil.SHA256(digest) || s.ref(target, kind, digest) != ref {
		return nil, ErrTargetChanged
	}
	files, err := backfill.LoadSnapshot(ctx, s.p, s.store, ref)
	if err != nil {
		return nil, err
	}
	if theme.RawDigest(files) != digest {
		return nil, errors.New("upload snapshot digest differs")
	}
	return files, nil
}

// Older witnesses lack the intent digest. Only one upload selecting this
// path in the original run can supply their receipt.
func matchingIntent(run *runstate.Run, name, wantID string) (string, remoteIntent, error) {
	var found remoteIntent
	id := ""
	for _, ev := range run.Manifest.Evidence {
		candidate, ok := strings.CutSuffix(path.Base(ev.Path), "-intent.json")
		if !ok || path.Dir(ev.Path) != "uploads" || wantID != "" && candidate != wantID {
			continue
		}
		intent, err := readUploadIntent(run, candidate)
		if err != nil {
			return "", found, err
		}
		if !slices.Contains(intent.Selected, name) {
			continue
		}
		if id != "" {
			return "", found, nil
		}
		id, found = candidate, intent
	}
	return id, found, nil
}

func readUploadIntent(run *runstate.Run, id string) (remoteIntent, error) {
	var intent remoteIntent
	data, err := run.ReadEvidence("uploads/" + id + "-intent.json")
	if err != nil {
		return intent, err
	}
	if id != fsutil.Hash(data) || fsutil.DecodeRecord(data, &intent) != nil || intent.Version != 1 || intent.Attempt < 1 || intent.Run != run.Manifest.ID {
		return intent, errors.New("invalid frozen development upload intent")
	}
	return intent, nil
}
