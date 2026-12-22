package dev

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"net"
	"path"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfill"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopify"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

const uploadReceiptName = "development-upload.json"

type uploadReceipt struct {
	Version int             `json:"version"`
	Run     string          `json:"run"`
	Input   string          `json:"input_digest"`
	Target  runstate.Target `json:"target"`
}

func receivedUpload(run *runstate.Run, target runstate.Target, digest string) (bool, error) {
	for _, file := range run.Manifest.Evidence {
		if file.Path != uploadReceiptName {
			continue
		}
		data, err := run.ReadEvidence(uploadReceiptName)
		if err != nil {
			return false, err
		}
		var receipt uploadReceipt
		if err := json.Unmarshal(data, &receipt); err != nil {
			return false, err
		}
		if receipt.Version != 1 || receipt.Run != run.Manifest.ID || receipt.Input != digest || receipt.Target != target ||
			run.Manifest.Command != "dev" || run.Manifest.Target == nil || *run.Manifest.Target != target {
			return false, ErrTargetChanged
		}
		return true, nil
	}
	return false, nil
}

const recovery = "inspect target and readback; review backfill or select a new --context"

// BaselineMismatch identifies the two saved snapshots without exposing their contents.
type BaselineMismatch struct {
	InputRef    string   `json:"input_ref"`
	ReadbackRef string   `json:"readback_ref"`
	Paths       []string `json:"paths"`
}

func (e *BaselineMismatch) Error() string {
	return fmt.Sprintf("%s, review %s and %s (%s); %s", ErrReviewBaseline, e.InputRef, e.ReadbackRef, strings.Join(e.Paths, ", "), recovery)
}

func (*BaselineMismatch) Unwrap() error { return ErrReviewBaseline }

type createIntent struct {
	Run      string `json:"run_id,omitempty"`
	Config   string `json:"config_sha256"`
	Identity string `json:"identity"`
	Version  int    `json:"version"`
	Name     string `json:"name"`
	Digest   string `json:"input_digest"`
}

func (s scope) intent() (createIntent, error) {
	var i createIntent
	b, e := fsutil.ReadFile(s.p.Root, path.Join(s.dir, "create.json"))
	if e != nil {
		return i, e
	}
	if _, e = fsutil.DecodeJSON(b); e != nil {
		return i, errors.New("invalid dev create intent")
	}
	if e = json.Unmarshal(b, &i); e != nil || i.Version != 2 || i.Identity != s.identity || i.Config != s.p.Config.Digest() || i.Name != s.name || !fsutil.SHA256(i.Digest) {
		return i, errors.New("create intent differs from scope")
	}
	return i, nil
}

func (s scope) compose(ctx context.Context) (theme.Build, error) {
	release, err := backfill.AcquireSourceRead(ctx, s.p)
	if err != nil {
		return theme.Build{}, err
	}
	defer release()
	return theme.ComposeContext(ctx, s.p, s.store)
}

// creationInput freezes exactly the files eligible for the first upload.
func (s scope) creationInput(ctx context.Context) (theme.Tree, string, error) {
	b, err := s.compose(ctx)
	if err != nil {
		return nil, "", err
	}
	files := shopify.TransferTree(b.Tree)
	return files, theme.RawDigest(files), nil
}

func (s scope) managed(tree theme.Tree) theme.Tree {
	files := make(theme.Tree, len(tree))
	for name, file := range tree {
		if !s.policy.Match(name) {
			files[name] = file
		}
	}
	return files
}

func (s scope) resolve(ctx context.Context, input theme.Tree, run *runstate.Run, runtimeParent string) (Result, error) {
	r, err := s.inspect(ctx)
	if err != nil || r.Target != nil {
		return r, err
	}
	if _, err = s.intent(); err == nil {
		return r, fmt.Errorf("%w; %s", errCreateUnknown, recovery)
	} else if !errors.Is(err, fs.ErrNotExist) {
		return r, err
	}
	// Publish the exact intended baseline before the first possibly mutating command.
	ref := s.ref("pending", "input", run.Manifest.InputDigest)
	if err = s.saveTree(ctx, ref, input); err != nil {
		return r, err
	}
	dir := path.Join(runtimeParent, "upload")
	if err = fsutil.MkdirAll(s.p.Root, dir, 0700); err != nil {
		return r, err
	}
	dest, err := fsutil.Resolve(s.p.Root, dir)
	if err != nil {
		return r, err
	}
	if err = theme.WriteTree(ctx, dest, input); err != nil {
		return r, err
	}
	intent, _ := json.Marshal(createIntent{Version: 2, Name: s.name, Identity: s.identity, Digest: run.Manifest.InputDigest, Run: run.Manifest.ID, Config: s.p.Config.Digest()})
	if err = fsutil.AtomicCreate(s.p.Root, path.Join(s.dir, "create.json"), intent, 0600); err != nil {
		return r, err
	}
	created, createErr := s.c.CreateDevelopment(ctx, s.sel, dest, s.name, s.policy.Patterns())
	// Even a successful reply needs independent rediscovery and content readback.
	if created.ID != "" {
		t := runstate.Target{Store: s.store, Domain: s.sel.Domain, Role: "development", ID: created.ID, Context: s.context}
		s.expected = &t
		if e := run.BindTarget(t); e != nil {
			return r, errors.Join(errCreateUnknown, createErr, e)
		}
		if createErr == nil {
			receipt, e := json.Marshal(uploadReceipt{Version: 1, Run: run.Manifest.ID, Input: run.Manifest.InputDigest, Target: t})
			if e != nil {
				return r, errors.Join(errCreateUnknown, e)
			}
			if e := run.AddEvidence(uploadReceiptName, receipt); e != nil {
				return r, errors.Join(errCreateUnknown, e)
			}
		}
	}
	r, err = s.inspect(ctx)
	if err != nil {
		return r, errors.Join(errCreateUnknown, createErr, err)
	}
	if errors.Is(createErr, shopify.ErrPushResponse) || errors.Is(createErr, shopify.ErrPermission) || errors.Is(createErr, shopify.ErrAuthentication) {
		return r, createErr
	}
	if r.Target == nil {
		return r, errors.Join(createErr, fmt.Errorf("%w; %s", errCreateUnknown, recovery))
	}
	if created.ID != "" && created.ID != r.Target.ID {
		return r, errors.Join(errCreateUnknown, ErrTargetChanged)
	}
	return r, nil
}

func (s scope) bootstrap(ctx context.Context, r Result, input theme.Tree) error {
	if r.Target == nil || s.expected == nil || *s.expected != *r.Target {
		return ErrTargetChanged
	}
	if b, err := s.binding(); err == nil {
		if b.Target != *r.Target {
			return ErrTargetChanged
		}
		return nil
	} else if !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	createdHere := false
	if i, err := s.intent(); err == nil {
		if i.Config != s.p.Config.Digest() {
			return ErrTargetChanged
		}
		if i.Run != "" {
			original, e := runstate.Load(s.p, s.store, i.Run)
			if e != nil {
				return e
			}
			if original.Manifest.InputDigest != i.Digest || original.Manifest.Target != nil && *original.Manifest.Target != *r.Target {
				return ErrTargetChanged
			}
			createdHere, e = receivedUpload(original, *r.Target, i.Digest)
			if e != nil {
				return e
			}
		}
		input, err = backfill.LoadSnapshot(ctx, s.p, s.store, s.ref("pending", "input", i.Digest))
		if err != nil {
			return err
		}
		if len(s.managed(input)) != len(input) {
			return fmt.Errorf("%w: legacy creation input contains remote-owned paths", ErrReviewBaseline)
		}
		if theme.RawDigest(input) != i.Digest {
			return errors.New("create input differs from recorded digest")
		}
	} else if !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	remote, err := s.c.Pull(ctx, s.sel, r.Target.ID, r.Target.Role)
	if err != nil {
		return err
	}
	check, err := s.observe(ctx)
	if err != nil {
		return err
	}
	if check.Target == nil || *check.Target != *r.Target {
		return ErrTargetChanged
	}
	paths := different(input, s.managed(remote))
	if len(paths) > 0 {
		localRef := s.ref(r.Target.ID, "unbound-input", theme.RawDigest(input))
		remoteRef := s.ref(r.Target.ID, "unbound-readback", theme.RawDigest(remote))
		if err = s.saveTree(ctx, localRef, input); err != nil {
			return err
		}
		if err = s.saveTree(ctx, remoteRef, remote); err != nil {
			return err
		}
		if !createdHere || slices.ContainsFunc(paths, func(name string) bool {
			return !bootstrapNormalization(name, input, remote)
		}) {
			return &BaselineMismatch{InputRef: localRef, ReadbackRef: remoteRef, Paths: paths}
		}
		// Keep the frozen upload as the preimage for verified normalizations.
		// The regular backfill plan exposes them and uses its ordinary owner
		// and transaction rules. The native runtime starts from readback.
		baseline := maps.Clone(remote)
		for _, name := range paths {
			baseline[name] = input[name]
		}
		return s.bind(ctx, *r.Target, baseline)
	}
	return s.bind(ctx, *r.Target, remote)
}

func Run(ctx context.Context, p project.Project, c shopify.Client, o Options) (result Result, err error) {
	if !o.Execute {
		return result, errors.New("development synchronization requires --execute")
	}
	if o.Backflow == "" {
		o.Backflow = "plan"
	}
	if o.Backflow != "plan" && o.Backflow != "apply" {
		return result, errors.New("--backflow must be plan or apply")
	}
	if o.Preview == "" {
		o.Preview = "remote"
	}
	if o.Preview != "local" && o.Preview != "remote" {
		return result, errors.New("invalid development preview mode")
	}
	if o.Preview == "remote" && o.Port != 0 {
		return result, errors.New("--port requires --preview local")
	}
	if o.Preview == "local" && o.Port == 0 {
		o.Port = 9292
	}
	if o.Preview == "local" && (o.Port < 1 || o.Port > 65535) {
		return result, errors.New("invalid dev port")
	}
	if o.Interval <= 0 {
		o.Interval = 250 * time.Millisecond
	}
	s, err := selectScope(p, c, o)
	if err != nil {
		return result, err
	}
	configLease, err := runstate.DevelopmentConfigLease(s.p, true)
	if err != nil {
		return result, err
	}
	defer configLease.Close()
	// Catch occupied ports before any target creation. Shopify also binds the port.
	var ln net.Listener
	if o.Preview == "local" {
		ln, err = net.Listen("tcp", "127.0.0.1:"+strconv.Itoa(o.Port))
		if err != nil {
			return result, fmt.Errorf("development port unavailable: %w", err)
		}
		defer ln.Close()
	}
	unlock, err := runstate.AcquireLock(s.p, s.store, s.context, "")
	if err != nil {
		return result, s.held(err)
	}
	defer unlock()
	if err = s.noPolicyTransition(); err != nil {
		return result, err
	}
	input, digest, err := s.creationInput(ctx)
	if err != nil {
		return result, err
	}
	run, err := runstate.Create(s.p, runstate.Options{Tools: o.Tools, Command: "dev", Store: s.store, Context: s.context, InputDigest: digest})
	if err != nil {
		return result, err
	}
	if err = run.Start(); err != nil {
		return result, err
	}
	pending := false
	source := failureBootstrap
	defer func() {
		result.RunID = run.Manifest.ID
		if evidenceErr := retainExternalFailure(run, source, err); evidenceErr != nil {
			err = errors.Join(err, evidenceErr)
		}
		status, message, next := termination(err, ctx.Err(), result.Ready, pending)
		if end := run.Finish(status, message, next); end != nil {
			err = errors.Join(err, end)
		}
	}()
	parent := path.Join(s.dir, "sessions", run.Manifest.ID)
	if err = fsutil.MkdirAll(s.p.Root, parent, 0700); err != nil {
		return result, err
	}
	result, err = s.resolve(ctx, input, run, parent)
	if err != nil {
		return result, err
	}
	lease, err := runstate.AcquireTargetLease(s.p, s.store, s.context, result.Target.ID)
	if err != nil {
		return result, s.held(err)
	}
	defer lease.Close()
	locked := *result.Target
	s.expected = &locked
	// Read the staging witnesses after reaping the child and before releasing its
	// physical lock. Another session cannot replace this run's stop observations.
	defer func() {
		if err != nil {
			b, e := s.binding()
			if errors.Is(e, fs.ErrNotExist) {
				return
			}
			if e != nil {
				err = errors.Join(err, errRuntimeUnsettled, e)
				return
			}
			if b.Target != locked {
				err = errors.Join(err, ErrTargetChanged)
				return
			}
			result.Target = &locked
			result.PendingPaths = slices.Sorted(maps.Keys(b.Sent))
			pending = len(b.Sent) > 0
		}
	}()
	verified, err := s.inspect(ctx)
	if err != nil {
		return result, err
	}
	if verified.Target == nil || *verified.Target != *result.Target {
		return result, ErrTargetChanged
	}
	if err = run.BindTarget(*result.Target); err != nil {
		return result, err
	}
	if err = s.bootstrap(ctx, result, input); err != nil {
		return result, err
	}

	rel := path.Join(parent, "theme")
	if err = fsutil.MkdirAll(s.p.Root, rel, 0700); err != nil {
		return result, err
	}
	dir, err := fsutil.Resolve(s.p.Root, rel)
	if err != nil {
		return result, err
	}
	session := watcher{s: s, o: o, runID: run.Manifest.ID, dir: dir, run: run, lease: lease}
	report, want, err := session.reconcile(ctx)
	if err != nil {
		return report, err
	}
	// Start from the independently observed files already known to the
	// governed runtime. Unknown or remote-owned files stay on Shopify.
	seed := theme.Tree{}
	for name := range session.managed {
		choose(seed, session.remote, name)
	}
	if err = theme.WriteTree(ctx, dir, seed); err != nil {
		return report, err
	}
	session.staged = seed
	report.Links = verified.Links
	if err = run.RecordStep(runstate.Step{Name: "prepare-runtime", Status: runstate.Succeeded}); err != nil {
		return report, err
	}
	source = failureNativeDev
	return session.runNative(ctx, report, seed, want, ln)
}

// different compares JSON semantically and other files byte-for-byte.
func different(a, b theme.Tree) []string {
	all := make(theme.Tree, len(a)+len(b))
	for k, f := range a {
		all[k] = f
	}
	for k, f := range b {
		all[k] = f
	}
	out := []string{}
	for _, k := range theme.Paths(all) {
		if !equal(a, b, k) {
			out = append(out, k)
		}
	}
	return out
}
func equal(a, b theme.Tree, k string) bool {
	x, xok := a[k]
	y, yok := b[k]
	if xok != yok {
		return false
	}
	if !xok || string(x.Bytes) == string(y.Bytes) {
		return true
	}
	xd, e := theme.FileSemanticDigest(k, x.Bytes)
	if e != nil {
		return false
	}
	yd, e := theme.FileSemanticDigest(k, y.Bytes)
	return e == nil && xd == yd
}
