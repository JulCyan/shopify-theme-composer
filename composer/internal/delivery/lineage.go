package delivery

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"
	"slices"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/artifactlineage"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func (s scope) prepared(ctx context.Context, p DeploymentPlan) (artifactlineage.Report, error) {
	record, err := s.readPrepared(p)
	if err != nil {
		return artifactlineage.Report{}, err
	}
	return record.Lineage, s.validatePrepared(ctx, p, record.Lineage)
}

func (s scope) validatePrepared(ctx context.Context, p DeploymentPlan, report artifactlineage.Report) error {
	id := report.DeployCommit
	if report.Identity != *p.Theme || report.Store != s.alias || report.ExpectedBranch != p.Connector.Branch ||
		report.SourceCommit != p.Connector.SourceCommit || !oid(id) ||
		report.ArtifactRootSHA256 != theme.RawDigest(p.Artifact.tree()) ||
		report.RemoteWrite || report.Outcome != artifactlineage.OutcomeMerged && report.Outcome != artifactlineage.OutcomeReused {
		return fmt.Errorf("%w: invalid prepared lineage evidence", ErrConflict)
	}
	merge, found, err := artifactlineage.FindLatestDeployMerge(ctx, s.p.RepoRoot, s.alias, id)
	if err != nil || !found || merge.Identity != *p.Theme || merge.Artifact.Commit != report.ArtifactCommit ||
		merge.Commit != report.LineageCommit || merge.Branch != p.Connector.Branch ||
		merge.Artifact.Source != p.Connector.SourceCommit || merge.Artifact.RootSHA256 != report.ArtifactRootSHA256 {
		return errors.Join(fmt.Errorf("%w: prepared Git lineage differs from reviewed artifact", ErrConflict), err)
	}
	if p.Connector.Head != "" {
		history, err := s.gitText(ctx, "rev-list", "--first-parent", id)
		if err != nil || !slices.Contains(strings.Fields(history), p.Connector.Head) {
			return errors.Join(fmt.Errorf("%w: prepared commit lacks the frozen first-parent receiver", ErrConflict), err)
		}
	}
	tree, err := s.readTree(ctx, id)
	if err != nil || theme.RawDigest(tree) != theme.RawDigest(p.FinalTree.tree()) {
		return errors.Join(fmt.Errorf("%w: native merge tree differs from the checked final files", ErrConflict), err)
	}
	return nil
}

func (s scope) prepare(ctx context.Context, p DeploymentPlan) (artifactlineage.Report, error) {
	d, err := s.boundBinding(ctx, p)
	if err != nil {
		return artifactlineage.Report{}, err
	}
	if err := s.verifyCommittedSource(ctx, p); err != nil {
		return artifactlineage.Report{}, err
	}
	head, err := s.remoteHead(ctx, d)
	if err != nil || head != p.Connector.Head {
		return artifactlineage.Report{}, errors.Join(fmt.Errorf("%w: Git remote head changed", ErrConflict), err)
	}
	d.Head = head
	local, err := s.localHead(ctx, d)
	if err != nil {
		return artifactlineage.Report{}, err
	}
	if previous, err := s.prepared(ctx, p); err == nil {
		if local != previous.DeployCommit {
			return previous, fmt.Errorf("%w: prepared local Connector branch changed", ErrConflict)
		}
		return previous, nil
	} else if !errors.Is(err, fs.ErrNotExist) {
		return artifactlineage.Report{}, err
	}
	if local != p.Connector.LocalHead {
		return artifactlineage.Report{}, fmt.Errorf("%w: local Connector branch changed", ErrConflict)
	}
	if head != "" {
		if err := s.fetchHead(ctx, d); err != nil {
			return artifactlineage.Report{}, err
		}
	}
	if local != "" && local != head {
		// A prior explicitly prepared artifact may be reused only with the
		// same committed source, exact reviewed bytes and frozen ancestry.
		if head == "" || !s.canAdvance(ctx, local, head) {
			return s.reuseLocal(ctx, p, local)
		}
	}
	relative := path.Join(s.dir(), "connected", p.Digest)
	connected, err := fsutil.Resolve(s.p.Root, relative)
	if err != nil {
		return artifactlineage.Report{}, err
	}
	if _, err := os.Lstat(connected); !errors.Is(err, fs.ErrNotExist) {
		if err != nil {
			return artifactlineage.Report{}, err
		}
		return artifactlineage.Report{ConnectedRoot: connected}, fmt.Errorf("%w: inspect the retained Connector worktree", ErrConflict)
	}
	if err := fsutil.MkdirAll(s.p.Root, path.Dir(relative), 0700); err != nil {
		return artifactlineage.Report{}, err
	}
	if err := s.addConnected(ctx, d, local, connected); err != nil {
		return artifactlineage.Report{ConnectedRoot: connected}, err
	}
	artifact := p.Artifact.tree()
	dist, clean, err := theme.TemporaryToolInput(ctx, artifact)
	if err != nil {
		return artifactlineage.Report{ConnectedRoot: connected}, err
	}
	defer clean()
	opts := artifactlineage.Options{
		Identity: *p.Theme, Store: s.alias, SourceRoot: s.p.RepoRoot, DistRoot: dist, ConnectedRoot: connected,
		ExpectedBranch: d.Branch, ExpectedParent: head, ReadbackBase: head, SourceCommit: p.Connector.SourceCommit,
		ArtifactRootSHA256: theme.RawDigest(artifact), RemoteOwnedPatterns: s.policy.Patterns(),
	}
	var report artifactlineage.Report
	if head == "" {
		report, err = artifactlineage.Bootstrap(ctx, opts)
	} else {
		_, found, inspectErr := artifactlineage.FindLatestDeployMerge(ctx, connected, s.alias, head)
		if inspectErr != nil {
			return artifactlineage.Report{ConnectedRoot: connected}, inspectErr
		}
		if !found {
			baseline := s.managed(p.GitBaseline.tree())
			baseDir, cleanupBase, tempErr := theme.TemporaryToolInput(ctx, baseline)
			if tempErr != nil {
				return artifactlineage.Report{ConnectedRoot: connected}, tempErr
			}
			bootstrap := opts
			bootstrap.DistRoot, bootstrap.ArtifactRootSHA256 = baseDir, theme.RawDigest(baseline)
			initial, bootstrapErr := artifactlineage.Bootstrap(ctx, bootstrap)
			cleanupBase()
			if bootstrapErr != nil {
				return initial, bootstrapErr
			}
			opts.ExpectedParent = initial.DeployCommit
		}
		report, err = artifactlineage.Run(ctx, opts)
	}
	if err != nil {
		// Preserve the original worktree including the unmerged index and native
		// continue/abort commands for the operator.
		return report, err
	}
	if err := s.validatePrepared(ctx, p, report); err != nil {
		return report, err
	}
	if _, err := s.gitText(ctx, "worktree", "remove", "--", connected); err != nil {
		return report, err
	}
	report.ConnectedRoot, report.DistRoot = "", ""
	return report, s.persist(s.preparedPath(p), preparedRecord{Version: deliverySchema, Plan: p.Digest, Lineage: report}, true)
}

func (s scope) canAdvance(ctx context.Context, local, head string) bool {
	_, err := s.gitText(ctx, "merge-base", "--is-ancestor", local, head)
	return err == nil
}

func (s scope) addConnected(ctx context.Context, d Declaration, local, directory string) error {
	args := []string{"worktree", "add", "--quiet"}
	switch {
	case d.Head == "":
		args = append(args, "--orphan", "-b", d.Branch, directory)
	case local == "":
		args = append(args, "--no-track", "-b", d.Branch, directory, d.Head)
	default:
		args = append(args, directory, d.Branch)
	}
	if _, err := s.gitText(ctx, args...); err != nil {
		return err
	}
	if local != "" && local != d.Head {
		if _, err := s.command(ctx, directory, "merge", "--ff-only", d.Head); err != nil {
			return err
		}
	}
	return nil
}

func (s scope) reuseLocal(ctx context.Context, p DeploymentPlan, id string) (artifactlineage.Report, error) {
	merge, found, err := artifactlineage.FindLatestDeployMerge(ctx, s.p.RepoRoot, s.alias, id)
	if err != nil || !found {
		return artifactlineage.Report{}, errors.Join(fmt.Errorf("%w: unpushed local Connector branch requires review", ErrConflict), err)
	}
	report := artifactlineage.Report{
		Identity: merge.Identity, Store: merge.Store, ExpectedBranch: merge.Branch, SourceCommit: merge.Source,
		ArtifactCommit: merge.Artifact.Commit, ArtifactRootSHA256: merge.Artifact.RootSHA256,
		LineageCommit: merge.Commit, DeployCommit: id, ParentCommit: merge.FirstParent, Outcome: artifactlineage.OutcomeReused,
	}
	if err := s.validatePrepared(ctx, p, report); err != nil {
		return report, err
	}
	return report, s.persist(s.preparedPath(p), preparedRecord{Version: deliverySchema, Plan: p.Digest, Lineage: report}, true)
}
