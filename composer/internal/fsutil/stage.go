package fsutil

import (
	"crypto/rand"
	"encoding/hex"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
)

func randomID() string {
	var data [16]byte
	rand.Read(data[:])
	return hex.EncodeToString(data[:])
}

// PublishDirectory builds a complete sibling staging directory before moving it into
// place. replace validates an existing destination, or may be nil to require absence.
func PublishDirectory(root, relative string, populate, replace func(string) error) error {
	return publishDirectory(root, relative, populate, replace, false)
}

// PublishReservedDirectory creates a previously absent directory under a name
// already reserved by its caller (the init lock or a new random run ID).
func PublishReservedDirectory(root, relative string, populate func(string) error) error {
	return publishDirectory(root, relative, populate, nil, true)
}

func publishDirectory(root, relative string, populate, replace func(string) error, reserved bool) error {
	if _, err := Resolve(root, relative); err != nil {
		return err
	}
	confined, err := os.OpenRoot(root)
	if err != nil {
		return err
	}
	defer confined.Close()
	rel := filepath.FromSlash(relative)
	parent := filepath.Dir(rel)
	key := ".composer-publish-" + Hash([]byte(PathKey(filepath.Base(rel))))[:24]
	if err := checkLegacyLock(root, filepath.ToSlash(filepath.Join(parent, key))); err != nil {
		return err
	}
	// Mutable project outputs have one private lock per canonical name. An
	// external create-only export locks its parent without leaving control files.
	if !reserved {
		lockDir := parent
		if replace != nil {
			lockDir = ".composer/locks/outputs/" + Hash([]byte(PathKey(relative)))
			if err := MkdirAll(root, lockDir, 0700); err != nil {
				return err
			}
		}
		unlock, err := lockDirectory(root, lockDir)
		if err != nil {
			return fmt.Errorf("lock output %s: %w", relative, err)
		}
		defer unlock()
	}
	stage := filepath.Join(parent, ".composer-stage-"+randomID())
	if err := confined.Mkdir(stage, 0o755); err != nil {
		return err
	}
	defer confined.RemoveAll(stage)
	if err := populate(filepath.Join(root, stage)); err != nil {
		return err
	}
	if _, err := Resolve(root, relative); err != nil {
		return err
	}
	info, err := confined.Lstat(rel)
	exists := err == nil
	if err != nil && !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	if exists {
		if replace == nil || !info.IsDir() {
			return fmt.Errorf("destination already exists: %s", relative)
		}
		if err := replace(filepath.Join(root, rel)); err != nil {
			return err
		}
	}
	directory, err := confined.Open(parent)
	if err != nil {
		return err
	}
	defer directory.Close()
	if err := publishRename(directory, filepath.Base(stage), directory, filepath.Base(rel), exists); err != nil {
		return fmt.Errorf("publish directory %s: %w", relative, err)
	}
	if exists {
		if err := confined.RemoveAll(stage); err != nil {
			return fmt.Errorf("published directory but cleanup failed at %s: %w", stage, err)
		}
	}
	return nil
}

// Lock protects the stable parent directory of an init or manifest. Neither
// path needs a persistent control file in the user's directory.
func Lock(root, legacy string) (func() error, error) {
	if err := checkLegacyLock(root, legacy); err != nil {
		return nil, err
	}
	return lockDirectory(root, filepath.Dir(legacy))
}

func checkLegacyLock(root, legacy string) error {
	name, err := Resolve(root, legacy)
	if err != nil {
		return err
	}
	_, err = os.Lstat(name)
	if errors.Is(err, fs.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	return fmt.Errorf("legacy directory lock at %s: inspect its holder before migration", legacy)
}

// Exchange swaps existing names atomically and retains both inodes. Callers
// resolve each relative path under root before preparing the publication.
func Exchange(root *os.Root, left, right string) error {
	a, err := root.Open(filepath.Dir(left))
	if err != nil {
		return err
	}
	defer a.Close()
	b, err := root.Open(filepath.Dir(right))
	if err != nil {
		return err
	}
	defer b.Close()
	return publishRename(a, filepath.Base(left), b, filepath.Base(right), true)
}
