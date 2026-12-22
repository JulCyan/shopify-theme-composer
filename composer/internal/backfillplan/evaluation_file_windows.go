//go:build windows

package backfillplan

import (
	"errors"
	"fmt"
	"io"
	"os"
	"syscall"
)

func openRegularEvaluationFile(path string) (*os.File, bool, error) {
	pathPointer, err := syscall.UTF16PtrFromString(path)
	if err != nil {
		return nil, true, err
	}
	handle, err := syscall.CreateFile(
		pathPointer,
		syscall.GENERIC_READ,
		syscall.FILE_SHARE_READ|syscall.FILE_SHARE_WRITE|syscall.FILE_SHARE_DELETE,
		nil,
		syscall.OPEN_EXISTING,
		syscall.FILE_FLAG_OPEN_REPARSE_POINT,
		0,
	)
	if err != nil {
		if errors.Is(err, syscall.ERROR_FILE_NOT_FOUND) || errors.Is(err, syscall.ERROR_PATH_NOT_FOUND) {
			return nil, false, nil
		}
		return nil, true, err
	}
	file := os.NewFile(uintptr(handle), path)
	if file == nil {
		syscall.CloseHandle(handle)
		return nil, true, fmt.Errorf("open content-addressed evaluation descriptor")
	}
	info, err := file.Stat()
	if err != nil {
		file.Close()
		return nil, true, err
	}
	if !info.Mode().IsRegular() || info.Mode()&os.ModeSymlink != 0 {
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
