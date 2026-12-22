package dev

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"slices"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

// Frozen before invoking the CLI. The two snapshots retain exact bytes and
// distinguish a missing file from an empty file at every selected path.
type remoteIntent struct {
	Attempt  int             `json:"attempt"`
	Version  int             `json:"version"`
	Run      string          `json:"run"`
	Target   runstate.Target `json:"target"`
	Policy   string          `json:"policy_sha256"`
	Source   string          `json:"source_sha256"`
	Before   string          `json:"before_snapshot"`
	After    string          `json:"after_snapshot"`
	Selected []string        `json:"selected"`
}

type unsentReceipt struct {
	Intent   string `json:"intent_sha256"`
	Response string `json:"upload_response"`
}

type remoteOutcome struct {
	Intent   string            `json:"intent_sha256"`
	Response string            `json:"upload_response"`
	Readback string            `json:"readback_snapshot,omitempty"`
	Paths    map[string]string `json:"paths"`
}

// Call after an independent sample. Remote mode also waits on unresolved
// native staging before it can act as the new writer.
func (s scope) pendingUploads(includeNative bool) ([]string, error) {
	b, err := s.binding()
	if err != nil {
		return nil, err
	}
	var paths []string
	for name, queue := range b.Sent {
		if includeNative || explicitUpload(queue) {
			paths = append(paths, name)
		}
	}
	slices.Sort(paths)
	return paths, nil
}

func (w *watcher) uploadRemote(ctx context.Context, r Result, want theme.Tree) error {
	s := w.s
	selected := []string{}
	for _, name := range different(w.remote, want) {
		if w.managed[name] && !s.policy.Match(name) {
			selected = append(selected, name)
		}
	}
	return w.uploadSelected(ctx, r, want, selected)
}

func (w *watcher) uploadSelected(ctx context.Context, r Result, want theme.Tree, selected []string) error {
	s := w.s
	if len(selected) == 0 {
		return nil
	}
	target := *r.Target
	// The private tool directory comes only from the frozen composition, never
	// from the editable runtime. Exact --only filters scope additions and deletes.
	dir, clean, err := theme.TemporaryToolInput(ctx, want)
	if err != nil {
		return err
	}
	defer clean()
	latest, err := s.sample(ctx, backfill.ActiveDev)
	if err != nil {
		return err
	}
	if latest.Origin.Target == nil || *latest.Origin.Target != target {
		return ErrTargetChanged
	}
	for _, name := range selected {
		before, had := w.remote[name]
		observed, present := latest.Candidate[name]
		if had != present || !bytes.Equal(before.Bytes, observed.Bytes) {
			return fmt.Errorf("development target changed before upload: %s", name)
		}
	}
	frozen := shopify.TransferTree(want)
	ref := s.ref(target.ID, "upload", theme.RawDigest(frozen))
	if err = s.saveTree(ctx, ref, frozen); err != nil {
		return err
	}
	current, err := w.build(ctx)
	if err != nil {
		return err
	}
	if current.SourceDigest != w.source {
		return errors.New("source changed before development upload")
	}
	w.attempt++
	intent := remoteIntent{Attempt: w.attempt, Version: 1, Run: w.runID, Target: target, Policy: s.policy.SHA256(), Source: w.source, Before: latest.Origin.Cursor, After: ref, Selected: selected}
	body, err := json.Marshal(intent)
	if err != nil {
		return err
	}
	id := fsutil.Hash(body)
	if err = w.run.AddEvidence("uploads/"+id+"-intent.json", body); err != nil {
		return err
	}
	b, err := s.binding()
	if err != nil {
		return err
	}
	if b.Target != target {
		return ErrTargetChanged
	}
	previous := b
	b.Sent = maps.Clone(previous.Sent)
	if b.Sent == nil {
		b.Sent = map[string][]sentVersion{}
	}
	for _, name := range selected {
		b.Sent[name] = append(b.Sent[name], sentVersion{Run: w.runID, Intent: id, Before: contentID(latest.Candidate, name), Content: contentID(frozen, name)})
	}
	if err = s.saveBinding(b); err != nil {
		return err
	}
	pushErr := w.push(ctx, target, dir, selected, latest.Candidate)
	if errors.Is(pushErr, shopify.ErrUploadNotStarted) {
		// Both locks are still held. No observation has advanced the binding
		// since this attempt appended its witnesses. Persist the outcome before
		// restoring exactly the queues from before that append.
		receipt, _ := json.Marshal(unsentReceipt{id, "not_sent"})
		if err := w.run.AddEvidence("uploads/"+id+"-not-sent.json", receipt); err != nil {
			return errors.Join(errRuntimeUnsettled, pushErr, err)
		}
		if err := s.saveBinding(previous); err != nil {
			return errors.Join(errRuntimeUnsettled, pushErr, err)
		}
		return pushErr
	}
	seen, readErr := w.observeUpload(ctx, target)
	err = w.finishUpload(id, selected, frozen, latest.Candidate, seen, pushErr, readErr)
	if readErr == nil {
		w.remote = seen.Candidate
	}
	return err
}

func (w *watcher) finishUpload(id string, selected []string, want, before theme.Tree, seen backfill.Inputs, pushErr, readErr error) error {
	outcome := remoteOutcome{Intent: id, Response: "acknowledged", Readback: seen.Origin.Cursor, Paths: map[string]string{}}
	if pushErr != nil {
		outcome.Response = "unconfirmed"
		if definitiveUploadError(pushErr) != nil {
			outcome.Response = "rejected"
		}
	}
	var unresolved []string
	for _, name := range selected {
		switch {
		case readErr != nil:
			outcome.Paths[name] = "unobserved"
		case equal(want, seen.Candidate, name):
			outcome.Paths[name] = "confirmed"
		case equal(before, seen.Candidate, name):
			outcome.Paths[name] = "preimage"
		default:
			outcome.Paths[name] = "conflict"
		}
		if outcome.Paths[name] != "confirmed" {
			unresolved = append(unresolved, name)
		}
	}
	data, err := json.Marshal(outcome)
	if err == nil {
		err = w.run.AddEvidence("uploads/"+id+"-readback.json", data)
	}
	if err != nil {
		return errors.Join(errRuntimeUnsettled, pushErr, readErr, err)
	}
	if len(unresolved) > 0 {
		return errors.Join(errRuntimeUnsettled, fmt.Errorf("development readback unconfirmed at %v", unresolved), pushErr, readErr)
	}
	return definitiveUploadError(pushErr)
}
