//go:build darwin

package fsutil

import (
	"os"

	"golang.org/x/sys/unix"
)

func publishRename(source *os.File, staging string, target *os.File, destination string, replace bool) error {
	flags := uint32(unix.RENAME_EXCL)
	if replace {
		flags = unix.RENAME_SWAP
	}
	return unix.RenameatxNp(int(source.Fd()), staging, int(target.Fd()), destination, flags)
}
