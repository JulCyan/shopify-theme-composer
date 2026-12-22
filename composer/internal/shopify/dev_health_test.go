//go:build darwin || linux

package shopify

import (
	"context"
	"errors"
	"fmt"
	"net"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"
)

func TestNativeParentCancellationCauseIsNotStreamFailure(t *testing.T) {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()
	port := ln.Addr().(*net.TCPAddr).Port
	body := fmt.Sprintf("if [ \"$2\" = info ];then echo '%s';else printf 'http://127.0.0.1:%d\\nhttps://example.myshopify.com/?preview_theme_id=42\\n';sleep 15;fi", good, port)
	c := fake(t, body)
	deadline, stop := context.WithTimeout(t.Context(), 10*time.Second)
	defer stop()
	ctx, cancel := context.WithCancelCause(deadline)
	defer cancel(nil)
	// Go 1.26 signal.NotifyContext reports a signal-specific cause that does
	// not wrap context.Canceled. It is not a native CLI diagnostic.
	signalCause := errors.New("interrupt signal received")
	ready := false
	err = c.Dev(ctx, store, t.TempDir(), "42", DevOptions{Port: port, Ready: func(Links) {
		ready = true
		cancel(signalCause)
	}})
	if !ready || !errors.Is(err, context.Canceled) || errors.Is(err, signalCause) {
		t.Fatalf("parent cancellation was misclassified: ready=%v err=%v", ready, err)
	}
	if detail, ok := FailureDetails(err); ok {
		t.Fatalf("parent cancellation fabricated an external failure: %+v", detail)
	}
}

func TestNativePollingExhaustionPrecedesParentCancellation(t *testing.T) {
	dir := t.TempDir()
	observed := filepath.Join(dir, "native-canceled")
	release := filepath.Join(dir, "release-native")
	t.Setenv("COMPOSER_TEST_NATIVE_CANCELED", observed)
	t.Setenv("COMPOSER_TEST_NATIVE_RELEASE", release)
	t.Setenv("COMPOSER_TEST_NATIVE_BINARY", os.Args[0])
	c := fake(t, `if [ "$2" = info ]; then echo '`+good+`'; exit 0; fi
exec "$COMPOSER_TEST_NATIVE_BINARY" -test.run='^TestNativeSignalBarrierProcess$'`)
	deadline, stop := context.WithTimeout(t.Context(), 10*time.Second)
	defer stop()
	ctx, cancel := context.WithCancelCause(deadline)
	done := make(chan error, 1)
	finished := false
	defer func() {
		cancel(nil)
		_ = os.WriteFile(release, nil, 0600)
		if !finished {
			<-done
		}
	}()
	runtime := t.TempDir()
	go func() { done <- c.Dev(ctx, store, runtime, "42", DevOptions{Port: 9292}) }()
	// The child only reaches this barrier after the stream observer has
	// canceled it. Keep it alive until the parent is also canceled.
	ticker := time.NewTicker(5 * time.Millisecond)
	defer ticker.Stop()
	for {
		if _, err := os.Stat(observed); err == nil {
			break
		}
		select {
		case err := <-done:
			finished = true
			t.Fatalf("native process exited before its cancellation barrier: %v", err)
		case <-ctx.Done():
			t.Fatal("native polling exhaustion did not cancel the child")
		case <-ticker.C:
		}
	}
	if ctx.Err() != nil {
		t.Fatal("parent canceled before the native diagnostic")
	}
	cancel(errors.New("interrupt signal received"))
	if err := os.WriteFile(release, nil, 0600); err != nil {
		t.Fatal(err)
	}
	err := <-done
	finished = true
	if !errors.Is(err, ErrExternal) || errors.Is(err, ErrAuthentication) {
		t.Fatalf("later parent cancellation hid or changed the native exhaustion: %v", err)
	}
	if detail, ok := FailureDetails(err); !ok || detail.Phase != "stream" || detail.Category != "external" || detail.Reason != "polling_exhausted" {
		t.Fatal("native failure provenance was lost", detail, ok)
	}
}

func TestNativeSignalBarrierProcess(t *testing.T) {
	observed := os.Getenv("COMPOSER_TEST_NATIVE_CANCELED")
	if observed == "" {
		return
	}
	terminated := make(chan os.Signal, 1)
	signal.Notify(terminated, syscall.SIGTERM)
	defer signal.Stop(terminated)
	fmt.Println("The currently available CLI credentials are invalid.")
	fmt.Println("The CLI is currently unable to prompt for reauthentication.")
	fmt.Println("Too many polling errors...")
	<-terminated
	if err := os.WriteFile(observed, nil, 0600); err != nil {
		t.Fatal(err)
	}
	ticker := time.NewTicker(5 * time.Millisecond)
	defer ticker.Stop()
	for {
		if _, err := os.Stat(os.Getenv("COMPOSER_TEST_NATIVE_RELEASE")); err == nil {
			return
		}
		<-ticker.C
	}
}

func TestNativeFailureStopsProcessEvenWhenItRemainsAlive(t *testing.T) {
	for _, tc := range []struct {
		name, output string
	}{
		{"upload-then-poll-auth", "Failed to upload file \"assets/a.css\" to remote theme.\nThe currently available CLI credentials are invalid.\nThe CLI is currently unable to prompt for reauthentication.\nToo many polling errors..."},
		{"poll-auth", "Error while polling for changes.\nThe currently available CLI credentials are invalid.\nThe CLI is currently unable to prompt for reauthentication.\nToo many polling errors..."},
		{"poll-password", "Error while polling for changes.\nYour development session could not be created because the store password\nis invalid. Please, retry with a different password.\nToo many polling errors..."},
		{"poll-network", "Error while polling for changes. request failed ECONNRESET\nToo many polling errors..."},
	} {
		t.Run(tc.name, func(t *testing.T) {
			ln, err := net.Listen("tcp", "127.0.0.1:0")
			if err != nil {
				t.Fatal(err)
			}
			defer ln.Close()
			port := ln.Addr().(*net.TCPAddr).Port
			body := fmt.Sprintf("if [ \"$2\" = info ];then echo '%s';else printf 'http://127.0.0.1:%d\\nhttps://example.myshopify.com/?preview_theme_id=42\\n'; printf '%%s\\n' '%s private-output';sleep 15;fi", good, port, tc.output)
			c := fake(t, body)
			ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
			defer cancel()
			err = c.Dev(ctx, store, t.TempDir(), "42", DevOptions{Port: port, Ready: func(Links) {}})
			if !errors.Is(err, ErrExternal) || strings.Contains(err.Error(), "private-output") {
				t.Fatalf("active synchronization failure was not reported safely: %v", err)
			}
			detail, ok := FailureDetails(err)
			if !ok || detail.Action != "theme.dev" || detail.Phase != "stream" || detail.ExitCode != nil || detail.Reason != "polling_exhausted" || detail.Category != "external" {
				t.Fatal("stream failure lost its origin or fabricated a native exit", detail, ok)
			}
		})
	}
}

func TestNativeHealthAcceptsSplitFramesAndIgnoresRenderer401(t *testing.T) {
	for _, output := range []string{
		"GET / HTTP 401 Unauthorized",
		"Your development session could not be created because the store password is invalid.",
		"Error while polling for changes. request failed ECONNRESET",
	} {
		if got := nativeStreamFailure([]byte(output)); got != nil {
			t.Fatalf("a recoverable or renderer-only failure stopped transport: %v", got)
		}
	}
	var got error
	var warnings []DevWarning
	s := newStartup(t.Context(), "127.0.0.1:1", Theme{ID: "42", Domain: "example.myshopify.com"}, nil)
	s.fail = func(err error) { got = err }
	s.warning = func(warning DevWarning) { warnings = append(warnings, warning) }
	for _, chunk := range []string{"The currently available CLI cre", "dentials are invalid.\n│ The CLI is currently", " unable to prompt for reauthentication."} {
		if _, err := s.Write([]byte(chunk)); err != nil {
			t.Fatal(err)
		}
	}
	if got != nil || len(warnings) != 1 || warnings[0] != DevWarningAuthentication {
		t.Fatal("split native warning changed the process lifecycle or was lost", got, warnings)
	}
	if _, err := s.Write([]byte("Polling for changes succeeded.\n")); err != nil || len(warnings) != 1 {
		t.Fatal("the sliding window duplicated the first warning", err, warnings)
	}
	for _, chunk := range []string{"Too many poll", "ing errors..."} {
		if _, err := s.Write([]byte(chunk)); err != nil {
			t.Fatal(err)
		}
	}
	if !errors.Is(got, ErrExternal) || errors.Is(got, ErrAuthentication) {
		t.Fatal("split terminal polling diagnostic inherited a historical warning", got)
	}
}
