package shopify

import (
	"errors"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
)

// ActionError identifies the official CLI action without retaining argv.
type ActionError struct {
	action string
	err    error
	phase  string
	reason string
}

func (e *ActionError) Error() string  { return e.action + ": " + e.err.Error() }
func (e *ActionError) Unwrap() error  { return e.err }
func (e *ActionError) Action() string { return e.action }

func actionFailure(action string, err error) error {
	if err == nil {
		return nil
	}
	return &ActionError{action: safeAction(action), err: err}
}

func safeAction(action string) string {
	switch action {
	case "info", "list", "pull", "push", "dev", "check":
		return "theme." + action
	default:
		return "other"
	}
}

type responseError struct {
	reason string
	err    error
}

func (e *responseError) Error() string { return e.err.Error() }
func (e *responseError) Unwrap() error { return e.err }

func responseReason(reason string, err error) error {
	var existing *responseError
	if err == nil || errors.As(err, &existing) {
		return err
	}
	return &responseError{reason: reason, err: err}
}

func responseFailure(action string, err error) error {
	if err == nil {
		return nil
	}
	return &ActionError{action: safeAction(action), err: err, phase: "response"}
}

// ExternalFailure contains only fixed vocabulary and native process status.
// It deliberately excludes error messages, output, command arguments and paths.
type ExternalFailure struct {
	Action   string `json:"action"`
	Phase    string `json:"phase"`
	ExitCode *int   `json:"exit_code,omitempty"`
	Signal   string `json:"signal,omitempty"`
	Category string `json:"category"`
	Reason   string `json:"reason,omitempty"`
}

func FailureDetails(err error) (ExternalFailure, bool) {
	var action *ActionError
	if !errors.As(err, &action) {
		return ExternalFailure{}, false
	}
	detail := ExternalFailure{Action: action.action, Category: failureCategory(action.err)}
	var failure *process.Failure
	if errors.As(action.err, &failure) {
		detail.Phase, detail.Signal = failure.Phase(), failure.Signal()
		if code, ok := failure.ExitCode(); ok {
			detail.ExitCode = &code
		}
	} else if action.phase == "stream" {
		detail.Phase = action.phase
		if action.reason == "polling_exhausted" {
			detail.Reason = action.reason
		}
	} else if action.phase == "exit" || action.phase == "response" {
		code := 0
		detail.Phase, detail.ExitCode = action.phase, &code
		if action.phase == "response" {
			detail.Reason = "invalid_schema"
			var response *responseError
			if errors.As(action.err, &response) {
				switch response.reason {
				case "invalid_json", "invalid_schema", "invalid_identity", "target_mismatch", "theme_processing", "ambiguous_name", "invalid_links":
					detail.Reason = response.reason
				}
			}
		}
	} else {
		return ExternalFailure{}, false
	}
	return detail, true
}

func failureCategory(err error) string {
	switch {
	case errors.Is(err, ErrStorefrontPassword):
		return "storefront_password"
	case errors.Is(err, ErrStorefrontSession):
		return "storefront_session"
	case errors.Is(err, ErrInteractionRequired):
		return "interaction_required"
	case errors.Is(err, ErrPermission):
		return "permission"
	case errors.Is(err, ErrAuthentication):
		return "authentication"
	case errors.Is(err, ErrNetwork):
		return "network"
	default:
		return "external"
	}
}
