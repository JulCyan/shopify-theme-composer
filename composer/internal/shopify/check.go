package shopify

import (
	"bytes"
	"encoding/json"
	"errors"
	"path/filepath"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/fsutil"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/theme"
)

type checkCounts struct {
	ErrorCount, WarningCount, InfoCount *int
}

func (c checkCounts) matches(r CheckResult) bool {
	return c.ErrorCount != nil && c.WarningCount != nil && c.InfoCount != nil &&
		*c.ErrorCount == r.Errors && *c.WarningCount == r.Warnings && *c.InfoCount == r.Info
}

func checkPath(dir, name string) error {
	if filepath.IsAbs(name) {
		relative, err := fsutil.RelativeTo(dir, name)
		if err != nil {
			return errors.New("Theme Check path outside checked tree")
		}
		name = relative
	}
	if !theme.IsThemePath(name) {
		return errors.New("invalid Theme Check path")
	}
	return nil
}

func (r *CheckResult) count(severity string) error {
	switch severity {
	case "error":
		r.Errors++
	case "warning":
		r.Warnings++
	case "info":
		r.Info++
	default:
		return errors.New("unknown Theme Check severity")
	}
	return nil
}

func parseCheck(data []byte, dir string, r *CheckResult) error {
	if bytes.HasPrefix(bytes.TrimSpace(data), []byte("{")) {
		var result struct {
			checkCounts
			Valid                       *bool
			Issues                      []struct{ FilePath, Severity string }
			Environments, Status, Error json.RawMessage
		}
		if err := decode(data, &result); err != nil || result.Issues == nil || result.Valid == nil ||
			result.Environments != nil || result.Status != nil || result.Error != nil {
			return errors.New("invalid single-environment Theme Check report")
		}
		for _, issue := range result.Issues {
			if err := checkPath(dir, issue.FilePath); err != nil {
				return err
			}
			if err := r.count(issue.Severity); err != nil {
				return err
			}
		}
		if !result.matches(*r) || *result.Valid != (r.Errors == 0) {
			return errors.New("inconsistent Theme Check result")
		}
		return nil
	}
	var rows []struct {
		checkCounts
		Path     string
		Offenses []struct{ Severity string }
	}
	if err := decode(data, &rows); err != nil || rows == nil {
		return errors.New("invalid Theme Check report")
	}
	for _, row := range rows {
		if err := checkPath(dir, row.Path); err != nil {
			return err
		}
		if row.Offenses == nil {
			return errors.New("incomplete Theme Check row")
		}
		var counts CheckResult
		for _, issue := range row.Offenses {
			if err := counts.count(issue.Severity); err != nil {
				return err
			}
		}
		if !row.matches(counts) {
			return errors.New("inconsistent Theme Check totals")
		}
		r.Errors += counts.Errors
		r.Warnings += counts.Warnings
		r.Info += counts.Info
	}
	return nil
}
