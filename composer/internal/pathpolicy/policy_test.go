package pathpolicy

import "testing"

func TestGlobMatchesWholeThemePaths(t *testing.T) {
	p, err := New([]string{"assets/app-*.js", "templates/**/app-?.json", "**/remote.json"})
	if err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{"assets/app-one.js", "templates/app-a.json", "templates/custom/app-b.json", "config/remote.json", "templates/a/b/remote.json"} {
		if !p.Match(path) {
			t.Errorf("missing match: %s", path)
		}
	}
	for _, path := range []string{"assets/nested/app-one.js", "templates/app-two.json", "xassets/app-one.js", "../assets/app-one.js", "assets\\app-one.js", "/assets/app-one.js"} {
		if p.Match(path) {
			t.Errorf("unexpected match: %s", path)
		}
	}
}

func TestPolicyRejectsUnsafeOrAmbiguousPatterns(t *testing.T) {
	for _, pattern := range []string{"", "/assets/a", "../assets/a", "assets/../a", "assets\\a", "assets//a", "assets/**x/a", "assets/[ab].js", "assets/./a", " assets/a"} {
		t.Run(pattern, func(t *testing.T) {
			if _, err := New([]string{pattern}); err == nil {
				t.Fatalf("accepted %q", pattern)
			}
		})
	}
	if _, err := New([]string{"assets/App-*.js", "assets/app-*.js"}); err == nil {
		t.Fatal("accepted case-fold ambiguity")
	}
	p, err := New(nil)
	if err != nil || p.Match("assets/a.js") {
		t.Fatalf("empty policy = %#v, %v", p, err)
	}
}

func TestGlobPreservesUnicodePaths(t *testing.T) {
	p, err := New([]string{"assets/插件-*.js", "locales/café-?.json"})
	if err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{"assets/插件-runtime.js", "locales/café-é.json"} {
		if !p.Match(path) {
			t.Fatalf("Unicode path did not match: %q", path)
		}
	}
}

func TestBroadPatternMatchesLiteralPatternPunctuationInFilename(t *testing.T) {
	p, err := New([]string{"assets/**"})
	if err != nil {
		t.Fatal(err)
	}
	for _, file := range []string{"assets/chunk[1].js", "assets/chunk{1}.js", "assets/literal?.js", "assets/literal*.js"} {
		if !p.Match(file) {
			t.Errorf("broad protection missed %q", file)
		}
	}
}

func TestPolicyProtectsPortableUnicodeAndCaseAliases(t *testing.T) {
	for _, pattern := range []string{"assets/Café-*.js", "assets/Cafe\u0301-*.js"} {
		p, err := New([]string{pattern})
		if err != nil {
			t.Fatal(err)
		}
		for _, path := range []string{"assets/café-one.js", "ASSETS/CAFE\u0301-ONE.JS"} {
			if !p.Match(path) {
				t.Errorf("%q did not protect %q", pattern, path)
			}
		}
	}
	if _, err := New([]string{"assets/café-*.js", "assets/cafe\u0301-*.js"}); err == nil {
		t.Fatal("accepted normalization-ambiguous patterns")
	}
}
