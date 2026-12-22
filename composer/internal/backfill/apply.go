package backfill

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"reflect"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/backfillplan"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

var ErrDrift = errors.New("backfill inputs changed")

type WriteOutcome string

const (
	NotStarted              WriteOutcome = "not_started"
	RolledBack              WriteOutcome = "rolled_back"
	Unconfirmed             WriteOutcome = "unconfirmed"
	CommittedCleanupPending WriteOutcome = "committed_cleanup_pending"
	Committed               WriteOutcome = "committed"
)

type ApplyResult struct {
	Outcome   WriteOutcome `json:"outcome"`
	Accepted  int          `json:"accepted"`
	Unchanged int          `json:"unchanged"`
	Conflict  int          `json:"conflict"`
	Rejected  int          `json:"rejected"`
	Deferred  int          `json:"deferred"`
	Replayed  bool         `json:"replayed"`
}

func Apply(ctx context.Context, p project.Project, store string, pl BackfillPlan, in Inputs) (ApplyResult, error) {
	return apply(ctx, p, store, pl, in, writeEntry)
}

func apply(ctx context.Context, p project.Project, store string, pl BackfillPlan, in Inputs, write func(project.Project, operation) error) (ApplyResult, error) {
	notStarted := ApplyResult{Outcome: NotStarted}
	if err := ctx.Err(); err != nil {
		return notStarted, err
	}
	p, alias, sel, err := selectProject(p, store)
	if err != nil {
		return notStarted, err
	}
	if err := pl.checkScope(p, alias); err != nil {
		return notStarted, err
	}
	if pl.Blocked != "" {
		return notStarted, fmt.Errorf("Connector 回流须先处理计划冲突: %s", pl.Blocked)
	}
	entries, result, err := batch(p, sel, pl)
	if err != nil {
		return notStarted, err
	}
	in.Origin.Kind = SourceKind(in.Origin.Kind)
	if err := validateInputs(alias, sel, in); err != nil {
		return notStarted, err
	}
	if !reflect.DeepEqual(pl.Origin, in.Origin) {
		return notStarted, fmt.Errorf("%w: origin", ErrDrift)
	}
	if in.Origin.Kind != ConnectorHistory &&
		(pl.Base != theme.RawDigest(in.Base) || pl.Candidate != theme.RawDigest(in.Candidate)) {
		return notStarted, fmt.Errorf("%w: development observations", ErrDrift)
	}
	dir := stateDir(alias)
	unlock, err := lockTransaction(p, dir)
	if err != nil {
		return notStarted, err
	}
	defer unlock()
	if err := checkOtherStoreTransactions(p, alias); err != nil {
		return notStarted, err
	}
	tx := transaction{p: p, plan: pl.Digest, dir: dir}
	pending, err := tx.inspectPending(alias, sel)
	if err != nil {
		return ApplyResult{Outcome: Unconfirmed}, err
	}
	if pending != nil && !pending.committed {
		if pending.plan != pl.Digest {
			return notStarted, fmt.Errorf("recover the unfinished backfill plan %s first", pending.plan)
		}
		if err := pending.rollback(pending.entries); err != nil {
			return ApplyResult{Outcome: Unconfirmed}, err
		}
		pending = nil
	}
	receipt, err := tx.loadReceipt()
	if err != nil {
		return ApplyResult{Outcome: Unconfirmed}, err
	}
	if receipt != nil {
		actual, err := theme.ComposeContext(ctx, p, alias)
		if err != nil {
			return notStarted, err
		}
		if actual.SourceDigest == receipt.SourceAfter && verifyComposed(pl, actual) == nil {
			if err := verifyOutputs(p, entries); err != nil {
				return notStarted, err
			}
			if pending != nil {
				if err := verifyOutputs(p, pending.entries); err != nil {
					return notStarted, err
				}
				if err := pending.cleanCommitted(); err != nil {
					result.Outcome = CommittedCleanupPending
					result.Replayed = true
					return result, err
				}
			}
			result.Replayed = true
			result.Outcome = Committed
			return result, nil
		}
		// A previous attempt may have been deliberately reverted. Only a full new
		// preflight below can authorize another write for the same plan digest.
	}
	fresh, err := Plan(ctx, p, alias, in)
	if err != nil {
		return notStarted, err
	}
	if fresh.Digest != pl.Digest {
		return notStarted, fmt.Errorf("%w: source, destination or merge differs from current plan", ErrDrift)
	}
	for _, e := range entries {
		if err := verifyFile(p, e.Destination, e.Before); err != nil {
			return notStarted, err
		}
	}
	// The user may have reverted or edited a committed attempt after its
	// receipt was written. Only a freshly verified plan can supersede it.
	if pending != nil {
		if err := pending.cleanCommitted(); err != nil {
			return notStarted, err
		}
	}
	if err := tx.begin(pl); err != nil {
		return notStarted, err
	}
	outcome, err := tx.commit(ctx, pl, entries, write)
	if outcome != Committed && outcome != CommittedCleanupPending {
		return ApplyResult{Outcome: outcome}, err
	}
	result.Outcome = outcome
	return result, err
}

func batch(p project.Project, sel project.Store, pl BackfillPlan) ([]Entry, ApplyResult, error) {
	c, err := p.ThemeContext()
	if err != nil {
		return nil, ApplyResult{}, err
	}
	policy, err := p.RemotePolicy(pl.Store)
	if err != nil {
		return nil, ApplyResult{}, err
	}
	entries := []Entry{}
	seen := map[string]bool{}
	var result ApplyResult
	for _, e := range pl.Entries {
		if !theme.IsThemePath(e.Path) || seen[fsutil.PathKey(e.Path)] {
			return nil, ApplyResult{}, fmt.Errorf("invalid or duplicate backfill path %q", e.Path)
		}
		seen[fsutil.PathKey(e.Path)] = true
		switch e.Status {
		case "accepted":
			if e.Owner == nil || e.Owner.RuntimePath != e.Path || e.Owner.ThemeKey != c.ThemeKey || policy.Match(e.Path) {
				return nil, ApplyResult{}, fmt.Errorf("invalid accepted owner for %q", e.Path)
			}
			destination, err := c.ThemePath(e.Owner.SourcePath)
			if err != nil || destination != e.Destination || !fsutil.Relative(destination) {
				return nil, ApplyResult{}, fmt.Errorf("accepted owner and destination disagree for %q", e.Path)
			}
			if err := validateDestination(pl.Origin.Kind, sel, c.SourceDir, e); err != nil {
				return nil, ApplyResult{}, err
			}
			if e.Before != nil {
				if e.Owner.SourceSHA256 != fsutil.Hash(e.Before.Content) ||
					e.Owner.SourceMode != overlay.GitFileModeFromFileMode(e.Before.Mode) || e.Before.Mode != e.Before.Mode.Perm() {
					return nil, ApplyResult{}, fmt.Errorf("before-image does not match frozen owner for %q", e.Path)
				}
			} else if e.Owner.SourceSHA256 != "" || e.Owner.SourceMode != "" {
				return nil, ApplyResult{}, fmt.Errorf("missing before-image for frozen owner of %q", e.Path)
			}
			if e.Delete {
				if e.Owner.Layer != overlay.MaterializedLayerStore || e.Before == nil || len(e.Content) != 0 {
					return nil, ApplyResult{}, fmt.Errorf("invalid backfill deletion for %q", e.Path)
				}
			} else {
				if err := shopifyjson.Validate(e.Content); err != nil || e.Mode != e.Mode.Perm() {
					return nil, ApplyResult{}, fmt.Errorf("invalid backfill output for %q", e.Path)
				}
			}
			entries = append(entries, e)
			result.Accepted++
		case "conflict":
			result.Conflict++
		case "rejected":
			result.Rejected++
		case "deferred":
			result.Deferred++
		case "unchanged":
			result.Unchanged++
		default:
			return nil, ApplyResult{}, errors.New("unknown backfill decision")
		}
	}
	return entries, result, nil
}

func validateDestination(kind string, sel project.Store, source string, e Entry) error {
	if kind == ConnectorHistory {
		rule := backfillplan.ClassifyPath(e.Path, sel.Data)
		if rule.Status == "accepted" && rule.TargetPath == e.Destination && !e.Delete &&
			(e.Owner.Layer == overlay.MaterializedLayerStore && e.Destination == path.Join(sel.Data, e.Path) ||
				e.Owner.Layer == overlay.MaterializedLayerOverlay && e.Destination == path.Join("overlays", e.Path)) {
			return nil
		}
	} else {
		rule := classifyForOrigin(kind, e.Path, sel.Data, source)
		if rule.Status == "accepted" {
			switch e.Owner.Layer {
			case overlay.MaterializedLayerSource:
				if kind == DevSnapshot && e.Path == schemaPath && e.Destination == rule.TargetPath && !e.Delete {
					return nil
				}
			case overlay.MaterializedLayerStore:
				if e.Path != schemaPath && e.Destination == rule.TargetPath && e.Owner.RuntimeSyncWritable {
					return nil
				}
			case overlay.MaterializedLayerOverlay:
				if e.Path != schemaPath && e.Destination == path.Join("overlays", e.Path) &&
					e.Owner.RuntimeSyncWritable && !e.Delete {
					return nil
				}
			}
		}
	}
	return fmt.Errorf("destination %q is not allowed for %s", e.Destination, kind)
}

func readPayload(p project.Project, destination string) (*Payload, error) {
	name, err := fsutil.Resolve(p.Root, destination)
	if err != nil {
		return nil, err
	}
	info, err := os.Lstat(name)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	b, err := fsutil.ReadFile(p.Root, destination)
	if err != nil {
		return nil, err
	}
	return &Payload{Content: b, Mode: info.Mode().Perm()}, nil
}

func equalPayload(a, b *Payload) bool {
	if a == nil || b == nil {
		return a == b
	}
	return a.Mode == b.Mode && bytes.Equal(a.Content, b.Content)
}

func verifyFile(p project.Project, name string, want *Payload) error {
	got, err := readPayload(p, name)
	if err != nil {
		return err
	}
	if !equalPayload(got, want) {
		return fmt.Errorf("%w: backfill destination %s", ErrDrift, name)
	}
	return nil
}

func after(e Entry) *Payload {
	if e.Delete {
		return nil
	}
	return &Payload{Content: e.Content, Mode: e.Mode}
}

func remove(p project.Project, name string) error {
	if _, err := fsutil.Resolve(p.Root, name); err != nil {
		return err
	}
	root, err := os.OpenRoot(p.Root)
	if err != nil {
		return err
	}
	defer root.Close()
	return root.Remove(filepath.FromSlash(name))
}

func (pl BackfillPlan) checkScope(p project.Project, alias string) error {
	if err := pl.verify(); err != nil {
		return err
	}
	if pl.Schema != currentSchema {
		return errors.New("legacy backfill plan is read-only; generate a new plan")
	}
	c, err := p.ThemeContext()
	if err != nil {
		return err
	}
	policy, err := p.RemotePolicy(alias)
	if err != nil {
		return err
	}
	if pl.Project != p.Config.Project || pl.Scope != scope(p) || pl.Theme.Key != c.ThemeKey ||
		pl.Theme.Root != c.RelativeRoot() || pl.Store != alias || pl.Config != p.Config.Digest() || pl.Rules != policy.SHA256() {
		return fmt.Errorf("%w: workspace, theme, store or configuration", ErrDrift)
	}
	if err := validateOriginTarget(alias, p.Config.Stores[alias], pl.Origin); err != nil {
		return errors.Join(ErrDrift, err)
	}
	return nil
}

// ValidateScope verifies the frozen project, exact worktree, store and config
// before a producer observes any external source.
func (pl BackfillPlan) ValidateScope(p project.Project, store string) error {
	current, alias, _, err := selectProject(p, store)
	if err != nil {
		return err
	}
	return pl.checkScope(current, alias)
}

// MatchesAppliedState verifies the expected composition and destination files
// without treating their presence as a transaction receipt.
func (pl BackfillPlan) MatchesAppliedState(ctx context.Context, p project.Project, store string) error {
	current, alias, selected, err := selectProject(p, store)
	if err != nil {
		return err
	}
	if err := pl.checkScope(current, alias); err != nil {
		return err
	}
	entries, _, err := batch(current, selected, pl)
	if err != nil {
		return err
	}
	build, err := theme.ComposeContext(ctx, current, alias)
	if err != nil {
		return err
	}
	if err := verifyComposed(pl, build); err != nil {
		return err
	}
	return verifyOutputs(current, entries)
}

// VerifyApplied checks that a caller's fresh build matches the frozen
// post-apply artifact, owner and governance facts.
func VerifyApplied(pl BackfillPlan, build theme.Build) error {
	if err := pl.checkScope(build.Project, build.Store); err != nil {
		return err
	}
	return verifyComposed(pl, build)
}
