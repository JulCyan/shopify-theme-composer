//go:build darwin || linux

package shopify

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestNativeAuthenticationWarningAllowsOfficialNextPoll(t *testing.T) {
	for _, prefix := range []string{"Error while polling for changes.", "Failed to upload file assets/a.css to remote theme."} {
		t.Run(prefix, func(t *testing.T) {
			dir := t.TempDir()
			emitted := filepath.Join(dir, "warning-emitted")
			release := filepath.Join(dir, "allow-next-poll")
			completed := filepath.Join(dir, "next-poll-succeeded")
			t.Setenv("COMPOSER_TEST_WARNING_EMITTED", emitted)
			t.Setenv("COMPOSER_TEST_POLL_RELEASE", release)
			t.Setenv("COMPOSER_TEST_POLL_COMPLETED", completed)
			c := fake(t, `if [ "$2" = info ];then echo '`+good+`';exit 0;fi
printf '%s\n' '`+prefix+`' 'The currently available CLI credentials are invalid.' 'The CLI is currently unable to prompt for reauthentication.'
touch "$COMPOSER_TEST_WARNING_EMITTED"
while [ ! -f "$COMPOSER_TEST_POLL_RELEASE" ];do sleep 0.01;done
printf '%s\n' 'Polling for changes succeeded.'
touch "$COMPOSER_TEST_POLL_COMPLETED"
sleep 15`)
			deadline, stop := context.WithTimeout(t.Context(), 10*time.Second)
			defer stop()
			ctx, cancel := context.WithCancelCause(deadline)
			done := make(chan error, 1)
			finished := false
			defer func() {
				cancel(nil)
				if !finished {
					<-done
				}
			}()
			runtime := t.TempDir()
			go func() { done <- c.Dev(ctx, store, runtime, "42", DevOptions{Port: 9292}) }()
			ticker := time.NewTicker(5 * time.Millisecond)
			defer ticker.Stop()
			for _, marker := range []string{emitted, completed} {
				for {
					if _, err := os.Stat(marker); err == nil {
						break
					}
					select {
					case err := <-done:
						finished = true
						t.Fatalf("a recoverable warning stopped the official next poll: %v", err)
					case <-ctx.Done():
						t.Fatal("the official next poll did not complete")
					case <-ticker.C:
					}
				}
				if marker == emitted {
					if err := os.WriteFile(release, nil, 0600); err != nil {
						t.Fatal(err)
					}
				}
			}
			cancel(errors.New("interrupt signal received"))
			err := <-done
			finished = true
			if !errors.Is(err, context.Canceled) || errors.Is(err, ErrAuthentication) {
				t.Fatalf("an earlier warning replaced user cancellation: %v", err)
			}
			if detail, ok := FailureDetails(err); ok {
				t.Fatalf("an earlier warning fabricated terminal failure evidence: %+v", detail)
			}
		})
	}
}

func TestNativeAuthenticationWarningFollowedByActualExit(t *testing.T) {
	c := fake(t, `if [ "$2" = info ];then echo '`+good+`';exit 0;fi
printf '%s\n' 'The currently available CLI credentials are invalid.' 'The CLI is currently unable to prompt for reauthentication.'
exit 23`)
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	err := c.Dev(ctx, store, t.TempDir(), "42", DevOptions{Port: 9292})
	detail, ok := FailureDetails(err)
	if !errors.Is(err, ErrExternal) || errors.Is(err, ErrAuthentication) || !ok || detail.Phase != "exit" || detail.ExitCode == nil || *detail.ExitCode != 23 || detail.Category != "external" {
		t.Fatalf("a warning replaced actual native exit status: err=%v detail=%+v", err, detail)
	}
}

func TestNativeOldAuthenticationWarningDoesNotClassifyPollingExhaustion(t *testing.T) {
	c := fake(t, `if [ "$2" = info ];then echo '`+good+`';exit 0;fi
printf '%s\n' 'The currently available CLI credentials are invalid.' 'The CLI is currently unable to prompt for reauthentication.' 'Polling for changes succeeded.' 'Error while polling for changes. request failed ECONNRESET' 'Too many polling errors...'
sleep 15`)
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	err := c.Dev(ctx, store, t.TempDir(), "42", DevOptions{Port: 9292})
	detail, ok := FailureDetails(err)
	if !errors.Is(err, ErrExternal) || errors.Is(err, ErrAuthentication) || !ok || detail.Phase != "stream" || detail.Reason != "polling_exhausted" || detail.Category != "external" || detail.ExitCode != nil {
		t.Fatalf("historical warning became the cause of a later exhaustion: err=%v detail=%+v", err, detail)
	}
}

func TestNativeOldAuthenticationWarningDoesNotClassifyActualExit(t *testing.T) {
	c := fake(t, `if [ "$2" = info ];then echo '`+good+`';exit 0;fi
printf '%s\n' 'The currently available CLI credentials are invalid.' 'The CLI is currently unable to prompt for reauthentication.' 'Polling for changes succeeded.' 'Unrelated native process failure.'
exit 23`)
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	err := c.Dev(ctx, store, t.TempDir(), "42", DevOptions{Port: 9292})
	detail, ok := FailureDetails(err)
	if !errors.Is(err, ErrExternal) || errors.Is(err, ErrAuthentication) || !ok || detail.Phase != "exit" || detail.ExitCode == nil || *detail.ExitCode != 23 || detail.Category != "external" {
		t.Fatalf("private history replaced the actual exit diagnosis: err=%v detail=%+v", err, detail)
	}
}
