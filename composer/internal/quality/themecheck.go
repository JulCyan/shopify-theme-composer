package quality

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"syscall"

	"github.com/JulCyan/shopify-theme-composer/composer/internal/overlay"
	"github.com/JulCyan/shopify-theme-composer/composer/internal/process"
	"github.com/creack/pty"
)

var themeCheckInspectedPattern = regexp.MustCompile(`(?m)([0-9]+)\s+files?\s+inspected`)

const themeCheckRatchetPolicy = "frozen-deploy-changed-file-ratchet-v1"
const themeCheckTextOutputLimit = 64 << 20

var themeCheckTotalOffensesPattern = regexp.MustCompile(`(?m)([0-9]+)\s+total offenses found across\s+([0-9]+)\s+files?\.`)
var themeCheckErrorsPattern = regexp.MustCompile(`(?m)([0-9]+)\s+errors?\.`)
var themeCheckWarningsPattern = regexp.MustCompile(`(?m)([0-9]+)\s+warnings?\.`)
var themeCheckInfosPattern = regexp.MustCompile(`(?m)([0-9]+)\s+info issues?\.`)
var themeCheckANSISequencePattern = regexp.MustCompile(`\x1b\[[0-?]*[ -/]*[@-~]`)

type themeCheckCommandRunner interface {
	Run(context.Context, string, []string) ([]byte, error)
	Identity(context.Context, string) (themeCheckCLIIdentity, error)
}

type shellThemeCheckCommandRunner struct{}

type themeCheckCLIIdentity struct {
	ExecutablePath   string `json:"executable_path"`
	ExecutableSHA256 string `json:"executable_sha256"`
	Version          string `json:"version"`
}

func (shellThemeCheckCommandRunner) Run(ctx context.Context, root string, command []string) ([]byte, error) {
	if len(command) == 0 {
		return nil, fmt.Errorf("theme check command is empty")
	}
	cmd := exec.CommandContext(ctx, command[0], command[1:]...)
	cmd.Dir = root
	if command[0] == "shopify" {
		cmd.Env = process.ShopifyEnvironment()
	}
	if isThemeCheckTextCommand(command) {
		return runThemeCheckTextCommand(cmd)
	}
	prepareThemeCheckProcess(cmd, false)
	defer cleanupThemeCheckProcess(cmd)
	return cmd.Output()
}

func isThemeCheckTextCommand(command []string) bool {
	if len(command) < 3 || command[0] != "shopify" || command[1] != "theme" || command[2] != "check" {
		return false
	}
	for index, value := range command {
		if value == "--output" && index+1 < len(command) {
			return command[index+1] == "text"
		}
	}
	return false
}

func runThemeCheckTextCommand(command *exec.Cmd) ([]byte, error) {
	prepareThemeCheckProcess(command, true)
	defer cleanupThemeCheckProcess(command)
	terminal, err := pty.StartWithSize(command, &pty.Winsize{Rows: 40, Cols: 240})
	if err != nil {
		return nil, fmt.Errorf("start Theme Check text PTY: %w", err)
	}
	defer terminal.Close()

	var output bytes.Buffer
	_, readErr := io.Copy(&output, io.LimitReader(terminal, themeCheckTextOutputLimit+1))
	if output.Len() > themeCheckTextOutputLimit {
		if command.Process != nil {
			_ = command.Process.Kill()
		}
		_ = command.Wait()
		return nil, fmt.Errorf("Theme Check text output exceeded %d bytes", themeCheckTextOutputLimit)
	}
	if readErr != nil && !errors.Is(readErr, syscall.EIO) {
		if command.Process != nil {
			_ = command.Process.Kill()
		}
		_ = command.Wait()
		return nil, fmt.Errorf("read Theme Check text PTY: %w", readErr)
	}
	waitErr := command.Wait()
	return output.Bytes(), waitErr
}

func (runner shellThemeCheckCommandRunner) Identity(ctx context.Context, root string) (themeCheckCLIIdentity, error) {
	executable, err := exec.LookPath("shopify")
	if err != nil {
		return themeCheckCLIIdentity{}, err
	}
	resolved, err := filepath.EvalSymlinks(executable)
	if err != nil {
		return themeCheckCLIIdentity{}, err
	}
	body, err := os.ReadFile(resolved)
	if err != nil {
		return themeCheckCLIIdentity{}, err
	}
	versionOutput, err := runner.Run(ctx, root, []string{"shopify", "version"})
	if err != nil {
		return themeCheckCLIIdentity{}, err
	}
	version := strings.TrimSpace(string(versionOutput))
	if version == "" {
		return themeCheckCLIIdentity{}, fmt.Errorf("Shopify CLI version output is empty")
	}
	return themeCheckCLIIdentity{
		ExecutablePath:   resolved,
		ExecutableSHA256: themeCheckOutputSHA256(body),
		Version:          version,
	}, nil
}

type themeCheckOffense struct {
	Check       string `json:"check"`
	Severity    string `json:"severity"`
	StartRow    int    `json:"start_row"`
	StartColumn int    `json:"start_column"`
	EndRow      int    `json:"end_row"`
	EndColumn   int    `json:"end_column"`
	Message     string `json:"message"`
	Path        string `json:"path,omitempty"`
}

type themeCheckJSONFile struct {
	Path         string              `json:"path"`
	Offenses     []themeCheckOffense `json:"offenses"`
	ErrorCount   int                 `json:"errorCount"`
	WarningCount int                 `json:"warningCount"`
	InfoCount    int                 `json:"infoCount"`
}

type themeCheckSnapshot struct {
	RootSHA256 string
	FileHashes map[string]string
	Errors     map[string][]themeCheckOffense
	Warnings   map[string][]themeCheckOffense
	Infos      map[string][]themeCheckOffense
}

type themeCheckTextSummary struct {
	InspectedFiles int
	OffenseFiles   int
	Errors         int
	Warnings       int
	Infos          int
}

type themeCheckRatchetReport struct {
	Passed                 bool                `json:"passed"`
	Policy                 string              `json:"policy"`
	CandidateRootSHA256    string              `json:"candidate_root_sha256"`
	BaselineRootSHA256     string              `json:"baseline_root_sha256"`
	CandidateErrors        int                 `json:"candidate_errors"`
	BaselineErrors         int                 `json:"baseline_errors"`
	CandidateWarnings      int                 `json:"candidate_warnings"`
	BaselineWarnings       int                 `json:"baseline_warnings"`
	CandidateInfos         int                 `json:"candidate_infos"`
	BaselineInfos          int                 `json:"baseline_infos"`
	WarningDelta           int                 `json:"warning_delta"`
	ChangedFiles           []string            `json:"changed_files"`
	RemovedFiles           []string            `json:"removed_files"`
	UnchangedMismatchFiles []string            `json:"unchanged_mismatch_files,omitempty"`
	BlockingErrors         []themeCheckOffense `json:"blocking_errors,omitempty"`
}

type frozenThemeCheckSnapshot struct {
	ThemeRoot    string
	ConfigPath   string
	ConfigSHA256 string
	Inspection   overlay.ThemeTreeInspection
	Cleanup      func()
}

type frozenThemeCheckRun struct {
	Summary        themeCheckTextSummary
	Snapshot       themeCheckSnapshot
	SnapshotErrors int
	TextSHA256     string
	JSONSHA256     string
}

func runFrozenThemeCheck(ctx context.Context, runner themeCheckCommandRunner, root string, canonicalCommand []string, frozen frozenThemeCheckSnapshot) (frozenThemeCheckRun, error) {
	textCommand, err := commandForFrozenThemeCheck(canonicalCommand, frozen, "text")
	if err != nil {
		return frozenThemeCheckRun{}, err
	}
	textOutput, textErr := runner.Run(ctx, root, textCommand)
	if textErr != nil && !themeCheckExitOne(textErr) {
		return frozenThemeCheckRun{}, fmt.Errorf("text run crashed: %w", textErr)
	}
	if err := verifyFrozenThemeCheckSnapshot(frozen); err != nil {
		return frozenThemeCheckRun{}, err
	}
	summary, err := parseThemeCheckTextSummary(textOutput)
	if err != nil {
		return frozenThemeCheckRun{}, err
	}
	jsonCommand, err := commandForFrozenThemeCheck(canonicalCommand, frozen, "json")
	if err != nil {
		return frozenThemeCheckRun{}, err
	}
	jsonOutput, jsonErr := runner.Run(ctx, root, jsonCommand)
	if jsonErr != nil && !themeCheckExitOne(jsonErr) {
		return frozenThemeCheckRun{}, fmt.Errorf("JSON run crashed: %w", jsonErr)
	}
	if err := verifyFrozenThemeCheckSnapshot(frozen); err != nil {
		return frozenThemeCheckRun{}, err
	}
	snapshot, err := parseThemeCheckSnapshot(jsonOutput, frozen.ThemeRoot, frozen.Inspection)
	if err != nil {
		return frozenThemeCheckRun{}, err
	}
	if err := validateThemeCheckRunConsistency(summary, textErr, snapshot, jsonErr); err != nil {
		return frozenThemeCheckRun{}, err
	}
	return frozenThemeCheckRun{
		Summary:        summary,
		Snapshot:       snapshot,
		SnapshotErrors: countThemeCheckOffenses(snapshot.Errors),
		TextSHA256:     themeCheckOutputSHA256(textOutput),
		JSONSHA256:     themeCheckOutputSHA256(jsonOutput),
	}, nil
}

func inspectedThemeCheckFiles(output []byte) (int, error) {
	summary, err := parseThemeCheckTextSummary(output)
	return summary.InspectedFiles, err
}

func parseThemeCheckTextSummary(output []byte) (themeCheckTextSummary, error) {
	text := normalizeThemeCheckTextOutput(output)
	if strings.Count(text, "Theme Check Summary.") != 1 {
		return themeCheckTextSummary{}, fmt.Errorf("Theme Check text output is missing its summary marker")
	}
	summaryIndex := strings.LastIndex(text, "Theme Check Summary.")
	text = text[summaryIndex:]
	inspectedMatches := themeCheckInspectedPattern.FindStringSubmatch(text)
	if len(inspectedMatches) != 2 {
		return themeCheckTextSummary{}, fmt.Errorf("theme check output did not prove inspected file coverage")
	}
	inspected, err := strconv.Atoi(inspectedMatches[1])
	if err != nil || inspected <= 0 {
		return themeCheckTextSummary{}, fmt.Errorf("theme check inspected 0 files; refusing false-positive quality evidence")
	}
	summary := themeCheckTextSummary{InspectedFiles: inspected}
	if strings.Contains(text, "with no offenses found.") {
		if themeCheckTotalOffensesPattern.MatchString(text) {
			return themeCheckTextSummary{}, fmt.Errorf("Theme Check text summary contains conflicting offense totals")
		}
		return summary, nil
	}
	totalMatches := themeCheckTotalOffensesPattern.FindStringSubmatch(text)
	if len(totalMatches) != 3 {
		return themeCheckTextSummary{}, fmt.Errorf("Theme Check text summary is missing offense totals")
	}
	total, err := strconv.Atoi(totalMatches[1])
	if err != nil || total <= 0 {
		return themeCheckTextSummary{}, fmt.Errorf("Theme Check text summary has an invalid offense total")
	}
	summary.OffenseFiles, err = strconv.Atoi(totalMatches[2])
	if err != nil || summary.OffenseFiles <= 0 || summary.OffenseFiles > summary.InspectedFiles {
		return themeCheckTextSummary{}, fmt.Errorf("Theme Check text summary has an invalid offense file count")
	}
	if summary.Errors, err = optionalThemeCheckCount(themeCheckErrorsPattern, text); err != nil {
		return themeCheckTextSummary{}, err
	}
	if summary.Warnings, err = optionalThemeCheckCount(themeCheckWarningsPattern, text); err != nil {
		return themeCheckTextSummary{}, err
	}
	if summary.Infos, err = optionalThemeCheckCount(themeCheckInfosPattern, text); err != nil {
		return themeCheckTextSummary{}, err
	}
	if summary.Errors+summary.Warnings+summary.Infos != total {
		return themeCheckTextSummary{}, fmt.Errorf("Theme Check text severity counts do not match total offenses")
	}
	return summary, nil
}

func normalizeThemeCheckTextOutput(output []byte) string {
	text := strings.ReplaceAll(string(output), "\r\n", "\n")
	text = strings.ReplaceAll(text, "\r", "\n")
	return themeCheckANSISequencePattern.ReplaceAllString(text, "")
}

func optionalThemeCheckCount(pattern *regexp.Regexp, text string) (int, error) {
	matches := pattern.FindAllStringSubmatch(text, -1)
	if len(matches) == 0 {
		return 0, nil
	}
	if len(matches) != 1 || len(matches[0]) != 2 {
		return 0, fmt.Errorf("Theme Check text summary contains ambiguous severity counts")
	}
	count, err := strconv.Atoi(matches[0][1])
	if err != nil || count <= 0 {
		return 0, fmt.Errorf("Theme Check text summary contains an invalid severity count")
	}
	return count, nil
}

func validateThemeCheckRunConsistency(summary themeCheckTextSummary, textErr error, snapshot themeCheckSnapshot, jsonErr error) error {
	errorsCount := countThemeCheckOffenses(snapshot.Errors)
	warningsCount := countThemeCheckOffenses(snapshot.Warnings)
	infosCount := countThemeCheckOffenses(snapshot.Infos)
	if summary.Errors != errorsCount || summary.Warnings != warningsCount || summary.Infos != infosCount {
		return fmt.Errorf("Theme Check text and JSON severity totals do not match")
	}
	if summary.OffenseFiles != themeCheckOffenseFileCount(snapshot) {
		return fmt.Errorf("Theme Check text and JSON offense file totals do not match")
	}
	if err := validateThemeCheckExitConsistency("text", textErr, errorsCount); err != nil {
		return err
	}
	if err := validateThemeCheckExitConsistency("JSON", jsonErr, errorsCount); err != nil {
		return err
	}
	return nil
}

func themeCheckOffenseFileCount(snapshot themeCheckSnapshot) int {
	paths := map[string]bool{}
	for path, offenses := range snapshot.Errors {
		paths[path] = len(offenses) > 0
	}
	for path, offenses := range snapshot.Warnings {
		paths[path] = paths[path] || len(offenses) > 0
	}
	for path, offenses := range snapshot.Infos {
		paths[path] = paths[path] || len(offenses) > 0
	}
	total := 0
	for _, hasOffense := range paths {
		if hasOffense {
			total++
		}
	}
	return total
}

func validateThemeCheckExitConsistency(label string, runErr error, errorCount int) error {
	if errorCount > 0 && !themeCheckExitOne(runErr) {
		return fmt.Errorf("Theme Check %s JSON exit status does not match %d errors", label, errorCount)
	}
	if errorCount == 0 && runErr != nil {
		return fmt.Errorf("Theme Check %s exited with failure but reported zero errors", label)
	}
	return nil
}

func summarizeThemeCheckBlockers(report themeCheckRatchetReport) string {
	parts := []string{}
	for _, path := range report.UnchangedMismatchFiles {
		parts = append(parts, path+" (unchanged offense mismatch)")
		if len(parts) == 5 {
			return strings.Join(parts, ", ")
		}
	}
	for _, offense := range report.BlockingErrors {
		parts = append(parts, fmt.Sprintf("%s:%d %s", offense.Path, offense.StartRow+1, offense.Check))
		if len(parts) == 5 {
			break
		}
	}
	if len(parts) == 0 {
		return "unknown Theme Check ratchet mismatch"
	}
	return strings.Join(parts, ", ")
}

func newThemeCheckSnapshot(files []overlay.FrozenFile, rootSHA string, errorsByPath map[string][]themeCheckOffense, warningsByPath map[string][]themeCheckOffense, infosByPath map[string][]themeCheckOffense) themeCheckSnapshot {
	fileHashes := make(map[string]string, len(files))
	for _, file := range files {
		digest := sha256.Sum256(file.Bytes)
		fileHashes[file.Path] = hex.EncodeToString(digest[:])
	}
	errorsByPath = normalizeThemeCheckOffensePaths(errorsByPath)
	warningsByPath = normalizeThemeCheckOffensePaths(warningsByPath)
	infosByPath = normalizeThemeCheckOffensePaths(infosByPath)
	return themeCheckSnapshot{
		RootSHA256: rootSHA,
		FileHashes: fileHashes,
		Errors:     cloneThemeCheckOffenseMap(errorsByPath),
		Warnings:   cloneThemeCheckOffenseMap(warningsByPath),
		Infos:      cloneThemeCheckOffenseMap(infosByPath),
	}
}

func normalizeThemeCheckOffensePaths(input map[string][]themeCheckOffense) map[string][]themeCheckOffense {
	output := cloneThemeCheckOffenseMap(input)
	for path, offenses := range output {
		for index := range offenses {
			offenses[index].Path = path
		}
		output[path] = offenses
	}
	return output
}

func parseThemeCheckSnapshot(body []byte, root string, inspection overlay.ThemeTreeInspection) (themeCheckSnapshot, error) {
	decoder := json.NewDecoder(bytes.NewReader(body))
	var files []themeCheckJSONFile
	if err := decoder.Decode(&files); err != nil {
		return themeCheckSnapshot{}, fmt.Errorf("decode Theme Check JSON: %w", err)
	}
	if err := requireJSONEOF(decoder); err != nil {
		return themeCheckSnapshot{}, fmt.Errorf("decode Theme Check JSON: %w", err)
	}
	fileHashes := make(map[string]struct{}, len(inspection.Files))
	for _, file := range inspection.Files {
		fileHashes[file.Path] = struct{}{}
	}
	errorsByPath := map[string][]themeCheckOffense{}
	warningsByPath := map[string][]themeCheckOffense{}
	infosByPath := map[string][]themeCheckOffense{}
	seen := map[string]struct{}{}
	for _, file := range files {
		relative, err := normalizeThemeCheckPath(root, file.Path)
		if err != nil {
			return themeCheckSnapshot{}, err
		}
		if _, ok := fileHashes[relative]; !ok {
			return themeCheckSnapshot{}, fmt.Errorf("Theme Check reported path outside frozen theme files: %s", relative)
		}
		if _, duplicate := seen[relative]; duplicate {
			return themeCheckSnapshot{}, fmt.Errorf("Theme Check reported duplicate file result: %s", relative)
		}
		seen[relative] = struct{}{}
		counts := map[string]int{"error": 0, "warning": 0, "info": 0}
		for _, offense := range file.Offenses {
			if offense.Check == "" || offense.Message == "" || offense.StartRow < 0 || offense.StartColumn < 0 || offense.EndRow < 0 || offense.EndColumn < 0 {
				return themeCheckSnapshot{}, fmt.Errorf("Theme Check returned malformed offense for %s", relative)
			}
			if _, ok := counts[offense.Severity]; !ok {
				return themeCheckSnapshot{}, fmt.Errorf("Theme Check returned unknown severity %q for %s", offense.Severity, relative)
			}
			counts[offense.Severity]++
			offense.Path = relative
			switch offense.Severity {
			case "error":
				errorsByPath[relative] = append(errorsByPath[relative], offense)
			case "warning":
				warningsByPath[relative] = append(warningsByPath[relative], offense)
			case "info":
				infosByPath[relative] = append(infosByPath[relative], offense)
			}
		}
		if counts["error"] != file.ErrorCount || counts["warning"] != file.WarningCount || counts["info"] != file.InfoCount {
			return themeCheckSnapshot{}, fmt.Errorf("Theme Check offense counters do not match payload for %s", relative)
		}
	}
	return newThemeCheckSnapshot(inspection.Files, inspection.SHA256, errorsByPath, warningsByPath, infosByPath), nil
}

func compareThemeCheckSnapshots(candidate themeCheckSnapshot, baseline themeCheckSnapshot) themeCheckRatchetReport {
	report := themeCheckRatchetReport{
		Policy:              themeCheckRatchetPolicy,
		CandidateRootSHA256: candidate.RootSHA256,
		BaselineRootSHA256:  baseline.RootSHA256,
		CandidateErrors:     countThemeCheckOffenses(candidate.Errors),
		BaselineErrors:      countThemeCheckOffenses(baseline.Errors),
		CandidateWarnings:   countThemeCheckOffenses(candidate.Warnings),
		BaselineWarnings:    countThemeCheckOffenses(baseline.Warnings),
		CandidateInfos:      countThemeCheckOffenses(candidate.Infos),
		BaselineInfos:       countThemeCheckOffenses(baseline.Infos),
	}
	report.WarningDelta = report.CandidateWarnings - report.BaselineWarnings

	for path, candidateHash := range candidate.FileHashes {
		baselineHash, exists := baseline.FileHashes[path]
		if !exists || candidateHash != baselineHash {
			report.ChangedFiles = append(report.ChangedFiles, path)
			report.BlockingErrors = append(report.BlockingErrors, candidate.Errors[path]...)
			continue
		}
		candidateErrors := offenseMultiset(candidate.Errors[path])
		baselineErrors := offenseMultiset(baseline.Errors[path])
		if !equalStringCounts(candidateErrors, baselineErrors) {
			report.UnchangedMismatchFiles = append(report.UnchangedMismatchFiles, path)
			for key, count := range candidateErrors {
				remaining := count - baselineErrors[key]
				if remaining <= 0 {
					continue
				}
				for _, offense := range candidate.Errors[path] {
					if themeCheckOffenseKey(offense) != key || remaining == 0 {
						continue
					}
					report.BlockingErrors = append(report.BlockingErrors, offense)
					remaining--
				}
			}
		}
	}
	for path := range baseline.FileHashes {
		if _, exists := candidate.FileHashes[path]; !exists {
			report.RemovedFiles = append(report.RemovedFiles, path)
		}
	}
	sort.Strings(report.ChangedFiles)
	sort.Strings(report.RemovedFiles)
	sort.Strings(report.UnchangedMismatchFiles)
	sort.Slice(report.BlockingErrors, func(left, right int) bool {
		return themeCheckOffenseKey(report.BlockingErrors[left]) < themeCheckOffenseKey(report.BlockingErrors[right])
	})
	report.Passed = len(report.BlockingErrors) == 0 && len(report.UnchangedMismatchFiles) == 0
	return report
}

func freezeThemeCheckSnapshot(label string, files []overlay.FrozenFile, config []byte) (frozenThemeCheckSnapshot, error) {
	if label != "candidate" && label != "baseline" {
		return frozenThemeCheckSnapshot{}, fmt.Errorf("invalid frozen Theme Check snapshot label %q", label)
	}
	if len(config) == 0 {
		return frozenThemeCheckSnapshot{}, fmt.Errorf("Theme Check config snapshot is empty")
	}
	expectedSHA, err := overlay.HashThemeFiles(files)
	if err != nil {
		return frozenThemeCheckSnapshot{}, err
	}
	parent, err := os.MkdirTemp("", "shopify-theme-check-"+label+"-")
	if err != nil {
		return frozenThemeCheckSnapshot{}, err
	}
	cleanup := func() {
		_ = filepath.WalkDir(parent, func(path string, entry os.DirEntry, walkErr error) error {
			if walkErr == nil {
				if entry.IsDir() {
					_ = os.Chmod(path, 0o700)
				} else {
					_ = os.Chmod(path, 0o600)
				}
			}
			return nil
		})
		_ = os.RemoveAll(parent)
	}
	themeRoot := filepath.Join(parent, "theme")
	if err := os.Mkdir(themeRoot, 0o700); err != nil {
		cleanup()
		return frozenThemeCheckSnapshot{}, err
	}
	for _, file := range files {
		target := filepath.Join(themeRoot, filepath.FromSlash(file.Path))
		if err := os.MkdirAll(filepath.Dir(target), 0o700); err != nil {
			cleanup()
			return frozenThemeCheckSnapshot{}, err
		}
		permissions, err := overlay.GitFileModePermissions(file.Mode)
		if err != nil {
			cleanup()
			return frozenThemeCheckSnapshot{}, fmt.Errorf("freeze Theme Check file %q: %w", file.Path, err)
		}
		if err := os.WriteFile(target, file.Bytes, permissions); err != nil {
			cleanup()
			return frozenThemeCheckSnapshot{}, err
		}
		if err := os.Chmod(target, permissions); err != nil {
			cleanup()
			return frozenThemeCheckSnapshot{}, err
		}
	}
	configPath := filepath.Join(parent, "theme-check.deploy.yml")
	if err := os.WriteFile(configPath, config, 0o400); err != nil {
		cleanup()
		return frozenThemeCheckSnapshot{}, err
	}
	inspection, err := overlay.InspectThemeTree(themeRoot)
	if err != nil {
		cleanup()
		return frozenThemeCheckSnapshot{}, err
	}
	if inspection.SHA256 != expectedSHA {
		cleanup()
		return frozenThemeCheckSnapshot{}, fmt.Errorf("frozen Theme Check %s snapshot changed while materializing", label)
	}
	for _, file := range inspection.Files {
		permissions, err := overlay.GitFileModePermissions(file.Mode)
		if err != nil {
			cleanup()
			return frozenThemeCheckSnapshot{}, err
		}
		if err := os.Chmod(filepath.Join(themeRoot, filepath.FromSlash(file.Path)), permissions&^0o222); err != nil {
			cleanup()
			return frozenThemeCheckSnapshot{}, err
		}
	}
	directories := []string{}
	if err := filepath.WalkDir(themeRoot, func(path string, entry os.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		if entry.IsDir() {
			directories = append(directories, path)
		}
		return nil
	}); err != nil {
		cleanup()
		return frozenThemeCheckSnapshot{}, err
	}
	sort.Slice(directories, func(left, right int) bool { return len(directories[left]) > len(directories[right]) })
	for _, directory := range directories {
		if err := os.Chmod(directory, 0o555); err != nil {
			cleanup()
			return frozenThemeCheckSnapshot{}, err
		}
	}
	if err := os.Chmod(parent, 0o500); err != nil {
		cleanup()
		return frozenThemeCheckSnapshot{}, err
	}
	frozen := frozenThemeCheckSnapshot{
		ThemeRoot:    themeRoot,
		ConfigPath:   configPath,
		ConfigSHA256: themeCheckOutputSHA256(config),
		Inspection:   inspection,
		Cleanup:      cleanup,
	}
	if err := verifyFrozenThemeCheckSnapshot(frozen); err != nil {
		cleanup()
		return frozenThemeCheckSnapshot{}, err
	}
	return frozen, nil
}

func verifyFrozenThemeCheckSnapshot(frozen frozenThemeCheckSnapshot) error {
	inspection, err := overlay.InspectThemeTree(frozen.ThemeRoot)
	if err != nil {
		return fmt.Errorf("verify frozen Theme Check theme root: %w", err)
	}
	if inspection.SHA256 != frozen.Inspection.SHA256 {
		return fmt.Errorf("frozen Theme Check theme snapshot changed during validation")
	}
	config, err := os.ReadFile(frozen.ConfigPath)
	if err != nil {
		return fmt.Errorf("verify frozen Theme Check config: %w", err)
	}
	if themeCheckOutputSHA256(config) != frozen.ConfigSHA256 {
		return fmt.Errorf("frozen Theme Check config changed during validation")
	}
	for _, file := range inspection.Files {
		info, err := os.Lstat(filepath.Join(frozen.ThemeRoot, filepath.FromSlash(file.Path)))
		if err != nil || !info.Mode().IsRegular() || info.Mode().Perm()&0o222 != 0 {
			return fmt.Errorf("frozen Theme Check file %q is not read-only", file.Path)
		}
	}
	configInfo, err := os.Lstat(frozen.ConfigPath)
	if err != nil || !configInfo.Mode().IsRegular() || configInfo.Mode().Perm()&0o222 != 0 {
		return fmt.Errorf("frozen Theme Check config is not read-only")
	}
	parentInfo, err := os.Lstat(filepath.Dir(frozen.ThemeRoot))
	if err != nil || !parentInfo.IsDir() || parentInfo.Mode().Perm()&0o222 != 0 {
		return fmt.Errorf("frozen Theme Check snapshot parent is not read-only")
	}
	if err := filepath.WalkDir(frozen.ThemeRoot, func(path string, entry os.DirEntry, walkErr error) error {
		if walkErr != nil {
			return walkErr
		}
		if entry.IsDir() {
			info, err := entry.Info()
			if err != nil || info.Mode().Perm()&0o222 != 0 {
				return fmt.Errorf("frozen Theme Check directory %q is not read-only", path)
			}
		}
		return nil
	}); err != nil {
		return err
	}
	return nil
}

func commandForFrozenThemeCheck(command []string, frozen frozenThemeCheckSnapshot, output string) ([]string, error) {
	updated, err := commandWithThemeCheckPath(command, frozen.ThemeRoot)
	if err != nil {
		return nil, err
	}
	updated, err = commandWithThemeCheckConfig(updated, frozen.ConfigPath)
	if err != nil {
		return nil, err
	}
	return commandWithThemeCheckOutput(updated, output)
}

func normalizeThemeCheckPath(root string, raw string) (string, error) {
	rootAbs, err := filepath.Abs(root)
	if err != nil {
		return "", err
	}
	pathAbs := raw
	if !filepath.IsAbs(pathAbs) {
		pathAbs = filepath.Join(rootAbs, pathAbs)
	}
	pathAbs, err = filepath.Abs(pathAbs)
	if err != nil {
		return "", err
	}
	relative, err := filepath.Rel(rootAbs, pathAbs)
	if err != nil || relative == "." || relative == ".." || strings.HasPrefix(relative, ".."+string(filepath.Separator)) {
		return "", fmt.Errorf("Theme Check reported path outside theme root: %q", raw)
	}
	return filepath.ToSlash(relative), nil
}

func commandWithThemeCheckPath(command []string, root string) ([]string, error) {
	updated := append([]string{}, command...)
	found := false
	for index := 0; index < len(updated); index++ {
		if updated[index] != "--path" {
			continue
		}
		if index+1 >= len(updated) {
			return nil, fmt.Errorf("Theme Check command has no --path value")
		}
		updated[index+1] = root
		found = true
		break
	}
	if !found {
		return nil, fmt.Errorf("Theme Check command is missing --path")
	}
	return updated, nil
}

func commandWithThemeCheckConfig(command []string, config string) ([]string, error) {
	updated := append([]string{}, command...)
	for index := 0; index < len(updated); index++ {
		if updated[index] != "--config" {
			continue
		}
		if index+1 >= len(updated) {
			return nil, fmt.Errorf("Theme Check command has no --config value")
		}
		updated[index+1] = config
		return updated, nil
	}
	return nil, fmt.Errorf("Theme Check command is missing --config")
}

func commandWithThemeCheckOutput(command []string, output string) ([]string, error) {
	updated := append([]string{}, command...)
	for index := 0; index < len(updated); index++ {
		if updated[index] != "--output" && updated[index] != "-o" {
			continue
		}
		if index+1 >= len(updated) {
			return nil, fmt.Errorf("Theme Check command has no --output value")
		}
		updated[index+1] = output
		return updated, nil
	}
	return append(updated, "--output", output), nil
}

func themeCheckExitOne(err error) bool {
	var exitError *exec.ExitError
	return errors.As(err, &exitError) && exitError.ExitCode() == 1
}

func themeCheckOutputSHA256(body []byte) string {
	digest := sha256.Sum256(body)
	return hex.EncodeToString(digest[:])
}

func cloneThemeCheckOffenseMap(input map[string][]themeCheckOffense) map[string][]themeCheckOffense {
	output := map[string][]themeCheckOffense{}
	for path, offenses := range input {
		output[path] = append([]themeCheckOffense{}, offenses...)
	}
	return output
}

func countThemeCheckOffenses(input map[string][]themeCheckOffense) int {
	total := 0
	for _, offenses := range input {
		total += len(offenses)
	}
	return total
}

func offenseMultiset(offenses []themeCheckOffense) map[string]int {
	counts := map[string]int{}
	for _, offense := range offenses {
		counts[themeCheckOffenseKey(offense)]++
	}
	return counts
}

func themeCheckOffenseKey(offense themeCheckOffense) string {
	return fmt.Sprintf("%s\x00%s\x00%s\x00%d\x00%d\x00%d\x00%d\x00%s", offense.Path, offense.Check, offense.Severity, offense.StartRow, offense.StartColumn, offense.EndRow, offense.EndColumn, offense.Message)
}

func equalStringCounts(left map[string]int, right map[string]int) bool {
	if len(left) != len(right) {
		return false
	}
	for key, count := range left {
		if right[key] != count {
			return false
		}
	}
	return true
}

func requireJSONEOF(decoder *json.Decoder) error {
	var extra interface{}
	if err := decoder.Decode(&extra); errors.Is(err, io.EOF) {
		return nil
	} else if err != nil {
		return err
	}
	return fmt.Errorf("unexpected trailing JSON value")
}
