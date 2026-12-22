// Package project loads and initializes independent Composer projects.
package project

import (
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/pathpolicy"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
)

const (
	ConfigName    = "composer.yaml"
	StateDir      = ".composer"
	DefaultOut    = "dist"
	ExampleDomain = "example.myshopify.com"
)

type Connector struct {
	Remote  string `yaml:"remote" json:"remote"`
	Branch  string `yaml:"branch" json:"branch"`
	ThemeID string `yaml:"theme_id" json:"theme_id"`
}

type Theme struct {
	SharedData string `yaml:"shared_data_sha256,omitempty" json:"shared_data_sha256,omitempty"`
	Key        string `yaml:"key,omitempty" json:"key"`
	Root       string `yaml:"root,omitempty" json:"root"`
}

type Store struct {
	Theme               string     `yaml:"theme,omitempty" json:"theme"`
	RemoteOwnedPatterns []string   `yaml:"remote_owned_patterns,omitempty" json:"remote_owned_patterns,omitempty"`
	Domain              string     `yaml:"domain" json:"domain"`
	Data                string     `yaml:"data,omitempty" json:"data"`
	ThemeID             string     `yaml:"theme_id,omitempty" json:"theme_id,omitempty"`
	AuthAlias           string     `yaml:"auth_alias,omitempty" json:"auth_alias,omitempty"`
	Connector           *Connector `yaml:"connector,omitempty" json:"connector,omitempty"`
}

type Config struct {
	Theme               Theme            `yaml:"theme,omitempty" json:"theme"`
	RemoteOwnedPatterns []string         `yaml:"remote_owned_patterns,omitempty" json:"remote_owned_patterns,omitempty"`
	Version             int              `yaml:"version" json:"version"`
	Project             string           `yaml:"project" json:"project"`
	Source              string           `yaml:"source,omitempty" json:"source"`
	Stores              map[string]Store `yaml:"stores" json:"stores"`
}

type Project struct {
	ConfigRoot string `json:"-"`
	RepoRoot   string `json:"-"`
	Root       string `json:"-"`
	Config     Config `json:"config"`
}

var (
	domainPattern  = regexp.MustCompile(`^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.myshopify\.com$`)
	themeIDPattern = regexp.MustCompile(`^[1-9][0-9]*$`)
	remotePattern  = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._-]*$`)
)

func ValidDomain(domain string) bool {
	return domainPattern.MatchString(domain)
}

func ValidThemeID(id string) bool {
	return themeIDPattern.MatchString(id)
}

func Load(root string) (Project, error) {
	root, err := fsutil.Absolute(root)
	if err != nil {
		return Project{}, err
	}
	data, err := fsutil.ReadFile(root, ConfigName)
	if err != nil {
		return Project{}, fmt.Errorf("read %s: %w", ConfigName, err)
	}
	var config Config
	if err := decodeConfig(data, &config); err != nil {
		return Project{}, fmt.Errorf("decode %s: %w", ConfigName, err)
	}
	// A template cannot silently downgrade to an unverified shared layer
	// when someone pastes an older v2 config over the supplied declaration.
	if config.Theme.SharedData == "" {
		if _, err := os.Lstat(filepath.Join(root, "composer", "go.mod")); err == nil {
			config.Theme.SharedData = "review"
		} else if !errors.Is(err, fs.ErrNotExist) {
			return Project{}, err
		}
	}
	applyDefaults(&config)
	repoRoot, err := gitRoot(root)
	if err != nil {
		return Project{}, err
	}
	if repoRoot == "" {
		repoRoot = root
	}
	themeRoot := root
	if config.Theme.Root != "." {
		themeRoot, err = fsutil.Resolve(root, config.Theme.Root)
		if err != nil {
			return Project{}, fmt.Errorf("resolve theme root: %w", err)
		}
	}
	if config.Source == "" {
		config.Source, err = implicitSource(themeRoot)
		if err != nil {
			return Project{}, err
		}
	}
	p := Project{Root: themeRoot, ConfigRoot: root, RepoRoot: repoRoot, Config: config}
	if err := p.Validate(); err != nil {
		return Project{}, err
	}
	if _, err := p.ThemeContext(); err != nil {
		return Project{}, fmt.Errorf("invalid theme context: %w", err)
	}
	return p, nil
}

// Explicit source is authoritative, including when its directory is missing.
// Older v2 projects could omit the field and keep their original src/ tree.
func implicitSource(root string) (string, error) {
	_, legacyErr := os.Lstat(filepath.Join(root, themecontext.LegacySource))
	if errors.Is(legacyErr, fs.ErrNotExist) {
		return themecontext.DefaultSource, nil
	}
	if legacyErr != nil {
		return "", legacyErr
	}
	_, err := os.Lstat(filepath.Join(root, themecontext.DefaultSource))
	if err == nil {
		return "", errors.New("both theme/ and src/ exist; specify source in composer.yaml")
	}
	if !errors.Is(err, fs.ErrNotExist) {
		return "", err
	}
	return themecontext.LegacySource, nil
}

func applyDefaults(config *Config) {
	if config.Theme.Key == "" {
		config.Theme.Key = "default"
	}
	if config.Theme.Root == "" {
		config.Theme.Root = "."
	}
	for alias, store := range config.Stores {
		if store.Theme == "" {
			store.Theme = config.Theme.Key
		}
		if store.Data == "" {
			store.Data = "stores/" + alias
		}
		config.Stores[alias] = store
	}
}

func (p Project) Validate() error {
	if _, err := fsutil.Absolute(p.Root); err != nil {
		return err
	}
	for _, root := range []string{p.ConfigRoot, p.Root} {
		if p.RepoRoot == "" || root == "" {
			continue
		}
		relative, err := filepath.Rel(p.RepoRoot, root)
		if err != nil {
			return err
		}
		if relative != "." && (!fsutil.Relative(filepath.ToSlash(relative)) || overlapsControl(filepath.ToSlash(relative))) {
			return errors.New("project or theme root overlaps a protected repository control path")
		}
	}
	if p.Config.Version == 1 {
		return errors.New("configuration version 1 requires explicit migration to version 2; existing files and frozen records were not changed")
	}
	if p.Config.Version != 2 {
		return fmt.Errorf("unsupported project configuration version %d", p.Config.Version)
	}
	if !fsutil.Segment(p.Config.Theme.Key) {
		return errors.New("theme key must be a safe identifier")
	}
	if p.Config.Theme.Root != "." && !fsutil.Relative(p.Config.Theme.Root) {
		return errors.New("theme root must be a safe relative directory")
	}
	if p.Config.Theme.Root != "." && overlapsControl(p.Config.Theme.Root) {
		return errors.New("theme root overlaps a protected project control path")
	}
	if !themecontext.ValidSource(p.Config.Source) {
		return errors.New("source must be a single non-reserved directory name relative to theme.root")
	}
	if !fsutil.Segment(p.Config.Project) {
		return errors.New("project must be a safe identifier")
	}
	if _, err := pathpolicy.New(p.Config.RemoteOwnedPatterns); err != nil {
		return err
	}
	if len(p.Config.Stores) == 0 {
		return errors.New("configure at least one store")
	}
	aliases := make([]string, 0, len(p.Config.Stores))
	for alias := range p.Config.Stores {
		aliases = append(aliases, alias)
	}
	sort.Strings(aliases)
	seenAliases := make(map[string]bool)
	for _, alias := range aliases {
		normalized := strings.ToLower(alias)
		if !fsutil.Segment(alias) || seenAliases[normalized] {
			return fmt.Errorf("invalid or duplicate store alias %q", alias)
		}
		seenAliases[normalized] = true
		if p.Config.Stores[alias].Theme != p.Config.Theme.Key {
			return fmt.Errorf("store %q is bound to an unknown theme", alias)
		}
		if err := validateStore(alias, p.Config.Stores[alias]); err != nil {
			return err
		}
		if _, err := p.RemotePolicy(alias); err != nil {
			return err
		}
	}
	inputs := p.inputPaths()
	for index, input := range inputs {
		if !fsutil.Relative(input) || overlapsControl(input) {
			return fmt.Errorf("invalid or reserved theme input path %q", input)
		}
		for _, other := range inputs[:index] {
			overlap, err := fsutil.PathsOverlap(filepath.Join(p.Root, input), filepath.Join(p.Root, other))
			if err != nil {
				return err
			}
			if overlap {
				return fmt.Errorf("theme input paths overlap: %q and %q", input, other)
			}
		}
		absolute, err := fsutil.Resolve(p.Root, input)
		if err != nil {
			return err
		}
		if info, err := os.Stat(absolute); err == nil && !info.IsDir() {
			return fmt.Errorf("theme input %q must be a directory", input)
		} else if err != nil && !errors.Is(err, fs.ErrNotExist) {
			return err
		}
	}

	return nil
}

func validateStore(alias string, store Store) error {
	if store.Data != "stores/"+alias {
		return fmt.Errorf("store %q data must be stores/%s", alias, alias)
	}
	if !ValidDomain(store.Domain) {
		return fmt.Errorf("store %q must have a single-label myshopify.com domain", alias)
	}
	if store.ThemeID != "" && !ValidThemeID(store.ThemeID) {
		return fmt.Errorf("store %q has an invalid theme_id", alias)
	}
	if store.AuthAlias != "" && !fsutil.Segment(store.AuthAlias) {
		return fmt.Errorf("store %q has an invalid auth_alias", alias)
	}
	if binding := store.Connector; binding != nil {
		if !remotePattern.MatchString(binding.Remote) || !validBranch(binding.Branch) || !ValidThemeID(binding.ThemeID) {
			return fmt.Errorf("store %q connector must declare a Git remote name, branch and numeric theme_id", alias)
		}
	}
	return nil
}

func validBranch(branch string) bool {
	if branch == "" || branch == "@" || branch == "HEAD" || strings.HasPrefix(branch, "-") ||
		strings.HasSuffix(branch, ".") || strings.Contains(branch, "..") || strings.Contains(branch, "@{") ||
		strings.ContainsAny(branch, "~^:?*[\\ \x00\r\n\t\x7f") {
		return false
	}
	for _, component := range strings.Split(branch, "/") {
		if component == "" || strings.HasPrefix(component, ".") || strings.HasSuffix(component, ".lock") {
			return false
		}
	}
	return true
}

func (p Project) inputPaths() []string {
	paths := []string{p.Config.Source, "overlays"}
	aliases := make([]string, 0, len(p.Config.Stores))
	for alias := range p.Config.Stores {
		aliases = append(aliases, alias)
	}
	sort.Strings(aliases)
	for _, alias := range aliases {
		store := p.Config.Stores[alias]
		paths = append(paths, store.Data)
	}
	return paths
}

func overlapsControl(relative string) bool {
	for _, reserved := range append(safepath.TemplateRoots(), ConfigName, StateDir, DefaultOut, safepath.SnapshotRoot, ".git", ".gitignore") {
		if fsutil.Overlap(relative, reserved) {
			return true
		}
	}
	return false
}

func (p Project) SelectStore(alias string) (string, Store, error) {
	if alias == "" && len(p.Config.Stores) == 1 {
		for alias, store := range p.Config.Stores {
			return alias, store, nil
		}
	}
	if alias == "" {
		return "", Store{}, errors.New("select a store explicitly for a multi-store project")
	}
	store, ok := p.Config.Stores[alias]
	if !ok {
		return "", Store{}, fmt.Errorf("store alias %q is not configured", alias)
	}
	return alias, store, nil
}

// LegacyAuditScope identifies v1 records at the original configuration root.
// It is only for reading history, never for authorizing a current operation.
func (p Project) LegacyAuditScope() string {
	return fsutil.Hash([]byte(p.ConfigRoot + "\x00" + p.Config.Project))
}

func (p Project) ThemeContext() (themecontext.Context, error) {
	return themecontext.NewWithSource(p.RepoRoot, p.Root, p.Config.Theme.Key, p.Config.Source)
}

// RemotePolicy protects the union of project-wide and store-specific rules.
func (p Project) RemotePolicy(alias string) (pathpolicy.Policy, error) {
	_, store, err := p.SelectStore(alias)
	if err != nil {
		return pathpolicy.Policy{}, err
	}
	patterns := append([]string{}, p.Config.RemoteOwnedPatterns...)
	patterns = append(patterns, store.RemoteOwnedPatterns...)
	return pathpolicy.New(patterns)
}

// OutputPath resolves an output relative to the project root, away from inputs and
// control state. The default output for a store is dist/<alias>.
func (p Project) OutputPath(alias, out string) (string, error) {
	alias, _, err := p.SelectStore(alias)
	if err != nil {
		return "", err
	}
	if out == "" {
		out = filepath.Join(DefaultOut, alias)
	}
	if !filepath.IsAbs(out) {
		if !fsutil.Relative(filepath.ToSlash(out)) {
			return "", fmt.Errorf("invalid output path %q", out)
		}
		out = filepath.Join(p.Root, out)
	}
	relative, err := fsutil.RelativeTo(p.Root, out)
	if err != nil {
		return "", err
	}
	if !safepath.StoreOutput(relative, alias) {
		return "", fmt.Errorf("输出仅允许 dist/%s 或 snapshots/%s/<id>/theme", alias, alias)
	}
	destination, err := fsutil.Resolve(p.Root, relative)
	if err != nil {
		return "", err
	}
	if err := p.checkDestination(destination, true); err != nil {
		return "", err
	}
	return destination, nil
}

// IndependentFile confines a governance file to the project, outside all theme
// inputs, generated outputs and private state, including filesystem aliases.
func (p Project) IndependentFile(relative string) (string, error) {
	absolute, err := fsutil.Resolve(p.Root, relative)
	if err != nil {
		return "", err
	}
	return absolute, p.checkDestination(absolute, false)
}

// EvidencePath resolves an explicit project-relative or absolute archive destination.
func (p Project) EvidencePath(out string) (string, error) {
	if out == "" {
		return "", errors.New("evidence export requires an output path")
	}
	if !filepath.IsAbs(out) {
		out = filepath.Join(p.Root, out)
	}
	destination, err := fsutil.Absolute(out)
	if err != nil {
		return "", err
	}
	if err := p.checkDestination(destination, false); err != nil {
		return "", err
	}
	return destination, nil
}

func (p Project) checkDestination(destination string, buildOutput bool) error {
	for _, root := range []string{p.ConfigRoot, p.RepoRoot} {
		if root == "" {
			continue
		}
		for _, name := range append(safepath.TemplateRoots(), ConfigName, ".git", ".gitignore", StateDir, DefaultOut, safepath.SnapshotRoot) {
			if buildOutput && root == p.Root && (name == DefaultOut || name == safepath.SnapshotRoot) {
				continue
			}
			overlap, err := fsutil.PathsOverlap(filepath.Join(root, name), destination)
			if err != nil {
				return err
			}
			if overlap {
				return fmt.Errorf("output overlaps protected project control path %q", name)
			}
		}
	}
	protected := append(p.inputPaths(), "stores", ConfigName, StateDir, ".git", ".gitignore")
	protected = append(protected, safepath.TemplateRoots()...)
	if !buildOutput {
		protected = append(protected, DefaultOut, safepath.SnapshotRoot)
	}
	for _, name := range protected {
		overlap, err := fsutil.PathsOverlap(filepath.Join(p.Root, name), destination)
		if err != nil {
			return err
		}
		if overlap {
			return fmt.Errorf("output %q overlaps protected project path %q", destination, name)
		}
	}
	return nil
}

// Digest binds a store declaration, including its domain and declared CLI identity.
func (s Store) Digest() string { b, _ := json.Marshal(s); return fsutil.Hash(b) }

// Digest binds the complete, expanded project configuration.
func (c Config) Digest() string { b, _ := json.Marshal(c); return fsutil.Hash(b) }
