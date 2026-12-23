package quality

import (
	"encoding/json"
	"errors"
	"fmt"
	"path/filepath"
	"strconv"
	"strings"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
)

// Both CLI formats feed the same zero-based, theme-relative evidence.
// DecodeJSON rejects duplicate keys, invalid UTF-8 and trailing documents.
func parseThemeCheckSnapshot(body []byte, root string, inspection overlay.ThemeTreeInspection) (themeCheckSnapshot, error) {
	data, err := fsutil.DecodeJSON(body)
	if err != nil {
		return themeCheckSnapshot{}, fmt.Errorf("decode Theme Check JSON: %w", err)
	}
	snapshot := newThemeCheckSnapshot(
		inspection.Files,
		inspection.SHA256,
		nil,
		nil,
		nil,
	)
	switch report := data.(type) {
	case []any:
		seen := make(map[string]bool, len(report))
		for _, row := range report {
			file, _ := row.(map[string]any)
			name, _ := file["path"].(string)
			path, err := snapshot.checkedPath(root, name)
			if err != nil {
				return themeCheckSnapshot{}, err
			}
			if seen[path] {
				return themeCheckSnapshot{}, fmt.Errorf("Theme Check reported duplicate file result: %s", path)
			}
			seen[path] = true
			if err := snapshot.readFindings(root, file, path); err != nil {
				return themeCheckSnapshot{}, err
			}
		}
	case map[string]any:
		if err := snapshot.readFindings(root, report, ""); err != nil {
			return themeCheckSnapshot{}, err
		}
		valid, ok := report["valid"].(bool)
		if !ok || valid != (len(snapshot.Errors) == 0) {
			return themeCheckSnapshot{}, errors.New("Theme Check validity does not match errors")
		}
	default:
		return themeCheckSnapshot{}, errors.New("unsupported Theme Check JSON report")
	}
	return snapshot, nil
}

func (s themeCheckSnapshot) checkedPath(root, name string) (string, error) {
	if name == "" || filepath.Clean(name) != name {
		return "", errors.New("invalid Theme Check path")
	}
	path, err := normalizeThemeCheckPath(root, name)
	if err != nil {
		return "", err
	}
	if _, ok := s.FileHashes[path]; !ok {
		return "", fmt.Errorf("Theme Check reported path outside frozen theme files: %s", path)
	}
	return path, nil
}

// CLI 4 counts offenses per file. CLI 5 counts issues across the entire theme.
func (s themeCheckSnapshot) readFindings(root string, report checkFields, file string) error {
	key := "issues"
	if file != "" {
		key = "offenses"
	}
	items, ok := report[key].([]any)
	if !ok || len(report) != 5 {
		return errors.New("incomplete or unsupported Theme Check report")
	}
	counts := map[string]int{}
	for _, item := range items {
		fields, _ := item.(map[string]any)
		issue, err := s.finding(root, file, fields)
		if err != nil {
			return err
		}
		path := issue.Path
		switch issue.Severity {
		case "error":
			s.Errors[path] = append(s.Errors[path], issue)
		case "warning":
			s.Warnings[path] = append(s.Warnings[path], issue)
		case "info":
			s.Infos[path] = append(s.Infos[path], issue)
		default:
			return fmt.Errorf("unknown Theme Check severity for %s", path)
		}
		counts[issue.Severity]++
	}
	for _, severity := range []string{"error", "warning", "info"} {
		if counts[severity] != report.number(severity+"Count") {
			return errors.New("Theme Check offense counters do not match payload")
		}
	}
	return nil
}

type checkFields map[string]any

// Zero is a valid count and a valid legacy position. Never default a missing
// or malformed field to zero.
func (f checkFields) number(key string) int {
	raw, _ := f[key].(json.Number)
	n, err := strconv.Atoi(raw.String())
	if err != nil || n < 0 {
		return -1
	}
	return n
}

func (s themeCheckSnapshot) finding(root, file string, fields checkFields) (themeCheckOffense, error) {
	var issue themeCheckOffense
	issue.Check, _ = fields["check"].(string)
	issue.Message, _ = fields["message"].(string)
	issue.Severity, _ = fields["severity"].(string)
	if file != "" {
		if len(fields) != 7 {
			return issue, errors.New("invalid Theme Check offense fields")
		}
		issue.Path = file
		issue.StartRow, issue.StartColumn = fields.number("start_row"), fields.number("start_column")
		issue.EndRow, issue.EndColumn = fields.number("end_row"), fields.number("end_column")
	} else {
		if len(fields) != 8 {
			return issue, errors.New("invalid Theme Check issue fields")
		}
		name, _ := fields["filePath"].(string)
		path, err := s.checkedPath(root, name)
		if err != nil {
			return issue, err
		}
		issue.Path = path
		issue.StartRow, issue.StartColumn = fields.number("startRow")-1, fields.number("startColumn")-1
		issue.EndRow, issue.EndColumn = fields.number("endRow")-1, fields.number("endColumn")-1
	}
	missing := strings.TrimSpace(issue.Check) == "" || strings.TrimSpace(issue.Message) == ""
	reversed := issue.EndRow < issue.StartRow || (issue.EndRow == issue.StartRow && issue.EndColumn < issue.StartColumn)
	if missing || reversed || min(issue.StartRow, issue.StartColumn, issue.EndRow, issue.EndColumn) < 0 {
		return issue, fmt.Errorf("malformed Theme Check offense for %s", issue.Path)
	}
	return issue, nil
}
