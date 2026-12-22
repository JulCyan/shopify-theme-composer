package artifactlineage

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path"
	"path/filepath"
	"regexp"
	"slices"
	"sort"
	"strconv"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themeenv"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themefs"
)

const (
	Stage   = "local deploy artifact lineage"
	Version = "2"
)

var fullCommitPattern = regexp.MustCompile(`^[a-f0-9]{40}$`)
var sha256Pattern = regexp.MustCompile(`^[a-f0-9]{64}$`)

type Outcome string

const (
	OutcomeMerged Outcome = "merged"
	OutcomeReused Outcome = "reused"
)

type Options struct {
	RemoteOwnedPatterns []string
	Identity            Identity `json:"identity"`
	Store               string
	SourceRoot          string
	DistRoot            string
	ConnectedRoot       string
	ExpectedBranch      string
	ExpectedParent      string
	ReadbackBase        string
	SourceCommit        string
	ArtifactRootSHA256  string
}

type Report struct {
	Bootstrap          bool     `json:"bootstrap"`
	InitialCommit      string   `json:"initial_commit,omitempty"`
	Identity           Identity `json:"identity"`
	Stage              string   `json:"stage"`
	Store              string   `json:"store"`
	DistRoot           string   `json:"dist_root"`
	ConnectedRoot      string   `json:"connected_root"`
	ExpectedBranch     string   `json:"expected_branch"`
	CurrentBranch      string   `json:"current_branch"`
	ParentCommit       string   `json:"parent_commit"`
	ReadbackBase       string   `json:"readback_base"`
	ArtifactCommit     string   `json:"artifact_commit,omitempty"`
	ArtifactRootSHA256 string   `json:"artifact_root_sha256"`
	SourceCommit       string   `json:"source_commit"`
	Outcome            Outcome  `json:"outcome,omitempty"`
	LineageCommit      string   `json:"lineage_commit,omitempty"`
	DeployCommit       string   `json:"deploy_commit,omitempty"`
	MergeCommand       []string `json:"merge_command,omitempty"`
	ConflictPaths      []string `json:"conflict_paths,omitempty"`
	ReadbackPaths      []string `json:"readback_paths,omitempty"`
	ContinueCommand    []string `json:"continue_command,omitempty"`
	AbortCommand       []string `json:"abort_command,omitempty"`
	RemoteWrite        bool     `json:"remote_write"`
	CannotClaim        []string `json:"cannot_claim"`
	Error              string   `json:"error,omitempty"`
}

type Artifact struct {
	Identity   Identity `json:"identity"`
	Commit     string
	Parent     string
	Tree       string
	Store      string
	Source     string
	RootSHA256 string
}

type DeployMerge struct {
	Identity    Identity `json:"identity"`
	Commit      string
	FirstParent string
	Artifact    Artifact
	Store       string
	Branch      string
	Source      string
	Bootstrap   bool
}

type artifactInspection struct {
	artifact Artifact
	declared bool
	err      error
}

// Inspector reuses immutable artifact validation results during one lineage scan.
type Inspector struct {
	root                        string
	artifacts                   map[string]artifactInspection
	uncachedArtifactInspections int
}

func NewInspector(root string) *Inspector {
	return &Inspector{root: root, artifacts: map[string]artifactInspection{}}
}

type MergeConflictError struct {
	Paths []string
	Cause error
}

func (err *MergeConflictError) Error() string {
	return fmt.Sprintf("native git merge stopped on conflicts %q: %v", err.Paths, err.Cause)
}

func (err *MergeConflictError) Unwrap() error { return err.Cause }

func IsMergeConflict(err error) bool {
	var conflict *MergeConflictError
	return errors.As(err, &conflict)
}

func Run(ctx context.Context, opts Options) (Report, error) {
	readbackBase := opts.ReadbackBase
	if readbackBase == "" {
		readbackBase = opts.ExpectedParent
	}
	report := Report{Identity: opts.Identity,
		Stage:              Stage,
		Store:              opts.Store,
		DistRoot:           opts.DistRoot,
		ConnectedRoot:      opts.ConnectedRoot,
		ExpectedBranch:     opts.ExpectedBranch,
		ParentCommit:       opts.ExpectedParent,
		ReadbackBase:       readbackBase,
		SourceCommit:       opts.SourceCommit,
		ArtifactRootSHA256: opts.ArtifactRootSHA256,
		RemoteWrite:        false,
		CannotClaim: []string{
			"Local artifact lineage merge does not push GitHub branches",
			"Local artifact lineage merge does not write Shopify themes",
			"Local artifact lineage merge does not publish live themes",
			"Connector readback is not performed",
		},
	}
	returnErr := func(err error) (Report, error) {
		report.Error = err.Error()
		return report, err
	}
	if err := opts.Identity.Validate(); err != nil {
		return returnErr(err)
	}
	if !safepath.IsSafeSegment(opts.Store) {
		return returnErr(fmt.Errorf("--store must be a safe path segment"))
	}
	if strings.TrimSpace(opts.ExpectedBranch) == "" {
		return returnErr(fmt.Errorf("--expected-branch is required"))
	}
	if !fullCommitPattern.MatchString(opts.ExpectedParent) {
		return returnErr(fmt.Errorf("--expected-parent must be a full lowercase Git SHA"))
	}
	if !fullCommitPattern.MatchString(readbackBase) {
		return returnErr(fmt.Errorf("--readback-base must be a full lowercase Git SHA"))
	}
	if !fullCommitPattern.MatchString(opts.SourceCommit) {
		return returnErr(fmt.Errorf("source commit must be a full lowercase Git SHA"))
	}
	if !sha256Pattern.MatchString(opts.ArtifactRootSHA256) {
		return returnErr(fmt.Errorf("artifact root SHA-256 must be a lowercase digest"))
	}
	distRoot, err := filepath.Abs(opts.DistRoot)
	if err != nil {
		return returnErr(err)
	}
	connectedRoot, err := filepath.Abs(opts.ConnectedRoot)
	if err != nil {
		return returnErr(err)
	}
	if strings.TrimSpace(opts.SourceRoot) == "" {
		return returnErr(fmt.Errorf("source root is required"))
	}
	sourceRoot, err := filepath.Abs(opts.SourceRoot)
	if err != nil {
		return returnErr(err)
	}
	inspection, err := overlay.InspectThemeTree(distRoot)
	if err != nil {
		return returnErr(fmt.Errorf("inspect deploy artifact: %w", err))
	}
	if err := validateThemeJSONFiles(inspection.Files); err != nil {
		return returnErr(fmt.Errorf("validate deploy artifact JSON: %w", err))
	}
	if inspection.SHA256 != opts.ArtifactRootSHA256 {
		return returnErr(fmt.Errorf("artifact root changed: evidence=%s actual=%s", opts.ArtifactRootSHA256, inspection.SHA256))
	}
	if err := requireConnectedReady(ctx, connectedRoot, opts.ExpectedBranch, opts.ExpectedParent); err != nil {
		return returnErr(err)
	}
	if _, err := runGitCombined(ctx, connectedRoot, "merge-base", "--is-ancestor", readbackBase, opts.ExpectedParent); err != nil {
		return returnErr(fmt.Errorf("readback base %s is not an ancestor of frozen deploy parent %s: %w", readbackBase, opts.ExpectedParent, err))
	}
	report.CurrentBranch = opts.ExpectedBranch

	previous, found, err := FindLatestDeployMerge(ctx, connectedRoot, opts.Store, opts.ExpectedParent)
	if err != nil {
		return returnErr(err)
	}
	if readbackBase != opts.ExpectedParent {
		remotePrevious, remoteFound, remoteErr := FindLatestDeployMerge(ctx, connectedRoot, opts.Store, readbackBase)
		if remoteErr != nil {
			return returnErr(fmt.Errorf("inspect frozen remote artifact lineage: %w", remoteErr))
		}
		previous, found, err = selectLatestDeployMerge(ctx, connectedRoot, previous, found, remotePrevious, remoteFound)
		if err != nil {
			return returnErr(err)
		}
	}
	if !found {
		return returnErr(fmt.Errorf("artifact lineage is missing; recreate the connected branch from a same-store ref with governed deploy history"))
	}
	policy, err := pathpolicy.New(opts.RemoteOwnedPatterns)
	if err != nil {
		return returnErr(err)
	}
	var receiverFiles []overlay.FrozenFile
	if len(policy.Patterns()) > 0 {
		receiverFiles, _, err = readThemeFilesFromCommit(ctx, connectedRoot, opts.ExpectedParent)
		if err != nil {
			return returnErr(fmt.Errorf("freeze remote-owned receiver paths: %w", err))
		}
	}
	for _, file := range inspection.Files {
		if policy.Match(file.Path) {
			return returnErr(fmt.Errorf("artifact includes remote-owned path %q", file.Path))
		}
	}
	if len(policy.Patterns()) > 0 {
		priorFiles, _, err := readThemeFilesFromCommit(ctx, connectedRoot, previous.Artifact.Commit)
		if err != nil {
			return returnErr(err)
		}
		for _, file := range priorFiles {
			if policy.Match(file.Path) {
				return returnErr(fmt.Errorf("remote-owned policy changed ownership of previously managed path %q; explicit transition review required", file.Path))
			}
		}
	}
	artifactParent := previous.Artifact.Commit
	if previous.Identity != opts.Identity {
		return returnErr(fmt.Errorf("artifact lineage belongs to another project or theme"))
	}
	if previous.Artifact.RootSHA256 == inspection.SHA256 && previous.Artifact.Source == opts.SourceCommit {
		report.Outcome = OutcomeReused
		report.ArtifactCommit = previous.Artifact.Commit
		report.LineageCommit = previous.Commit
		report.DeployCommit = opts.ExpectedParent
		report.ReadbackPaths, err = readbackPaths(ctx, connectedRoot, readbackBase, opts.ExpectedParent, previous)
		if err != nil {
			return returnErr(err)
		}
		return report, nil
	}

	artifactCommit, err := createArtifactCommit(ctx, sourceRoot, connectedRoot, inspection.Files, artifactParent, opts.Store, opts.SourceCommit, inspection.SHA256, opts.Identity)
	if err != nil {
		return returnErr(err)
	}
	report.ArtifactCommit = artifactCommit
	artifact, declared, err := InspectArtifact(ctx, connectedRoot, artifactCommit)
	if err != nil || !declared {
		return returnErr(fmt.Errorf("validate artifact commit: declared=%t err=%v", declared, err))
	}
	if artifact.Parent != artifactParent || artifact.Store != opts.Store || artifact.Source != opts.SourceCommit || artifact.RootSHA256 != inspection.SHA256 {
		return returnErr(fmt.Errorf("artifact metadata does not match the frozen inputs"))
	}
	if err := requireConnectedReady(ctx, connectedRoot, opts.ExpectedBranch, opts.ExpectedParent); err != nil {
		return returnErr(fmt.Errorf("connected root changed before merge: %w", err))
	}

	message := deployMergeMessage(opts.Store, opts.ExpectedBranch, artifactCommit, inspection.SHA256, opts.SourceCommit, opts.Identity)
	mergeArgs := []string{"merge", "--no-ff", "--no-commit", "--no-edit"}
	mergeArgs = append(mergeArgs, "-m", message, artifactCommit)
	report.MergeCommand = append([]string{"git", "--no-replace-objects", "-C", connectedRoot}, mergeArgs...)
	out, mergeErr := runGitCombined(ctx, connectedRoot, mergeArgs...)
	if mergeErr != nil {
		conflicts, conflictErr := conflictPaths(ctx, connectedRoot)
		if conflictErr != nil {
			return returnErr(fmt.Errorf("native git merge failed and conflict inspection failed: merge=%v inspect=%v output=%s", mergeErr, conflictErr, strings.TrimSpace(string(out))))
		}
		report.ConflictPaths = conflicts
		report.ContinueCommand = []string{"git", "--no-replace-objects", "-C", connectedRoot, "merge", "--continue"}
		report.AbortCommand = []string{"git", "--no-replace-objects", "-C", connectedRoot, "merge", "--abort"}
		if len(conflicts) > 0 {
			conflict := &MergeConflictError{Paths: conflicts, Cause: fmt.Errorf("%w: %s", mergeErr, strings.TrimSpace(string(out)))}
			return returnErr(conflict)
		}
		return returnErr(fmt.Errorf("native git merge failed: %w: %s", mergeErr, strings.TrimSpace(string(out))))
	}
	candidateTree, err := gitOutput(ctx, connectedRoot, "write-tree")
	if err != nil {
		return returnErr(fmt.Errorf("freeze native merge candidate tree: %w", err))
	}
	candidateFiles, _, err := readThemeFilesFromCommit(ctx, connectedRoot, candidateTree)
	if err != nil {
		report.ContinueCommand = []string{"git", "--no-replace-objects", "-C", connectedRoot, "merge", "--continue"}
		report.AbortCommand = []string{"git", "--no-replace-objects", "-C", connectedRoot, "merge", "--abort"}
		return returnErr(fmt.Errorf("native git merge produced invalid Shopify theme tree: %w", err))
	}
	if changed := changedRemoteOwnedPaths(receiverFiles, candidateFiles, policy); len(changed) > 0 {
		report.ConflictPaths = changed
		report.AbortCommand = []string{"git", "--no-replace-objects", "-C", connectedRoot, "merge", "--abort"}
		return returnErr(fmt.Errorf("native git merge changed remote-owned paths %q; merge retained for review or abort", changed))
	}
	commitOut, commitErr := runGitCombined(ctx, connectedRoot, "commit", "--no-edit")
	if commitErr != nil {
		report.ContinueCommand = []string{"git", "--no-replace-objects", "-C", connectedRoot, "merge", "--continue"}
		report.AbortCommand = []string{"git", "--no-replace-objects", "-C", connectedRoot, "merge", "--abort"}
		return returnErr(fmt.Errorf("commit validated native git merge: %w: %s", commitErr, strings.TrimSpace(string(commitOut))))
	}

	mergeCommit, err := gitOutput(ctx, connectedRoot, "rev-parse", "HEAD")
	if err != nil {
		return returnErr(fmt.Errorf("resolve deploy merge commit: %w", err))
	}
	parents, err := commitParents(ctx, connectedRoot, mergeCommit)
	if err != nil {
		return returnErr(err)
	}
	if !slices.Equal(parents, []string{opts.ExpectedParent, artifactCommit}) {
		return returnErr(fmt.Errorf("deploy merge parents=%v, want [%s %s]", parents, opts.ExpectedParent, artifactCommit))
	}
	mergeTree, err := gitOutput(ctx, connectedRoot, "rev-parse", mergeCommit+"^{tree}")
	if err != nil {
		return returnErr(err)
	}
	if mergeTree != candidateTree {
		return returnErr(fmt.Errorf("committed merge tree=%s, validated candidate tree=%s", mergeTree, candidateTree))
	}
	validated, declared, err := InspectDeployMerge(ctx, connectedRoot, mergeCommit)
	if err != nil || !declared {
		return returnErr(fmt.Errorf("validate deploy merge: declared=%t err=%v", declared, err))
	}
	if validated.FirstParent != opts.ExpectedParent || validated.Artifact.Commit != artifactCommit || validated.Bootstrap {
		return returnErr(fmt.Errorf("deploy merge metadata does not match the frozen merge inputs"))
	}
	if artifactParent != "" {
		mergeBase, mergeBaseErr := gitOutput(ctx, connectedRoot, "merge-base", artifactParent, artifactCommit)
		err = mergeBaseErr
		if err != nil {
			return returnErr(fmt.Errorf("resolve artifact merge-base: %w", err))
		}
		if mergeBase != artifactParent {
			return returnErr(fmt.Errorf("artifact lineage diverged: merge-base=%s previous=%s", mergeBase, artifactParent))
		}
	}
	report.Outcome = OutcomeMerged
	report.LineageCommit = mergeCommit
	report.DeployCommit = mergeCommit
	report.ReadbackPaths, err = readbackPaths(ctx, connectedRoot, readbackBase, mergeCommit, validated)
	if err != nil {
		return returnErr(err)
	}
	return report, nil
}

func selectLatestDeployMerge(ctx context.Context, root string, local DeployMerge, localFound bool, remote DeployMerge, remoteFound bool) (DeployMerge, bool, error) {
	switch {
	case !localFound && remoteFound:
		return DeployMerge{}, false, fmt.Errorf("remote deploy lineage %s is not reachable on the connected head first-parent chain; recreate the connected checkout from the frozen remote head", remote.Commit)
	case !localFound:
		return DeployMerge{}, false, nil
	case !remoteFound:
		return local, true, nil
	case local.Artifact.Commit == remote.Artifact.Commit:
		return local, true, nil
	}
	mergeBase, err := gitOutput(ctx, root, "merge-base", local.Artifact.Commit, remote.Artifact.Commit)
	if err != nil {
		return DeployMerge{}, false, fmt.Errorf("artifact lineage diverged across native pull: local=%s remote=%s: %w", local.Artifact.Commit, remote.Artifact.Commit, err)
	}
	switch mergeBase {
	case remote.Artifact.Commit:
		return local, true, nil
	case local.Artifact.Commit:
		return DeployMerge{}, false, fmt.Errorf("remote deploy lineage %s with artifact %s is newer but not reachable on the connected head first-parent chain; recreate the connected checkout from the frozen remote head", remote.Commit, remote.Artifact.Commit)
	default:
		return DeployMerge{}, false, fmt.Errorf("artifact lineage diverged across native pull: local=%s remote=%s merge-base=%s", local.Artifact.Commit, remote.Artifact.Commit, mergeBase)
	}
}

func FindLatestDeployMerge(ctx context.Context, root, store, head string) (DeployMerge, bool, error) {
	commits, err := gitOutput(ctx, root, "log", "--first-parent", "--fixed-strings", "--grep=Composer-Deploy-Lineage-", "--format=%H", head)
	if err != nil {
		return DeployMerge{}, false, err
	}
	inspector := NewInspector(root)
	for _, commit := range strings.Fields(commits) {
		lineage, declared, err := inspector.InspectDeployMerge(ctx, commit)
		if err != nil {
			return DeployMerge{}, false, fmt.Errorf("inspect deploy lineage commit %s: %w", commit, err)
		}
		if !declared {
			continue
		}
		if lineage.Store != store {
			return DeployMerge{}, false, fmt.Errorf("latest governed deploy lineage belongs to store=%s branch=%s, want store=%s", lineage.Store, lineage.Branch, store)
		}
		return lineage, true, nil
	}
	return DeployMerge{}, false, nil
}

func InspectDeployMerge(ctx context.Context, root, commit string) (DeployMerge, bool, error) {
	return NewInspector(root).InspectDeployMerge(ctx, commit)
}

func (inspector *Inspector) InspectDeployMerge(ctx context.Context, commit string) (DeployMerge, bool, error) {
	root := inspector.root
	message, err := gitOutputRaw(ctx, root, "show", "-s", "--format=%B", commit)
	if err != nil {
		return DeployMerge{}, false, err
	}
	trailers, declared, err := parseNamespacedTrailers(ctx, root, message, "Composer-Deploy-Lineage-", map[string]bool{
		"Composer-Deploy-Lineage-Project": true, "Composer-Deploy-Lineage-Theme": true, "Composer-Deploy-Lineage-Theme-Root": true,
		"Composer-Deploy-Lineage-Version":              true,
		"Composer-Deploy-Lineage-Store":                true,
		"Composer-Deploy-Lineage-Branch":               true,
		"Composer-Deploy-Lineage-Artifact":             true,
		"Composer-Deploy-Lineage-Artifact-Root-SHA256": true,
		"Composer-Deploy-Lineage-Source":               true,
		"Composer-Deploy-Lineage-Bootstrap":            true,
	})
	if err != nil || !declared {
		return DeployMerge{}, declared, err
	}
	if trailers["Composer-Deploy-Lineage-Version"] != Version {
		return DeployMerge{}, true, fmt.Errorf("unsupported deploy lineage version %q", trailers["Composer-Deploy-Lineage-Version"])
	}
	parents, err := commitParents(ctx, root, commit)
	if err != nil {
		return DeployMerge{}, true, err
	}
	if len(parents) != 2 {
		return DeployMerge{}, true, fmt.Errorf("governed deploy merge must have exactly two parents, got %v", parents)
	}
	artifactSHA := trailers["Composer-Deploy-Lineage-Artifact"]
	if !fullCommitPattern.MatchString(artifactSHA) || parents[1] != artifactSHA {
		return DeployMerge{}, true, fmt.Errorf("deploy lineage artifact %q does not match second parent %q", artifactSHA, parents[1])
	}
	artifact, artifactDeclared, err := inspector.InspectArtifact(ctx, artifactSHA)
	if err != nil || !artifactDeclared {
		return DeployMerge{}, true, fmt.Errorf("inspect deploy artifact parent: declared=%t err=%v", artifactDeclared, err)
	}
	identity, err := parseIdentity("Composer-Deploy-Lineage-", trailers)
	if err != nil {
		return DeployMerge{}, true, err
	}
	if identity != artifact.Identity {
		return DeployMerge{}, true, fmt.Errorf("deploy identity differs from artifact identity")
	}
	store := trailers["Composer-Deploy-Lineage-Store"]
	branch := trailers["Composer-Deploy-Lineage-Branch"]
	source := trailers["Composer-Deploy-Lineage-Source"]
	rootSHA := trailers["Composer-Deploy-Lineage-Artifact-Root-SHA256"]
	if !safepath.IsSafeSegment(store) || strings.TrimSpace(branch) == "" || !fullCommitPattern.MatchString(source) || !sha256Pattern.MatchString(rootSHA) {
		return DeployMerge{}, true, fmt.Errorf("deploy lineage metadata is invalid")
	}
	if artifact.Store != store || artifact.Source != source || artifact.RootSHA256 != rootSHA {
		return DeployMerge{}, true, fmt.Errorf("deploy merge metadata does not match artifact parent")
	}
	bootstrapRaw := trailers["Composer-Deploy-Lineage-Bootstrap"]
	if bootstrapRaw != "true" && bootstrapRaw != "false" {
		return DeployMerge{}, true, fmt.Errorf("deploy bootstrap marker must be true or false")
	}
	if _, _, err := readThemeFilesFromCommit(ctx, root, commit); err != nil {
		return DeployMerge{}, true, fmt.Errorf("validate deploy merge theme tree: %w", err)
	}
	return DeployMerge{
		Identity: identity, Commit: commit, FirstParent: parents[0], Artifact: artifact, Store: store, Branch: branch,
		Source: source, Bootstrap: bootstrapRaw == "true",
	}, true, nil
}

func InspectArtifact(ctx context.Context, root, commit string) (Artifact, bool, error) {
	return NewInspector(root).InspectArtifact(ctx, commit)
}

func (inspector *Inspector) InspectArtifact(ctx context.Context, commit string) (artifact Artifact, declared bool, err error) {
	if cached, ok := inspector.artifacts[commit]; ok {
		return cached.artifact, cached.declared, cached.err
	}
	inspector.uncachedArtifactInspections++
	defer func() {
		inspector.artifacts[commit] = artifactInspection{artifact: artifact, declared: declared, err: err}
	}()
	root := inspector.root
	message, err := gitOutputRaw(ctx, root, "show", "-s", "--format=%B", commit)
	if err != nil {
		return Artifact{}, false, err
	}
	trailers, declared, err := parseNamespacedTrailers(ctx, root, message, "Composer-Artifact-", map[string]bool{
		"Composer-Artifact-Project": true, "Composer-Artifact-Theme": true, "Composer-Artifact-Theme-Root": true,
		"Composer-Artifact-Lineage-Version": true,
		"Composer-Artifact-Store":           true,
		"Composer-Artifact-Source":          true,
		"Composer-Artifact-Root-SHA256":     true,
	})
	if err != nil || !declared {
		return Artifact{}, declared, err
	}
	if trailers["Composer-Artifact-Lineage-Version"] != Version {
		return Artifact{}, true, fmt.Errorf("unsupported artifact lineage version %q", trailers["Composer-Artifact-Lineage-Version"])
	}
	identity, err := parseIdentity("Composer-Artifact-", trailers)
	if err != nil {
		return Artifact{}, true, err
	}
	store := trailers["Composer-Artifact-Store"]
	source := trailers["Composer-Artifact-Source"]
	wantRoot := trailers["Composer-Artifact-Root-SHA256"]
	if !safepath.IsSafeSegment(store) || !fullCommitPattern.MatchString(source) || !sha256Pattern.MatchString(wantRoot) {
		return Artifact{}, true, fmt.Errorf("artifact metadata is invalid")
	}
	parents, err := commitParents(ctx, root, commit)
	if err != nil {
		return Artifact{}, true, err
	}
	if len(parents) > 1 {
		return Artifact{}, true, fmt.Errorf("artifact commit must have zero or one parent, got %v", parents)
	}
	parent := ""
	if len(parents) == 1 {
		parent = parents[0]
		previous, previousDeclared, err := inspector.InspectArtifact(ctx, parent)
		if err != nil || !previousDeclared {
			return Artifact{}, true, fmt.Errorf("artifact parent is not a governed artifact: declared=%t err=%v", previousDeclared, err)
		}
		if previous.Identity != identity {
			return Artifact{}, true, fmt.Errorf("artifact parent belongs to another project or theme")
		}
		if previous.Store != store {
			return Artifact{}, true, fmt.Errorf("artifact parent store=%s, want %s", previous.Store, store)
		}
	}
	files, tree, err := readThemeFilesFromCommit(ctx, root, commit)
	if err != nil {
		return Artifact{}, true, err
	}
	actualRoot, err := overlay.HashThemeFiles(files)
	if err != nil {
		return Artifact{}, true, err
	}
	if actualRoot != wantRoot {
		return Artifact{}, true, fmt.Errorf("artifact root hash=%s, trailer=%s", actualRoot, wantRoot)
	}
	return Artifact{Identity: identity, Commit: commit, Parent: parent, Tree: tree, Store: store, Source: source, RootSHA256: wantRoot}, true, nil
}

func createArtifactCommit(ctx context.Context, sourceRoot, root string, files []overlay.FrozenFile, parent, store, source, rootSHA string, identity Identity) (string, error) {
	indexFile, err := os.CreateTemp("", "shopify-theme-artifact-index-")
	if err != nil {
		return "", err
	}
	indexPath := indexFile.Name()
	if err := indexFile.Close(); err != nil {
		return "", err
	}
	if err := os.Remove(indexPath); err != nil {
		return "", err
	}
	defer os.Remove(indexPath)

	if _, err := runGitPrivateIndex(ctx, root, indexPath, nil, "read-tree", "--empty"); err != nil {
		return "", fmt.Errorf("initialize artifact index: %w", err)
	}
	for _, file := range files {
		blob, err := runGitPrivateIndex(ctx, root, indexPath, file.Bytes, "hash-object", "-w", "--stdin")
		if err != nil {
			return "", fmt.Errorf("hash artifact path %s: %w", file.Path, err)
		}
		cacheInfo := fmt.Sprintf("%s,%s,%s", file.Mode, strings.TrimSpace(string(blob)), file.Path)
		if _, err := runGitPrivateIndex(ctx, root, indexPath, nil, "update-index", "--add", "--cacheinfo", cacheInfo); err != nil {
			return "", fmt.Errorf("index artifact path %s: %w", file.Path, err)
		}
	}
	treeBody, err := runGitPrivateIndex(ctx, root, indexPath, nil, "write-tree")
	if err != nil {
		return "", fmt.Errorf("write artifact tree: %w", err)
	}
	args := []string{"commit-tree", strings.TrimSpace(string(treeBody))}
	if parent != "" {
		args = append(args, "-p", parent)
	}
	sourceEpoch, err := gitOutput(ctx, sourceRoot, "show", "-s", "--format=%ct", source)
	if err != nil {
		return "", fmt.Errorf("resolve artifact source timestamp: %w", err)
	}
	if !regexp.MustCompile(`^[0-9]+$`).MatchString(sourceEpoch) {
		return "", fmt.Errorf("artifact source timestamp is invalid: %q", sourceEpoch)
	}
	artifactDate := "@" + sourceEpoch + " +0000"
	author, err := gitOutput(ctx, sourceRoot, "show", "-s", "--format=%an%x00%ae", source)
	if err != nil {
		return "", err
	}
	authorName, authorEmail, ok := strings.Cut(author, "\x00")
	if !ok || strings.TrimSpace(authorName) == "" || strings.TrimSpace(authorEmail) == "" {
		return "", fmt.Errorf("source author identity is missing")
	}
	commitEnv := environmentWithArtifactIdentity(os.Environ(), artifactDate, authorName, authorEmail)
	commitBody, err := runGitEnv(ctx, root, commitEnv, []byte(artifactMessage(store, source, rootSHA, identity)), args...)
	if err != nil {
		return "", fmt.Errorf("create artifact commit: %w", err)
	}
	commit := strings.TrimSpace(string(commitBody))
	if !fullCommitPattern.MatchString(commit) {
		return "", fmt.Errorf("git commit-tree returned invalid artifact commit %q", commit)
	}
	return commit, nil
}

func environmentWithArtifactIdentity(base []string, date, authorName, authorEmail string) []string {
	overrides := map[string]string{
		"GIT_AUTHOR_NAME":     authorName,
		"GIT_AUTHOR_EMAIL":    authorEmail,
		"GIT_AUTHOR_DATE":     date,
		"GIT_COMMITTER_NAME":  authorName,
		"GIT_COMMITTER_EMAIL": authorEmail,
		"GIT_COMMITTER_DATE":  date,
	}
	env := make([]string, 0, len(base)+len(overrides))
	for _, entry := range base {
		key, _, found := strings.Cut(entry, "=")
		if found {
			if _, replaced := overrides[key]; replaced {
				continue
			}
		}
		env = append(env, entry)
	}
	keys := make([]string, 0, len(overrides))
	for key := range overrides {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	for _, key := range keys {
		env = append(env, key+"="+overrides[key])
	}
	return env
}

// ReadThemeFilesFromCommit freezes exact regular blobs and modes from an immutable
// commit, independent of Git export attributes. The second result is its tree ID.
func ReadThemeFilesFromCommit(ctx context.Context, root, commit string) ([]overlay.FrozenFile, string, error) {
	if !fullCommitPattern.MatchString(commit) {
		return nil, "", fmt.Errorf("theme tree requires a frozen full commit SHA")
	}
	return readThemeFilesFromCommit(ctx, root, commit)
}

func changedRemoteOwnedPaths(before, after []overlay.FrozenFile, policy pathpolicy.Policy) []string {
	previous := map[string]overlay.FrozenFile{}
	for _, file := range before {
		if policy.Match(file.Path) {
			previous[file.Path] = file
		}
	}
	changed := []string{}
	for _, file := range after {
		if !policy.Match(file.Path) {
			continue
		}
		old, found := previous[file.Path]
		if !found || old.Mode != file.Mode || !bytes.Equal(old.Bytes, file.Bytes) {
			changed = append(changed, file.Path)
		}
		delete(previous, file.Path)
	}
	for path := range previous {
		changed = append(changed, path)
	}
	sort.Strings(changed)
	return changed
}

func readThemeFilesFromCommit(ctx context.Context, root, commit string) ([]overlay.FrozenFile, string, error) {
	out, err := gitOutputRaw(ctx, root, "ls-tree", "-r", "-z", "--full-tree", commit)
	if err != nil {
		return nil, "", err
	}
	files := make([]overlay.FrozenFile, 0)
	objectIDs := make([]string, 0)
	for _, entry := range bytes.Split(out, []byte{0}) {
		if len(entry) == 0 {
			continue
		}
		metadata, pathBody, found := bytes.Cut(entry, []byte{'\t'})
		fields := strings.Fields(string(metadata))
		themePath := string(pathBody)
		if !found || len(fields) != 3 || fields[1] != "blob" || (fields[0] != overlay.GitFileModeRegular && fields[0] != overlay.GitFileModeExecutable) {
			return nil, "", fmt.Errorf("commit %s contains a non-regular theme entry %q", commit, entry)
		}
		clean := path.Clean(themePath)
		segments := strings.Split(clean, "/")
		if clean != themePath || len(segments) < 2 || !themefs.IsAllowedRootDir(segments[0]) {
			return nil, "", fmt.Errorf("commit %s contains unsupported theme path %q", commit, themePath)
		}
		files = append(files, overlay.FrozenFile{Path: themePath, Mode: fields[0]})
		objectIDs = append(objectIDs, fields[2])
	}
	if len(files) == 0 {
		return nil, "", fmt.Errorf("commit %s has an empty theme tree", commit)
	}
	out, err = runGitEnv(ctx, root, os.Environ(), []byte(strings.Join(objectIDs, "\n")+"\n"), "cat-file", "--batch")
	if err != nil {
		return nil, "", err
	}
	for i, objectID := range objectIDs {
		header, remaining, found := bytes.Cut(out, []byte{'\n'})
		fields := strings.Fields(string(header))
		if !found || len(fields) != 3 || fields[0] != objectID || fields[1] != "blob" {
			return nil, "", fmt.Errorf("commit %s: invalid cat-file header for blob %s", commit, objectID)
		}
		size, err := strconv.Atoi(fields[2])
		if err != nil || size < 0 || size >= len(remaining) || remaining[size] != '\n' {
			return nil, "", fmt.Errorf("commit %s: invalid cat-file body for blob %s", commit, objectID)
		}
		files[i].Bytes = bytes.Clone(remaining[:size])
		out = remaining[size+1:]
	}
	if len(out) != 0 {
		return nil, "", fmt.Errorf("commit %s: unexpected trailing cat-file output", commit)
	}
	sort.Slice(files, func(i, j int) bool { return files[i].Path < files[j].Path })
	if err := validateThemeJSONFiles(files); err != nil {
		return nil, "", fmt.Errorf("commit %s: %w", commit, err)
	}
	tree, err := gitOutput(ctx, root, "rev-parse", commit+"^{tree}")
	if err != nil {
		return nil, "", err
	}
	return files, tree, nil
}

func validateThemeJSONFiles(files []overlay.FrozenFile) error {
	for _, file := range files {
		if !strings.EqualFold(path.Ext(file.Path), ".json") {
			continue
		}
		if err := shopifyjson.Validate(file.Bytes); err != nil {
			return fmt.Errorf("validate %s: %w", file.Path, err)
		}
	}
	return nil
}

func requireConnectedReady(ctx context.Context, root, branch, parent string) error {
	inside, err := gitOutput(ctx, root, "rev-parse", "--is-inside-work-tree")
	if err != nil || inside != "true" {
		return fmt.Errorf("connected root is not a Git worktree")
	}
	current, err := gitOutput(ctx, root, "branch", "--show-current")
	if err != nil {
		return err
	}
	if current != branch {
		return fmt.Errorf("connected root is on branch %q, want %q", current, branch)
	}
	head, err := gitOutput(ctx, root, "rev-parse", "HEAD")
	if err != nil {
		return err
	}
	if head != parent {
		return fmt.Errorf("connected HEAD=%s, want frozen parent=%s", head, parent)
	}
	status, err := gitOutput(ctx, root, "status", "--porcelain", "--untracked-files=all")
	if err != nil {
		return err
	}
	if status != "" {
		return fmt.Errorf("connected worktree must be clean: %s", status)
	}
	if _, err := gitOutput(ctx, root, "rev-parse", "-q", "--verify", "MERGE_HEAD"); err == nil {
		return fmt.Errorf("connected worktree already has an in-progress merge")
	}
	if _, _, err := readThemeFilesFromCommit(ctx, root, parent); err != nil {
		return fmt.Errorf("validate connected parent theme tree: %w", err)
	}
	return nil
}

func parseNamespacedTrailers(ctx context.Context, root string, message []byte, namespace string, known map[string]bool) (map[string]string, bool, error) {
	out, err := runGitEnv(ctx, root, os.Environ(), message, "interpret-trailers", "--parse")
	if err != nil {
		return nil, false, err
	}
	values := map[string]string{}
	declared := false
	for _, raw := range strings.Split(strings.TrimSpace(string(out)), "\n") {
		if raw == "" {
			continue
		}
		key, value, found := strings.Cut(raw, ":")
		key = strings.TrimSpace(key)
		value = strings.TrimSpace(value)
		if !found || !strings.HasPrefix(key, namespace) {
			continue
		}
		declared = true
		if !known[key] {
			return nil, true, fmt.Errorf("unknown lineage trailer %s", key)
		}
		if _, duplicate := values[key]; duplicate {
			return nil, true, fmt.Errorf("duplicate lineage trailer %s", key)
		}
		values[key] = value
	}
	if !declared {
		return values, false, nil
	}
	for key := range known {
		if values[key] == "" {
			return nil, true, fmt.Errorf("missing lineage trailer %s", key)
		}
	}
	return values, true, nil
}

func artifactMessage(store, source, rootSHA string, identity Identity) string {
	return fmt.Sprintf("build(artifact): materialize %s theme\n\nComposer-Artifact-Lineage-Version: %s\nComposer-Artifact-Store: %s\nComposer-Artifact-Source: %s\nComposer-Artifact-Root-SHA256: %s\n", store, Version, store, source, rootSHA) + identityTrailers("Composer-Artifact-", identity)
}

func deployMergeMessage(store, branch, artifact, rootSHA, source string, identity Identity) string {
	return fmt.Sprintf("chore(deploy): merge %s artifact lineage\n\nComposer-Deploy-Lineage-Version: %s\nComposer-Deploy-Lineage-Store: %s\nComposer-Deploy-Lineage-Branch: %s\nComposer-Deploy-Lineage-Artifact: %s\nComposer-Deploy-Lineage-Artifact-Root-SHA256: %s\nComposer-Deploy-Lineage-Source: %s\nComposer-Deploy-Lineage-Bootstrap: false\n", store, Version, store, branch, artifact, rootSHA, source) + identityTrailers("Composer-Deploy-Lineage-", identity)
}

func commitParents(ctx context.Context, root, commit string) ([]string, error) {
	out, err := gitOutput(ctx, root, "show", "-s", "--format=%P", commit)
	if err != nil {
		return nil, err
	}
	parents := strings.Fields(out)
	for _, parent := range parents {
		if !fullCommitPattern.MatchString(parent) {
			return nil, fmt.Errorf("commit %s has invalid parents %q", commit, out)
		}
	}
	return parents, nil
}

func conflictPaths(ctx context.Context, root string) ([]string, error) {
	out, err := gitOutputRaw(ctx, root, "diff", "--name-only", "--diff-filter=U", "-z")
	if err != nil {
		return nil, err
	}
	paths := splitNULPaths(out)
	sort.Strings(paths)
	return paths, nil
}

func readbackPaths(ctx context.Context, root, readbackBase, deployCommit string, lineage DeployMerge) ([]string, error) {
	pairs := [][2]string{{readbackBase, deployCommit}, {lineage.FirstParent, lineage.Commit}}
	if lineage.Artifact.Parent != "" {
		pairs = append(pairs, [2]string{lineage.Artifact.Parent, lineage.Artifact.Commit})
	}
	unique := map[string]struct{}{}
	for _, pair := range pairs {
		if pair[0] == "" || pair[1] == "" || pair[0] == pair[1] {
			continue
		}
		paths, err := changedPathsBetween(ctx, root, pair[0], pair[1])
		if err != nil {
			return nil, err
		}
		for _, changedPath := range paths {
			unique[changedPath] = struct{}{}
		}
	}
	paths := make([]string, 0, len(unique))
	for changedPath := range unique {
		paths = append(paths, changedPath)
	}
	if len(paths) == 0 {
		files, _, err := readThemeFilesFromCommit(ctx, root, deployCommit)
		if err != nil {
			return nil, err
		}
		if len(files) == 0 {
			return nil, fmt.Errorf("deploy commit %s has no stable theme path for readback", deployCommit)
		}
		selected := files[0].Path
		for _, file := range files {
			if file.Path == "layout/theme.liquid" {
				selected = file.Path
				break
			}
		}
		paths = []string{selected}
	}
	sort.Strings(paths)
	return paths, nil
}

func changedPathsBetween(ctx context.Context, root, from, to string) ([]string, error) {
	out, err := gitOutputRaw(ctx, root, "diff", "--no-renames", "--name-only", "-z", from, to, "--")
	if err != nil {
		return nil, err
	}
	paths := splitNULPaths(out)
	sort.Strings(paths)
	return paths, nil
}

func splitNULPaths(out []byte) []string {
	paths := make([]string, 0)
	for _, part := range bytes.Split(out, []byte{0}) {
		if len(part) > 0 {
			paths = append(paths, filepath.ToSlash(string(part)))
		}
	}
	return paths
}

func gitOutput(ctx context.Context, root string, args ...string) (string, error) {
	out, err := gitOutputRaw(ctx, root, args...)
	return strings.TrimSpace(string(out)), err
}

func gitOutputRaw(ctx context.Context, root string, args ...string) ([]byte, error) {
	return runGitEnv(ctx, root, os.Environ(), nil, args...)
}

func runGitCombined(ctx context.Context, root string, args ...string) ([]byte, error) {
	command := themeenv.GitCommandContext(ctx, append([]string{"--no-replace-objects", "-C", root}, args...)...)
	command.Env = append(command.Env, "GIT_MERGE_AUTOEDIT=no", "GIT_EDITOR=true", "GIT_SEQUENCE_EDITOR=true")
	return command.CombinedOutput()
}

func runGitPrivateIndex(ctx context.Context, root, indexPath string, stdin []byte, args ...string) ([]byte, error) {
	command := themeenv.GitCommandContext(ctx, "-C", root)
	command.Args = append(command.Args, args...)
	command.Env = append(command.Env, "GIT_INDEX_FILE="+indexPath)
	if stdin != nil {
		command.Stdin = bytes.NewReader(stdin)
	}
	return collectGitOutput(command, args)
}

func runGitEnv(ctx context.Context, root string, env []string, stdin []byte, args ...string) ([]byte, error) {
	command := themeenv.GitCommandContext(ctx, append([]string{"--no-replace-objects", "-C", root}, args...)...)
	command.Env = themeenv.GitEnvironment(env)
	if stdin != nil {
		command.Stdin = bytes.NewReader(stdin)
	}
	return collectGitOutput(command, args)
}

func collectGitOutput(command *exec.Cmd, args []string) ([]byte, error) {
	out, err := command.Output()
	if err != nil {
		var exitErr *exec.ExitError
		if errors.As(err, &exitErr) {
			return out, fmt.Errorf("git %s: %w: %s", strings.Join(args, " "), err, strings.TrimSpace(string(exitErr.Stderr)))
		}
		return out, err
	}
	return out, nil
}
