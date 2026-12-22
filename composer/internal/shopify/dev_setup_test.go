//go:build darwin || linux

package shopify

import (
	"context"
	"errors"
	"fmt"
	"net"
	"strings"
	"testing"
	"time"
)

func TestNativeSetupFailureRetainsFixedGuidance(t *testing.T) {
	for _, tc := range []struct {
		name, output, category string
		kind                   error
	}{
		{"missing-password", "Failed to prompt:\nEnter your store password\nThis usually happens when running a command non-interactively.", "storefront_password", ErrStorefrontPassword},
		{"incorrect-password", "Failed to prompt:\nIncorrect store password. Please try again\nThis usually happens when running a command non-interactively.", "storefront_password", ErrStorefrontPassword},
		{"interactive-prompt", "Failed to prompt:\nSelect an option\nThis usually happens when running a command non-interactively.", "interaction_required", ErrInteractionRequired},
		{"legacy-interactive-prompt", "Cannot prompt in non-interactive environments", "interaction_required", ErrInteractionRequired},
	} {
		t.Run(tc.name, func(t *testing.T) {
			c := fake(t, `if [ "$2" = info ];then echo '`+good+`';exit 0;fi
printf '%s\n' '`+tc.output+` private-output'
exit 17`)
			ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
			defer cancel()
			ready := false
			err := c.Dev(ctx, store, t.TempDir(), "42", DevOptions{Port: 9292, Ready: func(Links) { ready = true }})
			detail, ok := FailureDetails(err)
			if ready || !errors.Is(err, tc.kind) || !ok || detail.Phase != "exit" || detail.ExitCode == nil || *detail.ExitCode != 17 || detail.Category != tc.category {
				t.Fatalf("startup setup failure lost fixed guidance or exit: ready=%v err=%v detail=%+v", ready, err, detail)
			}
			_, next := Diagnostic(err)
			if !strings.Contains(next, "official Shopify CLI") || strings.Contains(err.Error(), "private-output") || strings.Contains(next, "private-output") {
				t.Fatal("startup guidance was absent or exposed native output", err, next)
			}
		})
	}
}

func TestNativeSetupGuidanceEndsAtAnnouncedLinks(t *testing.T) {
	for _, callback := range []bool{false, true} {
		t.Run(fmt.Sprint("ready-callback-", callback), func(t *testing.T) {
			ln, err := net.Listen("tcp", "127.0.0.1:0")
			if err != nil {
				t.Fatal(err)
			}
			defer ln.Close()
			port := ln.Addr().(*net.TCPAddr).Port
			c := fake(t, fmt.Sprintf(`if [ "$2" = info ];then echo '%s';exit 0;fi
printf 'Enter your store password\nhttp://127.0.0.1:%d\nhttps://example.myshopify.com/?preview_theme_id=42\n'
printf 'Cannot prompt in non-interactive environments\nUnrelated native process failure.\n'
exit 23`, good, port))
			ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
			defer cancel()
			o := DevOptions{Port: port}
			if callback {
				o.Ready = func(Links) {}
			}
			err = c.Dev(ctx, store, t.TempDir(), "42", o)
			detail, ok := FailureDetails(err)
			if !errors.Is(err, ErrExternal) || errors.Is(err, ErrStorefrontPassword) || errors.Is(err, ErrInteractionRequired) || !ok || detail.Phase != "exit" || detail.ExitCode == nil || *detail.ExitCode != 23 || detail.Category != "external" {
				t.Fatalf("startup guidance leaked into a later native exit: err=%v detail=%+v", err, detail)
			}
		})
	}
}

func TestNativeSetupGuidanceRequiresNonzeroExit(t *testing.T) {
	c := fake(t, `if [ "$2" = info ];then echo '`+good+`';exit 0;fi
printf '%s\n' 'Enter your store password'
exit 0`)
	err := c.Dev(t.Context(), store, t.TempDir(), "42", DevOptions{Port: 9292})
	detail, ok := FailureDetails(err)
	if !errors.Is(err, ErrExternal) || errors.Is(err, ErrStorefrontPassword) || !ok || detail.ExitCode == nil || *detail.ExitCode != 0 || detail.Category != "external" {
		t.Fatalf("a prompt alone fabricated a failed setup: err=%v detail=%+v", err, detail)
	}
}
