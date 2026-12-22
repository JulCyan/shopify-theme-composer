//go:build darwin || linux

package fsutil

import (
	"errors"
	"io/fs"
	"os"

	"golang.org/x/sys/unix"
)

func lockDirectory(root, relative string) (func() error, error) {
	confined, err := os.OpenRoot(root)
	if err != nil {
		return nil, err
	}
	defer confined.Close()
	if relative != "." {
		if _, err := Resolve(root, relative); err != nil {
			return nil, err
		}
	}
	directory, err := confined.OpenFile(relative, unix.O_DIRECTORY|unix.O_NOFOLLOW|os.O_RDONLY, 0)
	if err != nil {
		return nil, err
	}
	if err := unix.Flock(int(directory.Fd()), unix.LOCK_EX|unix.LOCK_NB); err != nil {
		directory.Close()
		if errors.Is(err, unix.EWOULDBLOCK) {
			return nil, fs.ErrExist
		}
		return nil, err
	}
	return directory.Close, nil
}
