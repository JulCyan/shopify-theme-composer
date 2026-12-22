//go:build darwin || linux

package runstate

import (
	"errors"
	"os"
	"path/filepath"
	"strconv"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"golang.org/x/sys/unix"
)

// Keep the physical namespace independent of HOME, XDG, TMPDIR and
// os/user fallback behavior in static builds. The sticky, root-owned parent
// prevents another UID from renaming our verified private directory.
func physicalUserLockRoot() (string, error) {
	parent, err := fsutil.Absolute("/var/tmp")
	if err != nil {
		return "", err
	}
	var stat unix.Stat_t
	if err = unix.Lstat(parent, &stat); err != nil {
		return "", err
	}
	if stat.Uid != 0 || stat.Mode&unix.S_IFMT != unix.S_IFDIR || stat.Mode&0022 != 0 && stat.Mode&unix.S_ISVTX == 0 {
		return "", errors.New("OS lock parent must be a protected system directory")
	}
	uid := os.Getuid()
	root := filepath.Join(parent, "shopify-theme-composer-"+strconv.Itoa(uid))
	if err = os.Mkdir(root, 0700); err != nil && !errors.Is(err, os.ErrExist) {
		return "", err
	}
	if err = unix.Lstat(root, &stat); err != nil {
		return "", err
	}
	if int(stat.Uid) != uid || stat.Mode&unix.S_IFMT != unix.S_IFDIR || stat.Mode&07777 != 0700 {
		return "", errors.New("OS user lock directory requires matching ownership and mode 0700")
	}
	return root, nil
}

func targetLock(root, name string) (func() error, error) {
	file, err := openLease(root, name)
	if err != nil {
		return nil, err
	}
	return file.Close, nil
}
func openLease(root, name string) (*os.File, error) {
	return openFileLease(root, name, false)
}

func openFileLease(root, name string, shared bool) (*os.File, error) {
	if _, err := fsutil.Resolve(root, name); err != nil {
		return nil, err
	}
	confined, err := os.OpenRoot(root)
	if err != nil {
		return nil, err
	}
	defer confined.Close()
	// Stable inode shared by contenders. Older directory locks fail closed.
	file, err := confined.OpenFile(name, os.O_RDONLY|os.O_CREATE|unix.O_NOFOLLOW|unix.O_NONBLOCK, 0600)
	if err != nil {
		return nil, err
	}
	info, err := file.Stat()
	if err != nil || !info.Mode().IsRegular() {
		file.Close()
		return nil, errors.New("unexpected target lock entry; inspect previous owner")
	}
	mode := unix.LOCK_EX
	if shared {
		mode = unix.LOCK_SH
	}
	if err := unix.Flock(int(file.Fd()), mode|unix.LOCK_NB); err != nil {
		file.Close()
		if errors.Is(err, unix.EWOULDBLOCK) {
			return nil, ErrLocked
		}
		return nil, err
	}
	return file, nil
}
