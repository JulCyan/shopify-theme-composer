package delivery

import (
	"bytes"
	"context"
	"crypto/sha1"
	"encoding/hex"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"os"
	"path"
	"path/filepath"
	"reflect"
	"slices"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlaymanifest"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/patchregistry"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themefs"
)

type sourceBlob struct {
	mode, id string
}

func describeSourceBlob(data []byte, mode string) sourceBlob {
	h := sha1.New() // Connector lineage explicitly supports SHA-1 Git repositories.
	fmt.Fprintf(h, "blob %d\x00", len(data))
	h.Write(data)
	return sourceBlob{mode: mode, id: hex.EncodeToString(h.Sum(nil))}
}

// verifyCommittedSource allows changes outside the selected theme's inputs.
// Compare raw bytes and Git modes rather than consulting the index or status,
// which respect local filters, ignored files and core.fileMode.
func (s scope) verifyCommittedSource(ctx context.Context, p DeploymentPlan) error {
	head, err := s.gitText(ctx, "rev-parse", "--verify", "HEAD")
	if err != nil || head != p.Connector.SourceCommit || len(head) != 40 {
		return errors.Join(fmt.Errorf("%w: Connector source commit changed", ErrConflict), err)
	}
	build, err := theme.ComposeForPurpose(ctx, s.p, s.alias, overlay.PurposeDeploy)
	if err != nil || build.SourceDigest != p.Source || !reflect.DeepEqual(build.Evaluation, *p.Evaluation) {
		return errors.Join(fmt.Errorf("%w: Connector source or governance changed", ErrConflict), err)
	}
	c, err := s.p.ThemeContext()
	if err != nil {
		return err
	}
	relative, err := filepath.Rel(c.RepoRoot, filepath.Join(s.p.ConfigRoot, project.ConfigName))
	if err != nil {
		return err
	}
	configPath := filepath.ToSlash(relative)
	files, err := s.sourceGovernance(c, configPath, p)
	if err != nil {
		return err
	}
	controls := slices.Sorted(maps.Keys(files))

	sourceRoot, err := c.RepoPath(c.SourceDir)
	if err != nil {
		return err
	}
	roots := []string{sourceRoot}
	for _, file := range build.FrozenSourceFiles() {
		files[path.Join(sourceRoot, file.Path)] = describeSourceBlob(file.Bytes, file.Mode)
	}
	for _, layer := range []string{"overlays", path.Join("stores", s.alias)} {
		repoPath, err := c.RepoPath(layer)
		if err != nil {
			return err
		}
		roots = append(roots, repoPath)
		err = themefs.WalkTheme(ctx, filepath.Join(c.ThemeRoot, filepath.FromSlash(layer)), false, func(name string, mode fs.FileMode, data []byte) error {
			files[path.Join(repoPath, name)] = describeSourceBlob(data, overlay.GitFileModeFromFileMode(mode))
			return nil
		})
		if err != nil && !(layer != "overlays" && errors.Is(err, fs.ErrNotExist)) {
			return err
		}
	}
	args := []string{"--literal-pathspecs", "ls-tree", "-rz", "--full-tree", head, "--"}
	args = append(args, roots...)
	args = append(args, controls...)

	raw, err := s.command(ctx, c.RepoRoot, args...)
	if err != nil {
		return err
	}
	committed := map[string]sourceBlob{}
	for _, row := range bytes.Split(raw, []byte{0}) {
		if len(row) == 0 {
			continue
		}
		meta, name, ok := strings.Cut(string(row), "\t")
		fields := strings.Fields(meta)
		if !ok || len(fields) != 3 || !oid(fields[2]) {
			return fmt.Errorf("%w: invalid committed Git entry", ErrConflict)
		}
		if _, isControl := slices.BinarySearch(controls, name); !isControl && !sourceLayerPath(roots, name) {
			continue
		}
		if fields[1] != "blob" || fields[0] != "100644" && fields[0] != "100755" {
			return fmt.Errorf("%w: non-regular committed theme input: %s", ErrConflict, name)
		}
		committed[name] = sourceBlob{mode: fields[0], id: fields[2]}
	}
	for _, name := range slices.Sorted(maps.Keys(files)) {
		if committed[name] != files[name] {
			return fmt.Errorf("%w: commit Connector theme input bytes and Git mode: %s", ErrConflict, name)
		}
	}
	for _, name := range slices.Sorted(maps.Keys(committed)) {
		if _, ok := files[name]; !ok {
			return fmt.Errorf("%w: commit Connector theme input deletion: %s", ErrConflict, name)
		}
	}
	for _, owner := range build.MaterializedOwners() {
		file, ok := p.Artifact[owner.RuntimePath]
		if !ok || file.SourcePath != owner.SourcePath || committed[owner.SourcePath] != describeSourceBlob(file.Content, owner.SourceMode) {
			return fmt.Errorf("%w: committed owner cannot reproduce artifact path: %s", ErrConflict, owner.RuntimePath)
		}
	}
	return nil
}

func (s scope) sourceGovernance(c themecontext.Context, configPath string, p DeploymentPlan) (map[string]sourceBlob, error) {
	files := map[string]sourceBlob{}
	config, mode, err := readSourceInput(c.RepoRoot, configPath)
	if err != nil {
		return nil, err
	}
	current, err := project.Load(s.p.ConfigRoot)
	if err != nil || current.Config.Digest() != p.Config {
		return nil, errors.Join(fmt.Errorf("%w: Connector configuration changed", ErrConflict), err)
	}
	bound, err := fsutil.ReadFile(c.RepoRoot, configPath)
	if err != nil || !bytes.Equal(bound, config) {
		return nil, errors.Join(fmt.Errorf("%w: Connector configuration changed", ErrConflict), err)
	}
	files[configPath] = describeSourceBlob(config, mode)

	manifestPath, err := c.RepoPath("overlays/manifest.json")
	if err != nil {
		return nil, err
	}
	data, mode, err := readSourceInput(c.RepoRoot, manifestPath)
	if err != nil {
		return nil, err
	}
	manifest, err := overlaymanifest.Parse(data)
	if err != nil {
		return nil, err
	}
	expected, err := overlay.ManifestSHA256(manifest)
	if err != nil || expected != p.Evaluation.ManifestSHA256 {
		return nil, errors.Join(fmt.Errorf("%w: Connector manifest changed", ErrConflict), err)
	}
	files[manifestPath] = describeSourceBlob(data, mode)

	registryPath, err := c.RepoPath("overlays/patches.json")
	if err != nil {
		return nil, err
	}
	data, mode, err = readSourceInput(c.RepoRoot, registryPath)
	if err != nil {
		return nil, err
	}
	registry, err := patchregistry.Parse(data)
	if err != nil {
		return nil, err
	}
	expected, err = overlay.RegistrySHA256(registry)
	if err != nil || expected != p.Evaluation.RegistrySHA256 {
		return nil, errors.Join(fmt.Errorf("%w: Connector patch registry changed", ErrConflict), err)
	}
	files[registryPath] = describeSourceBlob(data, mode)

	evidence := map[string]string{}
	if p.ThemeCheckConfig != nil {
		evidence[p.ThemeCheckConfig.Path] = p.ThemeCheckConfig.SHA256
	}
	if err := sourceReviewInputs(c, registry, evidence); err != nil {
		return nil, err
	}
	for _, name := range slices.Sorted(maps.Keys(evidence)) {
		repoPath, err := c.RepoPath(name)
		if err != nil {
			return nil, err
		}
		data, mode, err := readSourceInput(c.RepoRoot, repoPath)
		if err != nil || fsutil.Hash(data) != evidence[name] {
			return nil, errors.Join(fmt.Errorf("%w: Connector governance input changed: %s", ErrConflict, name), err)
		}
		files[repoPath] = describeSourceBlob(data, mode)
	}
	return files, nil
}

func sourceReviewInputs(c themecontext.Context, registry patchregistry.Registry, evidence map[string]string) error {
	for _, patch := range registry.Patches {
		for _, ref := range patch.ValidationEvidence {
			name, err := c.RepoPath(ref.Path)
			if err != nil {
				return err
			}
			body, err := fsutil.ReadFile(c.RepoRoot, name)
			if err != nil || fsutil.Hash(body) != ref.SHA256 {
				return errors.Join(fmt.Errorf("%w: Connector patch review changed: %s", ErrConflict, name), err)
			}
			review, err := patchregistry.ParseReviewEvidence(body)
			if err != nil {
				return err
			}
			evidence[ref.Path] = ref.SHA256
			for _, validation := range review.Validations {
				ref := validation.Evidence
				evidence[ref.Path] = ref.SHA256
			}
		}
	}
	return nil
}

func sourceLayerPath(roots []string, name string) bool {
	for _, root := range roots {
		if logical, ok := strings.CutPrefix(name, root+"/"); ok && theme.IsThemePath(logical) {
			return true
		}
	}
	return false
}

func readSourceInput(root, name string) ([]byte, string, error) {
	full, err := fsutil.Resolve(root, name)
	if err != nil {
		return nil, "", err
	}
	info, err := os.Lstat(full)
	if err != nil {
		return nil, "", err
	}
	data, err := fsutil.ReadFile(root, name)
	return data, overlay.GitFileModeFromFileMode(info.Mode()), err
}
