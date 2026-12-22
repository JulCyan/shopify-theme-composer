//go:build darwin || linux

package dev

import (
	"os"
	"path/filepath"
	"testing"
)

func TestFakeNativeDeliversEditorSaveDuringUpload(t *testing.T) {
	f := fakeNativeTransport{t: t, runtime: t.TempDir(), remote: t.TempDir()}
	tree := filepath.Join(f.remote, "tree")
	const template = "templates/index.json"
	const css = "assets/base.css"
	for _, root := range []string{f.runtime, tree} {
		write(t, filepath.Join(root, template), `{"sections":{},"order":[],"value":1}`)
		write(t, filepath.Join(root, css), "before")
	}
	f.reconcile()
	write(t, filepath.Join(f.runtime, css), "after")
	// The Editor saves after this poll took its snapshot, before it finishes uploading CSS.
	frame := f.read(tree)
	f.publish(tree, template, `{"sections":{},"order":[],"value":2}`)
	f.syncFrame(frame)
	if contents(filepath.Join(tree, css)) != "after" || contents(filepath.Join(f.runtime, template)) != `{"sections":{},"order":[],"value":1}` {
		t.Fatal("first poll did not use the captured snapshot")
	}
	f.tick()
	if got := contents(filepath.Join(f.runtime, template)); got != `{"sections":{},"order":[],"value":2}` {
		t.Fatal("next poll missed Editor save", got)
	}
	f.tick()
	if got := contents(filepath.Join(f.remote, "native-selected")); got != css+"\n" {
		t.Fatal("unexpected uploads", got)
	}
}

func TestFakeNativeInitialReconciliationPreservesIdenticalJSON(t *testing.T) {
	runtime, remote := t.TempDir(), t.TempDir()
	names := []string{"config/settings_data.json", "templates/index.json"}
	before := make(map[string]os.FileInfo, len(names))
	for _, name := range names {
		write(t, filepath.Join(runtime, name), `{"sections":{},"order":[],"value":1}`)
		write(t, filepath.Join(remote, "tree", name), `{"sections":{},"order":[],"value":1}`)
		info, err := os.Stat(filepath.Join(runtime, name))
		if err != nil {
			t.Fatal(err)
		}
		before[name] = info
	}
	transport := fakeNativeTransport{t: t, runtime: runtime, remote: remote}
	transport.reconcile()
	for _, name := range names {
		after, err := os.Stat(filepath.Join(runtime, name))
		if err != nil {
			t.Fatal(err)
		}
		if !os.SameFile(before[name], after) {
			t.Errorf("initial reconciliation replaced identical JSON: %s", name)
		}
	}
}

func TestFakeNativeReconciliationKeepsActualRemoteChanges(t *testing.T) {
	for _, tc := range []struct{ name, local string }{
		{"missing", ""},
		{"changed", `{"sections":{},"order":[],"value":1}`},
		{"different-format", "{\n  \"sections\": {}, \"order\": [], \"value\": 2\n}\n"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			runtime, remote := t.TempDir(), t.TempDir()
			const name = "templates/index.json"
			if tc.local != "" {
				write(t, filepath.Join(runtime, name), tc.local)
			}
			write(t, filepath.Join(remote, "tree", name), `{"sections":{},"order":[],"value":2}`)
			transport := fakeNativeTransport{t: t, runtime: runtime, remote: remote}
			transport.reconcile()
			if got := contents(filepath.Join(runtime, name)); got != `{"sections":{},"order":[],"value":2}` {
				t.Fatal("initial reconciliation lost a real remote change", got)
			}
			write(t, filepath.Join(remote, "tree", name), `{"sections":{},"order":[],"value":3}`)
			transport.tick()
			if got := contents(filepath.Join(runtime, name)); got != `{"sections":{},"order":[],"value":3}` {
				t.Fatal("polling lost a real Editor change", got)
			}
		})
	}
}
