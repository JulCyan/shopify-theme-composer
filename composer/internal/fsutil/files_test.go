package fsutil

import (
	"bufio"
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestAtomicCreatePreservesExistingFile(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	if err := AtomicCreate(root, "manifest.json", []byte("first"), 0o640); err != nil {
		t.Fatal(err)
	}
	if err := AtomicCreate(root, "manifest.json", []byte("second"), 0o644); !errors.Is(err, fs.ErrExist) {
		t.Fatalf("creating existing file: %v", err)
	}
	data, err := ReadFile(root, "manifest.json")
	if err != nil || string(data) != "first" {
		t.Fatalf("existing content = %q, %v", data, err)
	}
	info, err := os.Stat(filepath.Join(root, "manifest.json"))
	if err != nil {
		t.Fatal(err)
	}
	if info.Mode().Perm() != 0o640 {
		t.Fatalf("mode = %v", info.Mode())
	}
}

func TestAtomicCreateRejectsDiskEquivalentSpelling(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	first, second := "caf\u00e9.txt", "cafe\u0301.txt"
	if err := AtomicCreate(root, first, []byte("first"), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(root, second)); errors.Is(err, fs.ErrNotExist) {
		t.Skip("filesystem distinguishes the two Unicode spellings")
	} else if err != nil {
		t.Fatal(err)
	}
	if err := AtomicCreate(root, second, []byte("second"), 0o600); !errors.Is(err, fs.ErrExist) {
		t.Fatalf("disk-equivalent name did not report a collision: %v", err)
	}
	actual, err := ReadFile(root, first)
	if err != nil || string(actual) != "first" {
		t.Fatalf("first file changed: %q, %v", actual, err)
	}
}

func TestPathsOverlapRecognizesSameDiskFile(t *testing.T) {
	t.Parallel()
	root := t.TempDir()
	if err := AtomicCreate(root, "original", []byte("same file"), 0o600); err != nil {
		t.Fatal(err)
	}
	first, second := filepath.Join(root, "original"), filepath.Join(root, "linked")
	if err := os.Link(first, second); err != nil {
		t.Fatal(err)
	}
	if overlap, err := PathsOverlap(first, second); err != nil || !overlap {
		t.Fatalf("same disk identity was missed: %v, %v", overlap, err)
	}
}

func TestPublicationLockDiesWithHolder(t *testing.T) {
	if root := os.Getenv("COMPOSER_TEST_LOCK_ROOT"); root != "" {
		var replace func(string) error
		if os.Getenv("COMPOSER_TEST_REPLACE") == "true" {
			replace = func(string) error { return nil }
		}
		err := PublishDirectory(root, "result", func(stage string) error {
			fmt.Println("locked")
			time.Sleep(40 * time.Second)
			return nil
		}, replace)
		t.Fatal(err)
	}
	for _, mode := range []string{"true", "false"} {
		t.Run(mode, func(t *testing.T) {
			root := t.TempDir()
			ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
			defer cancel()
			cmd := exec.CommandContext(ctx, os.Args[0], "-test.run=^TestPublicationLockDiesWithHolder$")
			cmd.Env = append(os.Environ(), "COMPOSER_TEST_LOCK_ROOT="+root, "COMPOSER_TEST_REPLACE="+mode)
			out, e := cmd.StdoutPipe()
			if e != nil {
				t.Fatal(e)
			}
			if e := cmd.Start(); e != nil {
				t.Fatal(e)
			}
			defer cmd.Process.Kill()
			if line, e := bufio.NewReader(out).ReadString('\n'); e != nil || strings.TrimSpace(line) != "locked" {
				t.Fatal(line, e)
			}
			var replace func(string) error
			if mode == "true" {
				replace = func(string) error { return nil }
			}
			publish := func() error {
				return PublishDirectory(root, "result", func(d string) error { return os.WriteFile(filepath.Join(d, "ok"), nil, 0644) }, replace)
			}
			if err := publish(); err == nil {
				t.Error("live publisher overlapped")
			}
			if e := cmd.Process.Kill(); e != nil {
				t.Fatal(e)
			}
			cmd.Wait()
			if err := publish(); err != nil {
				t.Fatal("dead publisher blocked retry", err)
			}
			entries, err := os.ReadDir(filepath.Join(root, "result"))
			if err != nil || len(entries) != 1 || entries[0].Name() != "ok" {
				t.Fatal(entries, err)
			}
		})
	}
}

func TestControlLockLegacyAndProcessExit(t *testing.T) {
	if root := os.Getenv("COMPOSER_TEST_CONTROL_ROOT"); root != "" {
		unlock, err := Lock(root, os.Getenv("COMPOSER_TEST_CONTROL_PATH"))
		if err != nil {
			t.Fatal(err)
		}
		defer unlock()
		fmt.Println("locked")
		time.Sleep(40 * time.Second)
		return
	}
	for _, name := range []string{".composer-init-lock", "run/.manifest-lock"} {
		t.Run(name, func(t *testing.T) {
			root := t.TempDir()
			full := filepath.Join(root, name)
			if err := os.MkdirAll(full, 0700); err != nil {
				t.Fatal(err)
			}
			if _, err := Lock(root, name); err == nil || !strings.Contains(err.Error(), "legacy") {
				t.Fatal("uninspected legacy lock", err)
			}
			if err := os.Remove(full); err != nil {
				t.Fatal(err)
			}
			ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
			defer cancel()
			cmd := exec.CommandContext(ctx, os.Args[0], "-test.run=^TestControlLockLegacyAndProcessExit$")
			cmd.Env = append(os.Environ(), "COMPOSER_TEST_CONTROL_ROOT="+root, "COMPOSER_TEST_CONTROL_PATH="+name)
			pipe, err := cmd.StdoutPipe()
			if err != nil {
				t.Fatal(err)
			}
			if err := cmd.Start(); err != nil {
				t.Fatal(err)
			}
			defer cmd.Process.Kill()
			if line, err := bufio.NewReader(pipe).ReadString('\n'); err != nil || line != "locked\n" {
				t.Fatal(line, err)
			}
			if _, err := Lock(root, name); !errors.Is(err, fs.ErrExist) {
				t.Fatal("active lock", err)
			}
			if err := cmd.Process.Kill(); err != nil {
				t.Fatal(err)
			}
			cmd.Wait()
			unlock, err := Lock(root, name)
			if err != nil {
				t.Fatal(err)
			}
			if err = unlock(); err != nil {
				t.Fatal(err)
			}
			entries, err := os.ReadDir(filepath.Dir(full))
			if err != nil || len(entries) != 0 {
				t.Fatal("control files left behind", entries, err)
			}
		})
	}
}
