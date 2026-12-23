package cli

import (
	"slices"
	"strings"
	"testing"
)

func TestLocalThemeCheckHasNoRemoteFlags(t *testing.T) {
	o, err := parse([]string{"theme-check", "--store", "alpha"})
	if err != nil || o.validate() != nil || o.name != "theme-check" {
		t.Fatal(o, err)
	}
	if o, err := parse([]string{"theme-check", "--store", "alpha", "--execute"}); err == nil && o.validate() == nil {
		t.Fatal("unexpected write flag")
	}
}

func TestCommandContracts(t *testing.T) {
	for name, cmd := range commands {
		t.Run(name, func(t *testing.T) {
			if name != "help" && name != "version" && cmd.run == nil {
				t.Fatal("missing command handler")
			}
			for _, key := range strings.Fields(cmd.required) {
				if key != "store" && !slices.Contains(strings.Fields(cmd.flags), key) {
					t.Errorf("required flag --%s cannot be supplied", key)
				}
				args := strings.Fields(name)
				for _, other := range strings.Fields(cmd.required) {
					if other != key {
						args = append(args, "--"+other+"=true")
					}
				}
				o, err := parse(args)
				if err != nil {
					t.Fatal(err)
				}
				if err := o.validate(); err == nil || !strings.Contains(err.Error(), "--"+key) {
					t.Errorf("missing --%s: %v", key, err)
				}
			}
		})
	}
}

func TestHelpDescribesTheAcceptedFlags(t *testing.T) {
	for name, cmd := range commands {
		for _, flag := range strings.Fields(cmd.flags) {
			if !strings.Contains(help(name), "--"+flag) || flagHelp[flag] == "" {
				t.Errorf("%s omits --%s", name, flag)
			}
		}
	}
}

func TestPreviewArguments(t *testing.T) {
	for _, tc := range []struct {
		flags []string
		want  string
		valid bool
	}{
		{nil, "remote", true}, {[]string{"--port", "9292"}, "", false},
		{[]string{"--preview", "remote", "--port", "9393"}, "", false},
		{[]string{"--preview", "local", "--port", "9393"}, "local", true},
		{[]string{"--preview", "other"}, "", false},
	} {
		o, err := parse(append([]string{"dev", "--execute"}, tc.flags...))
		if err == nil {
			err = o.validate()
		}
		if (err == nil) != tc.valid || tc.valid && o.v("preview") != tc.want {
			t.Errorf("%v preview=%q err=%v", tc.flags, o.v("preview"), err)
		}
	}
}

func TestThemePlanHelpAndValidation(t *testing.T) {
	for _, name := range []string{"adopt", "upgrade"} {
		t.Run(name, func(t *testing.T) {
			if got := help(name); !strings.Contains(got, "plan.digest") || strings.Contains(got, "或项目内计划文件") {
				t.Error(got)
			}
			args := []string{name, "--from", "new", "--out", "candidate", "--execute", "--plan"}
			if name == "upgrade" {
				args = append([]string{"upgrade", "--base", "old"}, args[1:]...)
			}
			for _, value := range []string{"plan.json", strings.Repeat("x", 64), strings.Repeat("a", 64)} {
				o, err := parse(append(args, value))
				if err != nil {
					t.Fatal(err)
				}
				err = o.validate()
				valid := value == strings.Repeat("a", 64)
				if (err == nil) != valid || err != nil && !strings.Contains(err.Error(), "plan.digest") {
					t.Errorf("--plan %q: %v", value, err)
				}
			}
		})
	}
	if !strings.Contains(help("backfill apply"), "项目内计划文件") {
		t.Fatal("backfill still accepts managed plan files")
	}
}
