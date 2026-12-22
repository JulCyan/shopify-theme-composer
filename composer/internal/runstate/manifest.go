package runstate

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"path"
	"strings"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
)

func readManifest(p project.Project, store, id string) (Manifest, []byte, error) {
	return readRecord(p, store, id, false)
}

type Audit struct {
	Manifest Manifest `json:"manifest"`
	Legacy   bool     `json:"legacy"`
}

// ReadAudit returns facts only. It never creates a mutable Run or upgrades records.
func ReadAudit(p project.Project, store, id string) (Audit, error) {
	p, alias, err := scope(p, store)
	if err != nil {
		return Audit{}, err
	}
	m, _, err := readRecord(p, alias, id, true)
	return Audit{Manifest: m, Legacy: m.Version == 1}, err
}

func readRecord(p project.Project, store, id string, audit bool) (Manifest, []byte, error) {
	if !fsutil.Segment(id) {
		return Manifest{}, nil, errors.New("invalid run identifier")
	}
	relative := path.Join(runsPath(p, store), id, manifestName)
	data, err := fsutil.ReadFile(p.Root, relative)
	if audit && errors.Is(err, fs.ErrNotExist) {
		data, err = fsutil.ReadFile(p.ConfigRoot, path.Join(project.StateDir, "runs", store, id, manifestName))
	}
	if err != nil {
		return Manifest{}, nil, fmt.Errorf("read run %q: %w", id, err)
	}
	value, err := fsutil.DecodeJSON(data)
	if err != nil {
		return Manifest{}, nil, fmt.Errorf("decode run %q: %w", id, err)
	}
	if err := validateFieldCasing(value); err != nil {
		return Manifest{}, nil, fmt.Errorf("decode run %q: %w", id, err)
	}
	// Typed decoding maps both a missing and a null size to zero.
	obj, _ := value.(map[string]any)
	files, _ := obj["evidence"].([]any)
	for _, item := range files {
		file, _ := item.(map[string]any)
		if file["size"] == nil {
			return Manifest{}, nil, errors.New("recorded evidence requires an explicit size")
		}
	}
	var manifest Manifest
	decoder := json.NewDecoder(bytes.NewReader(data))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&manifest); err != nil {
		return Manifest{}, nil, fmt.Errorf("decode run %q: %w", id, err)
	}
	candidate := manifest
	if audit && manifest.Version == 1 {
		if manifest.Scope != p.LegacyAuditScope() || manifest.ThemeKey != "" || manifest.ThemeRoot != "" {
			return Manifest{}, nil, errors.New("legacy audit belongs to another project scope")
		}
		c, err := p.ThemeContext()
		if err != nil {
			return Manifest{}, nil, err
		}
		candidate.Version, candidate.Scope = 2, scopeDigest(p)
		candidate.ThemeKey, candidate.ThemeRoot = c.ThemeKey, c.RelativeRoot()
	}
	if err := validateManifest(p, store, id, candidate); err != nil {
		return Manifest{}, nil, fmt.Errorf("validate run %q: %w", id, err)
	}
	return manifest, data, nil
}

// encoding/json matches struct fields case-insensitively. Persisted fields use
// exact lowercase schema names, so aliases must be rejected before decoding.
func validateFieldCasing(value any) error {
	switch value := value.(type) {
	case map[string]any:
		for field, child := range value {
			if strings.ToLower(field) != field {
				return fmt.Errorf("invalid manifest field %q", field)
			}
			if err := validateFieldCasing(child); err != nil {
				return err
			}
		}
	case []any:
		for _, child := range value {
			if err := validateFieldCasing(child); err != nil {
				return err
			}
		}
	}
	return nil
}

func validateManifest(p project.Project, store, id string, manifest Manifest) error {
	if manifest.Version != 2 || manifest.ID != id || manifest.Project != p.Config.Project ||
		manifest.Scope != scopeDigest(p) || manifest.Store != store {
		return errors.New("manifest version or project, store and run scope does not match")
	}
	themeContext, err := p.ThemeContext()
	if err != nil || manifest.ThemeKey != themeContext.ThemeKey || manifest.ThemeRoot != themeContext.RelativeRoot() {
		return errors.New("manifest belongs to another theme context")
	}
	if manifest.StoreConfig != "" && !fsutil.SHA256(manifest.StoreConfig) {
		return errors.New("invalid store config digest")
	}
	if a := manifest.Actor; a != nil && (a.Verified || a.AuthAlias != "" && !fsutil.Segment(a.AuthAlias)) {
		return errors.New("invalid declared actor")
	}
	if t := manifest.Tools; t != nil && (t.Go == "" || t.Composer == "" || t.ComposerSHA256 != "" && !fsutil.SHA256(t.ComposerSHA256)) {
		return errors.New("missing local tool version evidence")
	}
	if !fsutil.Segment(manifest.Command) || !fsutil.Segment(manifest.Context) || !fsutil.SHA256(manifest.InputDigest) {
		return errors.New("invalid run command, context or input digest")
	}
	if !validTime(manifest.CreatedAt) || !validTime(manifest.UpdatedAt) || manifest.UpdatedAt.Before(manifest.CreatedAt) {
		return errors.New("invalid run timestamps")
	}
	if target := manifest.Target; target != nil {
		if target.Store != store || target.Context != manifest.Context ||
			!project.ValidDomain(target.Domain) || !project.ValidThemeID(target.ID) ||
			(target.Role != "development" && target.Role != "unpublished") {
			return errors.New("invalid run target or target scope")
		}
	}
	if manifest.Status != Planned && manifest.Status != Running && !manifest.Status.Terminal() {
		return fmt.Errorf("invalid run status %q", manifest.Status)
	}
	if manifest.Status == Failed || manifest.Status == Incomplete {
		if strings.TrimSpace(manifest.Error) == "" || strings.TrimSpace(manifest.NextAction) == "" {
			return errors.New("failed or incomplete run requires an error and a next action")
		}
	} else if manifest.Error != "" {
		return errors.New("only failed or incomplete runs can record a terminal error")
	}
	if manifest.Steps == nil || manifest.Evidence == nil {
		return errors.New("run steps and evidence must be arrays")
	}
	if manifest.Status == Planned && (len(manifest.Steps) != 0 || len(manifest.Evidence) != 0) {
		return errors.New("planned run cannot contain recorded results")
	}
	stepNames := make(map[string]bool)
	for _, step := range manifest.Steps {
		if !fsutil.Segment(step.Name) || stepNames[step.Name] || (step.Status != Running && !step.Status.Terminal()) ||
			!validTime(step.UpdatedAt) || step.UpdatedAt.Before(manifest.CreatedAt) || step.UpdatedAt.After(manifest.UpdatedAt) {
			return fmt.Errorf("invalid or duplicate run step %q", step.Name)
		}
		if manifest.Status == Succeeded && step.Status != Succeeded {
			return fmt.Errorf("step %q has not succeeded", step.Name)
		}
		stepNames[step.Name] = true
	}
	evidencePaths := make(map[string]bool)
	for _, file := range manifest.Evidence {
		name := strings.ToLower(file.Path)
		if !validEvidencePath(file.Path) || !fsutil.SHA256(file.SHA256) || file.Size < 0 || evidencePaths[name] {
			return fmt.Errorf("invalid or duplicate evidence path %q", file.Path)
		}
		evidencePaths[name] = true
	}
	directoryCases := make(map[string]string)
	for _, file := range manifest.Evidence {
		for parent := path.Dir(file.Path); parent != "."; parent = path.Dir(parent) {
			folded := strings.ToLower(parent)
			if evidencePaths[folded] {
				return fmt.Errorf("evidence path %q overlaps file %q", file.Path, parent)
			}
			if seen, exists := directoryCases[folded]; exists && seen != parent {
				return fmt.Errorf("evidence directories differ only in case: %q and %q", seen, parent)
			}
			directoryCases[folded] = parent
		}
	}
	return nil
}

func validTime(value time.Time) bool {
	_, offset := value.Zone()
	return !value.IsZero() && offset == 0
}

func validEvidencePath(name string) bool {
	if !fsutil.Relative(name) {
		return false
	}
	for _, component := range strings.Split(name, "/") {
		if strings.HasPrefix(component, ".") {
			return false
		}
	}
	return true
}
