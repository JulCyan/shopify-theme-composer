package runstate

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"os/user"
	"path"
	"runtime"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
)

// userLeaseLocation chooses the kernel-UID directory for every current lock.
// Legacy locations are only inspected for a live lease during migration.
func userLeaseLocation(key string) (string, string, error) {
	root, err := physicalUserLockRoot()
	if err != nil {
		return "", "", err
	}
	caches := map[string]bool{}
	if old, err := os.UserCacheDir(); err == nil && old != "" {
		caches[old] = true
	}
	standard := ".cache"
	if runtime.GOOS == "darwin" {
		standard = "Library/Caches"
	}
	if home, err := os.UserHomeDir(); err == nil && home != "" {
		caches[path.Join(home, standard)] = true
	}
	if u, err := user.Current(); err == nil && u.HomeDir != "" {
		caches[path.Join(u.HomeDir, standard)] = true
	}
	for cache := range caches {
		if err := probeLegacyLease(cache, path.Join("shopify-theme-composer", "locks", key)); err != nil {
			return "", "", err
		}
	}
	if parent := path.Dir(key); parent != "." {
		if err := fsutil.MkdirAll(root, parent, 0700); err != nil {
			return "", "", err
		}
	}
	return root, key, nil
}

func probeLegacyLease(root, name string) error {
	absolute, err := fsutil.Resolve(root, name)
	if err != nil {
		return err
	}
	info, err := os.Lstat(absolute)
	if errors.Is(err, fs.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	if !info.Mode().IsRegular() {
		return fmt.Errorf("expected a regular file: inspect legacy lock %s", absolute)
	}
	release, err := targetLock(root, name)
	if err != nil {
		return err
	}
	return release()
}

// AcquireShopifySession waits for one short-lived remote CLI command.
func AcquireShopifySession(ctx context.Context) (*os.File, error) {
	for {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		root, name, err := userLeaseLocation("shopify-session")
		if err == nil {
			var lease *os.File
			lease, err = openLease(root, name)
			if err == nil {
				return lease, nil
			}
		}
		if !errors.Is(err, ErrLocked) {
			return nil, err
		}
		select {
		case <-ctx.Done():
			return nil, ctx.Err()
		case <-time.After(25 * time.Millisecond):
		}
	}
}
