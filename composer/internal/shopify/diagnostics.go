package shopify

import (
	"errors"
	"strings"
)

var (
	ErrPermission          = errors.New("Shopify permission denied")
	ErrAuthentication      = errors.New("Shopify CLI authentication required")
	ErrNetwork             = errors.New("Shopify network request interrupted")
	ErrExternal            = errors.New("external Shopify CLI failure")
	ErrStorefrontSession   = errors.New("Shopify storefront development session unavailable")
	ErrInteractionRequired = errors.New("Shopify CLI requires interactive setup")
	ErrStorefrontPassword  = errors.New("Shopify storefront password setup required")
)

// Match recognized official CLI/API diagnostics, including wrapped terminal
// text. Unknown/localized messages remain external failures; raw text is private.
func classifyFailure(raw []byte) error {
	normalized := normalizeDiagnosticText(raw)
	for _, rule := range []struct {
		kind       error
		signatures []string
	}{
		{ErrStorefrontPassword, []string{"enter your store password"}},
		{ErrStorefrontSession, []string{"_shopify_essential", "store password is invalid"}},
		{ErrInteractionRequired, []string{"enter your store password", "cannot prompt in non-interactive", "can't prompt in non-interactive", "requires an interactive terminal"}},
		{ErrPermission, []string{"access_denied", "not authorized to use the cli to develop in the provided store", "access denied for", "authenticated account or access token is missing", "status code 403", "http 403"}},
		{ErrAuthentication, []string{"http 401", "status code 401", "invalid access token", "you are not logged in", "authentication required", "currently available cli credentials are invalid", "to run this command, log in to shopify.", "service is not valid for authentication"}},
		{ErrNetwork, []string{"econnreset", "econnrefused", "enotfound", "etimedout", "eai_again", "socket hang up"}},
	} {
		for _, s := range rule.signatures {
			if strings.Contains(normalized, s) {
				return rule.kind
			}
		}
	}
	return ErrExternal
}

func normalizeDiagnosticText(raw []byte) string {
	return strings.Join(strings.Fields(strings.Map(func(r rune) rune {
		switch r {
		case '│', '┃', '|':
			return ' '
		}
		return r
	}, strings.ToLower(string(raw)))), " ")
}

// A rendered authentication error may be a recoverable poll or upload failure.
// The native CLI owns retries; only exhausted polling proves a terminal stream.
func nativeStreamFailure(raw []byte) error {
	normalized := normalizeDiagnosticText(raw)
	if strings.Contains(normalized, "too many polling errors") {
		// This terminal banner has no structured cause. Earlier authentication
		// or network errors can belong to recovered polls or unrelated uploads.
		return ErrExternal
	}
	return nil
}

func nativeStreamWarning(raw []byte) DevWarning {
	normalized := normalizeDiagnosticText(raw)
	if strings.Contains(normalized, "currently available cli credentials are invalid") &&
		strings.Contains(normalized, "unable to prompt for reauthentication") {
		return DevWarningAuthentication
	}
	return ""
}

// Storefront setup precedes the native development links. Retain only these
// fixed setup hints, never authentication or transport categories from history.
func nativeSetupFailure(raw []byte) error {
	normalized := normalizeDiagnosticText(raw)
	if strings.Contains(normalized, "enter your store password") || strings.Contains(normalized, "incorrect store password") {
		return ErrStorefrontPassword
	}
	for _, signature := range []string{"cannot prompt in non-interactive", "can't prompt in non-interactive", "requires an interactive terminal"} {
		if strings.Contains(normalized, signature) {
			return ErrInteractionRequired
		}
	}
	if strings.Contains(normalized, "failed to prompt:") && strings.Contains(normalized, "running a command non-interactively") {
		return ErrInteractionRequired
	}
	return nil
}

// Diagnostic returns a fixed reason and recovery action without external text.
func Diagnostic(err error) (reason, next string) {
	switch {
	case errors.Is(err, ErrStorefrontPassword):
		return ErrStorefrontPassword.Error(), "enter the storefront password in the official Shopify CLI interactive setup; never put it in Composer configuration, arguments or evidence"
	case errors.Is(err, ErrStorefrontSession):
		return ErrStorefrontSession.Error(), "check storefront access and the official CLI development session; retain the exact target and runtime before retrying"
	case errors.Is(err, ErrInteractionRequired):
		return ErrInteractionRequired.Error(), "complete the required setup through the official Shopify CLI; do not put credentials in Composer configuration or evidence"
	case errors.Is(err, ErrPermission):
		return ErrPermission.Error(), "verify theme access for the selected identity and store; inspect target before retrying writes"
	case errors.Is(err, ErrAuthentication):
		return ErrAuthentication.Error(), "check the selected Shopify CLI identity and store; inspect target before retrying writes"
	case errors.Is(err, ErrNetwork):
		return ErrNetwork.Error(), "restore connectivity and read back the exact target before retrying writes"
	case errors.Is(err, ErrPushResponse):
		return ErrPushResponse.Error(), "inspect the recorded target; a new observation can only verify its current contents"
	case errors.Is(err, ErrExternal):
		return ErrExternal.Error(), "check the Shopify CLI installation and target, then inspect the previous action"
	default:
		return "", ""
	}
}
