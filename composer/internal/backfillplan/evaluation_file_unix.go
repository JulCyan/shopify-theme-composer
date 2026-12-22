//go:build darwin || linux || freebsd || openbsd || netbsd

package backfillplan

import (
	"errors"
	"fmt"
	"io"
	"os"
	"syscall"
)

func openRegularEvaluationFile(path string) (*os.File, bool, error) {
	fd, err := syscall.Open(path, syscall.O_RDONLY|syscall.O_NONBLOCK|syscall.O_NOFOLLOW|syscall.O_CLOEXEC, 0)
	if err != nil {
		if errors.Is(err, syscall.ENOENT) {
			return nil, false, nil
		}
		if errors.Is(err, syscall.ELOOP) {
			return nil, true, fmt.Errorf("content-addressed evaluation target must be a regular file")
		}
		return nil, true, err
	}
	file := os.NewFile(uintptr(fd), path)
	if file == nil {
		_ = syscall.Close(fd)
		return nil, true, fmt.Errorf("open content-addressed evaluation descriptor")
	}
	info, err := file.Stat()
	if err != nil {
		file.Close()
		return nil, true, err
	}
	if !info.Mode().IsRegular() {
		file.Close()
		return nil, true, fmt.Errorf("content-addressed evaluation target must be a regular file")
	}
	return file, true, nil
}

func readRegularEvaluationFile(path string) ([]byte, bool, error) {
	file, exists, err := openRegularEvaluationFile(path)
	if err != nil || !exists {
		return nil, exists, err
	}
	defer file.Close()
	body, err := io.ReadAll(file)
	if err != nil {
		return nil, true, err
	}
	return body, true, nil
}
