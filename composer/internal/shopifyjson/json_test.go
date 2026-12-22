package shopifyjson

import (
	"bytes"
	"encoding/json"
	"fmt"
	"slices"
	"strings"
	"testing"
)

func TestNormalizeStripsLeadingShopifyCommentAndFormatsJSON(t *testing.T) {
	input := []byte(`/*
 * ------------------------------------------------------------
 * IMPORTANT: The contents of this file are auto-generated.
 * ------------------------------------------------------------
 */
{"sections":{"main":{"type":"main-product"}},"order":["main"]}`)

	got, err := Normalize(input)
	if err != nil {
		t.Fatalf("Normalize returned error: %v", err)
	}

	if strings.Contains(string(got), "auto-generated") {
		t.Fatalf("Normalize kept Shopify comment: %s", string(got))
	}

	var decoded map[string]any
	if err := json.Unmarshal(got, &decoded); err != nil {
		t.Fatalf("normalized JSON is not strict JSON: %v\n%s", err, string(got))
	}
}

func TestSourceBytesStripsLeadingShopifyCommentWithoutReformattingBody(t *testing.T) {
	input := []byte(`/*
 * ------------------------------------------------------------
 * IMPORTANT: The contents of this file are auto-generated.
 * ------------------------------------------------------------
 */
{"current":{"heading":"From Editor"},"preserve_order":true}
`)
	want := []byte("{\"current\":{\"heading\":\"From Editor\"},\"preserve_order\":true}\n")

	got, err := SourceBytes(input)
	if err != nil {
		t.Fatalf("SourceBytes returned error: %v", err)
	}
	if string(got) != string(want) {
		t.Fatalf("SourceBytes = %q, want exact comment-free body %q", got, want)
	}
}

func TestSourceBytesPreservesStrictJSONBytes(t *testing.T) {
	input := []byte("  {\n  \"value\": 1\n}\n")

	got, err := SourceBytes(input)
	if err != nil {
		t.Fatalf("SourceBytes returned error: %v", err)
	}
	if string(got) != string(input) {
		t.Fatalf("SourceBytes = %q, want original strict JSON bytes %q", got, input)
	}
}

func TestSourceBytesRejectsArbitraryLeadingBlockComment(t *testing.T) {
	input := []byte("/* arbitrary review note */\n{\"current\":true}\n")

	if _, err := SourceBytes(input); err == nil {
		t.Fatal("SourceBytes accepted a non-Shopify leading block comment")
	}
}

func TestNormalizeRejectsInvalidJSON(t *testing.T) {
	_, err := Normalize([]byte(`{"sections":`))
	if err == nil {
		t.Fatal("Normalize accepted invalid JSON")
	}
}

func TestSemanticEqualIgnoresShopifyCommentKeyOrderAndFormatting(t *testing.T) {
	left := []byte(`/*
 * ------------------------------------------------------------
 * IMPORTANT: The contents of this file are auto-generated.
 * ------------------------------------------------------------
 */
{"sections":{"main":{"settings":{"heading":"Hello"},"type":"hero"}},"order":["main"]}`)
	right := []byte(`{
  "order": [
    "main"
  ],
  "sections": {
    "main": {
      "type": "hero",
      "settings": {
        "heading": "Hello"
      }
    }
  }
}`)

	equal, err := SemanticEqual(left, right)
	if err != nil {
		t.Fatalf("SemanticEqual returned error: %v", err)
	}
	if !equal {
		t.Fatal("SemanticEqual returned false, want true for equivalent JSON")
	}
}

func TestSemanticEqualDetectsValueChanges(t *testing.T) {
	equal, err := SemanticEqual(
		[]byte(`{"sections":{"main":{"settings":{"heading":"Hello"}}}}`),
		[]byte(`{"sections":{"main":{"settings":{"heading":"Goodbye"}}}}`),
	)
	if err != nil {
		t.Fatalf("SemanticEqual returned error: %v", err)
	}
	if equal {
		t.Fatal("SemanticEqual returned true, want false for changed JSON value")
	}
}

func TestSemanticEqualTreatsEquivalentJSONNumberLexemesAsEqual(t *testing.T) {
	tests := []struct {
		name  string
		left  string
		right string
	}{
		{name: "integer and decimal", left: "1", right: "1.0"},
		{name: "integer and exponent", left: "1", right: "1e0"},
		{name: "decimal and exponent", left: "1000.00", right: "1e3"},
		{name: "explicit positive exponent", left: "120", right: "1.20e+2"},
		{name: "negative decimal", left: "-12.3400", right: "-1234e-2"},
		{name: "negative zero", left: "-0.000e999", right: "0"},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			equal, err := SemanticEqual(
				[]byte(fmt.Sprintf(`{"value":%s}`, tt.left)),
				[]byte(fmt.Sprintf(`{"value":%s}`, tt.right)),
			)
			if err != nil {
				t.Fatalf("SemanticEqual returned error: %v", err)
			}
			if !equal {
				t.Fatalf("SemanticEqual(%s, %s) = false, want true", tt.left, tt.right)
			}
		})
	}
}

func TestSemanticEqualComparesJSONNumbersWithoutPrecisionLoss(t *testing.T) {
	equal, err := SemanticEqual(
		[]byte(`{"value":90071992547409931234567890.123456789012345678901}`),
		[]byte(`{"value":90071992547409931234567890.123456789012345678902}`),
	)
	if err != nil {
		t.Fatalf("SemanticEqual returned error: %v", err)
	}
	if equal {
		t.Fatal("SemanticEqual rounded distinct arbitrary-precision JSON numbers")
	}
}

func TestSemanticEqualHandlesHugeEquivalentExponentsWithoutExpandingThem(t *testing.T) {
	const exponentDigits = 2048
	leftExponent := "1" + strings.Repeat("0", exponentDigits)
	rightExponent := strings.Repeat("9", exponentDigits)

	equal, err := SemanticEqual(
		[]byte(fmt.Sprintf(`{"value":1e%s}`, leftExponent)),
		[]byte(fmt.Sprintf(`{"value":10e%s}`, rightExponent)),
	)
	if err != nil {
		t.Fatalf("SemanticEqual returned error: %v", err)
	}
	if !equal {
		t.Fatal("SemanticEqual returned false for equivalent numbers with huge exponents")
	}
}

func TestNormalizePreservesLargeJSONNumbers(t *testing.T) {
	got, err := Normalize([]byte(`{"large":9007199254740993}`))
	if err != nil {
		t.Fatalf("Normalize returned error: %v", err)
	}
	if !strings.Contains(string(got), "9007199254740993") {
		t.Fatalf("Normalize output = %s, want exact large number preserved", string(got))
	}
}

func TestReconcilePreservingOrderReturnsCurrentBytesForSemanticEquality(t *testing.T) {
	current := []byte("{\n    \"sections\": {\"main\": {\"type\": \"hero\"}},\n    \"order\": [\"main\"]\n}\n")
	desired := []byte(`{"order":["main"],"sections":{"main":{"type":"hero"}}}`)

	got, err := ReconcilePreservingOrder(current, desired)
	if err != nil {
		t.Fatalf("ReconcilePreservingOrder returned error: %v", err)
	}
	if !bytes.Equal(got, current) {
		t.Fatalf("ReconcilePreservingOrder changed semantically equal current bytes:\n%s", got)
	}

	report, err := ReconcileWithReport(current, desired)
	if err != nil {
		t.Fatalf("ReconcileWithReport returned error: %v", err)
	}
	if report.Comparison != ComparisonSemanticEqual || len(report.ChangedPointers) != 0 {
		t.Fatalf("report = %+v, want semantic_equal with no changed pointers", report)
	}
}

func TestReconcilePreservingOrderKeepsOriginalNumberLexemesForNumericSemanticEquality(t *testing.T) {
	current := []byte("{\n  \"whole\": 1,\n  \"precise\": 90071992547409931234567890.000\n}\n")
	desired := []byte(`{"precise":9007199254740993123456789e1,"whole":1e0}`)

	report, err := ReconcileWithReport(current, desired)
	if err != nil {
		t.Fatalf("ReconcileWithReport returned error: %v", err)
	}
	if report.Comparison != ComparisonSemanticEqual || len(report.ChangedPointers) != 0 {
		t.Fatalf("report = %+v, want semantic_equal with no changed pointers", report)
	}
	if !bytes.Equal(report.Bytes, current) {
		t.Fatalf("numeric semantic no-op changed original lexical bytes:\n%s", report.Bytes)
	}
}

func TestReconcilePreservingOrderKeepsExistingPositionsAndInsertsByDesiredNeighbors(t *testing.T) {
	current := []byte(`{
  "z": 1,
  "keep": {
    "b": 1,
    "a": 2
  },
  "remove": true,
  "tail": 4
}`)
	desired := []byte(`{
  "keep": {
    "b": 9,
    "new": 3,
    "a": 2
  },
  "insert": 2,
  "tail": 4,
  "z": 1
}`)
	want := []byte(`{
  "z": 1,
  "keep": {
    "b": 9,
    "new": 3,
    "a": 2
  },
  "insert": 2,
  "tail": 4
}
`)

	report, err := ReconcileWithReport(current, desired)
	if err != nil {
		t.Fatalf("ReconcileWithReport returned error: %v", err)
	}
	if !bytes.Equal(report.Bytes, want) {
		t.Fatalf("reconciled bytes:\n%s\nwant:\n%s", report.Bytes, want)
	}
	if report.Comparison != ComparisonSemanticChanged {
		t.Fatalf("comparison = %q, want %q", report.Comparison, ComparisonSemanticChanged)
	}
	wantPointers := []string{"/insert", "/keep/b", "/keep/new", "/remove"}
	if strings.Join(report.ChangedPointers, "|") != strings.Join(wantPointers, "|") {
		t.Fatalf("changed pointers = %v, want %v", report.ChangedPointers, wantPointers)
	}
	equal, err := SemanticEqual(report.Bytes, desired)
	if err != nil || !equal {
		t.Fatalf("reconciled output must be semantically equal to desired: equal=%t err=%v", equal, err)
	}
}

func TestReconcileThreeWayAppliesOnlyRemoteDeltaAndKeepsSourceOnlyChange(t *testing.T) {
	base := []byte(`{
  "current": {
    "page_width": 1300,
    "social_facebook": "#"
  }
}
`)
	current := []byte(`{
  "current": {
    "page_width": 1300,
    "social_facebook": "https://social.example.com/neutral"
  }
}
`)
	desired := []byte(`{
  "current": {
    "page_width": 1360,
    "social_facebook": "#"
  }
}
`)
	want := []byte(`{
  "current": {
    "page_width": 1360,
    "social_facebook": "https://social.example.com/neutral"
  }
}
`)

	report, err := ReconcileThreeWayWithReport(base, current, desired)
	if err != nil {
		t.Fatalf("ReconcileThreeWayWithReport returned error: %v", err)
	}
	if !bytes.Equal(report.Bytes, want) {
		t.Fatalf("three-way reconciled bytes:\n%s\nwant:\n%s", report.Bytes, want)
	}
	if report.Comparison != ComparisonSemanticChanged {
		t.Fatalf("comparison = %q, want %q", report.Comparison, ComparisonSemanticChanged)
	}
	wantPointers := []string{"/current/page_width"}
	if strings.Join(report.ChangedPointers, "|") != strings.Join(wantPointers, "|") {
		t.Fatalf("changed pointers = %v, want remote delta %v", report.ChangedPointers, wantPointers)
	}
}

func TestReconcileThreeWayRejectsSamePointerDivergence(t *testing.T) {
	base := []byte(`{"current":{"page_width":1300}}`)
	current := []byte(`{"current":{"page_width":1440}}`)
	desired := []byte(`{"current":{"page_width":1360}}`)

	_, err := ReconcileThreeWayWithReport(base, current, desired)
	if err == nil || !strings.Contains(err.Error(), "/current/page_width") {
		t.Fatalf("ReconcileThreeWayWithReport error = %v, want exact same-pointer conflict", err)
	}
}

func TestReconcileThreeWayOptionalBaseReportsRootConflict(t *testing.T) {
	_, err := ReconcileThreeWayWithOptionalBaseReport(nil, false, []byte(`{"owner":"source"}`), true, []byte(`{"owner":"deploy"}`))
	if err == nil || !strings.Contains(err.Error(), `three-way JSON conflict at ""`) {
		t.Fatalf("error = %v, want RFC 6901 root conflict", err)
	}
}

func TestReconcileThreeWayOptionalBaseKeepsEquivalentSource(t *testing.T) {
	current := []byte("{\n  \"owner\": \"same\"\n}\n")
	report, err := ReconcileThreeWayWithOptionalBaseReport(nil, false, current, true, []byte(`{"owner":"same"}`))
	if err != nil {
		t.Fatal(err)
	}
	if report.Comparison != ComparisonSemanticEqual || !bytes.Equal(report.Bytes, current) || !slices.Equal(report.ChangedPointers, []string{""}) {
		t.Fatalf("report = %+v, want root-delta semantic no-op", report)
	}
}

func TestReconcileThreeWayOptionalBaseAllowsMissingSource(t *testing.T) {
	desired := []byte("{\n  \"owner\": \"deploy\"\n}\n")
	report, err := ReconcileThreeWayWithOptionalBaseReport(nil, false, nil, false, desired)
	if err != nil {
		t.Fatal(err)
	}
	if report.Comparison != ComparisonSemanticChanged || !bytes.Equal(report.Bytes, desired) || !slices.Equal(report.ChangedPointers, []string{""}) {
		t.Fatalf("report = %+v, want additive root delta", report)
	}
}

func TestReconcileThreeWayMergesDisjointObjectAddDeleteAndArrayChanges(t *testing.T) {
	base := []byte(`{
  "keep": 1,
  "remove": true,
  "nested": {"base": true},
  "order": ["old"]
}`)
	current := []byte(`{
  "keep": 1,
  "remove": true,
  "nested": {"base": true, "source": true},
  "order": ["old"]
}`)
	desired := []byte(`{
  "keep": 1,
  "nested": {"base": true},
  "remote": true,
  "order": ["new"]
}`)
	want := []byte(`{
  "keep": 1,
  "nested": {
    "base": true,
    "source": true
  },
  "remote": true,
  "order": [
    "new"
  ]
}
`)

	report, err := ReconcileThreeWayWithReport(base, current, desired)
	if err != nil {
		t.Fatalf("ReconcileThreeWayWithReport returned error: %v", err)
	}
	if !bytes.Equal(report.Bytes, want) {
		t.Fatalf("three-way reconciled bytes:\n%s\nwant:\n%s", report.Bytes, want)
	}
	wantPointers := []string{"/order", "/remote", "/remove"}
	if strings.Join(report.ChangedPointers, "|") != strings.Join(wantPointers, "|") {
		t.Fatalf("changed pointers = %v, want %v", report.ChangedPointers, wantPointers)
	}
}

func TestReconcilePreservingOrderUsesDesiredArrayOrderAndPreservesShopifyHeader(t *testing.T) {
	header := `/*
 * ------------------------------------------------------------
 * IMPORTANT: The contents of this file are auto-generated.
 * ------------------------------------------------------------
 */
`
	current := []byte(header + `{"order":["old"],"sections":{"old":{"type":"old"}}}`)
	desired := []byte(`{"sections":{"new":{"type":"new"}},"order":[{"b":2,"a":1},"new"]}`)
	want := []byte(header + `{
  "order": [
    {
      "b": 2,
      "a": 1
    },
    "new"
  ],
  "sections": {
    "new": {
      "type": "new"
    }
  }
}
`)

	got, err := ReconcilePreservingOrder(current, desired)
	if err != nil {
		t.Fatalf("ReconcilePreservingOrder returned error: %v", err)
	}
	if !bytes.Equal(got, want) {
		t.Fatalf("reconciled Shopify JSON:\n%s\nwant:\n%s", got, want)
	}
}

func TestReconcilePreservingOrderPreservesLargeNumbers(t *testing.T) {
	got, err := ReconcilePreservingOrder(
		[]byte(`{"large":9007199254740993}`),
		[]byte(`{"large":9007199254740995}`),
	)
	if err != nil {
		t.Fatalf("ReconcilePreservingOrder returned error: %v", err)
	}
	if !strings.Contains(string(got), "9007199254740995") {
		t.Fatalf("reconciled output lost large integer precision: %s", got)
	}
}

func TestReconcilePreservingOrderRejectsInvalidOrDuplicateKeys(t *testing.T) {
	tests := []struct {
		name    string
		current []byte
		desired []byte
	}{
		{name: "invalid current", current: []byte(`{"a":`), desired: []byte(`{"a":1}`)},
		{name: "invalid desired", current: []byte(`{"a":1}`), desired: []byte(`{"a":`)},
		{name: "duplicate current", current: []byte(`{"a":1,"a":2}`), desired: []byte(`{"a":2}`)},
		{name: "nested duplicate desired", current: []byte(`{"a":{"b":1}}`), desired: []byte(`{"a":{"b":1,"b":2}}`)},
		{name: "arbitrary comment", current: []byte("/* not Shopify */\n{\"a\":1}"), desired: []byte(`{"a":1}`)},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			if _, err := ReconcilePreservingOrder(tt.current, tt.desired); err == nil {
				t.Fatal("ReconcilePreservingOrder accepted invalid or duplicate-key JSON")
			}
		})
	}
}

func TestValidateReconciledOutputRejectsSemanticMismatch(t *testing.T) {
	desired, err := parseOrderedDocument([]byte(`{"current":{"enabled":true}}`))
	if err != nil {
		t.Fatal(err)
	}
	if err := validateReconciledOutput([]byte(`{"current":{"enabled":false}}`), desired.root); err == nil || !strings.Contains(err.Error(), "semantic mismatch") {
		t.Fatalf("validateReconciledOutput error = %v, want semantic mismatch", err)
	}
}
