package project

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"os"
	"path/filepath"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/shopifyjson"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themecontext"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themefs"
	"gopkg.in/yaml.v3"
)

var ErrInitConflict = errors.New("initialization would overwrite an existing input")

// InitConflict reports the exact inputs this initialization would create.
type InitConflict struct {
	Path          string
	ProposedPaths []string
}

func (c *InitConflict) Error() string { return fmt.Sprintf("%s: %q", ErrInitConflict, c.Path) }
func (c *InitConflict) Unwrap() error { return ErrInitConflict }

type InitOptions struct {
	Root    string
	From    string
	Project string
	Stores  map[string]Store
	// Starter selects a bundled theme. Internal directory-only callers may leave
	// both Starter and From empty; the public init command defaults to Folio.
	Starter string
	// ValidateImport runs against the normalized, unpublished copy, never
	// the mutable input directory. The CLI supplies the theme validator.
	ValidateImport func(context.Context, string) error
}

func Init(options InitOptions) (Project, error) {
	return InitContext(context.Background(), options)
}

func InitContext(ctx context.Context, options InitOptions) (Project, error) {
	root, err := fsutil.Absolute(options.Root)
	if err != nil {
		return Project{}, err
	}
	if options.From != "" {
		source, err := fsutil.Absolute(options.From)
		if err != nil {
			return Project{}, err
		}
		if info, err := os.Stat(source); err != nil {
			return Project{}, err
		} else if !info.IsDir() {
			return Project{}, errors.New("theme import source must be a directory")
		}
		inside, err := fsutil.PathWithin(source, root)
		if err != nil {
			return Project{}, err
		}
		if inside {
			return Project{}, errors.New("project cannot be initialized inside its theme import source")
		}
		options.From = source
	}
	id := options.Project
	if id == "" {
		id = filepath.Base(root)
		if !fsutil.Segment(id) {
			id = "project-" + fsutil.Hash([]byte(root))[:12]
		}
	}
	stores := options.Stores
	if len(stores) == 0 {
		stores = map[string]Store{"alpha": {Domain: ExampleDomain}}
	}
	config := Config{Version: 2, Project: id, Theme: Theme{Key: "default", Root: "."}, Source: themecontext.DefaultSource, Stores: maps.Clone(stores)}
	configData, err := yaml.Marshal(config)
	if err != nil {
		return Project{}, err
	}
	applyDefaults(&config)
	repoRoot, err := gitRoot(root)
	if err != nil {
		return Project{}, err
	}
	if repoRoot == "" {
		repoRoot = root
	}
	p := Project{Root: root, ConfigRoot: root, RepoRoot: repoRoot, Config: config}
	if err := p.Validate(); err != nil {
		return Project{}, err
	}
	documents, err := projectDocuments(config, options)
	if err != nil {
		return Project{}, err
	}

	if err := checkTrackedOutputs(ctx, root); err != nil {
		return Project{}, err
	}
	populate := func(directory string) error {
		if err := ctx.Err(); err != nil {
			return err
		}
		write := func(name string, mode fs.FileMode, data []byte) error {
			if strings.EqualFold(filepath.Ext(name), ".json") {
				var err error
				data, err = shopifyjson.SourceBytes(data)
				if err != nil {
					return fmt.Errorf("import theme JSON %s: %w", name, err)
				}
			}
			if fileParent := filepath.ToSlash(filepath.Dir(name)); fileParent != "." {
				if err := fsutil.MkdirAll(directory, fileParent, 0o755); err != nil {
					return err
				}
			}
			return fsutil.AtomicWrite(directory, name, data, mode)
		}
		if options.From != "" {
			if err := themefs.WalkTheme(ctx, options.From, false, write); err != nil {
				return err
			}
			if _, err := fsutil.ReadFile(directory, "layout/theme.liquid"); err != nil {
				return fmt.Errorf("请用 --from 选择直接包含 layout/theme.liquid 的主题目录: %w", err)
			}
			if options.ValidateImport != nil {
				return options.ValidateImport(ctx, directory)
			}
			return nil
		}
		return walkStarter(ctx, options.Starter, write)
	}
	if info, err := os.Stat(root); errors.Is(err, fs.ErrNotExist) {
		parent := filepath.Dir(root)
		if err := os.MkdirAll(parent, 0o755); err != nil {
			return Project{}, err
		}
		err = fsutil.PublishDirectory(parent, filepath.Base(root), func(stage string) error {
			if err := fsutil.MkdirAll(stage, config.Source, 0o755); err != nil {
				return err
			}
			if err := populate(filepath.Join(stage, config.Source)); err != nil {
				return err
			}
			return initializeProjectLayout(ctx, stage, config, configData, documents...)
		}, nil)
		if err != nil {
			return Project{}, err
		}
		return p, nil
	} else if err != nil {
		return Project{}, err
	} else if !info.IsDir() {
		return Project{}, errors.New("project root must be a directory")
	}
	unlock, err := fsutil.Lock(root, ".composer-init-lock")
	if err != nil {
		return Project{}, fmt.Errorf("lock project initialization: %w", err)
	}
	defer unlock()
	dirs := []string{config.Source, "overlays", "stores"}
	paths := append([]string{ConfigName}, dirs...)
	for _, file := range documents {
		paths = append(paths, file.name)
	}
	for _, name := range paths {
		if _, err := os.Lstat(filepath.Join(root, name)); err == nil {
			// CLI reports directories first, then the configuration and guides.
			var proposed []string
			for _, dir := range dirs {
				proposed = append(proposed, dir+"/")
			}
			proposed = append(proposed, ConfigName)
			for _, file := range documents {
				proposed = append(proposed, file.name)
			}
			return Project{}, &InitConflict{Path: name, ProposedPaths: proposed}
		} else if !errors.Is(err, fs.ErrNotExist) {
			return Project{}, err
		}
	}
	if err := fsutil.PublishReservedDirectory(root, config.Source, populate); err != nil {
		return Project{}, err
	}
	if err := initializeProjectLayout(ctx, root, config, configData, documents...); err != nil {
		return Project{}, fmt.Errorf("source imported to %s; control initialization failed; source was preserved: %w", config.Source, err)
	}
	return p, nil
}

// initializeProjectLayout creates Composer inputs and project guides. Ignore policy belongs to
// the project owner; initialization never reads or changes .gitignore.
func initializeProjectLayout(ctx context.Context, root string, config Config, data []byte, documents ...initialFile) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	directories := []string{"overlays", "stores"}
	for alias := range config.Stores {
		directories = append(directories, "stores/"+alias)
	}
	for _, name := range directories {
		if err := ctx.Err(); err != nil {
			return err
		}
		destination, err := fsutil.Resolve(root, name)
		if err != nil {
			return err
		}
		if err := os.Mkdir(destination, 0o755); err != nil {
			return err
		}
	}
	if err := seedStoreData(ctx, root, config); err != nil {
		return err
	}
	controls := DefaultControls()
	for _, name := range []string{"overlays/manifest.json", "overlays/patches.json"} {
		if err := ctx.Err(); err != nil {
			return err
		}
		if err := fsutil.AtomicCreate(root, name, []byte(controls[name]), 0o644); err != nil {
			return fmt.Errorf("control files partially initialized and preserved: %w", err)
		}
	}
	for _, file := range documents {
		if err := ctx.Err(); err != nil {
			return err
		}
		if err := fsutil.AtomicCreate(root, file.name, file.data, 0o644); err != nil {
			return fmt.Errorf("project guide initialization failed; imported inputs were preserved: %w", err)
		}
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := fsutil.AtomicCreate(root, ConfigName, data, 0o644); err != nil {
		return fmt.Errorf("control files initialized; configuration could not be created: %w", err)
	}
	return nil
}

// DefaultControls is shared by standalone init and isolated adoption.
func DefaultControls() map[string]string {
	return map[string]string{
		"overlays/manifest.json": `{"version":2,"id":"default-overlays","includeMode":"all","includes":[],"excludes":[],"stores":[],"allStores":true}` + "\n",
		"overlays/patches.json":  `{"version":2,"patches":[]}` + "\n",
	}
}
