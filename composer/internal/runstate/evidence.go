package runstate

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"slices"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
)

type Evidence struct {
	Version        int            `json:"version"`
	Project        string         `json:"project"`
	Store          string         `json:"store"`
	RunID          string         `json:"run_id"`
	Status         Status         `json:"status"`
	ManifestSHA256 string         `json:"manifest_sha256"`
	Files          []EvidenceFile `json:"files"`
}

// ReadEvidence checks a recorded file against its manifest entry.
func (run *Run) ReadEvidence(name string) ([]byte, error) {
	if !validEvidencePath(name) {
		return nil, errors.New("invalid evidence path")
	}
	for _, file := range run.Manifest.Evidence {
		if file.Path == name {
			return readEvidence(run.project.Root, path.Join(run.relativeDir(), "evidence", name), file)
		}
	}
	return nil, fs.ErrNotExist
}

// AddEvidence records caller-sanitized bytes. Repeating an identical write is safe.
func (run *Run) AddEvidence(name string, data []byte) error {
	if !validEvidencePath(name) {
		return fmt.Errorf("invalid evidence path %q", name)
	}
	return run.withManifest(func(current *Manifest) error {
		if current.Status != Running {
			return fmt.Errorf("cannot add evidence in run status %s", current.Status)
		}
		base := path.Join(run.relativeDir(), "evidence")
		storedName, err := evidencePathOnDisk(run.project.Root, base, name)
		if err != nil {
			return err
		}
		file := EvidenceFile{Path: storedName, SHA256: fsutil.Hash(data), Size: int64(len(data))}
		relative := path.Join(base, storedName)
		for _, previous := range current.Evidence {
			if previous.Path != name && !strings.EqualFold(previous.Path, storedName) {
				continue
			}
			if (previous.Path != name && previous.Path != storedName) || previous.SHA256 != file.SHA256 || previous.Size != file.Size {
				return fmt.Errorf("evidence %q already has a different name or content", name)
			}
			_, err := readEvidence(run.project.Root, path.Join(base, previous.Path), previous)
			return err
		}
		if err := rejectDuplicateEvidence(run.project.Root, base, storedName, current.Evidence); err != nil {
			return err
		}
		current.Evidence = append(current.Evidence, file)
		if err := validateManifest(run.project, run.store, run.id, *current); err != nil {
			return err
		}
		if err := fsutil.MkdirAll(run.project.Root, path.Dir(relative), 0o700); err != nil {
			return err
		}
		created := false
		if _, err := readEvidence(run.project.Root, relative, file); errors.Is(err, fs.ErrNotExist) {
			if err := fsutil.AtomicCreate(run.project.Root, relative, data, 0o600); err != nil {
				return err
			}
			created = true
		} else if err != nil {
			return err
		}
		if err := run.persist(*current); err != nil {
			if created {
				absolute, resolveErr := fsutil.Resolve(run.project.Root, relative)
				if resolveErr != nil {
					return errors.Join(err, resolveErr)
				}
				return errors.Join(err, os.Remove(absolute))
			}
			return err
		}
		return nil
	})
}

// evidencePathOnDisk retains the stored spelling of existing parent directories.
func evidencePathOnDisk(root, base, name string) (string, error) {
	directory, err := fsutil.Resolve(root, base)
	if err != nil {
		return "", err
	}
	parts := strings.Split(name, "/")
	for index, part := range parts[:len(parts)-1] {
		info, err := os.Lstat(filepath.Join(directory, part))
		if errors.Is(err, fs.ErrNotExist) {
			break
		}
		if err != nil {
			return "", err
		}
		if !info.IsDir() {
			return "", fmt.Errorf("evidence path parent %q must be a real directory", part)
		}
		stored, err := evidenceDirectoryName(directory, part, info)
		if err != nil {
			return "", err
		}
		parts[index] = stored
		directory = filepath.Join(directory, stored)
	}
	return strings.Join(parts, "/"), nil
}

func evidenceDirectoryName(parent, name string, info fs.FileInfo) (string, error) {
	entries, err := os.ReadDir(parent)
	if err != nil {
		return "", err
	}
	if _, found := slices.BinarySearchFunc(entries, name, func(entry fs.DirEntry, name string) int {
		return strings.Compare(entry.Name(), name)
	}); found {
		return name, nil
	}
	for _, entry := range entries {
		if !entry.IsDir() {
			continue
		}
		candidate, err := entry.Info()
		if err != nil {
			return "", err
		}
		if os.SameFile(info, candidate) {
			return entry.Name(), nil
		}
	}
	return "", fmt.Errorf("no disk directory matches evidence path parent %q", name)
}

func evidenceFileInfo(root, base, name string) (fs.FileInfo, error) {
	filename, err := fsutil.Resolve(root, path.Join(base, name))
	if err != nil {
		return nil, err
	}
	info, err := os.Lstat(filename)
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() {
		return nil, fmt.Errorf("evidence path %q must name a regular file", name)
	}
	return info, nil
}

func rejectDuplicateEvidence(root, base, name string, recorded []EvidenceFile) error {
	info, err := evidenceFileInfo(root, base, name)
	if errors.Is(err, fs.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	for _, previous := range recorded {
		candidate, err := evidenceFileInfo(root, base, previous.Path)
		if errors.Is(err, fs.ErrNotExist) {
			continue
		}
		if err != nil {
			return err
		}
		if os.SameFile(info, candidate) {
			return fmt.Errorf("evidence paths %q and %q identify the same disk file", previous.Path, name)
		}
	}
	return nil
}

func readEvidence(root, relative string, file EvidenceFile) ([]byte, error) {
	content, err := fsutil.ReadFile(root, relative)
	if err != nil {
		return nil, fmt.Errorf("read evidence %q: %w", file.Path, err)
	}
	if int64(len(content)) != file.Size || fsutil.Hash(content) != file.SHA256 {
		return nil, fmt.Errorf("evidence file %q does not match its recorded SHA-256 and size", file.Path)
	}
	return content, nil
}

// verifyEvidence matches each recorded file to exactly one regular disk entry.
// It returns the actual disk spelling for archive paths.
func verifyEvidence(ctx context.Context, root, base string, recorded []EvidenceFile) ([]EvidenceFile, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	type diskEvidence struct {
		info    fs.FileInfo
		matched bool
	}
	expected := make([]diskEvidence, 0, len(recorded))
	verified := slices.Clone(recorded)
	for _, file := range recorded {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		info, err := evidenceFileInfo(root, base, file.Path)
		if err != nil {
			return nil, fmt.Errorf("verify recorded evidence %q: %w", file.Path, err)
		}
		duplicate := slices.IndexFunc(expected, func(candidate diskEvidence) bool {
			return os.SameFile(candidate.info, info)
		})
		if duplicate >= 0 {
			return nil, fmt.Errorf("evidence paths %q and %q identify the same disk file", recorded[duplicate].Path, file.Path)
		}
		expected = append(expected, diskEvidence{info: info})
	}
	directory, err := fsutil.Resolve(root, base)
	if err != nil {
		return nil, err
	}
	info, err := os.Lstat(directory)
	if errors.Is(err, fs.ErrNotExist) && len(expected) == 0 {
		return verified, nil
	}
	if err != nil {
		return nil, fmt.Errorf("verify run evidence directory: %w", err)
	}
	if !info.IsDir() {
		return nil, errors.New("run evidence path must be a real directory")
	}
	err = filepath.WalkDir(directory, func(filename string, entry fs.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		if err := ctx.Err(); err != nil {
			return err
		}
		if entry.IsDir() {
			return nil
		}
		relative, err := filepath.Rel(directory, filename)
		if err != nil {
			return err
		}
		name := filepath.ToSlash(relative)
		info, err := entry.Info()
		if err != nil {
			return err
		}
		index := slices.IndexFunc(expected, func(candidate diskEvidence) bool {
			return os.SameFile(candidate.info, info)
		})
		if index < 0 || expected[index].matched {
			return fmt.Errorf("unregistered evidence file %q: inspect and reconcile the interrupted write before continuing", name)
		}
		file := &verified[index]
		if _, err := readEvidence(root, path.Join(base, name), *file); err != nil {
			return err
		}
		file.Path = name
		expected[index].matched = true
		return nil
	})
	if err != nil {
		return nil, err
	}
	for index, file := range recorded {
		if !expected[index].matched {
			return nil, fmt.Errorf("recorded evidence file %q is missing: restore the original contents before continuing", file.Path)
		}
	}
	return verified, nil
}

func archiveParent(destination string) (string, error) {
	parent := filepath.Dir(destination)
	for existing := parent; ; existing = filepath.Dir(existing) {
		info, err := os.Lstat(existing)
		if err == nil {
			if !info.IsDir() {
				return "", fmt.Errorf("archive parent must be a real directory: %s", existing)
			}
			if existing != parent {
				relative, err := fsutil.RelativeTo(existing, parent)
				if err != nil {
					return "", err
				}
				if err := fsutil.MkdirAll(existing, relative, 0o755); err != nil {
					return "", err
				}
			}
			return parent, nil
		}
		if !errors.Is(err, fs.ErrNotExist) || existing == filepath.Dir(existing) {
			return "", err
		}
	}
}

func Export(p project.Project, store, id, out string) (Evidence, error) {
	return ExportContext(context.Background(), p, store, id, out)
}

func ExportContext(ctx context.Context, p project.Project, store, id, out string) (Evidence, error) {
	p, alias, err := scope(p, store)
	if err != nil {
		return Evidence{}, err
	}
	manifest, data, err := readManifest(p, alias, id)
	if err != nil {
		return Evidence{}, err
	}
	if !manifest.Status.Terminal() {
		return Evidence{}, fmt.Errorf("run %q is not terminal", id)
	}
	absolute, err := p.EvidencePath(out)
	if err != nil {
		return Evidence{}, err
	}
	if _, err := os.Lstat(absolute); err == nil {
		return Evidence{}, fmt.Errorf("archive destination already exists: %s", absolute)
	} else if !errors.Is(err, fs.ErrNotExist) {
		return Evidence{}, err
	}
	base := path.Join(runsPath(p, alias), id, "evidence")
	files, err := verifyEvidence(ctx, p.Root, base, manifest.Evidence)
	if err != nil {
		return Evidence{}, err
	}
	parent, err := archiveParent(absolute)
	if err != nil {
		return Evidence{}, err
	}
	evidence := Evidence{
		Version: 1, Project: p.Config.Project, Store: alias, RunID: id,
		Status: manifest.Status, ManifestSHA256: fsutil.Hash(data), Files: files,
	}
	index, err := json.MarshalIndent(evidence, "", "  ")
	if err != nil {
		return Evidence{}, err
	}
	err = fsutil.PublishDirectory(parent, filepath.Base(absolute), func(stage string) error {
		if err := fsutil.MkdirAll(stage, "evidence", 0o700); err != nil {
			return err
		}
		for _, file := range evidence.Files {
			if err := ctx.Err(); err != nil {
				return err
			}
			name := path.Join("evidence", file.Path)
			content, err := readEvidence(p.Root, path.Join(base, file.Path), file)
			if err != nil {
				return err
			}
			if err := fsutil.MkdirAll(stage, path.Dir(name), 0o700); err != nil {
				return err
			}
			if err := fsutil.AtomicCreate(stage, name, content, 0o600); err != nil {
				return err
			}
		}
		if err := fsutil.AtomicCreate(stage, manifestName, data, 0o600); err != nil {
			return err
		}
		if err := fsutil.AtomicCreate(stage, "evidence.json", append(index, '\n'), 0o600); err != nil {
			return err
		}
		return ctx.Err()
	}, nil)
	if err != nil {
		return Evidence{}, err
	}
	return evidence, nil
}
