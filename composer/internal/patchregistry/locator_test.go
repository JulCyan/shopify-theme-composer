package patchregistry

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestResolverResolvesImmutableVendorAndPayloadBytes(t *testing.T) {
	for _, objectFormat := range []string{"sha1", "sha256"} {
		t.Run(objectFormat, func(t *testing.T) {
			fixture := newGitObjectFixture(t, objectFormat)
			resolver, err := NewResolver(context.Background(), testThemeContext(fixture.Root))
			if err != nil {
				if objectFormat == "sha256" && strings.Contains(err.Error(), "unsupported") {
					t.Skipf("git does not support sha256 repositories: %v", err)
				}
				t.Fatalf("NewResolver() error = %v", err)
			}
			if resolver.ObjectFormat() != objectFormat {
				t.Fatalf("ObjectFormat() = %q, want %q", resolver.ObjectFormat(), objectFormat)
			}

			vendor, err := resolver.ResolveVendor(context.Background(), VendorBase{
				Path:           "sections/main-product.liquid",
				Locator:        GitObjectLocator{Kind: "git-object", Revision: fixture.Commit, TreePath: "theme/sections/main-product.liquid"},
				ReviewedSHA256: fixture.ContentSHA256,
			})
			if err != nil {
				t.Fatalf("ResolveVendor() error = %v", err)
			}
			if string(vendor.Bytes) != string(fixture.Content) || vendor.Mode != "100644" || vendor.SHA256 != fixture.ContentSHA256 {
				t.Fatalf("vendor = %+v, want exact raw regular blob", vendor)
			}

			payload, err := resolver.ResolvePayload(context.Background(), PayloadReview{
				Path:           "sections/main-product.liquid",
				Locator:        GitBlobLocator{Kind: "git-blob", ObjectID: fixture.Blob},
				ReviewedSHA256: fixture.ContentSHA256,
			})
			if err != nil {
				t.Fatalf("ResolvePayload() error = %v", err)
			}
			if string(payload.Bytes) != string(fixture.Content) || payload.SHA256 != fixture.ContentSHA256 {
				t.Fatalf("payload = %+v, want exact raw blob", payload)
			}
		})
	}
}

func TestResolverRejectsOIDTypePathModeAndHashViolations(t *testing.T) {
	fixture := newGitObjectFixture(t, "sha1")
	resolver, err := NewResolver(context.Background(), testThemeContext(fixture.Root))
	if err != nil {
		t.Fatal(err)
	}

	tests := []struct {
		name string
		run  func() error
		want string
	}{
		{
			name: "symbolic revision",
			run: func() error {
				_, err := resolver.ResolveVendor(context.Background(), VendorBase{Path: "sections/main-product.liquid", Locator: GitObjectLocator{Kind: "git-object", Revision: "HEAD", TreePath: "theme/sections/main-product.liquid"}, ReviewedSHA256: fixture.ContentSHA256})
				return err
			},
			want: "full sha1 object id",
		},
		{
			name: "wrong object format length",
			run: func() error {
				_, err := resolver.ResolvePayload(context.Background(), PayloadReview{Path: "sections/main-product.liquid", Locator: GitBlobLocator{Kind: "git-blob", ObjectID: strings.Repeat("a", 64)}, ReviewedSHA256: fixture.ContentSHA256})
				return err
			},
			want: "full sha1 object id",
		},
		{
			name: "abbreviated object id",
			run: func() error {
				_, err := resolver.ResolvePayload(context.Background(), PayloadReview{Path: "sections/main-product.liquid", Locator: GitBlobLocator{Kind: "git-blob", ObjectID: fixture.Blob[:12]}, ReviewedSHA256: fixture.ContentSHA256})
				return err
			},
			want: "full sha1 object id",
		},
		{
			name: "uppercase object id",
			run: func() error {
				_, err := resolver.ResolvePayload(context.Background(), PayloadReview{Path: "sections/main-product.liquid", Locator: GitBlobLocator{Kind: "git-blob", ObjectID: strings.ToUpper(fixture.Blob)}, ReviewedSHA256: fixture.ContentSHA256})
				return err
			},
			want: "lowercase hex",
		},
		{
			name: "vendor revision is blob",
			run: func() error {
				_, err := resolver.ResolveVendor(context.Background(), VendorBase{Path: "sections/main-product.liquid", Locator: GitObjectLocator{Kind: "git-object", Revision: fixture.Blob, TreePath: "theme/sections/main-product.liquid"}, ReviewedSHA256: fixture.ContentSHA256})
				return err
			},
			want: "commit",
		},
		{
			name: "payload object is commit",
			run: func() error {
				_, err := resolver.ResolvePayload(context.Background(), PayloadReview{Path: "sections/main-product.liquid", Locator: GitBlobLocator{Kind: "git-blob", ObjectID: fixture.Commit}, ReviewedSHA256: fixture.ContentSHA256})
				return err
			},
			want: "blob",
		},
		{
			name: "missing full object id",
			run: func() error {
				_, err := resolver.ResolvePayload(context.Background(), PayloadReview{Path: "sections/main-product.liquid", Locator: GitBlobLocator{Kind: "git-blob", ObjectID: strings.Repeat("f", 40)}, ReviewedSHA256: fixture.ContentSHA256})
				return err
			},
			want: "inspect payload object",
		},
		{
			name: "tree path mismatch",
			run: func() error {
				_, err := resolver.ResolveVendor(context.Background(), VendorBase{Path: "sections/main-product.liquid", Locator: GitObjectLocator{Kind: "git-object", Revision: fixture.Commit, TreePath: "theme/sections/other.liquid"}, ReviewedSHA256: fixture.ContentSHA256})
				return err
			},
			want: "treePath",
		},
		{
			name: "tree path traversal",
			run: func() error {
				_, err := resolver.ResolveVendor(context.Background(), VendorBase{Path: "sections/main-product.liquid", Locator: GitObjectLocator{Kind: "git-object", Revision: fixture.Commit, TreePath: "theme/sections/../sections/main-product.liquid"}, ReviewedSHA256: fixture.ContentSHA256})
				return err
			},
			want: "treePath",
		},
		{
			name: "missing tree path",
			run: func() error {
				_, err := resolver.ResolveVendor(context.Background(), VendorBase{Path: "sections/missing.liquid", Locator: GitObjectLocator{Kind: "git-object", Revision: fixture.Commit, TreePath: "theme/sections/missing.liquid"}, ReviewedSHA256: fixture.ContentSHA256})
				return err
			},
			want: "missing",
		},
		{
			name: "reviewed hash mismatch",
			run: func() error {
				_, err := resolver.ResolvePayload(context.Background(), PayloadReview{Path: "sections/main-product.liquid", Locator: GitBlobLocator{Kind: "git-blob", ObjectID: fixture.Blob}, ReviewedSHA256: strings.Repeat("f", 64)})
				return err
			},
			want: "SHA-256 mismatch",
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			if err := tt.run(); err == nil || !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("error = %v, want %q", err, tt.want)
			}
		})
	}
}

func TestResolverRejectsTagTreeDirectoryAndSubmoduleObjects(t *testing.T) {
	fixture := newGitObjectFixture(t, "sha1")
	runGitTest(t, fixture.Root, "tag", "-a", "vendor-tag", "-m", "annotated tag")
	tagOID := strings.TrimSpace(runGitTest(t, fixture.Root, "rev-parse", "vendor-tag"))
	treeOID := strings.TrimSpace(runGitTest(t, fixture.Root, "rev-parse", "HEAD^{tree}"))

	directoryChild := filepath.Join(fixture.Root, "theme", "sections", "directory", "child.liquid")
	writeBytes(t, directoryChild, []byte("child\n"))
	runGitTest(t, fixture.Root, "add", "theme/sections/directory/child.liquid")
	runGitTest(t, fixture.Root, "update-index", "--add", "--cacheinfo", "160000,"+fixture.Commit+",theme/sections/submodule.liquid")
	runGitTest(t, fixture.Root, "commit", "-m", "add non-regular tree entries")
	nonRegularCommit := strings.TrimSpace(runGitTest(t, fixture.Root, "rev-parse", "HEAD"))

	resolver, err := NewResolver(context.Background(), testThemeContext(fixture.Root))
	if err != nil {
		t.Fatal(err)
	}
	tests := []struct {
		name string
		base VendorBase
		want string
	}{
		{
			name: "annotated tag revision",
			base: VendorBase{Path: "sections/main-product.liquid", Locator: GitObjectLocator{Kind: "git-object", Revision: tagOID, TreePath: "theme/sections/main-product.liquid"}, ReviewedSHA256: fixture.ContentSHA256},
			want: "direct commit",
		},
		{
			name: "tree revision",
			base: VendorBase{Path: "sections/main-product.liquid", Locator: GitObjectLocator{Kind: "git-object", Revision: treeOID, TreePath: "theme/sections/main-product.liquid"}, ReviewedSHA256: fixture.ContentSHA256},
			want: "direct commit",
		},
		{
			name: "directory tree entry",
			base: VendorBase{Path: "sections/directory", Locator: GitObjectLocator{Kind: "git-object", Revision: nonRegularCommit, TreePath: "theme/sections/directory"}, ReviewedSHA256: strings.Repeat("a", 64)},
			want: "regular mode",
		},
		{
			name: "submodule tree entry",
			base: VendorBase{Path: "sections/submodule.liquid", Locator: GitObjectLocator{Kind: "git-object", Revision: nonRegularCommit, TreePath: "theme/sections/submodule.liquid"}, ReviewedSHA256: strings.Repeat("a", 64)},
			want: "regular mode",
		},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			_, err := resolver.ResolveVendor(context.Background(), tt.base)
			if err == nil || !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("ResolveVendor() error = %v, want %q", err, tt.want)
			}
		})
	}
}

func TestResolverAcceptsExecutableVendorBlob(t *testing.T) {
	fixture := newGitObjectFixture(t, "sha1")
	path := filepath.Join(fixture.Root, "theme", "sections", "executable.liquid")
	body := []byte("#!/bin/sh\nprintf fixture\n")
	writeBytes(t, path, body)
	if err := os.Chmod(path, 0o755); err != nil {
		t.Fatal(err)
	}
	runGitTest(t, fixture.Root, "add", "theme/sections/executable.liquid")
	runGitTest(t, fixture.Root, "commit", "-m", "add executable blob")
	commit := strings.TrimSpace(runGitTest(t, fixture.Root, "rev-parse", "HEAD"))
	resolver, err := NewResolver(context.Background(), testThemeContext(fixture.Root))
	if err != nil {
		t.Fatal(err)
	}
	resolved, err := resolver.ResolveVendor(context.Background(), VendorBase{
		Path: "sections/executable.liquid", Locator: GitObjectLocator{Kind: "git-object", Revision: commit, TreePath: "theme/sections/executable.liquid"}, ReviewedSHA256: sha256Hex(body),
	})
	if err != nil {
		t.Fatalf("ResolveVendor() error = %v", err)
	}
	if resolved.Mode != "100755" || string(resolved.Bytes) != string(body) {
		t.Fatalf("resolved executable = %+v", resolved)
	}
}

func TestResolverSupportsLinkedWorktree(t *testing.T) {
	fixture := newGitObjectFixture(t, "sha1")
	linked := filepath.Join(t.TempDir(), "linked")
	runGitTest(t, fixture.Root, "worktree", "add", "-b", "linked-test", linked)
	resolver, err := NewResolver(context.Background(), testThemeContext(linked))
	if err != nil {
		t.Fatalf("NewResolver(linked worktree) error = %v", err)
	}
	resolved, err := resolver.ResolvePayload(context.Background(), PayloadReview{
		Path: "sections/main-product.liquid", Locator: GitBlobLocator{Kind: "git-blob", ObjectID: fixture.Blob}, ReviewedSHA256: fixture.ContentSHA256,
	})
	if err != nil || string(resolved.Bytes) != string(fixture.Content) {
		t.Fatalf("ResolvePayload(linked worktree) = %+v, %v", resolved, err)
	}
}

func TestResolverPinsLinkedWorktreeCommonObjectDatabase(t *testing.T) {
	fixture := newGitObjectFixture(t, "sha1")
	linked := filepath.Join(t.TempDir(), "linked")
	runGitTest(t, fixture.Root, "worktree", "add", "-b", "linked-common-test", linked)
	resolver, err := NewResolver(context.Background(), testThemeContext(linked))
	if err != nil {
		t.Fatalf("NewResolver(linked worktree) error = %v", err)
	}

	foreign := newGitObjectFixture(t, "sha1")
	foreignBody := []byte("foreign-only object\n")
	foreignPath := filepath.Join(foreign.Root, "theme", "sections", "foreign-only.liquid")
	writeBytes(t, foreignPath, foreignBody)
	runGitTest(t, foreign.Root, "add", "theme/sections/foreign-only.liquid")
	runGitTest(t, foreign.Root, "commit", "-m", "add foreign-only blob")
	foreignBlob := strings.TrimSpace(runGitTest(t, foreign.Root, "rev-parse", "HEAD:theme/sections/foreign-only.liquid"))

	commondirPointer := filepath.Join(resolver.gitDir, "commondir")
	writeBytes(t, commondirPointer, []byte(filepath.Join(foreign.Root, ".git")+"\n"))
	_, err = resolver.ResolvePayload(context.Background(), PayloadReview{
		Path: "sections/foreign-only.liquid", Locator: GitBlobLocator{Kind: "git-blob", ObjectID: foreignBlob}, ReviewedSHA256: sha256Hex(foreignBody),
	})
	if err == nil || !strings.Contains(err.Error(), "inspect payload object") {
		t.Fatalf("ResolvePayload(foreign redirected object DB) error = %v, want pinned common DB rejection", err)
	}
}

func TestResolverIgnoresHostileGitEnvironmentAndFreezesIt(t *testing.T) {
	fixture := newGitObjectFixture(t, "sha1")
	foreign := newGitObjectFixture(t, "sha1")
	uniqueBody := []byte("only in selected repository\n")
	uniquePath := filepath.Join(fixture.Root, "theme", "sections", "selected-only.liquid")
	writeBytes(t, uniquePath, uniqueBody)
	runGitTest(t, fixture.Root, "add", "theme/sections/selected-only.liquid")
	runGitTest(t, fixture.Root, "commit", "-m", "add selected-only blob")
	uniqueBlob := strings.TrimSpace(runGitTest(t, fixture.Root, "rev-parse", "HEAD:theme/sections/selected-only.liquid"))
	t.Setenv("GIT_OBJECT_DIRECTORY", filepath.Join(foreign.Root, ".git", "objects"))
	t.Setenv("GIT_ALTERNATE_OBJECT_DIRECTORIES", filepath.Join(foreign.Root, ".git", "objects"))
	resolver, err := NewResolver(context.Background(), testThemeContext(fixture.Root))
	if err != nil {
		t.Fatalf("NewResolver() error = %v", err)
	}
	t.Setenv("GIT_DIR", filepath.Join(foreign.Root, ".git"))
	t.Setenv("GIT_WORK_TREE", foreign.Root)
	resolved, err := resolver.ResolvePayload(context.Background(), PayloadReview{
		Path: "sections/selected-only.liquid", Locator: GitBlobLocator{Kind: "git-blob", ObjectID: uniqueBlob}, ReviewedSHA256: sha256Hex(uniqueBody),
	})
	if err != nil || string(resolved.Bytes) != string(uniqueBody) {
		t.Fatalf("ResolvePayload(hostile env) = %+v, %v", resolved, err)
	}
	for _, entry := range resolver.gitEnv {
		key := strings.SplitN(entry, "=", 2)[0]
		if strings.HasPrefix(strings.ToUpper(key), "GIT_") && key != "GIT_NO_REPLACE_OBJECTS" && key != "GIT_NO_LAZY_FETCH" && key != "GIT_TERMINAL_PROMPT" && key != "GIT_CONFIG_NOSYSTEM" && key != "GIT_CONFIG_GLOBAL" {
			t.Fatalf("resolver retained hostile Git environment %q", key)
		}
	}
}

func TestResolverDisablesGitReplaceObjects(t *testing.T) {
	fixture := newGitObjectFixture(t, "sha1")
	replacementBody := []byte("replacement blob\n")
	replacementPath := filepath.Join(fixture.Root, "theme", "sections", "replacement.liquid")
	writeBytes(t, replacementPath, replacementBody)
	runGitTest(t, fixture.Root, "add", "theme/sections/replacement.liquid")
	runGitTest(t, fixture.Root, "commit", "-m", "add replacement blob")
	replacementBlob := strings.TrimSpace(runGitTest(t, fixture.Root, "rev-parse", "HEAD:theme/sections/replacement.liquid"))
	runGitTest(t, fixture.Root, "replace", fixture.Blob, replacementBlob)

	resolver, err := NewResolver(context.Background(), testThemeContext(fixture.Root))
	if err != nil {
		t.Fatal(err)
	}
	resolved, err := resolver.ResolvePayload(context.Background(), PayloadReview{
		Path: "sections/main-product.liquid", Locator: GitBlobLocator{Kind: "git-blob", ObjectID: fixture.Blob}, ReviewedSHA256: fixture.ContentSHA256,
	})
	if err != nil {
		t.Fatalf("ResolvePayload() error = %v", err)
	}
	if string(resolved.Bytes) != string(fixture.Content) {
		t.Fatalf("ResolvePayload() followed replace object: got %q want %q", resolved.Bytes, fixture.Content)
	}
}

func TestResolverRejectsRepositoryIdentityReplacement(t *testing.T) {
	parent := t.TempDir()
	root := filepath.Join(parent, "repo")
	fixture := newGitObjectFixtureAt(t, root, "sha1")
	resolver, err := NewResolver(context.Background(), testThemeContext(fixture.Root))
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(root, filepath.Join(parent, "moved")); err != nil {
		t.Fatal(err)
	}
	replacement := newGitObjectFixtureAt(t, root, "sha1")
	if replacement.Blob != fixture.Blob {
		t.Fatalf("replacement blob = %s, want same content id %s", replacement.Blob, fixture.Blob)
	}
	_, err = resolver.ResolvePayload(context.Background(), PayloadReview{
		Path: "sections/main-product.liquid", Locator: GitBlobLocator{Kind: "git-blob", ObjectID: fixture.Blob}, ReviewedSHA256: fixture.ContentSHA256,
	})
	if err == nil || !strings.Contains(err.Error(), "repository identity changed") {
		t.Fatalf("ResolvePayload() error = %v, want repository identity changed", err)
	}
}

func TestResolverPinsCanonicalRepositoryAcrossSymlinkAncestorRetarget(t *testing.T) {
	parent := t.TempDir()
	realA := filepath.Join(parent, "real-a")
	realB := filepath.Join(parent, "real-b")
	fixture := newGitObjectFixtureAt(t, filepath.Join(realA, "repo"), "sha1")
	_ = newGitObjectFixtureAt(t, filepath.Join(realB, "repo"), "sha1")
	uniqueBody := []byte("only in original repository\n")
	uniquePath := filepath.Join(fixture.Root, "theme", "sections", "unique.liquid")
	writeBytes(t, uniquePath, uniqueBody)
	runGitTest(t, fixture.Root, "add", "theme/sections/unique.liquid")
	runGitTest(t, fixture.Root, "commit", "-m", "add unique original blob")
	uniqueBlob := strings.TrimSpace(runGitTest(t, fixture.Root, "rev-parse", "HEAD:theme/sections/unique.liquid"))

	alias := filepath.Join(parent, "alias")
	if err := os.Symlink(realA, alias); err != nil {
		t.Skipf("symlink unsupported: %v", err)
	}
	resolver, err := NewResolver(context.Background(), testThemeContext(filepath.Join(alias, "repo")))
	if err != nil {
		t.Fatalf("NewResolver(symlink ancestor) error = %v", err)
	}
	if err := os.Remove(alias); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(realB, alias); err != nil {
		t.Fatal(err)
	}
	resolved, err := resolver.ResolvePayload(context.Background(), PayloadReview{
		Path: "sections/unique.liquid", Locator: GitBlobLocator{Kind: "git-blob", ObjectID: uniqueBlob}, ReviewedSHA256: sha256Hex(uniqueBody),
	})
	if err != nil || string(resolved.Bytes) != string(uniqueBody) {
		t.Fatalf("ResolvePayload(retargeted ancestor) = %+v, %v", resolved, err)
	}
}

func TestResolverRejectsVendorSymlinkTreeMode(t *testing.T) {
	fixture := newGitObjectFixture(t, "sha1")
	target := filepath.Join(fixture.Root, "target.txt")
	if err := os.WriteFile(target, []byte("target"), 0o644); err != nil {
		t.Fatal(err)
	}
	link := filepath.Join(fixture.Root, "theme", "sections", "linked.liquid")
	if err := os.Symlink("../../target.txt", link); err != nil {
		t.Skipf("symlink unsupported: %v", err)
	}
	runGitTest(t, fixture.Root, "add", "theme/sections/linked.liquid")
	runGitTest(t, fixture.Root, "commit", "-m", "add symlink")
	commit := strings.TrimSpace(runGitTest(t, fixture.Root, "rev-parse", "HEAD"))
	body := []byte("../../target.txt")
	resolver, err := NewResolver(context.Background(), testThemeContext(fixture.Root))
	if err != nil {
		t.Fatal(err)
	}
	_, err = resolver.ResolveVendor(context.Background(), VendorBase{
		Path:           "sections/linked.liquid",
		Locator:        GitObjectLocator{Kind: "git-object", Revision: commit, TreePath: "theme/sections/linked.liquid"},
		ReviewedSHA256: sha256Hex(body),
	})
	if err == nil || !strings.Contains(err.Error(), "regular mode") {
		t.Fatalf("ResolveVendor() error = %v, want symlink mode rejection", err)
	}
}

func TestNewResolverRejectsSymlinkAndNonRoot(t *testing.T) {
	fixture := newGitObjectFixture(t, "sha1")
	symlinkRoot := filepath.Join(t.TempDir(), "repo-link")
	if err := os.Symlink(fixture.Root, symlinkRoot); err != nil {
		t.Skipf("symlink unsupported: %v", err)
	}
	if _, err := NewResolver(context.Background(), testThemeContext(symlinkRoot)); err == nil || !strings.Contains(err.Error(), "symlink") {
		t.Fatalf("symlink resolver error = %v", err)
	}
	if _, err := NewResolver(context.Background(), testThemeContext(filepath.Join(fixture.Root, "theme"))); err == nil || !strings.Contains(err.Error(), "repository root") {
		t.Fatalf("subdirectory resolver error = %v", err)
	}
}

type gitObjectFixture struct {
	Root          string
	Commit        string
	Blob          string
	Content       []byte
	ContentSHA256 string
}

func newGitObjectFixture(t *testing.T, objectFormat string) gitObjectFixture {
	t.Helper()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is required")
	}
	return newGitObjectFixtureAt(t, t.TempDir(), objectFormat)
}

func newGitObjectFixtureAt(t *testing.T, root, objectFormat string) gitObjectFixture {
	t.Helper()
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is required")
	}
	cmd := exec.Command("git", "init", "--object-format="+objectFormat, root)
	if output, err := cmd.CombinedOutput(); err != nil {
		if objectFormat == "sha256" {
			t.Skipf("git sha256 repositories unsupported: %s", output)
		}
		t.Fatalf("git init: %v: %s", err, output)
	}
	runGitTest(t, root, "config", "user.name", "Patch Registry Test")
	runGitTest(t, root, "config", "user.email", "patch-registry@example.test")
	content := []byte("line one\r\nline two\x00tail\n")
	path := filepath.Join(root, "theme", "sections", "main-product.liquid")
	writeBytes(t, path, content)
	runGitTest(t, root, "add", ".")
	runGitTest(t, root, "commit", "-m", "fixture")
	commit := strings.TrimSpace(runGitTest(t, root, "rev-parse", "HEAD"))
	blob := strings.TrimSpace(runGitTest(t, root, "rev-parse", "HEAD:theme/sections/main-product.liquid"))
	return gitObjectFixture{Root: root, Commit: commit, Blob: blob, Content: content, ContentSHA256: sha256Hex(content)}
}

func runGitTest(t *testing.T, root string, args ...string) string {
	t.Helper()
	commandArgs := append([]string{"-C", root}, args...)
	cmd := exec.Command("git", commandArgs...)
	output, err := cmd.CombinedOutput()
	if err != nil {
		t.Fatalf("git %s: %v: %s", strings.Join(args, " "), err, output)
	}
	return string(output)
}
