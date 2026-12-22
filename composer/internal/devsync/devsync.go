package devsync

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"sort"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themefs"
)

type RuntimeJSONFile struct {
	Path   string `json:"path"`
	SHA256 string `json:"sha256"`
	Bytes  []byte `json:"-"`
}

type Snapshot map[string]RuntimeJSONFile

type ChangeKind string

const (
	ChangeCreate ChangeKind = "create"
	ChangeModify ChangeKind = "modify"
	ChangeDelete ChangeKind = "delete"
)

type Change struct {
	Kind         ChangeKind       `json:"kind"`
	Path         string           `json:"path"`
	BeforeSHA256 string           `json:"before_sha256,omitempty"`
	After        *RuntimeJSONFile `json:"after,omitempty"`
}

type DecisionStatus string

const (
	StatusApplied DecisionStatus = "applied"
	StatusNoop    DecisionStatus = "no-op"
	StatusBlocked DecisionStatus = "blocked"
)

type Decision struct {
	Message      string                     `json:"message,omitempty"`
	Status       DecisionStatus             `json:"status"`
	RuntimePath  string                     `json:"runtime_path"`
	SourcePath   string                     `json:"source_path,omitempty"`
	SourceSHA256 string                     `json:"source_sha256,omitempty"`
	ChangeKind   ChangeKind                 `json:"change_kind"`
	Reason       string                     `json:"reason"`
	Owner        *overlay.MaterializedOwner `json:"owner,omitempty"`
}

func Capture(runtimeRoot string) (Snapshot, error) {
	rootAbs, err := filepath.Abs(runtimeRoot)
	if err != nil {
		return nil, err
	}
	rootInfo, err := os.Lstat(rootAbs)
	if err != nil {
		return nil, fmt.Errorf("inspect runtime root: %w", err)
	}
	if rootInfo.Mode()&os.ModeSymlink != 0 || !rootInfo.IsDir() {
		return nil, fmt.Errorf("runtime root must be a real directory")
	}

	snapshot := Snapshot{}
	err = filepath.WalkDir(rootAbs, func(current string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		if entry.Type()&os.ModeSymlink != 0 {
			return fmt.Errorf("runtime contains symlink: %s", filepath.ToSlash(current))
		}
		if entry.IsDir() {
			return nil
		}
		if !entry.Type().IsRegular() {
			return fmt.Errorf("runtime contains non-regular file: %s", filepath.ToSlash(current))
		}
		relative, err := filepath.Rel(rootAbs, current)
		if err != nil {
			return err
		}
		canonical, ok := cleanRuntimeJSONPath(filepath.ToSlash(relative))
		if !ok {
			if strings.HasSuffix(strings.ToLower(relative), ".json") {
				return fmt.Errorf("runtime contains unsafe JSON path: %s", filepath.ToSlash(relative))
			}
			return nil
		}
		body, err := os.ReadFile(current)
		if err != nil {
			return err
		}
		snapshot[canonical] = RuntimeJSONFile{Path: canonical, SHA256: hashBytes(body), Bytes: append([]byte(nil), body...)}
		return nil
	})
	if err != nil {
		return nil, fmt.Errorf("capture runtime JSON: %w", err)
	}
	return snapshot, nil
}

func Diff(before Snapshot, after Snapshot) []Change {
	paths := make(map[string]struct{}, len(before)+len(after))
	for relative := range before {
		paths[relative] = struct{}{}
	}
	for relative := range after {
		paths[relative] = struct{}{}
	}
	ordered := make([]string, 0, len(paths))
	for relative := range paths {
		ordered = append(ordered, relative)
	}
	sort.Strings(ordered)

	changes := make([]Change, 0)
	for _, relative := range ordered {
		old, existed := before[relative]
		current, exists := after[relative]
		switch {
		case !existed && exists:
			changes = append(changes, Change{Kind: ChangeCreate, Path: relative, After: cloneRuntimeFile(current)})
		case existed && !exists:
			changes = append(changes, Change{Kind: ChangeDelete, Path: relative, BeforeSHA256: old.SHA256})
		case existed && exists && old.SHA256 != current.SHA256:
			changes = append(changes, Change{Kind: ChangeModify, Path: relative, BeforeSHA256: old.SHA256, After: cloneRuntimeFile(current)})
		}
	}
	return changes
}

func Apply(theme themecontext.Context, change Change, owner *overlay.MaterializedOwner) Decision {
	return apply(theme, change, owner, sourceWrite.publish)
}

func apply(theme themecontext.Context, change Change, owner *overlay.MaterializedOwner, publish func(sourceWrite) string) Decision {
	decision := Decision{Status: StatusBlocked, RuntimePath: change.Path, ChangeKind: change.Kind}
	if _, ok := cleanRuntimeJSONPath(change.Path); !ok {
		decision.Reason = "runtime_path_invalid"
		return decision
	}
	if owner == nil {
		if change.Kind == ChangeDelete && change.After == nil {
			decision.Status = StatusNoop
			decision.Reason = "ownerless_runtime_removed"
			return decision
		}
		decision.Reason = "owner_not_found"
		return decision
	}
	ownerCopy := *owner
	decision.Owner = &ownerCopy
	decision.SourcePath = owner.SourcePath
	if owner.RuntimePath != change.Path {
		decision.Reason = "owner_path_mismatch"
		return decision
	}
	if !validOwnerSourcePath(theme, *owner) {
		decision.Reason = "owner_source_path_invalid"
		return decision
	}
	if change.Kind != ChangeCreate && change.Kind != ChangeModify && change.Kind != ChangeDelete {
		decision.Reason = "change_kind_invalid"
		return decision
	}
	var sourceBytes []byte
	if change.Kind != ChangeDelete {
		if change.After == nil || change.After.Path != change.Path || change.After.SHA256 != hashBytes(change.After.Bytes) {
			decision.Reason = "runtime_change_invalid"
			return decision
		}
		var err error
		sourceBytes, err = shopifyjson.SourceBytes(change.After.Bytes)
		if err != nil {
			decision.Reason = "runtime_json_invalid"
			return decision
		}
	} else if change.After != nil {
		decision.Reason = "runtime_change_invalid"
		return decision
	}

	err := theme.Validate()
	projectAbs := theme.RepoRoot
	if err != nil {
		decision.Reason = "project_root_invalid"
		return decision
	}
	target := filepath.Join(projectAbs, filepath.FromSlash(owner.SourcePath))
	if !safepath.IsSubpath(theme.ThemeRoot, target) || target == theme.ThemeRoot {
		decision.Reason = "owner_source_path_invalid"
		return decision
	}
	if err := safepath.RejectSymlinksBelow(projectAbs, target, "runtime JSON owner"); err != nil {
		decision.Reason = "owner_source_path_unsafe"
		return decision
	}

	current, readErr := fsutil.ReadFile(projectAbs, owner.SourcePath)
	write := sourceWrite{theme: theme, path: owner.SourcePath, beforeSHA: owner.SourceSHA256, after: sourceBytes}
	if readErr == nil {
		info, err := os.Lstat(target)
		if err != nil || !info.Mode().IsRegular() {
			decision.Reason = "source_read_failed"
			return decision
		}
		if overlay.GitFileModeFromFileMode(info.Mode()) != owner.SourceMode {
			decision.Reason = sourceChanged
			return decision
		}
		write.before = info
	}
	if change.Kind == ChangeDelete {
		if os.IsNotExist(readErr) {
			decision.Status = StatusNoop
			decision.Reason = "source_already_absent"
			return decision
		}
		if readErr != nil {
			decision.Reason = "source_read_failed"
			return decision
		}
		if !owner.RuntimeSyncWritable {
			decision.Reason = ownerBlockReason(*owner)
			return decision
		}
		if hashBytes(current) != owner.SourceSHA256 {
			decision.Reason = sourceChanged
			return decision
		}
		if !shopifyjson.UnchangedApps(current, sourceBytes) {
			decision.Reason = "app_owned_change"
			return decision
		}
		if reason := publish(write); reason != "" {
			decision.Reason = reason
			return decision
		}
		decision.Status = StatusApplied
		decision.Reason = "source_deleted"
		return decision
	}

	if readErr != nil && !os.IsNotExist(readErr) {
		decision.Reason = "source_read_failed"
		return decision
	}
	if readErr == nil {
		if bytes.Equal(current, sourceBytes) {
			decision.Status = StatusNoop
			decision.Reason = "bytes_equal"
			return decision
		}
		if equal, err := shopifyjson.SemanticEqual(current, change.After.Bytes); err == nil && equal {
			decision.Status = StatusNoop
			decision.Reason = "json_semantic_equal"
			return decision
		}
	}
	if !owner.RuntimeSyncWritable {
		decision.Reason = ownerBlockReason(*owner)
		return decision
	}
	if readErr != nil || hashBytes(current) != owner.SourceSHA256 {
		decision.Reason = sourceChanged
		return decision
	}
	if !shopifyjson.UnchangedApps(current, sourceBytes) {
		decision.Reason = "app_owned_change"
		return decision
	}
	if reason := publish(write); reason != "" {
		decision.Reason = reason
		return decision
	}
	decision.Status = StatusApplied
	decision.Reason = "source_updated"
	decision.SourceSHA256 = hashBytes(sourceBytes)
	return decision
}

func ApplyOwnerlessStoreJSON(theme themecontext.Context, change Change, sourcePath string) Decision {
	return applyOwnerlessStoreJSON(theme, change, sourcePath, sourceWrite.publish)
}

func applyOwnerlessStoreJSON(theme themecontext.Context, change Change, sourcePath string, publish func(sourceWrite) string) Decision {
	decision := Decision{
		Status:      StatusBlocked,
		RuntimePath: change.Path,
		SourcePath:  sourcePath,
		ChangeKind:  change.Kind,
	}
	if _, ok := cleanRuntimeJSONPath(change.Path); !ok {
		decision.Reason = "runtime_path_invalid"
		return decision
	}
	owner := overlay.MaterializedOwner{
		RuntimePath:         change.Path,
		Layer:               overlay.MaterializedLayerStore,
		SourcePath:          sourcePath,
		ThemeKey:            theme.ThemeKey,
		SourceMode:          overlay.GitFileModeRegular,
		RuntimeSyncWritable: true,
	}
	decision.Owner = &owner
	if !validOwnerSourcePath(theme, owner) {
		decision.Reason = "owner_source_path_invalid"
		return decision
	}
	if change.Kind != ChangeCreate && change.Kind != ChangeModify {
		decision.Reason = "change_kind_invalid"
		return decision
	}
	if change.After == nil || change.After.Path != change.Path || change.After.SHA256 != hashBytes(change.After.Bytes) {
		decision.Reason = "runtime_change_invalid"
		return decision
	}
	sourceBytes, err := shopifyjson.SourceBytes(change.After.Bytes)
	if err != nil {
		decision.Reason = "runtime_json_invalid"
		return decision
	}

	err = theme.Validate()
	projectAbs := theme.RepoRoot
	if err != nil {
		decision.Reason = "project_root_invalid"
		return decision
	}
	target := filepath.Join(projectAbs, filepath.FromSlash(sourcePath))
	if !safepath.IsSubpath(theme.ThemeRoot, target) || target == theme.ThemeRoot {
		decision.Reason = "owner_source_path_invalid"
		return decision
	}
	if err := safepath.RejectSymlinksBelow(projectAbs, target, "runtime JSON owner"); err != nil {
		decision.Reason = "owner_source_path_unsafe"
		return decision
	}

	current, readErr := fsutil.ReadFile(projectAbs, sourcePath)
	if readErr == nil {
		info, err := os.Lstat(target)
		if err != nil || !info.Mode().IsRegular() {
			decision.Reason = "source_read_failed"
			return decision
		}
		decision.Owner.SourceMode = overlay.GitFileModeFromFileMode(info.Mode())
		sourceSHA256 := hashBytes(current)
		if bytes.Equal(current, sourceBytes) {
			decision.Status = StatusNoop
			decision.Reason = "bytes_equal"
		} else {
			equal, err := shopifyjson.SemanticEqual(current, change.After.Bytes)
			if err != nil || !equal {
				decision.Reason = sourceChanged
				return decision
			}
			decision.Status = StatusNoop
			decision.Reason = "json_semantic_equal"
		}
		decision.SourceSHA256 = sourceSHA256
		decision.Owner.SourceSHA256 = sourceSHA256
		return decision
	}
	if !os.IsNotExist(readErr) {
		decision.Reason = "source_read_failed"
		return decision
	}
	if !shopifyjson.UnchangedApps(nil, sourceBytes) {
		decision.Reason = "app_owned_change"
		return decision
	}
	if reason := publish(sourceWrite{theme: theme, path: sourcePath, after: sourceBytes}); reason != "" {
		decision.Reason = reason
		return decision
	}
	sourceSHA256 := hashBytes(sourceBytes)
	decision.Status = StatusApplied
	decision.Reason = "source_created"
	decision.SourceSHA256 = sourceSHA256
	decision.Owner.SourceSHA256 = sourceSHA256
	return decision
}

func cleanRuntimeJSONPath(relative string) (string, bool) {
	if relative == "" || strings.ContainsRune(relative, 0) || strings.Contains(relative, "\\") || strings.HasPrefix(relative, "/") {
		return relative, false
	}
	clean := path.Clean(relative)
	if clean != relative || clean == "." || clean == ".." || strings.HasPrefix(clean, "../") || !strings.HasSuffix(clean, ".json") {
		return clean, false
	}
	parts := strings.Split(clean, "/")
	if len(parts) < 2 || !themefs.IsAllowedRootDir(parts[0]) {
		return clean, false
	}
	for _, part := range parts {
		if part == "" || part == "." || part == ".." || strings.HasPrefix(part, ".") {
			return clean, false
		}
	}
	return clean, true
}

func validOwnerSourcePath(theme themecontext.Context, owner overlay.MaterializedOwner) bool {
	if owner.ThemeKey != theme.ThemeKey {
		return false
	}
	relative, err := theme.ThemePath(owner.SourcePath)
	if err != nil {
		return false
	}
	runtimePath, ok := cleanRuntimeJSONPath(owner.RuntimePath)
	if !ok {
		return false
	}
	sourcePath := path.Clean(relative)
	if sourcePath != relative || strings.HasPrefix(sourcePath, "../") || strings.HasPrefix(sourcePath, "/") {
		return false
	}
	switch owner.Layer {
	case overlay.MaterializedLayerSource:
		return sourcePath == theme.SourceDir+"/"+runtimePath
	case overlay.MaterializedLayerOverlay:
		return sourcePath == "overlays/"+runtimePath
	case overlay.MaterializedLayerStore:
		parts := strings.Split(sourcePath, "/")
		return len(parts) >= 3 && parts[0] == "stores" && safepath.IsSafeSegment(parts[1]) && strings.Join(parts[2:], "/") == runtimePath
	default:
		return false
	}
}

func ownerBlockReason(owner overlay.MaterializedOwner) string {
	if owner.BlockedReason != "" {
		return owner.BlockedReason
	}
	return "owner_not_writable"
}

func cloneRuntimeFile(file RuntimeJSONFile) *RuntimeJSONFile {
	clone := file
	clone.Bytes = append([]byte(nil), file.Bytes...)
	return &clone
}

func hashBytes(body []byte) string {
	digest := sha256.Sum256(body)
	return hex.EncodeToString(digest[:])
}
