// Package runstate persists project-scoped runs and verifiable local evidence.
package runstate

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
)

type Status string

const (
	Planned    Status = "planned"
	Running    Status = "running"
	Succeeded  Status = "succeeded"
	Failed     Status = "failed"
	Incomplete Status = "incomplete"
)

func (status Status) Terminal() bool {
	return status == Succeeded || status == Failed || status == Incomplete
}

type Target struct {
	Store   string `json:"store"`
	Domain  string `json:"domain"`
	ID      string `json:"id"`
	Role    string `json:"role"`
	Context string `json:"context"`
}

type Options struct {
	Tools       ToolVersions
	Command     string
	Store       string
	Context     string
	InputDigest string
	Target      *Target
}

type Step struct {
	Name      string    `json:"name"`
	Status    Status    `json:"status"`
	Detail    string    `json:"detail,omitempty"`
	UpdatedAt time.Time `json:"updated_at"`
}

type EvidenceFile struct {
	Path   string `json:"path"`
	SHA256 string `json:"sha256"`
	Size   int64  `json:"size"`
}

type ActorDeclaration struct {
	AuthAlias string `json:"auth_alias,omitempty"`
	Verified  bool   `json:"actor_verified"`
}

type Manifest struct {
	ThemeKey    string            `json:"theme_key"`
	ThemeRoot   string            `json:"theme_root"`
	StoreConfig string            `json:"store_config_digest,omitempty"`
	Actor       *ActorDeclaration `json:"identity,omitempty"`
	Tools       *ToolVersions     `json:"tool_versions,omitempty"`
	Version     int               `json:"version"`
	ID          string            `json:"id"`
	Command     string            `json:"command"`
	Project     string            `json:"project"`
	Scope       string            `json:"scope"`
	Store       string            `json:"store"`
	Context     string            `json:"context"`
	Target      *Target           `json:"target,omitempty"`
	InputDigest string            `json:"input_digest"`
	Steps       []Step            `json:"steps"`
	Status      Status            `json:"status"`
	CreatedAt   time.Time         `json:"created_at"`
	UpdatedAt   time.Time         `json:"updated_at"`
	Error       string            `json:"error,omitempty"`
	NextAction  string            `json:"next_action,omitempty"`
	Evidence    []EvidenceFile    `json:"evidence"`
}

type Run struct {
	// Manifest is the last successfully persisted snapshot for this handle.
	Manifest Manifest

	project project.Project
	store   string
	id      string
}

const manifestName = "manifest.json"

var ErrLocked = errors.New("runstate lock is already held")

func Create(p project.Project, options Options) (*Run, error) {
	p, alias, err := scope(p, options.Store)
	if err != nil {
		return nil, err
	}
	if options.Context == "" {
		options.Context = "default"
	}
	if options.InputDigest == "" {
		options.InputDigest = fsutil.Hash(nil)
	}
	var entropy [16]byte
	rand.Read(entropy[:])
	now := time.Now().UTC()
	id := now.Format("20060102T150405Z") + "-" + hex.EncodeToString(entropy[:])
	themeContext, err := p.ThemeContext()
	if err != nil {
		return nil, err
	}
	manifest := Manifest{
		Version: 2, ID: id, Command: options.Command, Project: p.Config.Project,
		ThemeKey: themeContext.ThemeKey, ThemeRoot: themeContext.RelativeRoot(),
		Scope: scopeDigest(p), Store: alias, Context: options.Context, Target: options.Target,
		InputDigest: options.InputDigest, Status: Planned, CreatedAt: now, UpdatedAt: now,
		Steps: []Step{}, Evidence: []EvidenceFile{},
	}
	if options.Tools.Go == "" {
		options.Tools = LocalVersions()
	}
	manifest.Tools = &options.Tools
	manifest.StoreConfig = p.Config.Stores[alias].Digest()
	if options.Tools.Shopify != "" {
		manifest.Actor = &ActorDeclaration{AuthAlias: p.Config.Stores[alias].AuthAlias}
	}
	if options.Target != nil {
		target := *options.Target
		manifest.Target = &target
	}
	if err := validateManifest(p, alias, id, manifest); err != nil {
		return nil, err
	}
	if err := validateTarget(p, manifest); err != nil {
		return nil, err
	}
	parent := runsPath(p, alias)
	if err := fsutil.MkdirAll(p.Root, parent, 0o700); err != nil {
		return nil, err
	}
	dir := path.Join(parent, id)
	if err := fsutil.PublishReservedDirectory(p.Root, dir, func(stage string) error {
		return writeManifest(stage, manifestName, manifest)
	}); err != nil {
		return nil, err
	}
	return &Run{Manifest: manifest, project: p, store: alias, id: id}, nil
}

func (run *Run) Dir() string {
	return filepath.Join(run.project.Root, filepath.FromSlash(run.relativeDir()))
}

func (run *Run) relativeDir() string {
	return path.Join(runsPath(run.project, run.store), run.id)
}

func runsPath(p project.Project, store string) string {
	return path.Join(project.StateDir, "runs", scopeDigest(p), store)
}

func scope(p project.Project, store string) (project.Project, string, error) {
	root, err := fsutil.Absolute(p.Root)
	if err != nil {
		return project.Project{}, "", err
	}
	p.Root = root
	alias, _, err := p.SelectStore(store)
	if err != nil {
		return project.Project{}, "", err
	}
	if !fsutil.Segment(p.Config.Project) || !fsutil.Segment(alias) {
		return project.Project{}, "", errors.New("invalid run project or store scope")
	}
	return p, alias, nil
}

func scopeDigest(p project.Project) string {
	c, err := p.ThemeContext()
	if err != nil {
		return ""
	}
	return fsutil.Hash([]byte(c.Identity() + "\x00" + p.Config.Project))
}

func (run *Run) Start() error {
	return run.update(func(current *Manifest) error {
		if current.Status != Planned {
			return fmt.Errorf("cannot start a run in status %s", current.Status)
		}
		if err := validateTarget(run.project, *current); err != nil {
			return err
		}
		current.Status = Running
		return nil
	})
}

// ValidateTarget revalidates the stored exact target against current project
// configuration before a caller performs a new action.
func (run *Run) ValidateTarget() error {
	current, _, err := readManifest(run.project, run.store, run.id)
	if err != nil {
		return err
	}
	if current.Target == nil {
		return errors.New("run has no exact target bound")
	}
	return validateTarget(run.project, current)
}

func validateTarget(p project.Project, manifest Manifest) error {
	if manifest.Target == nil {
		return nil
	}
	current, err := project.Load(p.ConfigRoot)
	if err != nil {
		return fmt.Errorf("revalidate current run target: %w", err)
	}
	_, store, err := current.SelectStore(manifest.Store)
	if err != nil {
		return fmt.Errorf("revalidate current run target: %w", err)
	}
	if scopeDigest(current) != manifest.Scope || current.Config.Project != manifest.Project || store.Domain != manifest.Target.Domain || store.Digest() != manifest.StoreConfig {
		return errors.New("current project or store domain differs from the stored run target")
	}
	return nil
}

// BindTarget records the exact target after discovery or creation.
func (run *Run) BindTarget(target Target) error {
	return run.update(func(current *Manifest) error {
		if current.Status != Running {
			return fmt.Errorf("cannot bind a target in run status %s", current.Status)
		}
		if current.Target != nil && *current.Target != target {
			return errors.New("run is already bound to a different target")
		}
		current.Target = &target
		return validateTarget(run.project, *current)
	})
}

func (run *Run) RecordStep(step Step) error {
	return run.update(func(current *Manifest) error {
		if current.Status != Running {
			return fmt.Errorf("cannot record a step in run status %s", current.Status)
		}
		index := slices.IndexFunc(current.Steps, func(recorded Step) bool {
			return recorded.Name == step.Name
		})
		if index >= 0 && current.Steps[index].Status != Running {
			return fmt.Errorf("step %q is already terminal", step.Name)
		}
		if index < 0 || !step.Status.Terminal() {
			if err := validateTarget(run.project, *current); err != nil {
				return err
			}
		}
		step.UpdatedAt = current.UpdatedAt
		if index >= 0 {
			current.Steps[index] = step
		} else {
			current.Steps = append(current.Steps, step)
		}
		return nil
	})
}

func (run *Run) Finish(status Status, message, nextAction string) error {
	if !status.Terminal() {
		return fmt.Errorf("status %q is not terminal", status)
	}
	return run.update(func(current *Manifest) error {
		if current.Status != Running {
			return fmt.Errorf("cannot finish a run in status %s", current.Status)
		}
		if _, err := verifyEvidence(context.Background(), run.project.Root, path.Join(run.relativeDir(), "evidence"), current.Evidence); err != nil {
			return err
		}
		current.Status = status
		current.Error = message
		current.NextAction = nextAction
		return nil
	})
}

func (run *Run) update(change func(*Manifest) error) error {
	return run.withManifest(func(current *Manifest) error {
		if err := change(current); err != nil {
			return err
		}
		return run.persist(*current)
	})
}

func (run *Run) withManifest(update func(*Manifest) error) error {
	unlock, err := lock(run.project.Root, path.Join(run.relativeDir(), ".manifest-lock"))
	if err != nil {
		return err
	}
	defer unlock()
	current, _, err := readManifest(run.project, run.store, run.id)
	if err != nil {
		return err
	}
	now := time.Now().UTC()
	if now.After(current.UpdatedAt) {
		current.UpdatedAt = now
	}
	return update(&current)
}

func (run *Run) persist(current Manifest) error {
	if err := validateManifest(run.project, run.store, run.id, current); err != nil {
		return err
	}
	if err := writeManifest(run.project.Root, path.Join(run.relativeDir(), manifestName), current); err != nil {
		return err
	}
	run.Manifest = current
	return nil
}

func writeManifest(root, relative string, manifest Manifest) error {
	data, err := json.MarshalIndent(manifest, "", "  ")
	if err != nil {
		return err
	}
	return fsutil.AtomicWrite(root, relative, append(data, '\n'), 0o600)
}

func Load(p project.Project, store, id string) (*Run, error) {
	p, alias, err := scope(p, store)
	if err != nil {
		return nil, err
	}
	manifest, _, err := readManifest(p, alias, id)
	if err != nil {
		return nil, err
	}
	return &Run{Manifest: manifest, project: p, store: alias, id: id}, nil
}

func List(p project.Project, store string) ([]Manifest, error) {
	p, alias, err := scope(p, store)
	if err != nil {
		return nil, err
	}
	dir, err := fsutil.Resolve(p.Root, runsPath(p, alias))
	if err != nil {
		return nil, err
	}
	entries, err := os.ReadDir(dir)
	if errors.Is(err, fs.ErrNotExist) {
		return []Manifest{}, nil
	}
	if err != nil {
		return nil, err
	}
	runs := make([]Manifest, 0, len(entries))
	for _, entry := range entries {
		if strings.HasPrefix(entry.Name(), ".composer-") {
			continue
		}
		if !entry.IsDir() || !fsutil.Segment(entry.Name()) {
			return nil, fmt.Errorf("unexpected run entry %q", entry.Name())
		}
		manifest, _, err := readRecord(p, alias, entry.Name(), true)
		if err != nil {
			return nil, err
		}
		runs = append(runs, manifest)
	}
	slices.SortFunc(runs, func(a, b Manifest) int {
		if compared := b.CreatedAt.Compare(a.CreatedAt); compared != 0 {
			return compared
		}
		return strings.Compare(b.ID, a.ID)
	})
	return runs, nil
}

// AcquireLock claims a local exact-target lock, or a context lock when the target
// is not known yet. Known targets conflict across aliases and contexts for the same physical domain and ID.
func AcquireLock(p project.Project, store, context, target string) (func() error, error) {
	root, name, err := lockLocation(p, store, context, target)
	if err != nil {
		return nil, err
	}
	return targetLock(root, name)
}

// AcquireTargetLease returns the locked file for a specific theme. A long-running
// server may inherit this open description so the target remains held if its
// supervisor dies. Closing the last holder releases the kernel lock.
func AcquireTargetLease(p project.Project, store, context, target string) (*os.File, error) {
	if target == "" {
		return nil, errors.New("target lease requires an explicit target")
	}
	root, name, err := lockLocation(p, store, context, target)
	if err != nil {
		return nil, err
	}
	return openLease(root, name)
}

// DevelopmentConfigLease lets watchers share one configuration, while policy
// planning and application require a maintenance window across its stores.
func DevelopmentConfigLease(p project.Project, shared bool) (*os.File, error) {
	if err := fsutil.MkdirAll(p.ConfigRoot, project.StateDir, 0700); err != nil {
		return nil, err
	}
	return openFileLease(p.ConfigRoot, path.Join(project.StateDir, "development-config.lock"), shared)
}

func lockLocation(p project.Project, store, context, target string) (string, string, error) {
	p, alias, err := scope(p, store)
	if err != nil {
		return "", "", err
	}
	if !fsutil.Segment(context) || (target != "" && !fsutil.Segment(target)) {
		return "", "", errors.New("invalid lock context or target")
	}
	domain, err := physicalDomain(p, alias, target)
	if err != nil {
		return "", "", err
	}
	if err := checkLegacyLeases(p, domain, context, target); err != nil {
		return "", "", err
	}
	key := "context-" + context
	if target != "" {
		key = "target-" + target
	}
	return userLeaseLocation(path.Join(fsutil.Hash([]byte(domain)), key))
}

// Resolve the configured physical theme across aliases. Preserve an existing
// pre-migration alias lock until its previous owner has been checked.
func physicalDomain(p project.Project, alias, target string) (string, error) {
	now, err := project.Load(p.ConfigRoot)
	if err != nil {
		return "", err
	}
	_, store, err := now.SelectStore(alias)
	if err != nil {
		return "", err
	}
	if scopeDigest(now) != scopeDigest(p) || store.Digest() != p.Config.Stores[alias].Digest() {
		return "", errors.New("physical target configuration changed; reload project before locking")
	}
	for name, item := range now.Config.Stores {
		if item.Domain != store.Domain {
			continue
		}
		old, err := fsutil.Resolve(p.ConfigRoot, path.Join(project.StateDir, "locks", name, "target-"+target))
		if err != nil {
			return "", err
		}
		if _, err = os.Lstat(old); err == nil {
			return "", fmt.Errorf("%w: inspect legacy alias lock %s before migration", ErrLocked, name)
		} else if !errors.Is(err, fs.ErrNotExist) {
			return "", err
		}
	}
	return store.Domain, nil
}

func lock(root, relative string) (func() error, error) {
	unlock, err := fsutil.Lock(root, relative)
	if errors.Is(err, fs.ErrExist) {
		return nil, fmt.Errorf("%w: %s", ErrLocked, relative)
	}
	return unlock, err
}

// A v1 process cannot start after composer.yaml becomes v2, but an already
// running server may still hold its original inode. Probe those existing leases
// before entering the global namespace; inactive persistent lock files are safe.
func checkLegacyLeases(p project.Project, domain, context, target string) error {
	names := []string{}
	if target != "" {
		names = append(names, path.Join(project.StateDir, "locks", "by-domain", domain, "target-"+target))
	}
	for alias, store := range p.Config.Stores {
		if store.Domain == domain {
			names = append(names, path.Join(project.StateDir, "locks", alias, "context-"+context))
		}
	}
	for _, name := range names {
		if err := probeLegacyLease(p.ConfigRoot, name); err != nil {
			return err
		}
	}
	return nil
}
