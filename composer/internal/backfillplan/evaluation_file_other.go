//go:build !darwin && !linux && !freebsd && !openbsd && !netbsd && !windows

package backfillplan

import (
	"fmt"
	"io"
	"os"
)

func openRegularEvaluationFile(path string) (*os.File, bool, error) {
	info, err := os.Lstat(path)
	if os.IsNotExist(err) {
		return nil, false, nil
	}
	if err != nil {
		return nil, true, err
	}
	if !info.Mode().IsRegular() || info.Mode()&os.ModeSymlink != 0 {
		return nil, true, fmt.Errorf("content-addressed evaluation target must be a regular file")
	}
	file, err := os.Open(path)
	if err != nil {
		return nil, true, err
	}
	openedInfo, err := file.Stat()
	if err != nil {
		file.Close()
		return nil, true, err
	}
	if !openedInfo.Mode().IsRegular() || !os.SameFile(info, openedInfo) {
		file.Close()
		return nil, true, fmt.Errorf("content-addressed evaluation target identity changed")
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
