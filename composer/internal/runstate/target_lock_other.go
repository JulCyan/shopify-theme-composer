//go:build !darwin && !linux

package runstate

import (
	"errors"
	"os"
)

func targetLock(root, name string) (func() error, error) { return lock(root, name) }

func openLease(root, name string) (*os.File, error) {
	return nil, errors.New("development target lease requires macOS or Linux")
}

func physicalUserLockRoot() (string, error) {
	return "", errors.New("physical user locks require macOS or Linux")
}

func openFileLease(root, name string, shared bool) (*os.File, error) {
	return openLease(root, name)
}
