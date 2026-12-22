// Package shopify is the boundary between Composer and the official Shopify CLI.
package shopify

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strconv"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

var ErrTargetRole = errors.New("Shopify target has an unexpected role")

var ErrPushResponse = errors.New("Shopify rejected upload or returned an inconsistent response")

type Client struct{ Runner process.Runner }
type Links struct {
	Preview string `json:"preview_url"`
	Editor  string `json:"editor_url"`
}
type Theme struct {
	ID, Name, Role, Domain string
	Links                  Links
}
type CheckResult struct {
	Errors, Warnings, Info int
	Digest                 string
}

func (c Client) command(ctx context.Context, s project.Store, action string, args ...string) ([]byte, error) {
	return c.execute(ctx, s, action, process.Command{Args: args})
}
func (c Client) execute(ctx context.Context, s project.Store, action string, cmd process.Command) ([]byte, error) {
	argv := []string{"theme", action}
	if action != "check" {
		if !project.ValidDomain(s.Domain) || s.AuthAlias != "" && !fsutil.Segment(s.AuthAlias) {
			return nil, errors.New("invalid Shopify store or auth alias")
		}
		argv = append(argv, "--store", s.Domain)
		if s.AuthAlias != "" {
			argv = append(argv, "--auth-alias", s.AuthAlias)
		}
	}
	// A clean working directory keeps project theme environments out of commands.
	dir, err := os.MkdirTemp("", "composer-shopify-")
	if err != nil {
		return nil, err
	}
	defer os.RemoveAll(dir)
	r := c.Runner
	if r.Executable == "" {
		r.Executable = "shopify"
	}
	cmd.Diagnose = classifyFailure
	if action == "dev" {
		// Native output mixes recoverable errors with terminal output. A
		// historical tail cannot establish the cause of a later process exit.
		cmd.Diagnose = nil
	}
	cmd.Dir = dir
	cmd.Args = append(argv, cmd.Args...)
	switch action {
	case "list", "info", "pull", "push":
		lease, err := runstate.AcquireShopifySession(ctx)
		if err != nil {
			return nil, err
		}
		defer lease.Close()
		cmd.SessionLease = lease
	}
	data, err := r.Run(ctx, cmd)
	if action == "dev" && err != nil && ctx.Err() == nil {
		err = errors.Join(err, ErrExternal)
	}
	return data, actionFailure(action, err)
}

type wire struct {
	ID   json.Number `json:"id"`
	Name string      `json:"name"`
	Role string      `json:"role"`
	Shop string      `json:"shop"`
	Links
	Warning json.RawMessage `json:"warning"`
	Errors  json.RawMessage `json:"errors"`
}

func decode(data []byte, v any) error {
	vjson, err := fsutil.DecodeJSON(data)
	if err != nil {
		return responseReason("invalid_json", errors.New("invalid Shopify JSON response"))
	}
	if ambiguousKeys(vjson) {
		return responseReason("invalid_schema", errors.New("invalid Shopify JSON response"))
	}
	if err := json.Unmarshal(data, v); err != nil {
		return responseReason("invalid_schema", errors.New("unexpected Shopify response schema"))
	}
	return nil
}

// encoding/json matches struct fields case-insensitively. Reject a second
// spelling before it can override a security-sensitive ID or role.
func ambiguousKeys(v any) bool {
	switch x := v.(type) {
	case map[string]any:
		keys := make(map[string]bool, len(x))
		for k, v := range x {
			fold := strings.ToLower(k)
			if keys[fold] || ambiguousKeys(v) {
				return true
			}
			keys[fold] = true
		}
	case []any:
		for _, v := range x {
			if ambiguousKeys(v) {
				return true
			}
		}
	}
	return false
}
func (w wire) identity() (Theme, error) {
	if !project.ValidThemeID(w.ID.String()) || w.Name == "" || w.Role == "" {
		return Theme{}, errors.New("incomplete Shopify theme identity")
	}
	return Theme{ID: w.ID.String(), Name: w.Name, Role: w.Role, Domain: w.Shop, Links: w.Links}, nil
}
func (c Client) List(ctx context.Context, s project.Store, name string) (result []Theme, retErr error) {
	if !fsutil.Segment(name) {
		return nil, errors.New("invalid theme name selector")
	}
	b, err := c.command(ctx, s, "list", "--json", "--no-input")
	if err != nil {
		return nil, err
	}
	defer func() { retErr = responseFailure("list", retErr) }()
	var rows []wire
	if bytes.HasPrefix(bytes.TrimSpace(b), []byte("{")) {
		var library struct {
			Themes []struct {
				wire
				Processing *bool
			}
			Status, Environments, Error json.RawMessage
		}
		if err := decode(b, &library); err != nil || library.Themes == nil || library.Status != nil || library.Environments != nil || library.Error != nil {
			return nil, errors.Join(ErrExternal, err, errors.New("invalid Shopify theme library"))
		}
		for _, entry := range library.Themes {
			if entry.Processing == nil {
				return nil, errors.Join(ErrExternal, errors.New("incomplete Shopify library entry"))
			}
			if entry.Name == name && *entry.Processing {
				return nil, responseReason("theme_processing", errors.Join(ErrExternal, errors.New("selected Shopify theme is still processing")))
			}
			rows = append(rows, entry.wire)
		}
	} else if err := decode(b, &rows); err != nil || rows == nil {
		return nil, errors.Join(ErrExternal, err, errors.New("invalid Shopify list response"))
	}
	var targets []Theme
	for _, w := range rows {
		t, err := w.identity()
		if err != nil {
			return nil, responseReason("invalid_identity", errors.Join(ErrExternal, err))
		}
		if t.Domain != "" && t.Domain != s.Domain {
			return nil, responseReason("target_mismatch", errors.Join(ErrExternal, errors.New("Shopify library did not match the selected store")))
		}
		if t.Name != name && strings.EqualFold(t.Name, name) {
			return nil, responseReason("ambiguous_name", errors.Join(ErrExternal, errors.New("case-ambiguous Shopify theme name")))
		}
		if t.Name == name {
			t.Domain = s.Domain
			targets = append(targets, t)
		}
	}
	return targets, nil
}

func response(data []byte, s project.Store, id, role string, upload bool) (result Theme, retErr error) {
	reason := "invalid_schema"
	defer func() { retErr = responseReason(reason, retErr) }()
	var env struct {
		Theme                                        map[string]json.RawMessage
		Status, Changed, Issues, Environments, Error json.RawMessage
	}
	if err := decode(data, &env); err != nil {
		return Theme{}, err
	}
	if env.Environments != nil || env.Error != nil {
		return Theme{}, errors.New("expected one successful Shopify target")
	}
	raw, err := json.Marshal(env.Theme)
	if err != nil {
		return Theme{}, err
	}
	var w wire
	if err = json.Unmarshal(raw, &w); err != nil {
		return Theme{}, errors.New("invalid Shopify theme fields")
	}
	modern := env.Theme["storeDomain"] != nil || env.Theme["previewUrl"] != nil || env.Theme["editorUrl"] != nil
	if modern {
		if env.Theme["shop"] != nil || env.Theme["preview_url"] != nil || env.Theme["editor_url"] != nil {
			return Theme{}, errors.New("mixed Shopify identity schemas")
		}
		var fields struct{ StoreDomain, PreviewURL, EditorURL string }
		if err := json.Unmarshal(raw, &fields); err != nil {
			return Theme{}, errors.New("invalid Shopify target links")
		}
		w.Shop = fields.StoreDomain
		w.Links = Links{Preview: fields.PreviewURL, Editor: fields.EditorURL}
	}
	if upload && modern {
		var status string
		var changed *bool
		var issues []json.RawMessage
		if json.Unmarshal(env.Status, &status) != nil || status != "success" || json.Unmarshal(env.Changed, &changed) != nil || changed == nil ||
			json.Unmarshal(env.Issues, &issues) != nil || issues == nil || len(issues) != 0 {
			return Theme{}, errors.New("Shopify did not confirm a complete single-theme upload")
		}
	} else if env.Status != nil || env.Changed != nil || env.Issues != nil {
		return Theme{}, errors.New("unexpected Shopify operation status")
	}
	if len(w.Errors) > 0 || len(w.Warning) > 0 {
		return Theme{}, errors.New("Shopify reported a theme warning or upload errors; inspect target readback")
	}
	reason = "invalid_identity"
	t, err := w.identity()
	if err != nil {
		return Theme{}, err
	}
	reason = "target_mismatch"
	if t.Domain != s.Domain || id != "" && t.ID != id || role != "" && t.Role != role {
		return Theme{}, errors.New("Shopify returned an unexpected target identity")
	}
	reason = "invalid_links"
	preview, e1 := url.Parse(t.Links.Preview)
	editor, e2 := url.Parse(t.Links.Editor)
	safe := func(u *url.URL) bool {
		return u != nil && u.Scheme == "https" && u.Host == s.Domain && u.User == nil && u.Fragment == "" && u.RawPath == ""
	}
	if e1 != nil || e2 != nil || !safe(preview) || !safe(editor) || editor.Path != "/admin/themes/"+t.ID+"/editor" || editor.RawQuery != "" || preview.Path != "" && preview.Path != "/" {
		return Theme{}, errors.New("unexpected Shopify preview or editor URL")
	}
	if t.Role == "live" || t.Role == "main" {
		if preview.RawQuery != "" {
			return Theme{}, errors.New("unexpected live preview URL")
		}
	} else if preview.RawQuery != "preview_theme_id="+t.ID {
		return Theme{}, errors.New("preview URL differs from observed theme ID")
	}
	return t, nil
}

func (c Client) Info(ctx context.Context, s project.Store, id string) (result Theme, retErr error) {
	if !project.ValidThemeID(id) {
		return Theme{}, errors.New("invalid explicit theme ID")
	}
	b, err := c.command(ctx, s, "info", "--theme", id, "--json")
	if err != nil {
		return Theme{}, err
	}
	defer func() { retErr = responseFailure("info", retErr) }()
	t, e := response(b, s, id, "", false)
	if e != nil {
		return Theme{}, errors.Join(ErrExternal, e)
	}
	return t, nil
}

func (c Client) verify(ctx context.Context, s project.Store, id, role string) (Theme, error) {
	if role != "development" && role != "unpublished" {
		return Theme{}, errors.New("unsupported target role")
	}
	t, err := c.Info(ctx, s, id)
	if err != nil {
		return Theme{}, err
	}
	if t.Role != role {
		return Theme{}, ErrTargetRole
	}
	return t, nil
}

func (c Client) Pull(ctx context.Context, s project.Store, id, role string) (theme.Tree, error) {
	if _, err := c.verify(ctx, s, id, role); err != nil {
		return nil, err
	}
	dir, err := os.MkdirTemp("", "composer-readback-")
	if err != nil {
		return nil, err
	}
	defer os.RemoveAll(dir)
	if _, err = c.command(ctx, s, "pull", "--theme", id, "--path", dir); err != nil {
		return nil, err
	}
	files, err := theme.ReadObserved(ctx, dir, true)
	if err != nil {
		return nil, err
	}
	return TransferTree(files), nil
}
func uploadDir(ctx context.Context, dir string) (string, error) {
	d, err := fsutil.Absolute(dir)
	if err != nil {
		return "", err
	}
	_, err = theme.ReadStrict(ctx, d)
	return d, err
}
func (c Client) Push(ctx context.Context, s project.Store, dir, id, role string) (Theme, error) {
	return c.push(ctx, s, dir, id, role, process.Command{})
}

type PushScope struct {
	Lease    *os.File
	Patterns []string
	Preserve []string
	Selected []string
}

// ErrUploadNotStarted is proof from the supervisor that the selected upload
// process never started. A failed or canceled process after Start is ambiguous.
var ErrUploadNotStarted = errors.New("upload process did not start")

// PushWithPolicy limits changes and deletions to the reviewed exact filenames.
// Shopify applies both ignore and only filters to remote deletion candidates.
func (c Client) PushWithPolicy(ctx context.Context, s project.Store, dir, id, role string, scope PushScope) (result Theme, err error) {
	started := false
	defer func() {
		if err != nil && !started {
			err = errors.Join(ErrUploadNotStarted, err)
		}
	}()
	policy, err := pathpolicy.New(scope.Patterns)
	if err != nil {
		return Theme{}, err
	}
	if len(scope.Selected) == 0 {
		return Theme{}, errors.New("policy-protected push requires exact reviewed paths")
	}
	args := []string{}
	for _, pattern := range policy.Patterns() {
		args = append(args, "--ignore", pattern)
	}
	preserved := slices.Clone(scope.Preserve)
	slices.Sort(preserved)
	for _, name := range slices.Compact(preserved) {
		if !theme.IsThemePath(name) || !policy.Match(name) {
			return Theme{}, fmt.Errorf("invalid preserved remote path %q", name)
		}
		args = append(args, "--ignore", literalThemePattern(name))
	}
	names := slices.Clone(scope.Selected)
	slices.Sort(names)
	for _, name := range slices.Compact(names) {
		if !theme.IsThemePath(name) || policy.Match(name) {
			return Theme{}, fmt.Errorf("invalid or remote-owned upload path %q", name)
		}
		args = append(args, "--only", literalThemePattern(name))
	}
	return c.push(ctx, s, dir, id, role, process.Command{Args: args, Lease: scope.Lease, OnStarted: func() { started = true }})
}

func literalThemePattern(name string) string {
	// Shopify's glob filters interpret wildcards and template suffixes.
	// The slash-delimited expression anchors the literal theme path.
	return "/^" + regexp.QuoteMeta(name) + "$/"
}

func (c Client) push(ctx context.Context, s project.Store, dir, id, role string, cmd process.Command) (Theme, error) {
	dir, err := uploadDir(ctx, dir)
	if err != nil {
		return Theme{}, err
	}
	if _, err = c.verify(ctx, s, id, role); err != nil {
		return Theme{}, err
	}
	cmd.Args = append([]string{"--path", dir, "--theme", id, "--json"}, cmd.Args...)
	b, err := c.execute(ctx, s, "push", cmd)
	return uploadResponse(b, err, s, id, role, "")
}

// CreateDevelopment seeds an exact Development context once. Even a receiver
// appearing between list and push is protected against scope-wide deletion.
func (c Client) CreateDevelopment(ctx context.Context, s project.Store, dir, name string, protected []string) (Theme, error) {
	if !fsutil.Segment(name) || len(name) > 50 {
		return Theme{}, errors.New("invalid development context")
	}
	args, err := developmentIgnoreArgs(protected, nil)
	if err != nil {
		return Theme{}, err
	}
	dir, err = uploadDir(ctx, dir)
	if err != nil {
		return Theme{}, err
	}
	rows, err := c.List(ctx, s, name)
	if err != nil {
		return Theme{}, err
	}
	if len(rows) != 0 {
		return Theme{}, errors.New("development context name already exists")
	}
	args = append([]string{"--path", dir, "--development", "--development-context", name, "--nodelete", "--json", "--no-input"}, args...)
	b, err := c.command(ctx, s, "push", args...)
	return uploadResponse(b, err, s, "", "development", name)
}

// Create uses an explicit context/name. Recovery and post-write readback belong
// to the caller; this method never retries an ambiguous creation.
func (c Client) Create(ctx context.Context, s project.Store, dir, name, role string) (Theme, error) {
	if !fsutil.Segment(name) {
		return Theme{}, errors.New("invalid new theme name")
	}
	args := []string{}
	switch role {
	case "development":
		args = []string{"--development", "--development-context", name}
	case "unpublished":
		args = []string{"--unpublished", "--theme", name}
	default:
		return Theme{}, errors.New("unsupported new theme role")
	}
	dir, err := uploadDir(ctx, dir)
	if err != nil {
		return Theme{}, err
	}
	rows, err := c.List(ctx, s, name)
	if err != nil {
		return Theme{}, err
	}
	if len(rows) != 0 {
		return Theme{}, errors.New("new theme name already exists")
	}
	args = append([]string{"--path", dir}, args...)
	args = append(args, "--json")
	b, err := c.command(ctx, s, "push", args...)
	return uploadResponse(b, err, s, "", role, name)
}

// A complete theme or a definite result must go through response validation,
// even if a different field has an unexpected JSON type.
func hasUploadFeedback(data []byte) bool {
	var envelope struct{ Theme, Status, Reason, Environments json.RawMessage }
	if json.Unmarshal(data, &envelope) != nil {
		return false
	}
	var target map[string]json.RawMessage
	if json.Unmarshal(envelope.Theme, &target) == nil && len(target) > 0 {
		return true
	}
	var environments []json.RawMessage
	if json.Unmarshal(envelope.Environments, &environments) == nil && environments != nil {
		return true
	}
	var status, reason string
	if json.Unmarshal(envelope.Status, &status) != nil {
		return false
	}
	return status == "cancelled" || status == "skipped" && json.Unmarshal(envelope.Reason, &reason) == nil && reason == "unsafe-directory"
}

func uploadResponse(data []byte, runErr error, s project.Store, id, role, name string) (Theme, error) {
	if runErr != nil && !hasUploadFeedback(data) {
		// A lost acknowledgement may still be resolved by an independent readback.
		return Theme{}, runErr
	}
	t, err := response(data, s, id, role, true)
	if err == nil && name != "" && t.Name != name {
		err = responseReason("target_mismatch", errors.New("created theme has unexpected name"))
	}
	if err != nil {
		failure := errors.Join(ErrPushResponse, err, runErr)
		if runErr == nil {
			failure = responseFailure("push", failure)
		}
		return Theme{}, failure
	}
	return t, runErr
}

func (c Client) Check(ctx context.Context, dir string) (CheckResult, error) {
	return c.check(ctx, dir, nil)
}

func (c Client) CheckWithConfig(ctx context.Context, dir string, data []byte) (CheckResult, error) {
	if err := ValidateCheckConfig(data); err != nil {
		return CheckResult{}, err
	}
	return c.check(ctx, dir, data)
}

func (c Client) check(ctx context.Context, dir string, data []byte) (CheckResult, error) {
	var r CheckResult
	dir, err := fsutil.Absolute(dir)
	if err != nil {
		return r, err
	}
	before, err := theme.ReadStrict(ctx, dir)
	if err != nil {
		return r, err
	}
	r.Digest = theme.RawDigest(before)
	args := []string{"--path", dir, "--output", "json", "--fail-level", "error"}
	if data != nil {
		// Keep the selected policy outside both the source and the upload tree.
		scratch, err := os.MkdirTemp("", "composer-check-policy-")
		if err != nil {
			return r, err
		}
		defer os.RemoveAll(scratch)
		config := filepath.Join(scratch, "policy.yml")
		if err = os.WriteFile(config, data, 0600); err != nil {
			return r, err
		}
		args = append(args, "--config", config)
	}
	b, runErr := c.command(ctx, project.Store{}, "check", args...)
	after, err := theme.ReadStrict(ctx, dir)
	if err != nil {
		return r, err
	}
	if theme.RawDigest(after) != r.Digest {
		return r, errors.New("artifact changed during Theme Check")
	}
	if err := parseCheck(b, dir, &r); err != nil {
		return r, errors.Join(err, runErr)
	}
	if runErr != nil {
		return r, runErr
	}
	if r.Errors != 0 {
		return r, fmt.Errorf("Theme Check found %d errors", r.Errors)
	}
	return r, nil
}
func portText(port int) (string, error) {
	if port < 1 || port > 65535 {
		return "", errors.New("invalid dev port")
	}
	return strconv.Itoa(port), nil
}
