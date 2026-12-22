//go:build darwin || linux

package dev

import (
	"errors"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/runstate"
)

func TestStoppedScopeRetainsObservedTarget(t *testing.T) {
	for _, timing := range []string{"before-lock", "after-lock"} {
		t.Run(timing, func(t *testing.T) {
			f := setup(t)
			initial, e := Inspect(t.Context(), f.p, f.client, f.o)
			if e != nil {
				t.Fatal(e)
			}
			write(t, filepath.Join(f.remote, "name"), initial.Name)
			expected := runstate.Target{Store: "alpha", Domain: "example.myshopify.com", Context: f.o.Context, ID: "42", Role: "development"}
			f.o.ExpectedTarget = &expected
			replacement := "[{\"id\":43,\"name\":" + strconv.Quote(initial.Name) + ",\"role\":\"development\"}]"
			if timing == "before-lock" {
				write(t, filepath.Join(f.remote, "list"), replacement)
			}
			s, unlock, e := snapshotLock(t.Context(), f.p, f.client, f.o)
			if e == nil {
				defer unlock()
				write(t, filepath.Join(f.remote, "list"), replacement)
				_, e = s.inspect(t.Context())
			}
			if !errors.Is(e, ErrTargetChanged) {
				t.Fatalf("未按已知目标识别漂移: %v", e)
			}
			log := contents(filepath.Join(f.remote, "log"))
			if strings.HasSuffix(log, "info\n") {
				t.Fatal("对替换 ID 发起了 info")
			}
		})
	}
}
func TestUnboundResumeChecksConfigBeforeObservation(t *testing.T) {
	for _, kind := range []string{"domain", "alias"} {
		t.Run(kind, func(t *testing.T) {
			f := setup(t)
			write(t, filepath.Join(f.remote, "no-create"), "1")
			result, _ := Run(t.Context(), f.p, f.client, f.o)
			old, e := runstate.Load(f.p, f.o.Store, result.RunID)
			if e != nil {
				t.Fatal(e)
			}
			cfg := filepath.Join(f.p.Root, "composer.yaml")
			raw, e := os.ReadFile(cfg)
			if e != nil {
				t.Fatal(e)
			}
			body := strings.Replace(string(raw), "example.myshopify.com", "changed.myshopify.com", 1)
			if kind == "alias" {
				body = string(raw) + "        auth_alias: changed\n"
			}
			write(t, cfg, body)
			log := filepath.Join(f.remote, "log")
			before := contents(log)
			_, _, e = ObserveRun(t.Context(), f.p, f.client, old.Manifest)
			if !errors.Is(e, ErrTargetChanged) || contents(log) != before {
				t.Fatalf("本地配置漂移后仍查询: %v, extra=%q", e, strings.TrimPrefix(contents(log), before))
			}
		})
	}
}

func TestExplicitContextSelectsExactShopifyDevelopmentName(t *testing.T) {
	f := setup(t)
	f.o.Context = "cohort-preview"
	observed, err := Inspect(t.Context(), f.p, f.client, f.o)
	if err != nil || observed.Name != "cohort-preview" || observed.Target != nil {
		t.Fatalf("explicit context identity: %+v %v", observed, err)
	}
	write(t, filepath.Join(f.remote, "name"), "cohort-preview")
	observed, err = Inspect(t.Context(), f.p, f.client, f.o)
	if err != nil || observed.Target == nil || observed.Target.ID != "42" || observed.Target.Context != "cohort-preview" {
		t.Fatalf("exact target observation: %+v %v", observed, err)
	}
}
