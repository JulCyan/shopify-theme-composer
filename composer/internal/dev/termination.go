package dev

import (
	"context"
	"encoding/json"
	"errors"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
)

type failureSource string

const (
	failureBootstrap failureSource = "bootstrap"
	failureNativeDev failureSource = "native-dev"
	failureReconcile failureSource = "reconcile"
)

func retainExternalFailure(run *runstate.Run, source failureSource, err error) error {
	detail, ok := shopify.FailureDetails(err)
	if !ok {
		return nil
	}
	data, e := json.Marshal(struct {
		Source failureSource `json:"source"`
		shopify.ExternalFailure
	}{source, detail})
	if e != nil {
		return e
	}
	return run.AddEvidence("external-failure.json", data)
}

var (
	ErrAmbiguousTarget   = errors.New("development target name is ambiguous")
	ErrTargetRole        = shopify.ErrTargetRole
	errCreateUnknown     = errors.New("development creation outcome is unconfirmed")
	ErrReviewBaseline    = errors.New("no agreed development baseline")
	errBackfillUnsettled = errors.New("backfill rollback or completion is unconfirmed")
	errRuntimeUnsettled  = errors.New("runtime staging is not fully recorded")
)

// Retain the cause for errors.Is/As, but expose only fixed diagnostic vocabulary.
type stopObservationError struct{ err error }

func (e *stopObservationError) Unwrap() error { return e.err }
func (e *stopObservationError) Error() string {
	reason, _ := e.diagnostic()
	return reason
}
func (e *stopObservationError) diagnostic() (string, string) {
	reason := "stopped independent observation failed"
	if errors.Is(e.err, context.DeadlineExceeded) {
		reason = "stopped independent observation timed out after " + nativeConfirmationTimeout.String()
	}
	var action *shopify.ActionError
	if errors.As(e.err, &action) {
		reason += " (" + action.Action() + ")"
	}
	detail, next := shopify.Diagnostic(e.err)
	if errors.Is(e.err, ErrTargetChanged) {
		detail = ErrTargetChanged.Error()
	}
	if detail != "" {
		reason += "; " + detail
	}
	if next != "" {
		next += "; "
	}
	return reason + "; remaining pending paths retained", next + "run resume --store <store> --run <ID> to independently observe the exact target before starting dev again"
}

// Backfill joins a cancellation with any rollback failure. Only a chain whose
// every leaf is the requested cancellation proves there is no secondary error.
func onlyCanceled(err error) bool {
	if err == context.Canceled {
		return true
	}
	switch e := err.(type) {
	case interface{ Unwrap() []error }:
		children := e.Unwrap()
		if len(children) == 0 {
			return false
		}
		for _, c := range children {
			if !onlyCanceled(c) {
				return false
			}
		}
		return true
	case interface{ Unwrap() error }:
		return onlyCanceled(e.Unwrap())
	}
	return false
}
func termination(err, requested error, ready, pending bool) (runstate.Status, string, string) {
	var journal *backfill.PendingJournalError
	switch {
	case errors.Is(err, errCreateUnknown):
		reason := errCreateUnknown.Error()
		switch {
		case errors.Is(err, shopify.ErrPushResponse):
			reason += "; upload was rejected"
		case errors.Is(err, ErrAmbiguousTarget):
			reason += "; " + ErrAmbiguousTarget.Error()
		case errors.Is(err, ErrTargetRole):
			reason += "; " + ErrTargetRole.Error()
		default:
			if detail, _ := shopify.Diagnostic(err); detail != "" {
				reason += "; " + detail
			}
		}
		return runstate.Incomplete, reason, recovery
	case errors.As(err, &journal):
		return runstate.Incomplete, journal.Error(), "check status and resolve the indicated store's pending backfill before resuming"
	case errors.Is(err, errBackfillUnsettled):
		return runstate.Incomplete, errBackfillUnsettled.Error(), "inspect and recover the local backfill transaction before resuming"
	case errors.Is(err, errRuntimeUnsettled):
		var observation *stopObservationError
		if errors.As(err, &observation) {
			reason, next := observation.diagnostic()
			return runstate.Incomplete, reason, next
		}
		if reason, next := shopify.Diagnostic(err); reason != "" {
			return runstate.Incomplete, errRuntimeUnsettled.Error() + "; " + reason, next
		}
		return runstate.Incomplete, errRuntimeUnsettled.Error(), "inspect the retained runtime and independently read back the target"
	case errors.Is(err, shopify.ErrPushResponse):
		return runstate.Incomplete, "Shopify returned a rejected or inconsistent upload result", recovery
	case errors.Is(err, ErrAmbiguousTarget):
		return runstate.Failed, ErrAmbiguousTarget.Error(), "inspect same-name themes or choose a different development context"
	case errors.Is(err, ErrTargetRole):
		return runstate.Failed, ErrTargetRole.Error(), "inspect the target role or choose a different development context"
	case errors.Is(err, ErrTargetChanged):
		return runstate.Failed, ErrTargetChanged.Error(), recovery
	case errors.Is(err, ErrReviewBaseline):
		return runstate.Failed, ErrReviewBaseline.Error(), recovery
	case ready && requested == context.Canceled && onlyCanceled(err):
		if pending {
			return runstate.Incomplete, "development stopped with unconfirmed managed uploads", "capture a stopped snapshot to acknowledge staged content and review other changes"
		}
		return runstate.Succeeded, "", ""
	}
	if reason, next := shopify.Diagnostic(err); reason != "" {
		return runstate.Incomplete, reason, next
	}
	if errors.Is(err, context.Canceled) {
		return runstate.Incomplete, "development stopped before completion was confirmed", recovery
	}
	return runstate.Incomplete, "development session did not complete", recovery
}
