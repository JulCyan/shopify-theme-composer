//go:build !darwin && !linux

package fsutil

import (
	"errors"
	"os"
	"path/filepath"
)

func publishRename(source *os.File, staging string, target *os.File, destination string, replace bool) error {
	if replace {
		return errors.New("atomic directory replacement is unavailable on this platform")
	}
	return os.Rename(filepath.Join(source.Name(), staging), filepath.Join(target.Name(), destination))
}
