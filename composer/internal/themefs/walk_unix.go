//go:build unix

package themefs

import (
	"os"
	"path/filepath"

	"golang.org/x/sys/unix"
)

type walkDir struct{ file *os.File }

func openWalkDir(parent *walkDir, name string) (*walkDir, error) {
	const flags = unix.O_RDONLY | unix.O_CLOEXEC | unix.O_DIRECTORY | unix.O_NOFOLLOW | unix.O_NONBLOCK
	var file *os.File
	var err error
	if parent == nil {
		file, err = os.OpenFile(name, flags, 0)
	} else {
		file, err = parent.open(name, flags)
	}
	if err != nil {
		return nil, err
	}
	return &walkDir{file}, nil
}

func (dir *walkDir) open(name string, flags int) (*os.File, error) {
	fd, err := unix.Openat(int(dir.file.Fd()), name, flags, 0)
	path := filepath.Join(dir.file.Name(), name)
	if err != nil {
		return nil, &os.PathError{Op: "openat", Path: path, Err: err}
	}
	return os.NewFile(uintptr(fd), path), nil
}

func (dir *walkDir) openFile(name string) (*os.File, error) {
	return dir.open(name, unix.O_RDONLY|unix.O_CLOEXEC|unix.O_NOFOLLOW|unix.O_NONBLOCK)
}

func (dir *walkDir) lstat(name string) (os.FileInfo, error) {
	// Check the public binding independently of the pinned read handle.
	return os.Lstat(filepath.Join(dir.file.Name(), name))
}

func (dir *walkDir) close() { dir.file.Close() }
