package safepath

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestPathSegmentSeparatesNULFromOrdinaryXAndZero(t *testing.T) {
	for _, value := range []string{"box", "test0", "My Theme", "冬季"} {
		if !IsPathSegment(value) {
			t.Errorf("rejected valid segment %q", value)
		}
	}
	for _, value := range []string{"", ".", "..", "a/b", "a\\b", "a\x00b", "a\nb"} {
		if IsPathSegment(value) {
			t.Errorf("accepted unsafe segment %q", value)
		}
	}
}

func TestIsSafeSegment(t *testing.T) {
	for _, value := range []string{"alpha", "US_1", "store-2"} {
		if !IsSafeSegment(value) {
			t.Fatalf("IsSafeSegment(%q) = false, want true", value)
		}
	}
	for _, value := range []string{"", ".", "..", "../store", "store/name", " store", "store ", "token.json"} {
		if IsSafeSegment(value) {
			t.Fatalf("IsSafeSegment(%q) = true, want false", value)
		}
	}
}

func TestCanonicalAbsKeepsMissingChildUnderExistingParent(t *testing.T) {
	root := t.TempDir()
	got, err := CanonicalAbs(filepath.Join(root, "missing", "child.json"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.HasSuffix(filepath.ToSlash(got), "/missing/child.json") {
		t.Fatalf("CanonicalAbs returned %q, want missing child suffix", got)
	}
}

func TestRejectSymlinksBelowRejectsOutsideRoot(t *testing.T) {
	root := t.TempDir()
	outside := filepath.Join(filepath.Dir(root), "outside")

	err := RejectSymlinksBelow(root, outside, "target")
	if err == nil {
		t.Fatal("RejectSymlinksBelow returned nil, want outside-root rejection")
	}
	if !strings.Contains(err.Error(), "must stay inside root") {
		t.Fatalf("error = %v, want inside root message", err)
	}
}

func TestRejectSymlinksBelowRejectsAncestorSymlink(t *testing.T) {
	root := t.TempDir()
	outside := t.TempDir()
	link := filepath.Join(root, "runtime")
	if err := os.Symlink(outside, link); err != nil {
		t.Skipf("symlink unavailable: %v", err)
	}

	err := RejectSymlinksBelow(root, filepath.Join(link, "alpha"), "runtime output")
	if err == nil {
		t.Fatal("RejectSymlinksBelow returned nil, want symlink rejection")
	}
	if !strings.Contains(err.Error(), "symlink") {
		t.Fatalf("error = %v, want symlink", err)
	}
}

func TestAtomicWriteFileReplacesContent(t *testing.T) {
	target := filepath.Join(t.TempDir(), "ops", "evidence.json")
	if err := AtomicWriteFile(target, []byte("first\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := AtomicWriteFile(target, []byte("second\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	got, err := os.ReadFile(target)
	if err != nil {
		t.Fatal(err)
	}
	if string(got) != "second\n" {
		t.Fatalf("file = %q, want second", string(got))
	}
}

func TestAtomicCreateFileDoesNotOverwriteExistingContent(t *testing.T) {
	target := filepath.Join(t.TempDir(), "stores", "alpha", "templates", "page.json")
	if err := AtomicCreateFile(target, []byte("first\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := AtomicCreateFile(target, []byte("second\n"), 0o644); !os.IsExist(err) {
		t.Fatalf("second AtomicCreateFile error = %v, want exists", err)
	}
	got, err := os.ReadFile(target)
	if err != nil {
		t.Fatal(err)
	}
	if string(got) != "first\n" {
		t.Fatalf("file = %q, want first", string(got))
	}
}
