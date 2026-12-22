package shopify

import (
	"context"
	"errors"
	"net"
	"os"
	"regexp"
	"slices"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

type startup struct {
	ctx            context.Context
	address, tail  string
	preview, local *regexp.Regexp
	links          Links
	ready          func(Links)
	fail           func(error)
	warning        func(DevWarning)
	announced      bool
	setup          error
}

func (s *startup) Write(p []byte) (int, error) {
	// Inspect a sliding window. Output may be split across writes, or contain
	// terminal formatting. Only independently validated theme links escape here.
	s.tail += string(p)
	if !s.announced {
		if s.local.MatchString(s.tail) && s.preview.MatchString(s.tail) {
			// The official CLI validates storefront setup before announcing
			// these links. This only ends setup hints, not startup confirmation.
			s.announced, s.setup = true, nil
		} else if setup := nativeSetupFailure([]byte(s.tail)); setup != nil {
			s.setup = setup
		}
	}
	if s.fail != nil {
		if err := nativeStreamFailure([]byte(s.tail)); err != nil {
			s.fail(err)
			return len(p), nil
		}
	}
	if s.warning != nil {
		if warning := nativeStreamWarning([]byte(s.tail)); warning != "" {
			s.warning(warning)
			// Report the first warning for this process, not an occurrence count.
			// The sliding window must not repeat it on later unrelated output.
			s.warning = nil
		}
	}
	if s.ready != nil && s.local.MatchString(s.tail) && s.preview.MatchString(s.tail) {
		dial := net.Dialer{Timeout: 400 * time.Millisecond}
		if conn, err := dial.DialContext(s.ctx, "tcp", s.address); err == nil {
			conn.Close()
			s.ready(s.links)
			s.ready = nil
		}
	}
	if len(s.tail) > 8192 {
		s.tail = s.tail[len(s.tail)-8192:]
	}
	return len(p), nil
}

func (s *startup) setupFailure(err error) error {
	var action *ActionError
	var failure *process.Failure
	if s.setup == nil || s.ctx.Err() != nil || !errors.As(err, &action) || !errors.As(action.err, &failure) {
		return err
	}
	if code, ok := failure.ExitCode(); !ok || code == 0 {
		return err
	}
	withSetup := *action
	withSetup.err = errors.Join(action.err, s.setup)
	return &withSetup
}

func newStartup(ctx context.Context, address string, t Theme, ready func(Links)) *startup {
	// Both official URL spellings (with or without the root slash) are accepted.
	// A delimiter is required so a longer ID cannot trigger a readiness event.
	preview := regexp.MustCompile("https://" + regexp.QuoteMeta(t.Domain) + "/?\\?preview_theme_id=" + regexp.QuoteMeta(t.ID) + "[[:space:][:cntrl:]│]")
	return &startup{ctx: ctx, address: address, links: t.Links, ready: ready, preview: preview, local: regexp.MustCompile("http://" + regexp.QuoteMeta(address) + "/?[[:space:][:cntrl:]│]")}
}

// DevWarning contains only fixed diagnostic vocabulary, never native output.
type DevWarning string

const DevWarningAuthentication DevWarning = "native_authentication_unconfirmed"

type DevOptions struct {
	Port  int
	Ready func(Links)
	// Warning reports the first nonterminal authentication warning in this
	// native process. It does not confirm readiness or any pending upload.
	Warning           func(DevWarning)
	Lease             *os.File
	Name              string
	ProtectedPatterns []string
	PreservePaths     []string
}

// Mark only cancellation requested by this native output observer. Parent
// cancellation can carry its own cause, including signal.NotifyContext errors.
type nativeStreamCause struct{ err error }

func (e *nativeStreamCause) Error() string { return e.err.Error() }
func (e *nativeStreamCause) Unwrap() error { return e.err }

// Dev blocks until cancellation or failure. An unrequested exit is always an error.
func (c Client) Dev(ctx context.Context, s project.Store, dir, id string, o DevOptions) error {
	n, err := portText(o.Port)
	if err != nil {
		return err
	}
	dir, err = fsutil.Absolute(dir)
	if err != nil {
		return err
	}
	if _, err = theme.ReadContext(ctx, dir); err != nil {
		return err
	}
	ignore, err := developmentIgnoreArgs(o.ProtectedPatterns, o.PreservePaths)
	if err != nil {
		return err
	}
	if o.Name != "" {
		rows, err := c.List(ctx, s, o.Name)
		if err != nil {
			return err
		}
		if len(rows) != 1 || rows[0].ID != id || rows[0].Role != "development" {
			return ErrTargetRole
		}
	}
	t, err := c.verify(ctx, s, id, "development")
	if err != nil {
		return err
	}
	if o.Name != "" && t.Name != o.Name {
		return ErrTargetRole
	}
	child, cancel := context.WithCancelCause(ctx)
	defer cancel(nil)
	observer := newStartup(child, "127.0.0.1:"+n, t, o.Ready)
	observer.fail = func(err error) { cancel(&nativeStreamCause{err: err}) }
	observer.warning = o.Warning
	// The native CLI transports final-path edits and mirrors Editor JSON into
	// the isolated runtime. The governed local watcher owns source writeback.
	args := []string{"--theme", id, "--path", dir, "--host", "127.0.0.1", "--port", n, "--nodelete", "--theme-editor-sync", "--reconciliation-strategy", "keep-remote", "--live-reload", "hot-reload", "--no-input"}
	args = append(args, ignore...)
	_, err = c.execute(child, s, "dev", process.Command{Observe: observer, Lease: o.Lease, Args: args})
	if cause, ok := context.Cause(child).(*nativeStreamCause); ok {
		return &ActionError{action: "theme.dev", err: cause.err, phase: "stream", reason: "polling_exhausted"}
	}
	if err != nil {
		return observer.setupFailure(err)
	}
	return &ActionError{action: "theme.dev", err: ErrExternal, phase: "exit"}
}

func developmentIgnoreArgs(patterns, preserve []string) ([]string, error) {
	policy, err := pathpolicy.New(patterns)
	if err != nil {
		return nil, err
	}
	args := []string{}
	for _, pattern := range policy.Patterns() {
		args = append(args, "--ignore", pattern)
	}
	names := slices.Clone(preserve)
	slices.Sort(names)
	for _, name := range slices.Compact(names) {
		if !theme.IsThemePath(name) || !policy.Match(name) {
			return nil, errors.New("invalid development preserve path")
		}
		args = append(args, "--ignore", literalThemePattern(name))
	}
	return args, nil
}
