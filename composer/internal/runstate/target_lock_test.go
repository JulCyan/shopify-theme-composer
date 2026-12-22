//go:build darwin || linux

package runstate

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
)

func TestTargetLockReleasedAfterOwnerExits(t *testing.T) {
	if root := os.Getenv("COMPOSER_TEST_LOCK_ROOT"); root != "" {
		p, e := project.Load(root)
		if e != nil {
			t.Fatal(e)
		}
		if _, e := AcquireLock(p, "alpha", "alpha", "42"); e != nil {
			t.Fatal(e)
		}
		os.Exit(0)
	}
	p, err := project.Init(project.InitOptions{Root: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command(os.Args[0], "-test.run=^TestTargetLockReleasedAfterOwnerExits$")
	cmd.Env = append(os.Environ(), "COMPOSER_TEST_LOCK_ROOT="+p.Root)
	if out, e := cmd.CombinedOutput(); e != nil {
		t.Fatal(e, string(out))
	}
	release, e := AcquireLock(p, "alpha", "alpha", "42")
	if e != nil {
		t.Fatal(e)
	}
	defer release()
}

func TestPhysicalTargetLocksAcrossStoreAliases(t *testing.T) {
	domain := fmt.Sprintf("runstate-%d.myshopify.com", os.Getpid())
	p, e := project.Init(project.InitOptions{Root: t.TempDir(), Stores: map[string]project.Store{"alpha": {Domain: domain}, "beta": {Domain: domain}}})
	if e != nil {
		t.Fatal(e)
	}
	owner, e := AcquireTargetLease(p, "alpha", "alpha", "42")
	if e != nil {
		t.Fatal(e)
	}
	defer owner.Close()
	if other, e := AcquireLock(p, "beta", "beta", "42"); !errors.Is(e, ErrLocked) {
		if e == nil {
			other()
		}
		t.Fatalf("cross-alias duplicate lock: %v", e)
	}
	for _, tc := range []struct{ alias, id string }{{"beta", "43"}, {"alpha", ""}} {
		release, e := AcquireLock(p, tc.alias, "alpha", tc.id)
		if e != nil {
			t.Fatal(e)
		}
		defer release()
	}
	if release, err := AcquireLock(p, "beta", "alpha", ""); !errors.Is(err, ErrLocked) {
		if err == nil {
			_ = release()
		}
		t.Fatalf("bootstrap context must conflict across aliases: %v", err)
	}
}
func TestTargetLockRejectsStaleStoreDomain(t *testing.T) {
	p, e := project.Init(project.InitOptions{Root: t.TempDir()})
	if e != nil {
		t.Fatal(e)
	}
	cfg := filepath.Join(p.Root, project.ConfigName)
	b, e := os.ReadFile(cfg)
	if e != nil {
		t.Fatal(e)
	}
	if e = os.WriteFile(cfg, bytes.ReplaceAll(b, []byte("example.myshopify.com"), []byte("beta.myshopify.com")), 0644); e != nil {
		t.Fatal(e)
	}
	if release, e := AcquireLock(p, "alpha", "alpha", "42"); e == nil {
		release()
		t.Fatal("stale domain used for physical target lock")
	}
}
func TestLegacyAliasTargetDirectoryStopsMigration(t *testing.T) {
	p, e := project.Init(project.InitOptions{Root: t.TempDir(), Stores: map[string]project.Store{"alpha": {Domain: "example.myshopify.com"}, "beta": {Domain: "example.myshopify.com"}}})
	if e != nil {
		t.Fatal(e)
	}
	if e = os.MkdirAll(filepath.Join(p.Root, ".composer/locks/alpha/target-42"), 0700); e != nil {
		t.Fatal(e)
	}
	if release, e := AcquireLock(p, "beta", "beta", "42"); !errors.Is(e, ErrLocked) {
		if e == nil {
			release()
		}
		t.Fatalf("previous target lock bypassed: %v", e)
	}
}

func TestSamePhysicalOwnerAcrossProcessEnvironments(t *testing.T) {
	if root := os.Getenv("COMPOSER_CACHE_CONTENDER"); root != "" {
		p, e := project.Load(root)
		if e != nil {
			t.Fatal(e)
		}
		for _, id := range []string{"42", ""} {
			unlock, e := AcquireLock(p, "beta", "shared", id)
			if e == nil {
				unlock()
			}
			if !errors.Is(e, ErrLocked) {
				t.Errorf("same physical owner, id=%q: %v", id, e)
			}
		}
		free, e := AcquireTargetLease(p, "beta", "shared", "43")
		if e != nil {
			t.Fatal(e)
		}
		free.Close()
		return
	}
	domain := fmt.Sprintf("environment-%d.myshopify.com", os.Getpid())
	p, e := project.Init(project.InitOptions{Root: t.TempDir(), Stores: map[string]project.Store{"alpha": {Domain: domain}}})
	if e != nil {
		t.Fatal(e)
	}
	q, e := project.Init(project.InitOptions{Root: t.TempDir(), Stores: map[string]project.Store{"beta": {Domain: domain}}})
	if e != nil {
		t.Fatal(e)
	}
	t.Setenv("HOME", t.TempDir())
	t.Setenv("XDG_CACHE_HOME", t.TempDir())
	for _, id := range []string{"", "42"} {
		release, e := AcquireLock(p, "alpha", "shared", id)
		if e != nil {
			t.Fatal(e)
		}
		defer release()
	}
	cmd := exec.Command(os.Args[0], "-test.run=^TestSamePhysicalOwnerAcrossProcessEnvironments$")
	cmd.Env = append(os.Environ(), "HOME="+t.TempDir(), "XDG_CACHE_HOME="+t.TempDir(), "TMPDIR="+t.TempDir(), "COMPOSER_CACHE_CONTENDER="+q.Root)
	if out, e := cmd.CombinedOutput(); e != nil {
		t.Fatal(e, string(out))
	}
}

func TestKnownOldCacheLeaseBlocksNewNamespace(t *testing.T) {
	t.Setenv("HOME", t.TempDir())
	t.Setenv("XDG_CACHE_HOME", t.TempDir())
	cache, e := os.UserCacheDir()
	if e != nil {
		t.Fatal(e)
	}
	if e = os.MkdirAll(cache, 0700); e != nil {
		t.Fatal(e)
	}
	p := fixture(t)
	domain := fsutil.Hash([]byte(p.Config.Stores["alpha"].Domain))
	for _, key := range []string{domain + "/target-42", domain + "/context-migration", "shopify-session"} {
		old := "shopify-theme-composer/locks/" + key
		if e = fsutil.MkdirAll(cache, filepath.Dir(old), 0700); e != nil {
			t.Fatal(e)
		}
		lease, e := openLease(cache, old)
		if e != nil {
			t.Fatal(e)
		}
		func() {
			defer lease.Close()
			if key == "shopify-session" {
				ctx, cancel := context.WithTimeout(t.Context(), 100*time.Millisecond)
				defer cancel()
				f, e := AcquireShopifySession(ctx)
				if e == nil {
					f.Close()
				}
				if !errors.Is(e, context.DeadlineExceeded) {
					t.Fatalf("legacy session bypass: %v", e)
				}
				return
			}
			id := ""
			if key == domain+"/target-42" {
				id = "42"
			}
			release, e := AcquireLock(p, "alpha", "migration", id)
			if e == nil {
				release()
			}
			if !errors.Is(e, ErrLocked) {
				t.Fatalf("legacy cache inode %s bypass: %v", key, e)
			}
		}()
		root, name, e := userLeaseLocation(key)
		if e != nil {
			t.Fatalf("inactive legacy inode %s: %v", key, e)
		}
		f, e := openLease(root, name)
		if e != nil {
			t.Fatal(e)
		}
		f.Close()
	}
}

func TestMalformedLegacySessionLeaseReturnsWithoutWaiting(t *testing.T) {
	for _, kind := range []string{"directory", "symlink"} {
		t.Run(kind, func(t *testing.T) {
			t.Setenv("HOME", t.TempDir())
			t.Setenv("XDG_CACHE_HOME", t.TempDir())
			cache, err := os.UserCacheDir()
			if err != nil {
				t.Fatal(err)
			}
			name := filepath.Join(cache, "shopify-theme-composer", "locks", "shopify-session")
			if err = os.MkdirAll(filepath.Dir(name), 0700); err != nil {
				t.Fatal(err)
			}
			if kind == "directory" {
				err = os.Mkdir(name, 0700)
			} else {
				err = os.Symlink(t.TempDir(), name)
			}
			if err != nil {
				t.Fatal(err)
			}
			before, err := os.Lstat(name)
			if err != nil {
				t.Fatal(err)
			}
			ctx, cancel := context.WithTimeout(t.Context(), 500*time.Millisecond)
			defer cancel()
			lease, err := AcquireShopifySession(ctx)
			if lease != nil {
				lease.Close()
				t.Fatal("invalid entry allowed a new lease")
			}
			if err == nil || ctx.Err() != nil || errors.Is(err, ErrLocked) || !strings.Contains(err.Error(), "shopify-session") {
				t.Fatalf("expected structural error naming the entry before cancellation, got %v", err)
			}
			after, err := os.Lstat(name)
			if err != nil || !os.SameFile(before, after) {
				t.Fatalf("legacy %s was replaced: %v", kind, err)
			}
		})
	}
}

func TestConfigMaintenanceExcludesWatchers(t *testing.T) {
	p, err := project.Init(project.InitOptions{Root: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	first, err := DevelopmentConfigLease(p, true)
	if err != nil {
		t.Fatal(err)
	}
	second, err := DevelopmentConfigLease(p, true)
	if err != nil {
		first.Close()
		t.Fatal(err)
	}
	first.Close()
	_, err = DevelopmentConfigLease(p, false)
	second.Close()
	if !errors.Is(err, ErrLocked) {
		t.Fatal(err)
	}
	maintenance, err := DevelopmentConfigLease(p, false)
	if err != nil {
		t.Fatal(err)
	}
	defer maintenance.Close()
	if _, err = DevelopmentConfigLease(p, true); !errors.Is(err, ErrLocked) {
		t.Fatal(err)
	}
}
