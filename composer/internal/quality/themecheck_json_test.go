package quality

import (
	"encoding/json"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
)

type themeCheckJSONFile struct {
	Path         string              `json:"path"`
	Offenses     []themeCheckOffense `json:"offenses"`
	ErrorCount   int                 `json:"errorCount"`
	WarningCount int                 `json:"warningCount"`
	InfoCount    int                 `json:"infoCount"`
}

const cleanReport = `{"valid":true,"issues":[],"errorCount":0,"warningCount":0,"infoCount":0}`

const warningReport = `{"valid":true,"issues":[{"filePath":"layout/theme.liquid","severity":"warning",
	"check":"RemoteAsset","message":"asset","startRow":1,"startColumn":6,"endRow":2,"endColumn":9}],
	"errorCount":0,"warningCount":1,"infoCount":0}`

func TestThemeCheckReportFormats(t *testing.T) {
	root := t.TempDir()
	files := []overlay.FrozenFile{{Path: "layout/theme.liquid"}, {Path: "sections/a.liquid"}}
	tree := overlay.ThemeTreeInspection{Files: files}
	path, err := json.Marshal(filepath.Join(root, "layout/theme.liquid"))
	if err != nil {
		t.Fatal(err)
	}
	legacy := `[{"path":"layout/theme.liquid","offenses":[
		{"check":"RemoteAsset","severity":"warning","message":"asset","start_row":0,"start_column":5,"end_row":1,"end_column":8},
		{"check":"MissingTemplate","severity":"error","message":"missing","start_row":2,"start_column":0,"end_row":2,"end_column":3}
	],"errorCount":1,"warningCount":1,"infoCount":0},
	{"path":"sections/a.liquid","offenses":[
		{"check":"Note","severity":"info","message":"note","start_row":0,"start_column":0,"end_row":0,"end_column":0}
	],"errorCount":0,"warningCount":0,"infoCount":1}]`
	current := `{"valid":false,"issues":[
		{"filePath":` + string(path) + `,"check":"RemoteAsset","severity":"warning","message":"asset",
		 "startRow":1,"startColumn":6,"endRow":2,"endColumn":9},
		{"filePath":"sections/a.liquid","check":"Note","severity":"info","message":"note",
		 "startRow":1,"startColumn":1,"endRow":1,"endColumn":1},
		{"filePath":` + string(path) + `,"check":"MissingTemplate","severity":"error","message":"missing",
		 "startRow":3,"startColumn":1,"endRow":3,"endColumn":4}
	],"errorCount":1,"warningCount":1,"infoCount":1}`
	want, err := parseThemeCheckSnapshot([]byte(legacy), root, tree)
	if err != nil {
		t.Fatal(err)
	}
	got, err := parseThemeCheckSnapshot([]byte(current), root, tree)
	if err != nil || !reflect.DeepEqual(got, want) {
		t.Fatalf("normalized findings = %+v, err = %v", got, err)
	}
	if got.Errors[files[0].Path][0].StartRow != 2 || themeCheckOffenseFileCount(got) != 2 {
		t.Fatalf("lost issue locations: %+v", got)
	}
	warnings, err := parseThemeCheckSnapshot([]byte(warningReport), root, tree)
	if err != nil || len(warnings.Warnings[files[0].Path]) != 1 {
		t.Fatalf("warning only: %+v, %v", warnings, err)
	}
}

func TestInvalidThemeCheckReports(t *testing.T) {
	tree := overlay.ThemeTreeInspection{Files: []overlay.FrozenFile{{Path: "layout/theme.liquid"}}}
	root := t.TempDir()
	for name, body := range map[string]string{
		"null": "null", "unknown": "{}", "truncated": cleanReport[:20], "trailing": cleanReport + "[]",
		"null issues":       strings.ReplaceAll(cleanReport, "[]", "null"),
		"missing count":     strings.ReplaceAll(cleanReport, `,"infoCount":0`, ""),
		"null count":        strings.ReplaceAll(cleanReport, `"infoCount":0`, `"infoCount":null`),
		"duplicate":         strings.ReplaceAll(cleanReport, `"valid":true`, `"valid":false,"valid":true`),
		"envelope":          strings.ReplaceAll(cleanReport, "{", `{"error":{},`),
		"no valid":          strings.ReplaceAll(cleanReport, `"valid":true,`, ""),
		"invalid":           strings.ReplaceAll(cleanReport, "true", "false"),
		"counts":            strings.ReplaceAll(warningReport, `"warningCount":1`, `"warningCount":0`),
		"unknown severity":  strings.ReplaceAll(warningReport, `"warning"`, `"other"`),
		"missing location":  strings.ReplaceAll(warningReport, `"startRow":1,`, ""),
		"zero column":       strings.ReplaceAll(warningReport, `"startColumn":6`, `"startColumn":0`),
		"empty check":       strings.ReplaceAll(warningReport, "RemoteAsset", ""),
		"outside":           strings.ReplaceAll(warningReport, "layout/theme.liquid", "../other.liquid"),
		"unknown path":      strings.ReplaceAll(warningReport, "layout/theme.liquid", "layout/missing.liquid"),
		"legacy incomplete": `[{"path":"layout/theme.liquid","offenses":[]}]`,
		"legacy null":       `[{"path":"layout/theme.liquid","offenses":null,"errorCount":0,"infoCount":0,"warningCount":0}]`,
	} {
		t.Run(name, func(t *testing.T) {
			if _, err := parseThemeCheckSnapshot([]byte(body), root, tree); err == nil {
				t.Fatal("accepted invalid report")
			}
		})
	}
}
