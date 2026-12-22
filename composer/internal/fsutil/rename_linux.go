//go:build linux

package fsutil

import (
	"os"

	"golang.org/x/sys/unix"
)

func publishRename(source *os.File, staging string, target *os.File, destination string, replace bool) error {
	flags := uint(unix.RENAME_NOREPLACE)
	if replace {
		flags = unix.RENAME_EXCHANGE
	}
	return unix.Renameat2(int(source.Fd()), staging, int(target.Fd()), destination, flags)
}
