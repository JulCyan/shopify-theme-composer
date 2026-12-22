package overlay

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"
)

func TestGitFileModeUsesOwnerExecuteBit(t *testing.T) {
	for mode, want := range map[fs.FileMode]string{0o655: GitFileModeRegular, 0o744: GitFileModeExecutable, 0o644: GitFileModeRegular, 0o755: GitFileModeExecutable} {
		if got := GitFileModeFromFileMode(mode); got != want {
			t.Errorf("mode %o = %s, want %s", mode, got, want)
		}
	}
}

func TestHashThemeFilesAllowsEmptyObservationButInspectionRejectsEmptyArtifact(t *testing.T) {
	want := sha256.Sum256([]byte(ThemeTreeHashAlgorithm + "\n"))
	for _, files := range [][]FrozenFile{nil, {}} {
		got, err := HashThemeFiles(files)
		if err != nil || got != hex.EncodeToString(want[:]) {
			t.Fatalf("empty observation hash = %q, %v", got, err)
		}
	}
	if _, err := InspectThemeTree(t.TempDir()); err == nil || !strings.Contains(err.Error(), "empty") {
		t.Fatalf("empty artifact inspection = %v", err)
	}
}

func TestContainedInspectionKeepsEmptyAndCancellationSemantics(t *testing.T) {
	root := t.TempDir()
	leaf := filepath.Join(root, "stores", "alpha")
	if err := os.MkdirAll(leaf, 0o755); err != nil {
		t.Fatal(err)
	}
	if got, err := inspectThemeTreeContained(context.Background(), root, leaf, treeScanOptions{allowEmpty: true}); err != nil || len(got.Files) != 0 {
		t.Fatalf("empty store = %+v, %v", got, err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	options := treeScanOptions{allowEmpty: true, hooks: &themeTreeTestHooks{beforeFinalRootCheck: cancel}}
	if _, err := inspectThemeTreeContained(ctx, root, leaf, options); !errors.Is(err, context.Canceled) {
		t.Fatalf("canceled scan = %v", err)
	}
}

func TestContainedInspectionRejectsReplacedAncestorWithSameLeaf(t *testing.T) {
	root := t.TempDir()
	ancestor := filepath.Join(root, "stores", "nested")
	leaf := filepath.Join(ancestor, "alpha")
	writeFile(t, filepath.Join(leaf, "templates", "index.json"), "{}")
	hooks := &themeTreeTestHooks{beforeFinalRootCheck: func() {
		if err := os.Rename(ancestor, ancestor+"-old"); err != nil {
			t.Fatal(err)
		}
		if err := os.Mkdir(ancestor, 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.Rename(filepath.Join(ancestor+"-old", "alpha"), leaf); err != nil {
			t.Fatal(err)
		}
	}}
	if _, err := inspectThemeTreeContained(context.Background(), root, leaf, treeScanOptions{hooks: hooks}); err == nil || !strings.Contains(err.Error(), "identity changed") {
		t.Fatalf("replaced ancestor = %v", err)
	}
}

func TestContainedMissingLayerRejectsConcurrentCreation(t *testing.T) {
	root := t.TempDir()
	leaf := filepath.Join(root, "stores", "alpha")
	hooks := &themeTreeTestHooks{beforeFinalRootCheck: func() {
		writeFile(t, filepath.Join(leaf, "templates", "index.json"), "{}")
	}}
	if _, err := inspectThemeTreeContained(context.Background(), root, leaf, treeScanOptions{allowEmpty: true, allowMissing: true, hooks: hooks}); err == nil {
		t.Fatal("accepted a missing layer that appeared during inspection")
	}
}

func TestThemeTreeSHA256GoldenVector(t *testing.T) {
	root := t.TempDir()
	writeFile(t, filepath.Join(root, "sections", "a.liquid"), "x")

	got, err := ThemeTreeSHA256(root)
	if err != nil {
		t.Fatalf("ThemeTreeSHA256 returned error: %v", err)
	}
	const want = "63d94fdb151e685e792a99fa3e43bca32874a957992d0b1c6bfd34e122b79e3d"
	if got != want {
		t.Fatalf("ThemeTreeSHA256 = %s, want %s", got, want)
	}
	if ThemeTreeHashAlgorithm != "theme-tree-sha256-v2" {
		t.Fatalf("ThemeTreeHashAlgorithm = %q", ThemeTreeHashAlgorithm)
	}
}

func TestHashThemeFilesIncludesNormalizedGitMode(t *testing.T) {
	regular := []FrozenFile{{
		Path:  "assets/runtime.js",
		Bytes: []byte("console.log('same bytes')\n"),
		Mode:  GitFileModeRegular,
	}}
	executable := []FrozenFile{{
		Path:  "assets/runtime.js",
		Bytes: []byte("console.log('same bytes')\n"),
		Mode:  GitFileModeExecutable,
	}}

	regularHash, err := HashThemeFiles(regular)
	if err != nil {
		t.Fatalf("HashThemeFiles regular returned error: %v", err)
	}
	executableHash, err := HashThemeFiles(executable)
	if err != nil {
		t.Fatalf("HashThemeFiles executable returned error: %v", err)
	}
	if regularHash == executableHash {
		t.Fatalf("Git modes %s and %s produced the same root hash %s", GitFileModeRegular, GitFileModeExecutable, regularHash)
	}
}

func TestThemeTreeSHA256RejectsUnsafeTrees(t *testing.T) {
	tests := []struct {
		name  string
		setup func(t *testing.T, root string)
		want  string
	}{
		{
			name:  "empty artifact",
			setup: func(t *testing.T, root string) {},
			want:  "empty",
		},
		{
			name: "unsupported root",
			setup: func(t *testing.T, root string) {
				writeFile(t, filepath.Join(root, "docs", "note.md"), "unsafe")
			},
			want: "unsupported",
		},
		{
			name: "root file",
			setup: func(t *testing.T, root string) {
				writeFile(t, filepath.Join(root, "manifest.json"), "{}")
			},
			want: "control file",
		},
		{
			name: "hidden path",
			setup: func(t *testing.T, root string) {
				writeFile(t, filepath.Join(root, "assets", ".secret"), "unsafe")
			},
			want: "canonical",
		},
		{
			name: "symlink file",
			setup: func(t *testing.T, root string) {
				outside := filepath.Join(t.TempDir(), "outside")
				writeFile(t, outside, "unsafe")
				if err := os.MkdirAll(filepath.Join(root, "sections"), 0o755); err != nil {
					t.Fatal(err)
				}
				if err := os.Symlink(outside, filepath.Join(root, "sections", "a.liquid")); err != nil {
					t.Skipf("symlink unsupported: %v", err)
				}
			},
			want: "symlink",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			root := t.TempDir()
			tt.setup(t, root)
			_, err := ThemeTreeSHA256(root)
			if err == nil {
				t.Fatal("ThemeTreeSHA256 returned nil error")
			}
			if !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("error = %v, want %q", err, tt.want)
			}
		})
	}
}

func TestInspectThemeTreeReportsEveryControlFileLeak(t *testing.T) {
	root := t.TempDir()
	writeFile(t, filepath.Join(root, "manifest.json"), "{}")
	writeFile(t, filepath.Join(root, "patches.json"), "{}")
	writeFile(t, filepath.Join(root, "sections", "a.liquid"), "x")
	inspection, err := InspectThemeTree(root)
	if err == nil || !strings.Contains(err.Error(), "control files") {
		t.Fatalf("InspectThemeTree error = %v, want control leak failure", err)
	}
	if !reflect.DeepEqual(inspection.ControlFileLeaks, []string{"manifest.json", "patches.json"}) || inspection.SHA256 != "" {
		t.Fatalf("control leak inspection = %+v", inspection)
	}
}

func TestInspectThemeTreeContainedRejectsSymlinkedArtifactAncestor(t *testing.T) {
	project := t.TempDir()
	outside := t.TempDir()
	writeFile(t, filepath.Join(outside, "alpha", "sections", "a.liquid"), "x")
	if err := os.Symlink(outside, filepath.Join(project, "dist")); err != nil {
		t.Skipf("symlink unavailable: %v", err)
	}
	if _, err := InspectThemeTreeContained(project, "dist/alpha"); err == nil {
		t.Fatal("InspectThemeTreeContained accepted symlinked artifact ancestor")
	}
}

func TestInspectThemeTreeContainedMatchesDirectGoldenHash(t *testing.T) {
	project := t.TempDir()
	root := filepath.Join(project, "dist", "alpha")
	writeFile(t, filepath.Join(root, "sections", "a.liquid"), "x")
	inspection, err := InspectThemeTreeContained(project, root)
	if err != nil {
		t.Fatal(err)
	}
	const want = "63d94fdb151e685e792a99fa3e43bca32874a957992d0b1c6bfd34e122b79e3d"
	if inspection.SHA256 != want {
		t.Fatalf("contained hash = %s, want %s", inspection.SHA256, want)
	}
}

func TestInspectThemeTreeReportsControlLeaksAlongsideEarlierStructuralError(t *testing.T) {
	root := t.TempDir()
	writeFile(t, filepath.Join(root, "aaa", "unsupported.txt"), "x")
	writeFile(t, filepath.Join(root, "manifest.json"), "{}")
	writeFile(t, filepath.Join(root, "patches.json"), "{}")
	inspection, err := InspectThemeTree(root)
	if err == nil || !strings.Contains(err.Error(), "unsupported theme artifact root") {
		t.Fatalf("InspectThemeTree error = %v, want structural failure", err)
	}
	if !reflect.DeepEqual(inspection.ControlFileLeaks, []string{"manifest.json", "patches.json"}) {
		t.Fatalf("control leak inspection = %+v", inspection)
	}
}

func TestInspectThemeTreeHonorsCancellationAfterVerificationRead(t *testing.T) {
	root := t.TempDir()
	writeFile(t, filepath.Join(root, "sections", "a.liquid"), "x")
	ctx, cancel := context.WithCancel(context.Background())
	hooks := &themeTreeTestHooks{afterFileVerificationRead: func(relativePath string) {
		if relativePath == "sections/a.liquid" {
			cancel()
		}
	}}
	if _, err := inspectThemeTreeWithHooks(ctx, root, false, hooks); !errors.Is(err, context.Canceled) {
		t.Fatalf("InspectThemeTree error = %v, want context canceled", err)
	}
}

func TestThemeTreeSHA256UsesUTF8ByteOrderAndRawBytes(t *testing.T) {
	t.Run("UTF-8 byte order", func(t *testing.T) {
		root := t.TempDir()
		writeFile(t, filepath.Join(root, "assets", "中.txt"), "C")
		writeFile(t, filepath.Join(root, "assets", "é.txt"), "E")
		writeFile(t, filepath.Join(root, "assets", "z.txt"), "Z")
		got, err := ThemeTreeSHA256(root)
		if err != nil {
			t.Fatal(err)
		}
		const want = "fd55e1fe7b8defb90ad6fb19e1ebc6ba896057ca8216d5611e531e61209ddedd"
		if got != want {
			t.Fatalf("ThemeTreeSHA256 = %s, want UTF-8 byte-order vector %s", got, want)
		}
	})

	t.Run("raw bytes", func(t *testing.T) {
		root := t.TempDir()
		path := filepath.Join(root, "assets", "raw.bin")
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte{0x00, 0x0a, 0x0d, 0xff}, 0o644); err != nil {
			t.Fatal(err)
		}
		got, err := ThemeTreeSHA256(root)
		if err != nil {
			t.Fatal(err)
		}
		const want = "f92f39fb426ea509cdb09ab7545472e37e7a4fd135a1f24722324e702af0e7cf"
		if got != want {
			t.Fatalf("ThemeTreeSHA256 = %s, want raw byte vector %s", got, want)
		}
		inspection, err := InspectThemeTree(root)
		if err != nil {
			t.Fatal(err)
		}
		if len(inspection.Files) != 1 || !bytes.Equal(inspection.Files[0].Bytes, []byte{0x00, 0x0a, 0x0d, 0xff}) {
			t.Fatalf("frozen raw bytes = %#v", inspection.Files)
		}
	})
}

func TestThemeTreeSHA256AllowsLegitimateCookieNamedVendorFile(t *testing.T) {
	root := t.TempDir()
	writeFile(t, filepath.Join(root, "assets", "cookie-consent.js"), "vendor runtime")
	if _, err := ThemeTreeSHA256(root); err != nil {
		t.Fatalf("ThemeTreeSHA256 rejected legitimate vendor filename: %v", err)
	}
}

func TestThemeTreeSHA256IgnoresMetadataAndReturnsDeepCopy(t *testing.T) {
	root := t.TempDir()
	path := filepath.Join(root, "sections", "a.liquid")
	writeFile(t, path, "x")
	first, err := InspectThemeTree(root)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Chmod(path, 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Chtimes(path, time.Unix(1, 0), time.Unix(2, 0)); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(root, "assets", "empty"), 0o755); err != nil {
		t.Fatal(err)
	}
	second, err := InspectThemeTree(root)
	if err != nil {
		t.Fatal(err)
	}
	if first.SHA256 != second.SHA256 {
		t.Fatalf("metadata changed hash: %s != %s", first.SHA256, second.SHA256)
	}
	first.Files[0].Bytes[0] = 'z'
	if reflect.DeepEqual(first.Files, second.Files) {
		t.Fatal("inspection file bytes alias another result")
	}
	if got, err := HashThemeFiles(second.Files); err != nil || got != second.SHA256 {
		t.Fatalf("virtual hash = %s, %v; want %s", got, err, second.SHA256)
	}
}

func TestThemeTreeSHA256RejectsDirectorySymlink(t *testing.T) {
	root := t.TempDir()
	outside := t.TempDir()
	writeFile(t, filepath.Join(outside, "a.liquid"), "outside")
	if err := os.MkdirAll(filepath.Join(root, "sections"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, filepath.Join(root, "sections", "linked")); err != nil {
		t.Skipf("symlink unsupported: %v", err)
	}
	if _, err := ThemeTreeSHA256(root); err == nil || !strings.Contains(err.Error(), "symlink") {
		t.Fatalf("ThemeTreeSHA256 error = %v, want directory symlink rejection", err)
	}
}

func TestHashThemeFilesRejectsInvalidVirtualArtifacts(t *testing.T) {
	tests := []struct {
		name  string
		files []FrozenFile
		want  string
	}{
		{name: "control", files: []FrozenFile{{Path: "manifest.json", Bytes: []byte("{}")}}, want: "control"},
		{name: "duplicate", files: []FrozenFile{{Path: "assets/a.js", Bytes: []byte("a")}, {Path: "assets/a.js", Bytes: []byte("b")}}, want: "duplicate"},
		{name: "file directory conflict", files: []FrozenFile{{Path: "assets/a", Bytes: []byte("a")}, {Path: "assets/a/b.js", Bytes: []byte("b")}}, want: "conflicts"},
		{name: "traversal", files: []FrozenFile{{Path: "assets/../layout/theme.liquid", Bytes: []byte("x")}}, want: "canonical"},
		{name: "backslash", files: []FrozenFile{{Path: `assets\a.js`, Bytes: []byte("x")}}, want: "canonical"},
		{name: "trailing space", files: []FrozenFile{{Path: "assets/a.js ", Bytes: []byte("x")}}, want: "canonical"},
		{name: "carriage return", files: []FrozenFile{{Path: "assets/a\r.js", Bytes: []byte("x")}}, want: "canonical"},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			if _, err := HashThemeFiles(tt.files); err == nil || !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("HashThemeFiles error = %v, want %q", err, tt.want)
			}
		})
	}
}

func TestInspectThemeTreeRejectsFileReplacementDuringRead(t *testing.T) {
	root := t.TempDir()
	path := filepath.Join(root, "sections", "a.liquid")
	writeFile(t, path, "reviewed")
	var hookErr error
	hooks := &themeTreeTestHooks{beforeFileRead: func(relativePath string) {
		if relativePath != "sections/a.liquid" {
			return
		}
		moved := path + ".moved"
		if err := os.Rename(path, moved); err != nil {
			hookErr = err
			return
		}
		hookErr = os.WriteFile(path, []byte("replacement"), 0o644)
	}}
	if _, err := inspectThemeTreeWithHooks(context.Background(), root, false, hooks); err == nil || !strings.Contains(err.Error(), "changed during read") {
		t.Fatalf("InspectThemeTree error = %v, want read replacement rejection", err)
	}
	if hookErr != nil {
		t.Fatal(hookErr)
	}
}

func TestInspectThemeTreeRejectsRootReplacementDuringScan(t *testing.T) {
	parent := t.TempDir()
	root := filepath.Join(parent, "theme")
	writeFile(t, filepath.Join(root, "sections", "a.liquid"), "x")
	var hookErr error
	hooks := &themeTreeTestHooks{beforeFinalRootCheck: func() {
		if err := os.Rename(root, root+".moved"); err != nil {
			hookErr = err
			return
		}
		hookErr = os.Mkdir(root, 0o755)
	}}
	if _, err := inspectThemeTreeWithHooks(context.Background(), root, false, hooks); err == nil || !strings.Contains(err.Error(), "identity changed") {
		t.Fatalf("InspectThemeTree error = %v, want root replacement rejection", err)
	}
	if hookErr != nil {
		t.Fatal(hookErr)
	}
}

func TestInspectThemeTreeRejectsDirectorySwapBeforeOpen(t *testing.T) {
	root := t.TempDir()
	nested := filepath.Join(root, "sections", "nested")
	writeFile(t, filepath.Join(nested, "a.liquid"), "reviewed")
	writeFile(t, filepath.Join(root, "sections", "replacement", "a.liquid"), "replacement")
	var hookErr error
	hooks := &themeTreeTestHooks{beforeDirectoryOpen: func(relativePath string) {
		if relativePath != "sections/nested" {
			return
		}
		if err := os.Rename(nested, nested+".moved"); err != nil {
			hookErr = err
			return
		}
		hookErr = os.Symlink("replacement", nested)
	}}
	if _, err := inspectThemeTreeWithHooks(context.Background(), root, false, hooks); err == nil || !strings.Contains(err.Error(), "changed during open") {
		t.Fatalf("InspectThemeTree error = %v, want directory swap rejection", err)
	}
	if hookErr != nil {
		t.Fatal(hookErr)
	}
}

func TestBuildTransactionalPreservesLastGoodOnStageFailure(t *testing.T) {
	tmp := t.TempDir()
	source := filepath.Join(tmp, "theme")
	store := filepath.Join(tmp, "stores", "alpha")
	out := filepath.Join(tmp, "out")

	writeFile(t, filepath.Join(source, "layout", "theme.liquid"), "theme")
	writeFile(t, filepath.Join(store, "templates", "index.json"), "{}")
	writeFile(t, filepath.Join(out, "layout", "theme.liquid"), "last-good")
	writeFile(t, filepath.Join(tmp, "outside"), "unsafe")
	if err := os.Symlink(filepath.Join(tmp, "outside"), filepath.Join(source, "assets")); err != nil {
		t.Skipf("symlink unsupported: %v", err)
	}

	err := buildTransactional(BuildOptions{SourceRoot: source, StoreRoot: store, OutRoot: out})
	if err == nil {
		t.Fatal("buildTransactional returned nil error")
	}
	assertFile(t, filepath.Join(out, "layout", "theme.liquid"), "last-good")
	assertNoPublishResidue(t, filepath.Dir(out), filepath.Base(out))
}

func assertNoPublishResidue(t *testing.T, parent, base string) {
	t.Helper()
	entries, err := os.ReadDir(parent)
	if err != nil {
		t.Fatal(err)
	}
	for _, entry := range entries {
		if strings.HasPrefix(entry.Name(), "."+base+".stage-") || strings.HasPrefix(entry.Name(), "."+base+".backup-") ||
			strings.HasPrefix(entry.Name(), "."+base+".quarantine-") || strings.HasPrefix(entry.Name(), "."+base+".recovery-") ||
			entry.Name() == "."+base+".materialize.lock" {
			t.Fatalf("publish residue remains: %s", entry.Name())
		}
	}
}

func TestHashThemeFilesRejectsCaseAmbiguousPaths(t *testing.T) {
	_, err := HashThemeFiles([]FrozenFile{{Path: "assets/theme.css", Bytes: []byte("one")}, {Path: "assets/Theme.css", Bytes: []byte("two")}})
	if err == nil {
		t.Fatal("accepted case-ambiguous artifact paths")
	}
}

func TestContainedReadbackAcceptsZeroInStorePath(t *testing.T) {
	root := t.TempDir()
	out := filepath.Join(root, "dist", "test0")
	writeFile(t, filepath.Join(out, "assets", "a.js"), "source")
	if _, err := InspectThemeTreeContained(root, out); err != nil {
		t.Fatal(err)
	}
}

func TestHashThemeFilesRejectsPortableFileDirectoryCollisions(t *testing.T) {
	for _, test := range []struct {
		name  string
		paths []string
	}{
		{"nonadjacent parent", []string{"assets/a", "assets/a-b", "assets/a/child.js"}},
		{"case ambiguous directory", []string{"assets/Foo/a.js", "assets/foo/b.js"}},
		{"case ambiguous parent file", []string{"assets/Foo", "assets/foo/a.js"}},
		{"unicode ambiguous directory", []string{"assets/café/a.js", "assets/cafe\u0301/b.js"}},
	} {
		t.Run(test.name, func(t *testing.T) {
			files := []FrozenFile{}
			for _, path := range test.paths {
				files = append(files, FrozenFile{Path: path, Bytes: []byte("content")})
			}
			if _, err := HashThemeFiles(files); err == nil {
				t.Fatal("accepted an unmaterializable portable tree")
			}
		})
	}
}
