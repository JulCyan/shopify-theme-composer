package project

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/safepath"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/themeenv"
)

func gitRoot(root string) (string, error) {
	for directory := root; ; directory = filepath.Dir(directory) {
		info, err := os.Lstat(filepath.Join(directory, ".git"))
		if err == nil {
			if info.IsDir() || info.Mode().IsRegular() {
				return directory, nil
			}
			return "", fmt.Errorf("invalid Git worktree marker in %s", directory)
		}
		if !errors.Is(err, fs.ErrNotExist) {
			return "", err
		}
		if directory == filepath.Dir(directory) {
			return "", nil
		}
	}
}

func checkTrackedOutputs(ctx context.Context, root string) error {
	worktree, err := gitRoot(root)
	if err != nil || worktree == "" {
		return err
	}
	prefix, err := filepath.Rel(worktree, root)
	if err != nil {
		return err
	}
	paths := []string{filepath.Join(prefix, StateDir), filepath.Join(prefix, DefaultOut), filepath.Join(prefix, safepath.SnapshotRoot)}
	args := []string{"-C", worktree, "--literal-pathspecs", "ls-files", "-z", "--"}
	for _, path := range paths {
		args = append(args, filepath.ToSlash(path))
	}
	data, err := gitCommand(ctx, args...).Output()
	if err != nil {
		return fmt.Errorf("check tracked Composer paths with Git: %w", err)
	}
	if len(data) > 0 {
		return errors.New("Composer runtime or build paths are already tracked by Git. Resolve the tracked files before initializing.")
	}
	return nil
}

func gitCommand(ctx context.Context, args ...string) *exec.Cmd {
	return themeenv.GitCommandContext(ctx, args...)
}
