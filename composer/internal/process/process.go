// Package process runs an explicit executable without a shell or inherited Shopify flags.
package process

import (
	"bytes"
	"context"
	"errors"
	"io"
	"os"
	"os/exec"
	"strings"
	"time"
)

var ErrExternal = errors.New("external process failed")

type Runner struct{ Executable string }
type Command struct {
	Dir  string
	Args []string
	// OnStarted is called synchronously only after the OS starts the child.
	OnStarted func()
	// Stdin must be finite or implement cancellation at its source. Stdout and
	// Observe must return promptly or honor cancellation themselves: terminating
	// the child cannot interrupt caller-owned blocked Reader/Writer operations.
	// Stdout streams binary output without stderr or capture.
	Stdin  io.Reader
	Stdout io.Writer
	// Observe receives untrusted output from both streams. A streaming command
	// returns no captured output. Observers must never persist or log these bytes.
	Observe io.Writer
	// Lease is the optional local target lock to keep held for the child lifetime.
	Lease *os.File
	// SessionLease occupies FD4 even when FD3 has no physical target lease.
	SessionLease *os.File
	// Diagnose can inspect a bounded private sample on failure and return a fixed
	// category. Implementations must never embed sampled bytes in the error.
	Diagnose func([]byte) error
}

type bounded struct {
	data     bytes.Buffer
	overflow bool
}

func (b *bounded) Write(p []byte) (int, error) {
	const limit = 16 << 20
	n := len(p)
	if n > limit-b.data.Len() {
		b.overflow = true
		p = p[:limit-b.data.Len()]
	}
	_, _ = b.data.Write(p)
	return n, nil
}

func (r Runner) Run(ctx context.Context, c Command) (data []byte, runErr error) {
	if ctx == nil || c.Dir == "" || r.Executable == "" {
		return nil, errors.New("process requires context, directory and executable")
	}
	cmd := exec.CommandContext(ctx, r.Executable, c.Args...)
	cmd.Dir = c.Dir
	cmd.Stdin = c.Stdin
	if c.Stdout != nil && c.Observe != nil {
		return nil, errors.New("choose a single process output consumer")
	}
	if c.SessionLease != nil {
		cmd.ExtraFiles = []*os.File{c.Lease, c.SessionLease}
	} else if c.Lease != nil {
		cmd.ExtraFiles = []*os.File{c.Lease}
	}
	cmd.Env = ShopifyEnvironment()
	var out bounded
	if c.Observe != nil {
		cmd.Stdout = c.Observe
		cmd.Stderr = c.Observe
	} else {
		cmd.Stdout = &out
		if c.Stdout != nil {
			cmd.Stdout = c.Stdout
		}
		cmd.Stderr = io.Discard
	}
	if c.Diagnose != nil {
		var private tail
		if c.Observe != nil {
			stream := io.MultiWriter(c.Observe, &private)
			cmd.Stdout = stream
			cmd.Stderr = stream
		} else {
			cmd.Stderr = &private
		}
		defer func() {
			if runErr == nil || ctx.Err() != nil {
				return
			}
			sample := append([]byte(nil), private.data...)
			sample = append(sample, '\n')
			sample = append(sample, last(out.data.Bytes())...)
			runErr = errors.Join(runErr, c.Diagnose(sample))
		}()
	}
	if err := prepare(cmd); err != nil {
		return nil, err
	}
	cmd.WaitDelay = time.Second
	err := cmd.Start()
	if err == nil {
		if c.OnStarted != nil {
			c.OnStarted()
		}
		err = cmd.Wait()
	}
	cleanup(cmd)
	if ctx.Err() != nil {
		return nil, ctx.Err()
	}
	if out.overflow {
		return nil, errors.New("process output exceeds parsing limit")
	}
	var status *exec.ExitError
	if errors.As(err, &status) {
		return out.data.Bytes(), processFailure(err, cmd.ProcessState)
	}
	if err != nil {
		return nil, processFailure(err, cmd.ProcessState)
	}
	return out.data.Bytes(), nil
}

type tail struct{ data []byte }

func last(p []byte) []byte {
	const n = 8192
	if len(p) > n {
		return p[len(p)-n:]
	}
	return p
}
func (t *tail) Write(p []byte) (int, error) {
	n := len(p)
	t.data = append(t.data, last(p)...)
	t.data = append(t.data[:0], last(t.data)...)
	return n, nil
}

// ShopifyEnvironment keeps explicit flags authoritative for regular commands
// and for Theme Check's terminal-backed output.
func ShopifyEnvironment() []string {
	var env []string
	for _, item := range os.Environ() {
		key, _, _ := strings.Cut(item, "=")
		upper := strings.ToUpper(key)
		if strings.HasPrefix(upper, "SHOPIFY_FLAG_") || upper == "SHOPIFY_CLI_NO_ANALYTICS" || upper == "NO_COLOR" {
			continue
		}
		env = append(env, item)
	}
	return append(env, "SHOPIFY_CLI_NO_ANALYTICS=1", "NO_COLOR=1")
}
