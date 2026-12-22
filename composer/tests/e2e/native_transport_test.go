package e2e

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"testing"
)

// This fixture models the native CLI's file transport, independently of the
// Composer owner and backfill implementations. It never acknowledges runstate.
type fakeNativeTransport struct {
	t               *testing.T
	runtime, remote string
	ignore          []string
	local, observed map[string]string
}

func (f *fakeNativeTransport) ignored(name string) bool {
	for _, pattern := range f.ignore {
		if strings.HasPrefix(pattern, "/^") && strings.HasSuffix(pattern, "$/") {
			if regexp.MustCompile(pattern[1 : len(pattern)-1]).MatchString(name) {
				return true
			}
			continue
		}
		matched, err := path.Match(pattern, name)
		if err != nil {
			f.t.Fatal(err)
		}
		if matched {
			return true
		}
	}
	return false
}

func (f *fakeNativeTransport) read(root string) map[string]string {
	files := map[string]string{}
	err := filepath.WalkDir(root, func(name string, entry fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		rel, err := filepath.Rel(root, name)
		if err != nil || rel == "." {
			return err
		}
		rel = filepath.ToSlash(rel)
		first, _, _ := strings.Cut(rel, "/")
		if !slices.Contains([]string{"assets", "blocks", "config", "layout", "locales", "sections", "snippets", "templates"}, first) {
			if entry.IsDir() {
				return filepath.SkipDir
			}
			return nil
		}
		if entry.IsDir() || f.ignored(rel) {
			return nil
		}
		if !entry.Type().IsRegular() {
			return fmt.Errorf("fake transport refuses nonregular file %s", rel)
		}
		data, err := os.ReadFile(name)
		if errors.Is(err, os.ErrNotExist) {
			return nil // The producer may replace a final path between observations.
		}
		if err == nil {
			files[rel] = string(data)
		}
		return err
	})
	if err != nil {
		f.t.Fatal(err)
	}
	return files
}

func (f *fakeNativeTransport) publish(root, name, data string) {
	file := filepath.Join(root, filepath.FromSlash(name))
	if err := os.MkdirAll(filepath.Dir(file), 0755); err != nil {
		f.t.Fatal(err)
	}
	staged, err := os.CreateTemp(filepath.Dir(root), ".native-*")
	if err != nil {
		f.t.Fatal(err)
	}
	if _, err = staged.WriteString(data); err == nil {
		err = staged.Chmod(0644)
	}
	err = errors.Join(err, staged.Close())
	if err == nil {
		err = os.Rename(staged.Name(), file)
	}
	if err != nil {
		f.t.Fatal(err)
	}
}

func (f *fakeNativeTransport) upload(name, data string) {
	if _, err := os.Stat(filepath.Join(f.remote, "no-native-upload")); err == nil {
		return
	}
	f.publish(filepath.Join(f.remote, "tree"), name, data)
	log, err := os.OpenFile(filepath.Join(f.remote, "native-selected"), os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0644)
	if err != nil {
		f.t.Fatal(err)
	}
	_, err = fmt.Fprintln(log, name)
	if err = errors.Join(err, log.Close()); err != nil {
		f.t.Fatal(err)
	}
}

func (f *fakeNativeTransport) reconcile() {
	remote := f.read(filepath.Join(f.remote, "tree"))
	for name, data := range remote {
		if strings.HasSuffix(name, ".json") {
			f.publish(f.runtime, name, data)
		}
	}
	f.local = f.read(f.runtime)
	for name, data := range f.local {
		if previous, exists := remote[name]; !exists || previous != data {
			f.upload(name, data)
		}
	}
	f.observed = f.read(filepath.Join(f.remote, "tree"))
}

func (f *fakeNativeTransport) tick() {
	remote := f.read(filepath.Join(f.remote, "tree"))
	for name, data := range remote {
		if previous, exists := f.observed[name]; strings.HasSuffix(name, ".json") && (!exists || previous != data) {
			f.publish(f.runtime, name, data)
			f.local[name] = data // Downloading an Editor save must not echo an upload.
		}
	}
	local := f.read(f.runtime)
	for name, data := range local {
		if previous, exists := f.local[name]; !exists || previous != data {
			if current, exists := remote[name]; !exists || current != data {
				f.upload(name, data)
			}
		}
	}
	// --nodelete: a missing runtime file never deletes its remote counterpart.
	f.local, f.observed = local, f.read(filepath.Join(f.remote, "tree"))
}
