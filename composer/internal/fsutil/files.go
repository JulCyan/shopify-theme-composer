package fsutil

import (
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"math"
	"os"
	"path/filepath"
)

func Hash(data []byte) string {
	sum := sha256.Sum256(data)
	return hex.EncodeToString(sum[:])
}

// ReadFile opens a project-relative regular file through a confined root.
func ReadFile(root, relative string) ([]byte, error) {
	return readFile(root, relative, -1)
}

// ReadFileLimit bounds regular-file reads, including files that grow after open.
func ReadFileLimit(root, relative string, limit int64) ([]byte, error) {
	if limit < 0 {
		return nil, errors.New("negative file size limit")
	}
	return readFile(root, relative, limit)
}

func readFile(root, relative string, limit int64) ([]byte, error) {
	absolute, err := Resolve(root, relative)
	if err != nil {
		return nil, err
	}
	info, err := os.Lstat(absolute)
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() {
		return nil, fmt.Errorf("path is not a regular file: %s", relative)
	}
	confined, err := os.OpenRoot(root)
	if err != nil {
		return nil, err
	}
	defer confined.Close()
	file, err := confined.Open(filepath.FromSlash(relative))
	if err != nil {
		return nil, err
	}
	defer file.Close()
	info, err = file.Stat()
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() {
		return nil, fmt.Errorf("path is not a regular file: %s", relative)
	}
	if limit >= 0 && limit < math.MaxInt64 {
		if info.Size() > limit {
			return nil, errors.New("file exceeds size limit")
		}
		data, err := io.ReadAll(io.LimitReader(file, limit+1))
		if int64(len(data)) > limit {
			return nil, errors.New("file exceeds size limit")
		}
		return data, err
	}
	return io.ReadAll(file)
}

func MkdirAll(root, relative string, mode fs.FileMode) error {
	if _, err := Resolve(root, relative); err != nil {
		return err
	}
	confined, err := os.OpenRoot(root)
	if err != nil {
		return err
	}
	defer confined.Close()
	return confined.MkdirAll(filepath.FromSlash(relative), mode)
}

func AtomicWrite(root, relative string, data []byte, mode fs.FileMode) error {
	return atomicFile(root, relative, data, mode, replaceDurable)
}

func AtomicCreate(root, relative string, data []byte, mode fs.FileMode) error {
	return atomicFile(root, relative, data, mode, createDurable)
}

type fileOperation int

const (
	createDurable fileOperation = iota
	replaceDurable
	createTemporary
)

// CreateTemporaryFile publishes a complete, closed file into a private
// disposable tool directory. Persistent outputs must use AtomicCreate.
func CreateTemporaryFile(root, relative string, data []byte, mode fs.FileMode) error {
	return atomicFile(root, relative, data, mode, createTemporary)
}

func atomicFile(root, relative string, data []byte, mode fs.FileMode, operation fileOperation) error {
	if _, err := Resolve(root, relative); err != nil {
		return err
	}
	confined, err := os.OpenRoot(root)
	if err != nil {
		return err
	}
	defer confined.Close()
	rel := filepath.FromSlash(relative)
	if info, err := confined.Lstat(rel); err == nil && !info.Mode().IsRegular() {
		return fmt.Errorf("write destination is not a regular file: %s", relative)
	} else if err != nil && !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	temporary := filepath.Join(filepath.Dir(rel), ".composer-write-"+randomID())
	file, err := confined.OpenFile(temporary, os.O_WRONLY|os.O_CREATE|os.O_EXCL, mode)
	if err != nil {
		return err
	}
	defer confined.Remove(temporary)
	if _, err := file.Write(data); err != nil {
		_ = file.Close()
		return err
	}
	if err := file.Chmod(mode.Perm()); err != nil {
		_ = file.Close()
		return err
	}
	if operation != createTemporary {
		if err := file.Sync(); err != nil {
			_ = file.Close()
			return err
		}
	}
	if err := file.Close(); err != nil {
		return err
	}
	if operation != replaceDurable {
		return confined.Link(temporary, rel)
	}
	return confined.Rename(temporary, rel)
}
