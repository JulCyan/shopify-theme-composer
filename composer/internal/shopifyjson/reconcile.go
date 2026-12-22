package shopifyjson

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math/big"
	"sort"
	"strings"
)

const (
	ComparisonByteEqual       = "byte_equal"
	ComparisonSemanticEqual   = "semantic_equal"
	ComparisonSemanticChanged = "semantic_changed"
	ComparisonConflict        = "conflict"
	ComparisonInvalid         = "invalid"
)

// ConflictError reports stable RFC 6901 pointers changed differently by the
// current and desired documents relative to the same frozen base.
type ConflictError struct {
	Pointers []string
}

func (err *ConflictError) Error() string {
	return "three-way JSON conflict at " + formatConflictPointers(err.Pointers)
}

// ConflictPointers returns a cloned pointer list when err contains a
// three-way reconciliation conflict.
func ConflictPointers(err error) []string {
	var conflict *ConflictError
	if !errors.As(err, &conflict) {
		return nil
	}
	return append([]string(nil), conflict.Pointers...)
}

// ReconcileReport describes the deterministic reconciliation of current
// Shopify JSON bytes with the desired semantic document.
type ReconcileReport struct {
	Bytes           []byte
	Comparison      string
	ChangedPointers []string
}

type orderedKind uint8

const (
	orderedNull orderedKind = iota
	orderedBool
	orderedNumber
	orderedString
	orderedArray
	orderedObject
)

type orderedMember struct {
	key   string
	value *orderedNode
}

// normalizedJSONNumber is an exact, compact decimal representation used only
// for semantic comparison. coefficient never has leading or trailing zeroes;
// decimalExponent is arbitrary precision and is never expanded into zeroes.
// The original json.Number remains on orderedNode for byte-preserving no-ops
// and lossless output.
type normalizedJSONNumber struct {
	negative        bool
	coefficient     string
	decimalExponent string
}

type orderedNode struct {
	kind             orderedKind
	boolean          bool
	number           json.Number
	normalizedNumber normalizedJSONNumber
	text             string
	array            []*orderedNode
	object           []orderedMember
}

type orderedDocument struct {
	header []byte
	root   *orderedNode
}

// ReconcilePreservingOrder returns Shopify JSON that is semantically equal to
// desired while retaining the current object's stable key positions. When the
// two documents are semantically equal, current is returned byte-for-byte.
func ReconcilePreservingOrder(currentBytes, desiredBytes []byte) ([]byte, error) {
	report, err := ReconcileWithReport(currentBytes, desiredBytes)
	if err != nil {
		return nil, err
	}
	return report.Bytes, nil
}

// ReconcileWithReport performs the same reconciliation and includes a stable
// comparison classification and RFC 6901 JSON pointers for semantic changes.
func ReconcileWithReport(currentBytes, desiredBytes []byte) (ReconcileReport, error) {
	current, err := parseOrderedDocument(currentBytes)
	if err != nil {
		return ReconcileReport{}, fmt.Errorf("current: %w", err)
	}
	desired, err := parseOrderedDocument(desiredBytes)
	if err != nil {
		return ReconcileReport{}, fmt.Errorf("desired: %w", err)
	}

	if bytes.Equal(currentBytes, desiredBytes) {
		return ReconcileReport{
			Bytes:           append([]byte(nil), currentBytes...),
			Comparison:      ComparisonByteEqual,
			ChangedPointers: []string{},
		}, nil
	}
	if orderedSemanticEqual(current.root, desired.root) {
		return ReconcileReport{
			Bytes:           append([]byte(nil), currentBytes...),
			Comparison:      ComparisonSemanticEqual,
			ChangedPointers: []string{},
		}, nil
	}

	pointers := make([]string, 0)
	collectChangedPointers(current.root, desired.root, "", &pointers)
	sort.Strings(pointers)
	merged := reconcileNode(current.root, desired.root)
	body, err := marshalOrdered(merged)
	if err != nil {
		return ReconcileReport{}, fmt.Errorf("format reconciled json: %w", err)
	}
	output := make([]byte, 0, len(current.header)+len(body))
	output = append(output, current.header...)
	output = append(output, body...)

	if err := validateReconciledOutput(output, desired.root); err != nil {
		return ReconcileReport{}, err
	}
	return ReconcileReport{
		Bytes:           output,
		Comparison:      ComparisonSemanticChanged,
		ChangedPointers: pointers,
	}, nil
}

// ReconcileThreeWayWithReport applies only the semantic delta from base to
// desired onto current. It preserves source-only changes in current and fails
// closed when both current and desired changed the same JSON value differently.
func ReconcileThreeWayWithReport(baseBytes, currentBytes, desiredBytes []byte) (ReconcileReport, error) {
	base, err := parseOrderedDocument(baseBytes)
	if err != nil {
		return ReconcileReport{}, fmt.Errorf("base: %w", err)
	}
	current, err := parseOrderedDocument(currentBytes)
	if err != nil {
		return ReconcileReport{}, fmt.Errorf("current: %w", err)
	}
	desired, err := parseOrderedDocument(desiredBytes)
	if err != nil {
		return ReconcileReport{}, fmt.Errorf("desired: %w", err)
	}

	remotePointers := make([]string, 0)
	collectChangedPointers(base.root, desired.root, "", &remotePointers)
	sort.Strings(remotePointers)

	merged, _, conflicts := mergeThreeWayValue(base.root, true, current.root, true, desired.root, true, "")
	if len(conflicts) > 0 {
		sort.Strings(conflicts)
		return ReconcileReport{}, &ConflictError{Pointers: append([]string(nil), conflicts...)}
	}
	if orderedSemanticEqual(current.root, merged) {
		return ReconcileReport{
			Bytes:           append([]byte(nil), currentBytes...),
			Comparison:      ComparisonSemanticEqual,
			ChangedPointers: remotePointers,
		}, nil
	}

	ordered := reconcileNode(current.root, merged)
	body, err := marshalOrdered(ordered)
	if err != nil {
		return ReconcileReport{}, fmt.Errorf("format three-way reconciled json: %w", err)
	}
	output := make([]byte, 0, len(current.header)+len(body))
	output = append(output, current.header...)
	output = append(output, body...)
	if err := validateReconciledOutput(output, merged); err != nil {
		return ReconcileReport{}, err
	}
	return ReconcileReport{
		Bytes:           output,
		Comparison:      ComparisonSemanticChanged,
		ChangedPointers: remotePointers,
	}, nil
}

// ReconcileThreeWayWithOptionalBaseReport reconciles a deploy document when
// the frozen base may be absent. Independent creation conflicts at the root;
// equivalent creation is a no-op and a missing source is additive.
func ReconcileThreeWayWithOptionalBaseReport(
	baseBytes []byte,
	basePresent bool,
	currentBytes []byte,
	currentPresent bool,
	desiredBytes []byte,
) (ReconcileReport, error) {
	if basePresent {
		if !currentPresent {
			return ReconcileReport{}, fmt.Errorf("current document is required when base exists")
		}
		return ReconcileThreeWayWithReport(baseBytes, currentBytes, desiredBytes)
	}
	desired, err := parseOrderedDocument(desiredBytes)
	if err != nil {
		return ReconcileReport{}, fmt.Errorf("desired: %w", err)
	}
	if !currentPresent {
		return ReconcileReport{
			Bytes:           append([]byte(nil), desiredBytes...),
			Comparison:      ComparisonSemanticChanged,
			ChangedPointers: []string{""},
		}, nil
	}
	current, err := parseOrderedDocument(currentBytes)
	if err != nil {
		return ReconcileReport{}, fmt.Errorf("current: %w", err)
	}
	merged, present, conflicts := mergeThreeWayValue(nil, false, current.root, true, desired.root, true, "")
	if len(conflicts) > 0 {
		sort.Strings(conflicts)
		return ReconcileReport{}, &ConflictError{Pointers: append([]string(nil), conflicts...)}
	}
	if !present {
		return ReconcileReport{}, fmt.Errorf("three-way JSON reconciliation removed desired root")
	}
	if orderedSemanticEqual(current.root, merged) {
		return ReconcileReport{
			Bytes:           append([]byte(nil), currentBytes...),
			Comparison:      ComparisonSemanticEqual,
			ChangedPointers: []string{""},
		}, nil
	}
	return ReconcileReport{}, fmt.Errorf("three-way JSON reconciliation produced unexpected missing-base merge")
}

func formatConflictPointers(pointers []string) string {
	quoted := make([]string, 0, len(pointers))
	for _, pointer := range pointers {
		quoted = append(quoted, fmt.Sprintf("%q", pointer))
	}
	return strings.Join(quoted, ", ")
}

func mergeThreeWayValue(
	base *orderedNode,
	basePresent bool,
	current *orderedNode,
	currentPresent bool,
	desired *orderedNode,
	desiredPresent bool,
	pointer string,
) (*orderedNode, bool, []string) {
	remoteChanged := !orderedValueEqual(base, basePresent, desired, desiredPresent)
	currentChanged := !orderedValueEqual(base, basePresent, current, currentPresent)
	if !remoteChanged {
		return cloneOrderedValue(current, currentPresent)
	}
	if !currentChanged {
		return cloneOrderedValue(desired, desiredPresent)
	}
	if orderedValueEqual(current, currentPresent, desired, desiredPresent) {
		return cloneOrderedValue(current, currentPresent)
	}

	if basePresent && currentPresent && desiredPresent &&
		base.kind == orderedObject && current.kind == orderedObject && desired.kind == orderedObject {
		return mergeThreeWayObject(base, current, desired, pointer)
	}
	return nil, false, []string{pointer}
}

func mergeThreeWayObject(base, current, desired *orderedNode, pointer string) (*orderedNode, bool, []string) {
	baseByKey := orderedMembersByKey(base.object)
	currentByKey := orderedMembersByKey(current.object)
	desiredByKey := orderedMembersByKey(desired.object)
	keys := map[string]struct{}{}
	for key := range baseByKey {
		keys[key] = struct{}{}
	}
	for key := range currentByKey {
		keys[key] = struct{}{}
	}
	for key := range desiredByKey {
		keys[key] = struct{}{}
	}

	mergedByKey := make(map[string]*orderedNode, len(keys))
	conflicts := make([]string, 0)
	for key := range keys {
		baseValue, basePresent := baseByKey[key]
		currentValue, currentPresent := currentByKey[key]
		desiredValue, desiredPresent := desiredByKey[key]
		childPointer := pointer + "/" + escapeJSONPointerToken(key)
		merged, present, childConflicts := mergeThreeWayValue(
			baseValue, basePresent,
			currentValue, currentPresent,
			desiredValue, desiredPresent,
			childPointer,
		)
		conflicts = append(conflicts, childConflicts...)
		if present {
			mergedByKey[key] = merged
		}
	}
	if len(conflicts) > 0 {
		return nil, false, conflicts
	}

	members := make([]orderedMember, 0, len(mergedByKey))
	added := map[string]struct{}{}
	appendIfPresent := func(member orderedMember) {
		value, exists := mergedByKey[member.key]
		if !exists {
			return
		}
		if _, duplicate := added[member.key]; duplicate {
			return
		}
		added[member.key] = struct{}{}
		members = append(members, orderedMember{key: member.key, value: value})
	}
	for _, member := range desired.object {
		appendIfPresent(member)
	}
	for _, member := range current.object {
		appendIfPresent(member)
	}
	return &orderedNode{kind: orderedObject, object: members}, true, nil
}

func orderedMembersByKey(members []orderedMember) map[string]*orderedNode {
	byKey := make(map[string]*orderedNode, len(members))
	for _, member := range members {
		byKey[member.key] = member.value
	}
	return byKey
}

func orderedValueEqual(left *orderedNode, leftPresent bool, right *orderedNode, rightPresent bool) bool {
	if leftPresent != rightPresent {
		return false
	}
	if !leftPresent {
		return true
	}
	return orderedSemanticEqual(left, right)
}

func cloneOrderedValue(node *orderedNode, present bool) (*orderedNode, bool, []string) {
	if !present {
		return nil, false, nil
	}
	return cloneOrderedNode(node), true, nil
}

func validateReconciledOutput(output []byte, desired *orderedNode) error {
	outputDocument, err := parseOrderedDocument(output)
	if err != nil {
		return fmt.Errorf("validate reconciled output: %w", err)
	}
	if !orderedSemanticEqual(outputDocument.root, desired) {
		return fmt.Errorf("validate reconciled output: semantic mismatch with desired json")
	}
	return nil
}

func parseOrderedDocument(input []byte) (orderedDocument, error) {
	header, body, err := splitGeneratedHeader(input)
	if err != nil {
		return orderedDocument{}, err
	}
	decoder := json.NewDecoder(bytes.NewReader(bytes.TrimSpace(body)))
	decoder.UseNumber()
	root, err := decodeOrderedNode(decoder)
	if err != nil {
		return orderedDocument{}, fmt.Errorf("parse json: %w", err)
	}
	if _, err := decoder.Token(); err != io.EOF {
		if err == nil {
			return orderedDocument{}, fmt.Errorf("parse json: unexpected trailing content")
		}
		return orderedDocument{}, fmt.Errorf("parse json: unexpected trailing content: %w", err)
	}
	return orderedDocument{header: header, root: root}, nil
}

func splitGeneratedHeader(input []byte) ([]byte, []byte, error) {
	leading := len(input) - len(bytes.TrimLeft(input, " \t\r\n"))
	trimmed := input[leading:]
	if !bytes.HasPrefix(trimmed, []byte("/*")) {
		return nil, input, nil
	}
	end := bytes.Index(trimmed, []byte("*/"))
	if end < 0 || !isShopifyGeneratedHeader(trimmed) {
		return nil, nil, fmt.Errorf("parse json: invalid Shopify generated header")
	}
	bodyStart := leading + end + 2
	for bodyStart < len(input) {
		switch input[bodyStart] {
		case ' ', '\t', '\r', '\n':
			bodyStart++
		default:
			return append([]byte(nil), input[:bodyStart]...), input[bodyStart:], nil
		}
	}
	return nil, nil, fmt.Errorf("parse json: generated header has no JSON body")
}

func decodeOrderedNode(decoder *json.Decoder) (*orderedNode, error) {
	token, err := decoder.Token()
	if err != nil {
		return nil, err
	}
	switch value := token.(type) {
	case nil:
		return &orderedNode{kind: orderedNull}, nil
	case bool:
		return &orderedNode{kind: orderedBool, boolean: value}, nil
	case json.Number:
		normalized, err := normalizeJSONNumber(value)
		if err != nil {
			return nil, err
		}
		return &orderedNode{kind: orderedNumber, number: value, normalizedNumber: normalized}, nil
	case string:
		return &orderedNode{kind: orderedString, text: value}, nil
	case json.Delim:
		switch value {
		case '{':
			members := make([]orderedMember, 0)
			seen := map[string]struct{}{}
			for decoder.More() {
				keyToken, err := decoder.Token()
				if err != nil {
					return nil, err
				}
				key, ok := keyToken.(string)
				if !ok {
					return nil, fmt.Errorf("object key is not a string")
				}
				if _, duplicate := seen[key]; duplicate {
					return nil, fmt.Errorf("duplicate object key %q", key)
				}
				seen[key] = struct{}{}
				child, err := decodeOrderedNode(decoder)
				if err != nil {
					return nil, err
				}
				members = append(members, orderedMember{key: key, value: child})
			}
			closing, err := decoder.Token()
			if err != nil || closing != json.Delim('}') {
				if err != nil {
					return nil, err
				}
				return nil, fmt.Errorf("object is not closed")
			}
			return &orderedNode{kind: orderedObject, object: members}, nil
		case '[':
			items := make([]*orderedNode, 0)
			for decoder.More() {
				child, err := decodeOrderedNode(decoder)
				if err != nil {
					return nil, err
				}
				items = append(items, child)
			}
			closing, err := decoder.Token()
			if err != nil || closing != json.Delim(']') {
				if err != nil {
					return nil, err
				}
				return nil, fmt.Errorf("array is not closed")
			}
			return &orderedNode{kind: orderedArray, array: items}, nil
		}
	}
	return nil, fmt.Errorf("unsupported JSON token %T", token)
}

func reconcileNode(current, desired *orderedNode) *orderedNode {
	if current.kind != desired.kind {
		return cloneOrderedNode(desired)
	}
	if desired.kind == orderedArray {
		return cloneOrderedNode(desired)
	}
	if desired.kind != orderedObject {
		return cloneOrderedNode(desired)
	}

	desiredByKey := make(map[string]*orderedNode, len(desired.object))
	currentKeys := make(map[string]struct{}, len(current.object))
	for _, member := range desired.object {
		desiredByKey[member.key] = member.value
	}
	members := make([]orderedMember, 0, len(desired.object))
	for _, member := range current.object {
		currentKeys[member.key] = struct{}{}
		desiredValue, keep := desiredByKey[member.key]
		if !keep {
			continue
		}
		members = append(members, orderedMember{
			key:   member.key,
			value: reconcileNode(member.value, desiredValue),
		})
	}

	for desiredIndex, member := range desired.object {
		if _, existed := currentKeys[member.key]; existed {
			continue
		}
		insertAt := len(members)
		foundFollowing := false
		for following := desiredIndex + 1; following < len(desired.object); following++ {
			if index := orderedMemberIndex(members, desired.object[following].key); index >= 0 {
				insertAt = index
				foundFollowing = true
				break
			}
		}
		if !foundFollowing {
			for preceding := desiredIndex - 1; preceding >= 0; preceding-- {
				if index := orderedMemberIndex(members, desired.object[preceding].key); index >= 0 {
					insertAt = index + 1
					break
				}
			}
		}
		members = append(members, orderedMember{})
		copy(members[insertAt+1:], members[insertAt:])
		members[insertAt] = orderedMember{key: member.key, value: cloneOrderedNode(member.value)}
	}
	return &orderedNode{kind: orderedObject, object: members}
}

func orderedMemberIndex(members []orderedMember, key string) int {
	for index, member := range members {
		if member.key == key {
			return index
		}
	}
	return -1
}

func cloneOrderedNode(node *orderedNode) *orderedNode {
	clone := &orderedNode{
		kind: node.kind, boolean: node.boolean, number: node.number,
		normalizedNumber: node.normalizedNumber, text: node.text,
	}
	clone.array = make([]*orderedNode, len(node.array))
	for index, child := range node.array {
		clone.array[index] = cloneOrderedNode(child)
	}
	clone.object = make([]orderedMember, len(node.object))
	for index, member := range node.object {
		clone.object[index] = orderedMember{key: member.key, value: cloneOrderedNode(member.value)}
	}
	return clone
}

func orderedSemanticEqual(left, right *orderedNode) bool {
	if left.kind != right.kind {
		return false
	}
	switch left.kind {
	case orderedNull:
		return true
	case orderedBool:
		return left.boolean == right.boolean
	case orderedNumber:
		return left.normalizedNumber == right.normalizedNumber
	case orderedString:
		return left.text == right.text
	case orderedArray:
		if len(left.array) != len(right.array) {
			return false
		}
		for index := range left.array {
			if !orderedSemanticEqual(left.array[index], right.array[index]) {
				return false
			}
		}
		return true
	case orderedObject:
		if len(left.object) != len(right.object) {
			return false
		}
		rightByKey := make(map[string]*orderedNode, len(right.object))
		for _, member := range right.object {
			rightByKey[member.key] = member.value
		}
		for _, member := range left.object {
			other, ok := rightByKey[member.key]
			if !ok || !orderedSemanticEqual(member.value, other) {
				return false
			}
		}
		return true
	default:
		return false
	}
}

func normalizeJSONNumber(number json.Number) (normalizedJSONNumber, error) {
	lexeme := number.String()
	negative := false
	if strings.HasPrefix(lexeme, "-") {
		negative = true
		lexeme = lexeme[1:]
	}

	mantissa := lexeme
	exponentText := "0"
	if exponentAt := strings.IndexAny(lexeme, "eE"); exponentAt >= 0 {
		mantissa = lexeme[:exponentAt]
		exponentText = lexeme[exponentAt+1:]
	}
	if mantissa == "" || exponentText == "" {
		return normalizedJSONNumber{}, fmt.Errorf("invalid JSON number %q", number.String())
	}

	exponentNegative := false
	if exponentText[0] == '+' || exponentText[0] == '-' {
		exponentNegative = exponentText[0] == '-'
		exponentText = exponentText[1:]
	}
	if !allDecimalDigits(exponentText) {
		return normalizedJSONNumber{}, fmt.Errorf("invalid JSON number %q", number.String())
	}
	exponent, ok := new(big.Int).SetString(exponentText, 10)
	if !ok {
		return normalizedJSONNumber{}, fmt.Errorf("invalid JSON number %q", number.String())
	}
	if exponentNegative {
		exponent.Neg(exponent)
	}

	integer := mantissa
	fraction := ""
	if decimalAt := strings.IndexByte(mantissa, '.'); decimalAt >= 0 {
		if strings.IndexByte(mantissa[decimalAt+1:], '.') >= 0 {
			return normalizedJSONNumber{}, fmt.Errorf("invalid JSON number %q", number.String())
		}
		integer = mantissa[:decimalAt]
		fraction = mantissa[decimalAt+1:]
	}
	if !allDecimalDigits(integer) || (strings.Contains(mantissa, ".") && !allDecimalDigits(fraction)) {
		return normalizedJSONNumber{}, fmt.Errorf("invalid JSON number %q", number.String())
	}

	digits := strings.TrimLeft(integer+fraction, "0")
	if digits == "" {
		return normalizedJSONNumber{coefficient: "0", decimalExponent: "0"}, nil
	}
	coefficient := strings.TrimRight(digits, "0")
	trailingZeroes := len(digits) - len(coefficient)
	exponent.Add(exponent, big.NewInt(int64(trailingZeroes-len(fraction))))

	return normalizedJSONNumber{
		negative:        negative,
		coefficient:     coefficient,
		decimalExponent: exponent.String(),
	}, nil
}

func allDecimalDigits(value string) bool {
	if value == "" {
		return false
	}
	for _, character := range value {
		if character < '0' || character > '9' {
			return false
		}
	}
	return true
}

func collectChangedPointers(current, desired *orderedNode, pointer string, out *[]string) {
	if current.kind != desired.kind {
		*out = append(*out, pointer)
		return
	}
	switch current.kind {
	case orderedObject:
		currentByKey := make(map[string]*orderedNode, len(current.object))
		desiredByKey := make(map[string]*orderedNode, len(desired.object))
		keys := map[string]struct{}{}
		for _, member := range current.object {
			currentByKey[member.key] = member.value
			keys[member.key] = struct{}{}
		}
		for _, member := range desired.object {
			desiredByKey[member.key] = member.value
			keys[member.key] = struct{}{}
		}
		orderedKeys := make([]string, 0, len(keys))
		for key := range keys {
			orderedKeys = append(orderedKeys, key)
		}
		sort.Strings(orderedKeys)
		for _, key := range orderedKeys {
			left, leftOK := currentByKey[key]
			right, rightOK := desiredByKey[key]
			childPointer := pointer + "/" + escapeJSONPointerToken(key)
			if !leftOK || !rightOK {
				*out = append(*out, childPointer)
				continue
			}
			collectChangedPointers(left, right, childPointer, out)
		}
	case orderedArray:
		if !orderedSemanticEqual(current, desired) {
			*out = append(*out, pointer)
		}
	default:
		if !orderedSemanticEqual(current, desired) {
			*out = append(*out, pointer)
		}
	}
}

func escapeJSONPointerToken(value string) string {
	return strings.ReplaceAll(strings.ReplaceAll(value, "~", "~0"), "/", "~1")
}

func marshalOrdered(root *orderedNode) ([]byte, error) {
	var output bytes.Buffer
	if err := writeOrderedNode(&output, root, 0); err != nil {
		return nil, err
	}
	output.WriteByte('\n')
	return output.Bytes(), nil
}

func writeOrderedNode(output *bytes.Buffer, node *orderedNode, depth int) error {
	switch node.kind {
	case orderedNull:
		output.WriteString("null")
	case orderedBool:
		if node.boolean {
			output.WriteString("true")
		} else {
			output.WriteString("false")
		}
	case orderedNumber:
		output.WriteString(node.number.String())
	case orderedString:
		return writeJSONString(output, node.text)
	case orderedArray:
		if len(node.array) == 0 {
			output.WriteString("[]")
			return nil
		}
		output.WriteString("[\n")
		for index, child := range node.array {
			writeIndent(output, depth+1)
			if err := writeOrderedNode(output, child, depth+1); err != nil {
				return err
			}
			if index+1 < len(node.array) {
				output.WriteByte(',')
			}
			output.WriteByte('\n')
		}
		writeIndent(output, depth)
		output.WriteByte(']')
	case orderedObject:
		if len(node.object) == 0 {
			output.WriteString("{}")
			return nil
		}
		output.WriteString("{\n")
		for index, member := range node.object {
			writeIndent(output, depth+1)
			if err := writeJSONString(output, member.key); err != nil {
				return err
			}
			output.WriteString(": ")
			if err := writeOrderedNode(output, member.value, depth+1); err != nil {
				return err
			}
			if index+1 < len(node.object) {
				output.WriteByte(',')
			}
			output.WriteByte('\n')
		}
		writeIndent(output, depth)
		output.WriteByte('}')
	default:
		return fmt.Errorf("unsupported ordered JSON node kind %d", node.kind)
	}
	return nil
}

func writeJSONString(output *bytes.Buffer, value string) error {
	var encoded bytes.Buffer
	encoder := json.NewEncoder(&encoded)
	encoder.SetEscapeHTML(false)
	if err := encoder.Encode(value); err != nil {
		return err
	}
	output.Write(bytes.TrimSuffix(encoded.Bytes(), []byte{'\n'}))
	return nil
}

func writeIndent(output *bytes.Buffer, depth int) {
	output.WriteString(strings.Repeat("  ", depth))
}
