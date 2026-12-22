package shopify

import (
	"context"
	"errors"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/project"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

const domain = "example.myshopify.com"
const good = `{"theme":{"name":"alpha","id":42,"role":"development","shop":"example.myshopify.com","editor_url":"https://example.myshopify.com/admin/themes/42/editor","preview_url":"https://example.myshopify.com/?preview_theme_id=42"}}`

var store = project.Store{Domain: domain, AuthAlias: "alpha"}

func fake(t *testing.T, script string) Client {
	t.Helper()
	exe := filepath.Join(t.TempDir(), "fake-shopify")
	if err := os.WriteFile(exe, []byte("#!/bin/sh\nset -eu\n"+script+"\n"), 0700); err != nil {
		t.Fatal(err)
	}
	return Client{Runner: process.Runner{Executable: exe}}
}
func TestMalformedListIdentityIsExternal(t *testing.T) {
	for _, row := range []string{`{"id":42,"role":"development"}`, `{"id":42,"name":"alpha"}`, `{"name":"alpha","role":"development"}`} {
		c := fake(t, "echo '["+row+"]'")
		if _, e := c.List(t.Context(), store, "alpha"); !errors.Is(e, ErrExternal) {
			t.Fatal(row, e)
		}
	}
}

func TestListAndInfo(t *testing.T) {
	c := fake(t, `case "$2" in
 list) test "$*" = "theme list --store example.myshopify.com --auth-alias alpha --json --no-input"; echo '[{"name":"alpha","id":42,"role":"development"},{"name":"alpha2","id":43,"role":"live"}]';;
 info) test "$*" = "theme info --store example.myshopify.com --auth-alias alpha --theme 42 --json"; echo '`+good+`';;
 esac`)
	ts, e := c.List(t.Context(), store, "alpha")
	if e != nil || len(ts) != 1 || ts[0].ID != "42" {
		t.Fatal(ts, e)
	}
	info, e := c.Info(t.Context(), store, "42")
	if e != nil || info.Links.Preview == "" || info.Links.Editor == "" {
		t.Fatal(info, e)
	}
}
func TestUntrustedOutputFailsClosed(t *testing.T) {
	for _, out := range []string{"private-value", strings.Replace(good, domain, "elsewhere.invalid", 1), strings.Replace(good, "preview_theme_id=42", "preview_theme_id=43", 1), strings.Replace(good, "/42/editor", "/42/editor?token=private-value", 1), strings.Replace(good, `"id":42`, `"id":42,"id":43`, 1)} {
		c := fake(t, fmt.Sprintf("echo '%s'", out))
		_, err := c.Info(t.Context(), store, "42")
		if err == nil || strings.Contains(err.Error(), "private-value") {
			t.Fatal(err)
		}
	}
}
func TestPushMustVerifyRoleAndWarnings(t *testing.T) {
	dir := t.TempDir()
	for _, out := range []string{strings.Replace(good, `"role":"development"`, `"role":"development","warning":"private-value"`, 1), strings.Replace(good, `"role":"development"`, `"role":"development","errors":{"assets/a":["private-value"]}`, 1)} {
		c := fake(t, `if [ "$2" = info ]; then echo '`+good+`'; else echo '`+out+`'; fi`)
		_, err := c.Push(t.Context(), store, dir, "42", "development")
		if err == nil || strings.Contains(err.Error(), "private-value") {
			t.Fatal(err)
		}
	}
	c := fake(t, `test "$2" = info; echo '`+strings.Replace(good, "development", "live", 1)+`'`)
	if _, err := c.Push(t.Context(), store, dir, "42", "unpublished"); err == nil {
		t.Fatal("role drift")
	}
	c = fake(t, `if [ "$2" = push ]; then case "$*" in *"--theme 42 --json") ;; *) exit 14;; esac; fi; echo '`+good+`'`)
	target, err := c.Push(t.Context(), store, dir, "42", "development")
	if err != nil || target.ID != "42" {
		t.Fatal(target, err)
	}
}
func TestCheckAndPull(t *testing.T) {
	c := fake(t, `case "$2" in
 check) case "$*" in *"--output json --fail-level error") ;; *) exit 19;; esac; echo '[{"path":"assets/a.css","errorCount":0,"warningCount":1,"infoCount":0,"offenses":[{"severity":"warning","message":"private-value"}]}]';;
 info) echo '`+good+`';;
 pull) while [ "$1" != "--path" ];do shift;done; cd "$2"; mkdir assets; echo A > assets/a.css;;
 esac`)
	report, err := c.Check(t.Context(), t.TempDir())
	if err != nil || report.Warnings != 1 {
		t.Fatal(report, err)
	}
	tree, err := c.Pull(context.Background(), store, "42", "development")
	if err != nil || !reflect.DeepEqual(tree["assets/a.css"].Bytes, []byte("A\n")) {
		t.Fatal(tree, err)
	}
}
func TestDevWithoutReadyNeverSucceeds(t *testing.T) {
	c := fake(t, `if [ "$2" = info ];then echo '`+good+`'; else echo "private-value";fi`)
	called := false
	err := c.Dev(t.Context(), store, t.TempDir(), "42", DevOptions{Port: 9292, Ready: func(Links) { called = true }})
	if err == nil || called || strings.Contains(err.Error(), "private-value") {
		t.Fatal(err, called)
	}
}

func TestCheckAbsoluteInputScopedPath(t *testing.T) {
	dir, e := filepath.EvalSymlinks(t.TempDir())
	if e != nil {
		t.Fatal(e)
	}
	for _, tc := range []struct {
		file string
		ok   bool
	}{{filepath.Join(dir, "assets/a.css"), true}, {filepath.Join(filepath.Dir(dir), "assets/a.css"), false}} {
		payload := fmt.Sprintf(`[{"path":"%s","errorCount":0,"warningCount":1,"infoCount":0,"offenses":[{"severity":"warning"}]}]`, tc.file)
		c := fake(t, fmt.Sprintf("echo '%s'", payload))
		r, e := c.Check(t.Context(), dir)
		if (e == nil) != tc.ok || tc.ok && r.Warnings != 1 {
			t.Fatal(tc, r, e)
		}
	}
}
func TestPullCapturesMalformedRemoteJSONForReview(t *testing.T) {
	c := fake(t, `if [ "$2" = info ];then echo '`+good+`';else while [ "$1" != "--path" ];do shift;done;mkdir "$2/templates";printf '?' > "$2/templates/index.json";fi`)
	tree, e := c.Pull(t.Context(), store, "42", "development")
	if e != nil || string(tree["templates/index.json"].Bytes) != "?" {
		t.Fatal(tree, e)
	}
}

func TestCheckDetectsChangesDuringCheck(t *testing.T) {
	dir := t.TempDir()
	if e := os.Mkdir(filepath.Join(dir, "assets"), 0755); e != nil {
		t.Fatal(e)
	}
	c := fake(t, `while [ "$1" != "--path" ];do shift;done;echo changed > "$2/assets/a.css";echo '[]'`)
	if _, e := c.Check(t.Context(), dir); e == nil {
		t.Fatal("reported clean check for a different artifact")
	}
}
func TestReadinessRejectsMismatchedURLs(t *testing.T) {
	ln, e := net.Listen("tcp", "127.0.0.1:0")
	if e != nil {
		t.Fatal(e)
	}
	defer ln.Close()
	for _, u := range []string{"https://example.myshopify.com/?preview_theme_id=420", "https://elsewhere.invalid/?preview_theme_id=42"} {
		called := false
		s := newStartup(t.Context(), ln.Addr().String(), Theme{ID: "42", Domain: domain, Links: Links{Preview: "https://example.myshopify.com/?preview_theme_id=42"}}, func(Links) { called = true })
		_, _ = s.Write([]byte("http://" + ln.Addr().String() + "\n" + u + "\n"))
		if called {
			t.Fatalf("wrong preview %s", u)
		}
	}
}

func TestConflictingJSONFieldSpellingsCannotOverrideRoles(t *testing.T) {
	for _, out := range []string{strings.Replace(good, `"role":"development"`, `"role":"live","Role":"development"`, 1), strings.Replace(good, `"theme":{`, `"theme":{},"Theme":{`, 1)} {
		c := fake(t, fmt.Sprintf("printf '%%s' '%s'", out))
		if _, err := c.Info(t.Context(), store, "42"); err == nil {
			t.Fatal("ambiguous identity accepted")
		}
	}
}
func TestCreateUnpublishedHasExplicitNewNameAndNoPublish(t *testing.T) {
	payload := strings.Replace(good, "development", "unpublished", 1)
	c := fake(t, `case "$2" in list) case "$*" in *--name*) echo 'No themes match the ID or name' >&2;exit 1;; esac;echo '[]';; push) case "$*" in *"--unpublished --theme alpha --json") ;; *) exit 9;;esac;echo '`+payload+`';; *) exit 8;;esac`)
	got, e := c.Create(t.Context(), store, t.TempDir(), "alpha", "unpublished")
	if e != nil || got.Role != "unpublished" {
		t.Fatal(got, e)
	}
}

func TestPrivateCLIFailureCategories(t *testing.T) {
	for _, tc := range []struct {
		line   string
		kind   error
		stderr bool
	}{
		{"The authenticated account or access token is missing the required theme access scope.", ErrPermission, true},
		{"You are not authorized to use the CLI to develop in the provided store", ErrPermission, true},
		{"HTTP 401 Unauthorized", ErrAuthentication, false},
		{"request failed ECONNRESET", ErrNetwork, true},
		{"Your development session could not be created because the _shopify_essential could not be defined.", ErrStorefrontSession, true},
		{"Your development session could not be created because the store password is invalid.", ErrStorefrontSession, true},
		{"Enter your store password", ErrStorefrontPassword, true},
		{"Cannot prompt in non-interactive environments", ErrInteractionRequired, true},
		{"unrecognized failure", ErrExternal, true},
	} {
		redirect := ""
		if tc.stderr {
			redirect = " >&2"
		}
		c := fake(t, fmt.Sprintf("echo '%s private-value'%s;exit 1", tc.line, redirect))
		_, e := c.Info(t.Context(), store, "42")
		if !errors.Is(e, tc.kind) || strings.Contains(e.Error(), "private-value") || strings.Contains(e.Error(), tc.line) {
			t.Fatalf("category or redaction failure: %v", e)
		}
	}
}

func TestFailureRetainsShopifyAction(t *testing.T) {
	c := fake(t, "echo 'HTTP 401 private-output' >&2;exit 19")
	_, err := c.Info(t.Context(), store, "42")
	var action interface{ Action() string }
	if !errors.As(err, &action) || action.Action() != "theme.info" {
		t.Fatalf("Shopify action lost: %v", err)
	}
	if !errors.Is(err, ErrAuthentication) || strings.Contains(err.Error(), "private-output") {
		t.Fatalf("unsafe classified failure: %v", err)
	}
}

func TestSuccessfulResponseFailureRetainsAction(t *testing.T) {
	for _, tc := range []struct{ name, action, payload, reason string }{
		{"list-json", "list", "private-output", "invalid_json"},
		{"list-library", "list", `{"themes":[],"status":"private-output"}`, "invalid_schema"},
		{"list-identity", "list", `[{"id":42,"name":"alpha"}]`, "invalid_identity"},
		{"list-processing", "list", `{"themes":[{"id":42,"name":"alpha","role":"development","processing":true}]}`, "theme_processing"},
		{"list-domain", "list", `[{"id":42,"name":"alpha","role":"development","shop":"other.myshopify.com"}]`, "target_mismatch"},
		{"info-json", "info", "private-output", "invalid_json"},
		{"info-schema", "info", `[]`, "invalid_schema"},
		{"info-identity", "info", `{}`, "invalid_identity"},
		{"info-domain", "info", strings.ReplaceAll(good, domain, "other.myshopify.com"), "target_mismatch"},
		{"info-id", "info", strings.Replace(good, `"id":42`, `"id":43`, 1), "target_mismatch"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			c := fake(t, "printf '%s' '"+tc.payload+"'")
			var err error
			if tc.action == "list" {
				_, err = c.List(t.Context(), store, "alpha")
			} else {
				_, err = c.Info(t.Context(), store, "42")
			}
			detail, ok := FailureDetails(err)
			if !ok || detail.Action != "theme."+tc.action || detail.Phase != "response" || detail.ExitCode == nil || *detail.ExitCode != 0 || detail.Reason != tc.reason {
				t.Fatalf("response failure facts lost: detail=%+v err=%v", detail, err)
			}
			if !errors.Is(err, ErrExternal) || strings.Contains(err.Error(), "private-output") {
				t.Fatalf("unsafe response error: %v", err)
			}
		})
	}
}

func TestFailureActionUsesFixedVocabulary(t *testing.T) {
	c := fake(t, "echo private-output >&2; exit 31")
	_, err := c.command(t.Context(), store, "private-action")
	detail, ok := FailureDetails(err)
	if !ok || detail.Action != "other" || strings.Contains(err.Error(), "private-action") || strings.Contains(err.Error(), "private-output") {
		t.Fatalf("untrusted action escaped: %+v %v", detail, err)
	}
}

func TestNonzeroStructuredPushFailure(t *testing.T) {
	for _, out := range []string{strings.Replace(good, `"role":`, `"errors":{"assets/a":["private-value"]},"role":`, 1), strings.Replace(good, `"role":"development"`, `"role":"unpublished"`, 1)} {
		c := fake(t, `if [ "$2" = info ];then echo '`+good+`';else echo '`+out+`';exit 21;fi`)
		_, err := c.Push(t.Context(), store, t.TempDir(), "42", "development")
		if !errors.Is(err, ErrPushResponse) || !strings.Contains(err.Error(), "21") || strings.Contains(err.Error(), "private-value") {
			t.Fatalf("lost structured upload result %v", err)
		}
		failure, ok := FailureDetails(err)
		if !ok || failure.Action != "theme.push" || failure.Phase != "exit" || failure.ExitCode == nil || *failure.ExitCode != 21 {
			t.Fatalf("response validation replaced actual process status: %+v", failure)
		}
	}
}

func TestNonzeroPushValidatesReturnedThemeDespiteMalformedFields(t *testing.T) {
	target := `{"id":"42","name":"alpha","role":"development","storeDomain":"example.myshopify.com","previewUrl":"https://example.myshopify.com/?preview_theme_id=42","editorUrl":"https://example.myshopify.com/admin/themes/42/editor"}`
	other := strings.ReplaceAll(target, domain, "beta.myshopify.com")
	for _, tc := range []struct{ name, body string }{
		{"wrong-store-and-boolean-status", `{"theme":` + other + `,"status":false,"changed":true,"issues":[]}`},
		{"right-store-and-boolean-status", `{"theme":` + target + `,"status":false,"changed":true,"issues":[]}`},
		{"wrong-store-and-array-reason", `{"theme":` + other + `,"status":"success","changed":true,"issues":[],"reason":[]}`},
	} {
		t.Run(tc.name, func(t *testing.T) {
			c := fake(t, `if [ "$2" = info ];then echo '`+good+`';else echo '`+tc.body+`';exit 21;fi`)
			_, err := c.Push(t.Context(), store, t.TempDir(), "42", "development")
			if !errors.Is(err, ErrPushResponse) || !strings.Contains(err.Error(), "21") {
				t.Fatalf("nonzero reply lost its protocol or process error: %v", err)
			}
		})
	}
}

func TestTransferTreePreservesLocalModesAndMissingBaseline(t *testing.T) {
	files := theme.Tree{"assets/a.css": {Bytes: []byte("a"), Mode: 0755}}
	before := theme.RawDigest(files)
	projected := TransferTree(files)
	if projected["assets/a.css"].Mode != 0644 || theme.RawDigest(projected) == before || theme.RawDigest(files) != before {
		t.Fatal("transfer projection altered or reused local modes")
	}
	if TransferTree(nil) != nil || TransferTree(theme.Tree{}) == nil {
		t.Fatal("missing and empty remote observations conflated")
	}
}

func TestPartiallyMissingCreateReplyWithNonzeroExitRemainsUnknown(t *testing.T) {
	for _, partial := range []string{`{"theme":null}`, `{"theme":{}}`} {
		c := fake(t, `if [ "$2" = list ];then echo '[]';else echo '`+partial+`';exit 21;fi`)
		_, err := c.Create(t.Context(), store, t.TempDir(), "alpha", "development")
		if err == nil || errors.Is(err, ErrPushResponse) {
			t.Fatalf("empty envelope treated as known rejection: %v", err)
		}
	}
}
func TestRoleDriftOnIndependentPullIsClassified(t *testing.T) {
	c := fake(t, `test "$2" = info;echo '`+strings.Replace(good, "development", "unpublished", 1)+`'`)
	if _, err := c.Pull(t.Context(), store, "42", "development"); !errors.Is(err, ErrTargetRole) {
		t.Fatal(err)
	}
}

func TestShopifyFiveSingleEnvironmentResponses(t *testing.T) {
	themeJSON := `{"id":"42","name":"alpha","role":"development","storeDomain":"example.myshopify.com","previewUrl":"https://example.myshopify.com/?preview_theme_id=42","editorUrl":"https://example.myshopify.com/admin/themes/42/editor"}`
	c := fake(t, `case "$2" in
list) echo '{"themes":[{"id":"42","name":"alpha","role":"development","processing":false}]}' ;;
info) echo '{"theme":`+themeJSON+`}' ;;
push) echo '{"status":"success","changed":false,"issues":[],"theme":`+themeJSON+`}' ;;
esac`)
	list, err := c.List(t.Context(), store, "alpha")
	if err != nil || len(list) != 1 {
		t.Fatal(list, err)
	}
	if _, err = c.Push(t.Context(), store, t.TempDir(), "42", "development"); err != nil {
		t.Fatal(err)
	}
	for _, fields := range []string{`"status":"partial","changed":true,"issues":[]`, `"status":"skipped","changed":false,"issues":[]`, `"status":"success","issues":[]`, `"status":"success","changed":true,"issues":null`, `"status":"success","changed":true,"issues":[{"filePath":"assets/a","message":"upload"}]`, `"other":true`} {
		data := []byte("{" + fields + ",\"theme\":" + themeJSON + "}")
		if _, err = uploadResponse(data, nil, store, "42", "development", ""); err == nil {
			t.Fatal("accepted invalid 5.x upload", fields)
		}
	}
}

func TestShopifyFiveCheck(t *testing.T) {
	for _, tc := range []struct {
		data     string
		ok       bool
		warnings int
	}{
		{`{"valid":true,"issues":[],"errorCount":0,"warningCount":0,"infoCount":0}`, true, 0},
		{`{"valid":true,"issues":[{"filePath":"assets/a.css","severity":"warning"}],"errorCount":0,"warningCount":1,"infoCount":0}`, true, 1},
		{`{"valid":false,"issues":[],"errorCount":0,"warningCount":0,"infoCount":0}`, false, 0},
		{`{"valid":true,"issues":null,"errorCount":0,"warningCount":0,"infoCount":0}`, false, 0},
		{`{"valid":true,"issues":[],"errorCount":0,"warningCount":1,"infoCount":0}`, false, 0},
		{`{"valid":true,"issues":[{"filePath":"../escape","severity":"warning"}],"errorCount":0,"warningCount":1,"infoCount":0}`, false, 0},
		{`{"valid":true,"issues":[],"errorCount":0,"warningCount":0}`, false, 0},
	} {
		c := fake(t, "echo '"+tc.data+"'")
		r, err := c.Check(t.Context(), t.TempDir())
		if (err == nil) != tc.ok || tc.ok && r.Warnings != tc.warnings {
			t.Errorf("%s: %+v %v", tc.data, r, err)
		}
	}
}

func TestShopifyFiveDoesNotWeakenTargetsOrReadback(t *testing.T) {
	modern := `{"id":"42","name":"alpha","role":"development","storeDomain":"example.myshopify.com","previewUrl":"https://example.myshopify.com/?preview_theme_id=42","editorUrl":"https://example.myshopify.com/admin/themes/42/editor"}`
	for _, data := range []string{
		`{"environments":[],"theme":` + modern + `}`,
		`{"theme":` + strings.Replace(modern, `"storeDomain":`, `"shop":"example.myshopify.com","storeDomain":`, 1) + `}`,
		`{"theme":` + strings.Replace(modern, "preview_theme_id=42", "preview_theme_id=43", 1) + `}`,
		`{"theme":` + strings.Replace(modern, `"storeDomain":"example.myshopify.com"`, `"storeDomain":null`, 1) + `}`,
		`{"theme":` + strings.Replace(modern, `"id":"42"`, `"id":"43"`, 1) + `}`,
	} {
		if _, err := response([]byte(data), store, "42", "development", false); err == nil {
			t.Fatal("accepted conflicting identity")
		}
	}
	for _, data := range []string{`{"themes":[],"environments":[]}`, `{"status":"cancelled"}`, `{"themes":null}`, `{"themes":[{"id":"42","name":"alpha","role":"development"}]}`} {
		if _, err := fake(t, "echo '"+data+"'").List(t.Context(), store, "alpha"); err == nil {
			t.Fatal("accepted invalid list")
		}
	}
}

func TestSelfContainedThemeCheckPolicy(t *testing.T) {
	for _, tc := range []struct {
		text string
		ok   bool
	}{
		{"extends: theme-check:recommended\nMatchingTranslations:\n  enabled: false\nOrphanedSnippet:\n  severity: warning\n", true},
		{"OrphanedSnippet: {enabled: true, severity: 0}", true},
		{"require: [custom.js]", false}, {"extends: ../outside.yml", false}, {"root: ../elsewhere", false},
		{"FormerRule: {enabled: false}", true}, {"FormerRule: {enabled: false,severity: info}", false}, {"FormerRule: {enabled: 0}", false}, {"require: {enabled: false}", false}, {"MissingNativeCheck: {enabled: true}", false}, {"MatchingTranslations: {severity: 7}", false},
		{"MatchingTranslations: {enabled: 'false'}", false}, {"MatchingTranslations: {enabled: false, enabled: true}", false},
		{"TemplateLength: &checks {enabled: false}\nMatchingTranslations: *checks", false},
		{"MatchingTranslations: {enabled: false}\n---\n{}", false}, {"!custom {}", false},
		{"MatchingTranslations: {enabled: true, filename: ../input}", false},
	} {
		if err := ValidateCheckConfig([]byte(tc.text)); (err == nil) != tc.ok {
			t.Errorf("%q: %v", tc.text, err)
		}
	}
}

func TestNonzeroUploadOutcomes(t *testing.T) {
	runErr := errors.New("process exit 1")
	for _, tc := range []struct {
		body  string
		known bool
	}{
		{`{"status":"cancelled"}`, true}, {`{"status":"skipped","reason":"unsafe-directory"}`, true},
		{`{"environments":[{"environment":"alpha","result":{"status":"cancelled"}}]}`, true},
		{`{"status":"cancelled","reason":42}`, true}, {`{"status":"skipped","reason":"unsafe-directory","theme":false}`, true},
		{`{"environments":[],"status":false}`, true},
		{"", false}, {"{", false}, {`{}`, false}, {`{"status":"success","changed":true}`, false}, {`{"status":"skipped"}`, false},
	} {
		_, err := uploadResponse([]byte(tc.body), runErr, store, "42", "development", "")
		if !errors.Is(err, runErr) || errors.Is(err, ErrPushResponse) != tc.known {
			t.Errorf("%q: %v", tc.body, err)
		}
	}
}

func TestPushWithPolicyFiltersRemoteDeletionAndTargetsExactPaths(t *testing.T) {
	client := fake(t, `if [ "$2" = push ]; then
		expected='--theme 42 --json --ignore assets/**/remote?.txt --ignore /^assets/remote1\.txt$/ --only /^assets/old\.txt$/ --only /^assets/update\[x\]\{y\}\.txt$/'
		case "$*" in
			*"$expected") ;;
			*) exit 14 ;;
		esac
	fi
	echo '`+good+`'`)
	dir := t.TempDir()
	if _, err := client.PushWithPolicy(t.Context(), store, dir, "42", "development",
		PushScope{Patterns: []string{"assets/**/remote?.txt"}, Preserve: []string{"assets/remote1.txt"},
			Selected: []string{"assets/update[x]{y}.txt", "assets/old.txt"}}); err != nil {
		t.Fatal(err)
	}
}
