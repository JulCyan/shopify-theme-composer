package runartifact

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"path"
	"path/filepath"
	"sort"
	"strings"
	"time"
	"unicode"
	"unicode/utf8"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themeenv"
)

const BasePath = ".composer"
const ManifestName = "run-manifest.json"

var allowedCapabilities = map[string]struct{}{
	"deploy": {}, "deploy-plan": {}, "deploy-lineage": {},
	"push": {}, "backfill-plan": {}, "dev-json-backfill": {},
	"pull": {},
}

type Status string

const (
	StatusPlanned   Status = "planned"
	StatusExecuting Status = "executing"
	StatusSucceeded Status = "succeeded"
	StatusBlocked   Status = "blocked"
	StatusFailed    Status = "failed"
)

type Role string

const (
	RoleInput           Role = "input"
	RoleReport          Role = "report"
	RoleEvaluation      Role = "evaluation"
	RoleSnapshot        Role = "snapshot"
	RoleReadback        Role = "readback"
	RoleDiagnostic      Role = "diagnostic"
	RoleRecoveryJournal Role = "recovery-journal"
)

type EvidenceEligibility string

const (
	EligibilityFeatureEvidence EvidenceEligibility = "feature-evidence"
	EligibilityRuntimeOnly     EvidenceEligibility = "runtime-only"
	EligibilityProhibited      EvidenceEligibility = "prohibited"
)

type Sensitivity string

const (
	SensitivityPassed  Sensitivity = "passed"
	SensitivityBlocked Sensitivity = "blocked"
)

type Artifact struct {
	Path                string              `json:"path"`
	Role                Role                `json:"role"`
	SHA256              string              `json:"sha256"`
	SizeBytes           int64               `json:"size_bytes"`
	EvidenceEligibility EvidenceEligibility `json:"evidence_eligibility"`
	Sensitivity         Sensitivity         `json:"sensitivity"`
	ContentType         string              `json:"content_type"`
}

type Manifest struct {
	ProjectIdentity     string     `json:"project_identity"`
	ThemeKey            string     `json:"theme_key"`
	ThemeRoot           string     `json:"theme_root"`
	LocalIdentity       string     `json:"local_identity"`
	SchemaVersion       int        `json:"schema_version"`
	RunID               string     `json:"run_id"`
	Capability          string     `json:"capability"`
	Store               string     `json:"store"`
	SourceCommit        string     `json:"source_commit"`
	SourceWorktreeDirty bool       `json:"source_worktree_dirty"`
	SourceDetached      bool       `json:"source_detached"`
	CreatedAt           time.Time  `json:"created_at"`
	CompletedAt         *time.Time `json:"completed_at"`
	Status              Status     `json:"status"`
	RemoteWrite         bool       `json:"remote_write"`
	Artifacts           []Artifact `json:"artifacts"`
	CannotClaim         []string   `json:"cannot_claim"`
	Error               *string    `json:"error"`
}

type Options struct {
	Root                string
	Capability          string
	StoreID             string
	RunID               string
	SourceCommit        string
	SourceWorktreeDirty bool
	SourceDetached      bool
	RemoteWrite         bool
	Now                 func() time.Time
}

type SourceState struct {
	Commit        string
	WorktreeDirty bool
	Detached      bool
}

type ArtifactOptions struct {
	Role                Role
	EvidenceEligibility EvidenceEligibility
	Sensitivity         Sensitivity
	ContentType         string
}

type Run struct {
	Root         string
	Capability   string
	StoreID      string
	RunID        string
	Path         string
	RelativePath string
	ManifestPath string
	Manifest     Manifest
	now          func() time.Time
}

func New(opts Options) (*Run, error) {
	rootAbs, capability, storeID, runID, path, relative, now, err := resolveIdentity(opts)
	if err != nil {
		return nil, err
	}
	autoRunID := strings.TrimSpace(opts.RunID) == ""
	baseRunID := runID
	sourceCommit := strings.TrimSpace(opts.SourceCommit)
	if sourceCommit == "" {
		source, inspectErr := InspectSource(rootAbs)
		if inspectErr != nil {
			return nil, inspectErr
		}
		sourceCommit = source.Commit
		opts.SourceWorktreeDirty = source.WorktreeDirty
		opts.SourceDetached = source.Detached
	}
	if !isHex(sourceCommit, 40) {
		return nil, fmt.Errorf("source commit must be a full 40-character lowercase Git SHA")
	}
	parent := filepath.Dir(path)
	if err := safepath.RejectSymlinksBelow(rootAbs, parent, "runtime run parent"); err != nil {
		return nil, err
	}
	if err := os.MkdirAll(parent, 0o755); err != nil {
		return nil, err
	}
	if err := safepath.RejectSymlinksBelow(rootAbs, parent, "runtime run parent"); err != nil {
		return nil, err
	}
	for attempt := 0; ; attempt++ {
		if attempt > 0 {
			runID = fmt.Sprintf("%s-%d", baseRunID, attempt)
			relative = filepath.ToSlash(filepath.Join(BasePath, capability, storeID, runID))
			path = filepath.Join(rootAbs, filepath.FromSlash(relative))
		}
		err = os.Mkdir(path, 0o755)
		if err == nil {
			break
		}
		if !os.IsExist(err) {
			return nil, err
		}
		if !autoRunID {
			return nil, fmt.Errorf("runtime run id collision: %s", relative)
		}
	}
	cfg, err := project.LoadView(rootAbs)
	if err != nil {
		return nil, err
	}
	created := now().UTC()
	run := &Run{
		Root: rootAbs, Capability: capability, StoreID: storeID, RunID: runID,
		Path: path, RelativePath: relative, ManifestPath: filepath.Join(path, ManifestName), now: now,
		Manifest: Manifest{
			SchemaVersion: 2, ProjectIdentity: cfg.Project.Config.Project, ThemeKey: cfg.Context.ThemeKey, ThemeRoot: cfg.Context.RelativeRoot(), LocalIdentity: cfg.Context.Identity(), RunID: runID, Capability: capability, Store: storeID,
			SourceCommit: sourceCommit, SourceWorktreeDirty: opts.SourceWorktreeDirty,
			SourceDetached: opts.SourceDetached, CreatedAt: created, Status: StatusPlanned,
			RemoteWrite: opts.RemoteWrite, Artifacts: []Artifact{}, CannotClaim: []string{},
		},
	}
	if err := run.writeManifest(); err != nil {
		_ = os.RemoveAll(path)
		return nil, err
	}
	return run, nil
}

func Load(root, capability, storeID, runID string) (*Run, error) {
	opts := Options{Root: root, Capability: capability, StoreID: storeID, RunID: runID, SourceCommit: strings.Repeat("0", 40)}
	rootAbs, capability, storeID, runID, path, relative, now, err := resolveIdentity(opts)
	if err != nil {
		return nil, err
	}
	manifestPath := filepath.Join(path, ManifestName)
	if err := safepath.RejectSymlinksBelow(rootAbs, manifestPath, "runtime manifest"); err != nil {
		return nil, err
	}
	body, err := os.ReadFile(manifestPath)
	if err != nil {
		return nil, err
	}
	var manifest Manifest
	if err := json.Unmarshal(body, &manifest); err != nil {
		return nil, fmt.Errorf("parse runtime manifest: %w", err)
	}
	cfg, err := project.LoadView(rootAbs)
	if err != nil {
		return nil, err
	}
	if manifest.ProjectIdentity != cfg.Project.Config.Project || manifest.ThemeKey != cfg.Context.ThemeKey || manifest.ThemeRoot != cfg.Context.RelativeRoot() || manifest.LocalIdentity != cfg.Context.Identity() {
		return nil, fmt.Errorf("runtime manifest belongs to a different project or theme")
	}
	if manifest.SchemaVersion != 2 || manifest.Capability != capability || manifest.Store != storeID || manifest.RunID != runID {
		return nil, fmt.Errorf("runtime manifest identity does not match requested capability/store/run-id")
	}
	return &Run{Root: rootAbs, Capability: capability, StoreID: storeID, RunID: runID, Path: path, RelativePath: relative, ManifestPath: manifestPath, Manifest: manifest, now: now}, nil
}

func (run *Run) WriteArtifact(relative string, opts ArtifactOptions, body []byte) (Artifact, error) {
	if isTerminal(run.Manifest.Status) {
		return Artifact{}, fmt.Errorf("runtime run %s is terminal", run.RelativePath)
	}
	relative, target, err := run.artifactTarget(relative)
	if err != nil {
		return Artifact{}, err
	}
	if err := validateArtifactOptions(opts); err != nil {
		return Artifact{}, err
	}
	for _, existing := range run.Manifest.Artifacts {
		if existing.Path == relative {
			return Artifact{}, fmt.Errorf("runtime artifact collision: %s", relative)
		}
	}
	if _, err := os.Lstat(target); err == nil {
		return Artifact{}, fmt.Errorf("runtime artifact collision: %s", relative)
	} else if !os.IsNotExist(err) {
		return Artifact{}, err
	}
	if err := os.MkdirAll(filepath.Dir(target), 0o755); err != nil {
		return Artifact{}, err
	}
	if err := safepath.RejectSymlinksBelow(run.Path, filepath.Dir(target), "runtime artifact parent"); err != nil {
		return Artifact{}, err
	}
	if err := atomicWrite(target, body); err != nil {
		return Artifact{}, err
	}
	sum := sha256.Sum256(body)
	artifact := Artifact{Path: relative, Role: opts.Role, SHA256: hex.EncodeToString(sum[:]), SizeBytes: int64(len(body)), EvidenceEligibility: opts.EvidenceEligibility, Sensitivity: opts.Sensitivity, ContentType: opts.ContentType}
	run.Manifest.Artifacts = append(run.Manifest.Artifacts, artifact)
	sort.Slice(run.Manifest.Artifacts, func(i, j int) bool { return run.Manifest.Artifacts[i].Path < run.Manifest.Artifacts[j].Path })
	if run.Manifest.Status == StatusPlanned {
		run.Manifest.Status = StatusExecuting
	}
	if err := run.writeManifest(); err != nil {
		return Artifact{}, err
	}
	return artifact, nil
}

func (run *Run) RegisterArtifact(relative string, opts ArtifactOptions) (Artifact, error) {
	if isTerminal(run.Manifest.Status) {
		return Artifact{}, fmt.Errorf("runtime run %s is terminal", run.RelativePath)
	}
	relative, target, err := run.artifactTarget(relative)
	if err != nil {
		return Artifact{}, err
	}
	if err := validateArtifactOptions(opts); err != nil {
		return Artifact{}, err
	}
	for _, existing := range run.Manifest.Artifacts {
		if existing.Path == relative {
			return Artifact{}, fmt.Errorf("runtime artifact collision: %s", relative)
		}
	}
	body, err := os.ReadFile(target)
	if err != nil {
		return Artifact{}, err
	}
	sum := sha256.Sum256(body)
	artifact := Artifact{Path: relative, Role: opts.Role, SHA256: hex.EncodeToString(sum[:]), SizeBytes: int64(len(body)), EvidenceEligibility: opts.EvidenceEligibility, Sensitivity: opts.Sensitivity, ContentType: opts.ContentType}
	run.Manifest.Artifacts = append(run.Manifest.Artifacts, artifact)
	sort.Slice(run.Manifest.Artifacts, func(i, j int) bool { return run.Manifest.Artifacts[i].Path < run.Manifest.Artifacts[j].Path })
	if run.Manifest.Status == StatusPlanned {
		run.Manifest.Status = StatusExecuting
	}
	if err := run.writeManifest(); err != nil {
		return Artifact{}, err
	}
	return artifact, nil
}

func (run *Run) Finish(status Status, cannotClaim []string, errorText string) error {
	if isTerminal(run.Manifest.Status) {
		return fmt.Errorf("runtime run %s is already terminal", run.RelativePath)
	}
	if status != StatusSucceeded && status != StatusBlocked && status != StatusFailed {
		return fmt.Errorf("finish status must be succeeded, blocked, or failed")
	}
	errorText = strings.TrimSpace(errorText)
	if status == StatusSucceeded && errorText != "" {
		return fmt.Errorf("succeeded runtime run cannot contain an error")
	}
	if (status == StatusBlocked || status == StatusFailed) && errorText == "" {
		return fmt.Errorf("blocked/failed runtime run requires an error")
	}
	completed := run.now().UTC()
	run.Manifest.CompletedAt = &completed
	run.Manifest.Status = status
	run.Manifest.CannotClaim = uniqueStrings(cannotClaim)
	if errorText == "" {
		run.Manifest.Error = nil
	} else {
		run.Manifest.Error = &errorText
	}
	return run.writeManifest()
}

func (run *Run) ValidateArtifacts() error {
	for _, artifact := range run.Manifest.Artifacts {
		_, target, err := run.artifactTarget(artifact.Path)
		if err != nil {
			return err
		}
		body, err := os.ReadFile(target)
		if err != nil {
			return err
		}
		sum := sha256.Sum256(body)
		if got := hex.EncodeToString(sum[:]); got != artifact.SHA256 {
			return fmt.Errorf("runtime artifact hash drift for %s: got %s want %s", artifact.Path, got, artifact.SHA256)
		}
		if int64(len(body)) != artifact.SizeBytes {
			return fmt.Errorf("runtime artifact size drift for %s", artifact.Path)
		}
	}
	return nil
}

func (run *Run) ValidateManifestParity() error {
	if err := safepath.RejectSymlinksBelow(run.Root, run.ManifestPath, "runtime manifest"); err != nil {
		return err
	}
	body, err := os.ReadFile(run.ManifestPath)
	if err != nil {
		return err
	}
	expected, err := json.MarshalIndent(run.Manifest, "", "  ")
	if err != nil {
		return err
	}
	expected = append(expected, '\n')
	if !bytes.Equal(body, expected) {
		return fmt.Errorf("runtime manifest drift for %s", run.RelativePath)
	}
	return nil
}

func ValidateOutput(root, target string) error {
	rootAbs, err := filepath.Abs(root)
	if err != nil {
		return err
	}
	targetAbs, err := filepath.Abs(target)
	if err != nil {
		return err
	}
	rel, err := filepath.Rel(rootAbs, targetAbs)
	if err != nil {
		return err
	}
	parts := strings.Split(filepath.ToSlash(rel), "/")
	if len(parts) < 4 || parts[0] != BasePath || parts[1] == "shopify-ops" {
		return canonicalPathError()
	}
	if _, ok := allowedCapabilities[parts[1]]; !ok {
		return canonicalPathError()
	}
	for _, segment := range parts[1:4] {
		if err := validateSafeSegment("runtime path segment", segment); err != nil {
			return err
		}
	}
	if err := safepath.RejectSymlinksBelow(rootAbs, targetAbs, "runtime output"); err != nil {
		return err
	}
	return nil
}

func Capabilities() []string {
	result := make([]string, 0, len(allowedCapabilities))
	for capability := range allowedCapabilities {
		result = append(result, capability)
	}
	sort.Strings(result)
	return result
}

func SnapshotContentType(path string) string {
	switch strings.ToLower(filepath.Ext(path)) {
	case ".json":
		return "application/json"
	case ".jsonl":
		return "application/jsonl"
	case ".md", ".markdown":
		return "text/markdown"
	case ".liquid", ".css", ".js", ".mjs", ".cjs", ".txt", ".svg", ".xml", ".html", ".htm":
		return "text/plain"
	case ".png":
		return "image/png"
	case ".jpg", ".jpeg":
		return "image/jpeg"
	default:
		return "application/octet-stream"
	}
}

func resolveIdentity(opts Options) (string, string, string, string, string, string, func() time.Time, error) {
	root := opts.Root
	if root == "" {
		root = "."
	}
	rootAbs, err := filepath.Abs(root)
	if err != nil {
		return "", "", "", "", "", "", nil, err
	}
	capability := strings.TrimSpace(opts.Capability)
	if _, ok := allowedCapabilities[capability]; !ok {
		return "", "", "", "", "", "", nil, fmt.Errorf("unsupported runtime capability %q; expected one of %s", capability, strings.Join(Capabilities(), ", "))
	}
	if err := validateSafeSegment("store", opts.StoreID); err != nil {
		return "", "", "", "", "", "", nil, err
	}
	now := opts.Now
	if now == nil {
		now = time.Now
	}
	runID := strings.TrimSpace(opts.RunID)
	if runID == "" {
		generatedAt := now().UTC()
		runID = generatedAt.Format("20060102T150405Z") + fmt.Sprintf("-%09d", generatedAt.Nanosecond())
	}
	if err := validateSafeSegment("run id", runID); err != nil {
		return "", "", "", "", "", "", nil, err
	}
	cfg, err := project.LoadView(rootAbs)
	if err != nil {
		return "", "", "", "", "", "", nil, err
	}
	rootAbs = cfg.Context.ThemeRoot
	_, ok := cfg.Store(opts.StoreID)
	if !ok {
		return "", "", "", "", "", "", nil, fmt.Errorf("store %q is not registered in %s", opts.StoreID, project.ConfigName)
	}
	relative := filepath.ToSlash(filepath.Join(BasePath, capability, opts.StoreID, runID))
	path := filepath.Join(rootAbs, filepath.FromSlash(relative))
	if err := ValidateOutput(rootAbs, path); err != nil {
		return "", "", "", "", "", "", nil, err
	}
	return rootAbs, capability, opts.StoreID, runID, path, relative, now, nil
}

func (run *Run) artifactTarget(relative string) (string, string, error) {
	relative = filepath.ToSlash(strings.TrimSpace(relative))
	if relative == "" || relative == ManifestName || filepath.IsAbs(relative) {
		return "", "", fmt.Errorf("artifact path %q must be a safe run-relative path", relative)
	}
	parts := strings.Split(relative, "/")
	for _, part := range parts {
		if !isSafeArtifactSegment(part) {
			return "", "", fmt.Errorf("artifact path %q must be a safe run-relative path", relative)
		}
	}
	target := filepath.Join(run.Path, filepath.FromSlash(relative))
	rel, err := filepath.Rel(run.Path, target)
	if err != nil || rel == "." || rel == ".." || strings.HasPrefix(rel, ".."+string(filepath.Separator)) {
		return "", "", fmt.Errorf("artifact path %q escapes runtime run", relative)
	}
	if err := safepath.RejectSymlinksBelow(run.Path, target, "runtime artifact"); err != nil {
		return "", "", err
	}
	return relative, target, nil
}

func (run *Run) writeManifest() error {
	body, err := json.MarshalIndent(run.Manifest, "", "  ")
	if err != nil {
		return err
	}
	body = append(body, '\n')
	return atomicWrite(run.ManifestPath, body)
}

func atomicWrite(path string, body []byte) error {
	tmp, err := os.CreateTemp(filepath.Dir(path), ".composer-artifact-*")
	if err != nil {
		return err
	}
	tmpName := tmp.Name()
	defer os.Remove(tmpName)
	if err := tmp.Chmod(0o644); err != nil {
		_ = tmp.Close()
		return err
	}
	if _, err := tmp.Write(body); err != nil {
		_ = tmp.Close()
		return err
	}
	if err := tmp.Close(); err != nil {
		return err
	}
	return os.Rename(tmpName, path)
}

func validateArtifactOptions(opts ArtifactOptions) error {
	roles := map[Role]bool{RoleInput: true, RoleReport: true, RoleEvaluation: true, RoleSnapshot: true, RoleReadback: true, RoleDiagnostic: true, RoleRecoveryJournal: true}
	if !roles[opts.Role] {
		return fmt.Errorf("unsupported runtime artifact role %q", opts.Role)
	}
	eligibility := map[EvidenceEligibility]bool{EligibilityFeatureEvidence: true, EligibilityRuntimeOnly: true, EligibilityProhibited: true}
	if !eligibility[opts.EvidenceEligibility] {
		return fmt.Errorf("unsupported evidence eligibility %q", opts.EvidenceEligibility)
	}
	if opts.Sensitivity != SensitivityPassed && opts.Sensitivity != SensitivityBlocked {
		return fmt.Errorf("unsupported sensitivity %q", opts.Sensitivity)
	}
	if opts.Sensitivity == SensitivityBlocked && opts.EvidenceEligibility != EligibilityProhibited {
		return fmt.Errorf("blocked sensitivity requires prohibited eligibility")
	}
	allowedContent := map[string]bool{"application/json": true, "application/jsonl": true, "application/octet-stream": true, "text/markdown": true, "text/plain": true, "image/png": true, "image/jpeg": true}
	if !allowedContent[opts.ContentType] {
		return fmt.Errorf("unsupported content type %q", opts.ContentType)
	}
	if opts.ContentType == "application/octet-stream" && opts.EvidenceEligibility == EligibilityFeatureEvidence {
		return fmt.Errorf("application/octet-stream cannot be finalized as feature evidence")
	}
	return nil
}

func InspectSource(root string) (SourceState, error) {
	cmd := themeenv.GitCommandContext(context.Background(), "--no-replace-objects", "-C", root, "rev-parse", "HEAD")
	body, err := cmd.Output()
	if err != nil {
		return SourceState{}, fmt.Errorf("resolve source commit: %w", err)
	}
	state := SourceState{Commit: strings.TrimSpace(string(body))}
	statusBody, err := SourceStatus(context.Background(), root)
	if err != nil {
		return SourceState{}, fmt.Errorf("resolve source worktree status: %w", err)
	}
	state.WorktreeDirty = statusBody != ""
	branch := themeenv.GitCommandContext(context.Background(), "--no-replace-objects", "-C", root, "symbolic-ref", "--quiet", "HEAD")
	if err := branch.Run(); err != nil {
		state.Detached = true
	}
	return state, nil
}

func validateSafeSegment(label, value string) error {
	if !isSafeToken(value) {
		return fmt.Errorf("%s %q must be a safe non-hidden path segment", label, value)
	}
	return nil
}

func isSafeToken(value string) bool {
	if value == "" || value == "." || value == ".." || strings.HasPrefix(value, ".") || strings.TrimSpace(value) != value || strings.ContainsAny(value, `/\\`) {
		return false
	}
	for _, char := range value {
		if char >= 'a' && char <= 'z' || char >= 'A' && char <= 'Z' || char >= '0' && char <= '9' || char == '-' || char == '_' || char == '.' {
			continue
		}
		return false
	}
	return true
}

func isSafeArtifactSegment(value string) bool {
	if value == "" || value == "." || value == ".." || strings.HasPrefix(value, ".") ||
		strings.TrimSpace(value) != value || strings.ContainsAny(value, `/\\`) || !utf8.ValidString(value) {
		return false
	}
	for _, char := range value {
		if unicode.IsControl(char) {
			return false
		}
	}
	return true
}

func canonicalPathError() error {
	return fmt.Errorf("runtime output must use .composer/<capability>/<store>/<run-id>; legacy paths and latest.json cannot execute")
}

func isHex(value string, length int) bool {
	if len(value) != length || strings.ToLower(value) != value {
		return false
	}
	_, err := hex.DecodeString(value)
	return err == nil
}

func isTerminal(status Status) bool {
	return status == StatusSucceeded || status == StatusBlocked || status == StatusFailed
}

func uniqueStrings(values []string) []string {
	seen := map[string]bool{}
	result := make([]string, 0, len(values))
	for _, value := range values {
		value = strings.TrimSpace(value)
		if value != "" && !seen[value] {
			seen[value] = true
			result = append(result, value)
		}
	}
	return result
}

// SourceStatus ignores only this theme's reserved generated directories, without
// writing the consumer's .gitignore or masking changes in other theme roots.
func SourceStatus(ctx context.Context, root string) (string, error) {
	args := []string{"--no-replace-objects", "-C", root, "status", "--porcelain", "--untracked-files=all"}
	if cfg, err := project.LoadView(root); err == nil {
		prefix := cfg.Context.RelativeRoot()
		args = []string{"--no-replace-objects", "-C", cfg.Context.RepoRoot, "status", "--porcelain", "--untracked-files=all", "--", ".", ":(top,exclude)" + path.Join(prefix, ".composer"), ":(top,exclude)" + path.Join(prefix, "dist")}
	}
	out, err := themeenv.GitCommandContext(ctx, args...).Output()
	return strings.TrimSpace(string(out)), err
}
