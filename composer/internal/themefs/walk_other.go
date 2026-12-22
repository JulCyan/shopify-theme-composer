//go:build !unix

package themefs

import (
	"fmt"
	"os"
)

type walkDir struct {
	file *os.File
	root *os.Root
}

func openWalkDir(parent *walkDir, name string) (*walkDir, error) {
	var root *os.Root
	var err error
	if parent == nil {
		root, err = os.OpenRoot(name)
	} else {
		info, statErr := parent.root.Lstat(name)
		if statErr != nil {
			return nil, statErr
		}
		if !info.IsDir() {
			return nil, fmt.Errorf("theme path %q must be a real directory", name)
		}
		root, err = parent.root.OpenRoot(name)
	}
	if err != nil {
		return nil, err
	}
	file, err := root.Open(".")
	if err != nil {
		root.Close()
		return nil, err
	}
	return &walkDir{file, root}, nil
}

func (dir *walkDir) openFile(name string) (*os.File, error) {
	info, err := dir.root.Lstat(name)
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() {
		return nil, fmt.Errorf("theme path %q must be a regular file", name)
	}
	return dir.root.Open(name)
}
func (dir *walkDir) lstat(name string) (os.FileInfo, error) { return dir.root.Lstat(name) }

func (dir *walkDir) close() {
	dir.file.Close()
	dir.root.Close()
}
