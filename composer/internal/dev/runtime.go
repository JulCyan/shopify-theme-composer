package dev

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"
	"path/filepath"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

func writeManaged(ctx context.Context, dir, name string, before, desired theme.Tree) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	previous, had := before[name]
	next, exists := desired[name]
	if !had {
		if !exists {
			return nil
		}
		if err := fsutil.MkdirAll(dir, path.Dir(name), 0755); err != nil {
			return err
		}
		return fsutil.AtomicCreate(dir, name, next.Bytes, next.Mode)
	}
	return replaceRuntimeFile(ctx, dir, name, previous, next, exists)
}

// Publish through a reversible single-file rename so an editor saving between
// observation and publication cannot lose its inode. Keep unmatched preimages
// outside the native Shopify upload directory for inspection.
func replaceRuntimeFile(ctx context.Context, dir, name string, before, desired theme.File, exists bool) error {
	parent := filepath.Dir(dir)
	target := path.Join(filepath.Base(dir), name)
	if _, err := fsutil.Resolve(parent, target); err != nil {
		return err
	}
	root, err := os.OpenRoot(parent)
	if err != nil {
		return err
	}
	defer root.Close()
	if err := checkRuntimePreimage(root, target, before); err != nil {
		return err
	}
	stage, err := os.MkdirTemp(parent, ".runtime-write-")
	if err != nil {
		return err
	}
	stageName := filepath.Base(stage)
	staged := path.Join(stageName, "displaced")
	retained := false
	defer func() {
		if !retained {
			_ = root.Remove(staged)
			_ = root.Remove(stageName)
		}
	}()
	if exists {
		if err := fsutil.AtomicCreate(parent, staged, desired.Bytes, desired.Mode); err != nil {
			return err
		}
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	if exists {
		err = fsutil.Exchange(root, staged, target)
	} else {
		err = root.Rename(target, staged)
	}
	if err != nil {
		return err
	}
	if err := checkRuntimePreimage(root, staged, before); err != nil {
		retained = true
		if physical, statErr := root.Lstat(staged); !exists && statErr == nil && physical.Mode().IsRegular() {
			if restoreErr := root.Link(staged, target); restoreErr != nil && !errors.Is(restoreErr, fs.ErrExist) {
				err = errors.Join(err, restoreErr)
			}
		}
		return fmt.Errorf("%w: concurrent runtime content retained at %s: %v", errRuntimeUnsettled,
			filepath.Join(stage, "displaced"), err)
	}
	return nil
}

func checkRuntimePreimage(root *os.Root, name string, expected theme.File) error {
	info, err := root.Lstat(name)
	if err != nil {
		return err
	}
	if !info.Mode().IsRegular() || info.Mode().Perm() != expected.Mode.Perm() {
		return fmt.Errorf("runtime file type or mode changed at %s", name)
	}
	body, err := root.ReadFile(name)
	if err != nil {
		return err
	}
	if !bytes.Equal(body, expected.Bytes) {
		return fmt.Errorf("runtime file changed at %s", name)
	}
	return nil
}
