//go:build darwin || linux

package backfill

import (
	"errors"
	"os"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
	"golang.org/x/sys/unix"
)

// Lock the stable state directory. The kernel releases this lock when a process dies.
func lockStore(root, relative string, shared bool) (func() error, error) {
	directory, err := fsutil.Resolve(root, relative)
	if err != nil {
		return nil, err
	}
	fd, err := unix.Open(directory, unix.O_RDONLY|unix.O_DIRECTORY|unix.O_NOFOLLOW|unix.O_CLOEXEC, 0)
	if err != nil {
		return nil, err
	}
	file := os.NewFile(uintptr(fd), directory)
	mode := unix.LOCK_EX
	if shared {
		mode = unix.LOCK_SH
	}
	if err := unix.Flock(fd, mode|unix.LOCK_NB); err != nil {
		file.Close()
		if errors.Is(err, unix.EWOULDBLOCK) {
			return nil, runstate.ErrLocked
		}
		return nil, err
	}
	return file.Close, nil
}
