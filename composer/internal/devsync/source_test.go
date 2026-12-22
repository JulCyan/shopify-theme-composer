package devsync

import (
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/testutil"
)

// Interleave a local save after owner checks and before publication. No
// goroutine, scheduler timing or filesystem polling is needed for this race.
func TestPublishRejectsRacingLocalSave(t *testing.T) {
	for _, kind := range []ChangeKind{ChangeModify, ChangeDelete, ChangeCreate} {
		t.Run(string(kind), func(t *testing.T) {
			root := testutil.Root(t)
			theme := testContext(t, root, root)
			const name = "templates/index.json"
			const source = "stores/alpha/" + name
			const editor = `{"from":"local editor"}`
			target := filepath.Join(root, source)
			before := []byte(`{"from":"base"}`)
			owner := testOwner(name, source, before, true, "")
			change := Change{Path: name, Kind: kind}
			if kind != ChangeCreate {
				writeTestFile(t, target, before)
			}
			if kind != ChangeDelete {
				change.After = testRuntimeFile(name, []byte(`{"from":"runtime"}`))
			}
			saveThenPublish := func(w sourceWrite) string {
				writeTestFile(t, target+".new", []byte(editor))
				if err := os.Rename(target+".new", target); err != nil {
					t.Fatal(err)
				}
				return w.publish()
			}
			var d Decision
			if kind == ChangeCreate {
				d = applyOwnerlessStoreJSON(theme, change, source, saveThenPublish)
			} else {
				d = apply(theme, change, &owner, saveThenPublish)
			}
			if d.Status != StatusBlocked || d.Reason != "source_changed_since_materialization" || d.SourceSHA256 != "" {
				t.Errorf("late save accepted: %+v", d)
			}
			if got, err := os.ReadFile(target); err != nil || string(got) != editor {
				t.Fatalf("lost local save: got %q, err %v", got, err)
			}
		})
	}
}

func TestPublishRejectsInPlaceEditsAndRemovedOwner(t *testing.T) {
	for _, kind := range []ChangeKind{ChangeModify, ChangeDelete} {
		for _, action := range []string{"bytes", "mode", "removed"} {
			t.Run(string(kind)+"/"+action, func(t *testing.T) {
				root := testutil.Root(t)
				const name = "templates/index.json"
				before := []byte(`{"a":1}`)
				owner := testOwner(name, "stores/alpha/"+name, before, true, "")
				target := filepath.Join(root, owner.SourcePath)
				writeTestFile(t, target, before)
				if err := os.Chmod(target, 0o644); err != nil {
					t.Fatal(err)
				}
				change := Change{Path: name, Kind: kind}
				if kind == ChangeModify {
					change.After = testRuntimeFile(name, []byte(`{"a":2}`))
				}
				want := before
				d := apply(testContext(t, root, root), change, &owner, func(w sourceWrite) string {
					switch action {
					case "bytes":
						want = []byte(`{"a":3}`) // Same inode and length as the original.
						writeTestFile(t, target, want)
					case "mode":
						if err := os.Chmod(target, 0o640); err != nil {
							t.Fatal(err)
						}
					case "removed":
						if err := os.Remove(target); err != nil {
							t.Fatal(err)
						}
					}
					return w.publish()
				})
				if d.Status != StatusBlocked || d.Reason != "source_changed_since_materialization" {
					t.Errorf("late %s accepted: %+v", action, d)
				}
				info, err := os.Lstat(target)
				if action == "removed" {
					if !errors.Is(err, fs.ErrNotExist) {
						t.Fatalf("restored removed target: %v", err)
					}
					return
				}
				if err != nil || (action == "mode" && info.Mode().Perm() != 0o640) {
					t.Fatalf("lost file or mode: %v %v", info, err)
				}
				if got := readTestFile(t, target); string(got) != string(want) {
					t.Fatalf("lost local edit: %q", got)
				}
			})
		}
	}
}

func TestPublishRejectsParentSymlinkAfterPreflight(t *testing.T) {
	for _, kind := range []ChangeKind{ChangeModify, ChangeDelete, ChangeCreate} {
		t.Run(string(kind), func(t *testing.T) {
			root, outside := testutil.Root(t), testutil.Root(t)
			const name = "templates/index.json"
			const source = "stores/alpha/" + name
			before := []byte(`{"a":1}`)
			owner := testOwner(name, source, before, true, "")
			target := filepath.Join(root, source)
			external := filepath.Join(outside, "index.json")
			if kind != ChangeCreate {
				writeTestFile(t, target, before)
				writeTestFile(t, external, before)
			}
			change := Change{Kind: kind, Path: name}
			if kind != ChangeDelete {
				change.After = testRuntimeFile(name, []byte(`{"a":2}`))
			}
			swapParent := func(w sourceWrite) string {
				parent := filepath.Dir(target)
				if err := os.MkdirAll(parent, 0o755); err != nil {
					t.Fatal(err)
				}
				if err := os.Rename(parent, parent+".previous"); err != nil {
					t.Fatal(err)
				}
				if err := os.Symlink(outside, parent); err != nil {
					t.Fatal(err)
				}
				return w.publish()
			}
			theme := testContext(t, root, root)
			var d Decision
			if kind == ChangeCreate {
				d = applyOwnerlessStoreJSON(theme, change, source, swapParent)
			} else {
				d = apply(theme, change, &owner, swapParent)
			}
			if d.Status != StatusBlocked || d.Reason != "owner_source_path_unsafe" {
				t.Errorf("unsafe path accepted: %+v", d)
			}
			body, err := os.ReadFile(external)
			if kind == ChangeCreate {
				if !errors.Is(err, fs.ErrNotExist) {
					t.Fatalf("outside file created: %v", err)
				}
			} else if err != nil || string(body) != string(before) {
				t.Fatalf("modified outside file: %q %v", body, err)
			}
		})
	}
}

func TestPublishPreservesDirectoryThatReplacedFile(t *testing.T) {
	for _, kind := range []ChangeKind{ChangeModify, ChangeDelete} {
		t.Run(string(kind), func(t *testing.T) {
			root := testutil.Root(t)
			const name = "templates/index.json"
			before := []byte(`{"a":1}`)
			owner := testOwner(name, "stores/alpha/"+name, before, true, "")
			target := filepath.Join(root, owner.SourcePath)
			writeTestFile(t, target, before)
			change := Change{Path: name, Kind: kind}
			if kind == ChangeModify {
				change.After = testRuntimeFile(name, []byte(`{"a":2}`))
			}
			file := filepath.Join(target, "preserve")
			d := apply(testContext(t, root, root), change, &owner, func(w sourceWrite) string {
				if err := os.Remove(target); err != nil {
					t.Fatal(err)
				}
				writeTestFile(t, file, []byte("saved"))
				return w.publish()
			})
			if d.Status != StatusBlocked || string(readTestFile(t, file)) != "saved" {
				t.Fatalf("directory displaced: %+v", d)
			}
		})
	}
}

func TestRestoreDisplacedNeverOverwritesLaterSave(t *testing.T) {
	for _, action := range []string{"recreated", "in-place", "replaced"} {
		t.Run(action, func(t *testing.T) {
			base := testutil.Root(t)
			root, err := os.OpenRoot(base)
			if err != nil {
				t.Fatal(err)
			}
			defer root.Close()
			const dest = "stores/alpha/templates/index.json"
			const moved = ".composer/devsync-test/original"
			first := []byte(`{"a":1}`)
			after := []byte(`{"a":2}`)
			latest := []byte(`{"a":3}`)
			writeTestFile(t, filepath.Join(base, moved), first)
			var candidate fs.FileInfo
			if action != "recreated" {
				writeTestFile(t, filepath.Join(base, dest), after)
				candidate, err = root.Lstat(dest)
				if err != nil {
					t.Fatal(err)
				}
			}
			if action == "replaced" {
				latest = after // Same bytes, different inode.
				writeTestFile(t, filepath.Join(base, dest+".new"), latest)
				if err := root.Rename(dest+".new", dest); err != nil {
					t.Fatal(err)
				}
			} else {
				writeTestFile(t, filepath.Join(base, dest), latest)
			}
			reason := restoreDisplaced(root, dest, moved, candidate, hashTestBytes(after))
			if !strings.HasPrefix(reason, "source_changed_since_materialization") || !strings.Contains(reason, filepath.Dir(moved)) {
				t.Fatalf("retained edit not reported: %s", reason)
			}
			if got := readTestFile(t, filepath.Join(base, dest)); string(got) != string(latest) {
				t.Fatalf("lost latest edit: %q", got)
			}
			if got := readTestFile(t, filepath.Join(base, moved)); string(got) != string(first) {
				t.Fatalf("lost first edit: %q", got)
			}
		})
	}
}

func TestInterruptedExchangeRetainsOwnershipForReview(t *testing.T) {
	root := testutil.Root(t)
	dir := filepath.Join(root, ".composer", "devsync-test")
	writeTestFile(t, filepath.Join(dir, "owner"), []byte("stores/alpha/templates/index.json"))
	if err := CheckRetained(root); err != nil {
		t.Fatal(err)
	}
	for _, file := range []string{"original", "original.undo"} {
		saved := filepath.Join(dir, file)
		writeTestFile(t, saved, []byte("not for logging"))
		var conflict *RetainedEdit
		if err := CheckRetained(root); !errors.As(err, &conflict) || conflict.Directory != ".composer/devsync-test" || strings.Contains(err.Error(), "not for logging") {
			t.Fatalf("%s: %v", file, err)
		}
		if err := os.Remove(saved); err != nil {
			t.Fatal(err)
		}
	}
	if err := CheckRetained(root); err != nil {
		t.Fatal(err)
	}
}
