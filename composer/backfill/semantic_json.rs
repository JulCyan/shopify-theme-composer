use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::deploy::runtime::replace_lone_surrogate_escapes;
use crate::deploy::unicode15::trim_space_bytes;

pub(super) const COMPARISON_SEMANTIC_EQUAL: &str = "semantic_equal";
pub(super) const COMPARISON_SEMANTIC_CHANGED: &str = "semantic_changed";
pub(super) const COMPARISON_CONFLICT: &str = "conflict";
pub(super) const COMPARISON_INVALID: &str = "invalid";

const HEADER_HYPHENS: &[u8] = b"------------------------------------------------------------";
const HEADER_GENERATED: &[u8] = b"IMPORTANT: The contents of this file are auto-generated.";
const JSON_WORKER_STACK_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ReconcileReport {
    pub(super) bytes: Vec<u8>,
    pub(super) comparison: &'static str,
    pub(super) changed_pointers: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ReconcileError {
    context: String,
    pointers: Vec<String>,
}

pub(super) fn normalize_snapshot_json(input: &[u8]) -> Result<Vec<u8>, ReconcileError> {
    let body = trim_space_bytes(strip_leading_block_comment(input));
    let lossy = String::from_utf8_lossy(body);
    let compatible = replace_lone_surrogate_escapes(&lossy);
    let value = serde_json::from_str::<serde_json::Value>(&compatible)
        .map_err(|error| ReconcileError::invalid(format!("parse json: {error}")))?;
    let encoded = serde_json::to_vec_pretty(&value)
        .map_err(|error| ReconcileError::invalid(format!("format json: {error}")))?;
    let mut output = Vec::with_capacity(encoded.len() + 1);
    for character in String::from_utf8_lossy(&encoded).chars() {
        match character {
            '\u{2028}' => output.extend_from_slice(b"\\u2028"),
            '\u{2029}' => output.extend_from_slice(b"\\u2029"),
            _ => {
                let mut bytes = [0_u8; 4];
                output.extend_from_slice(character.encode_utf8(&mut bytes).as_bytes());
            }
        }
    }
    output.push(b'\n');
    Ok(output)
}

pub(super) fn snapshot_json_semantic_equal(
    left: &[u8],
    right: &[u8],
) -> Result<bool, ReconcileError> {
    let left =
        parse_document(left).map_err(|error| ReconcileError::invalid(format!("left: {error}")))?;
    let right = parse_document(right)
        .map_err(|error| ReconcileError::invalid(format!("right: {error}")))?;
    Ok(semantic_equal(&left.root, &right.root))
}

fn strip_leading_block_comment(input: &[u8]) -> &[u8] {
    let leading = input
        .iter()
        .position(|byte| !matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        .unwrap_or(input.len());
    let trimmed = &input[leading..];
    if !trimmed.starts_with(b"/*") {
        return input;
    }
    let Some(end) = trimmed.windows(2).position(|window| window == b"*/") else {
        return input;
    };
    let body = &trimmed[end + 2..];
    let body_start = body
        .iter()
        .position(|byte| !matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        .unwrap_or(body.len());
    &body[body_start..]
}

impl ReconcileError {
    fn invalid(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
            pointers: Vec::new(),
        }
    }

    fn conflict(mut pointers: Vec<String>) -> Self {
        pointers.sort();
        pointers.dedup();
        let formatted = pointers
            .iter()
            .map(|pointer| format!("{pointer:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        Self {
            context: format!("three-way JSON conflict at {formatted}"),
            pointers,
        }
    }

    pub(super) fn is_conflict(&self) -> bool {
        !self.pointers.is_empty()
    }

    pub(super) fn pointers(&self) -> &[String] {
        &self.pointers
    }
}

impl fmt::Display for ReconcileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for ReconcileError {}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Document {
    header: Vec<u8>,
    root: Node,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Node {
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<Node>),
    Object(Vec<Member>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Member {
    key: String,
    value: Node,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Number {
    lexeme: String,
    normalized: NormalizedNumber,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct NormalizedNumber {
    negative: bool,
    coefficient: String,
    decimal_exponent: SignedDecimal,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SignedDecimal {
    negative: bool,
    digits: String,
}

impl SignedDecimal {
    fn zero() -> Self {
        Self {
            negative: false,
            digits: "0".to_owned(),
        }
    }

    fn parse(text: &str) -> Result<Self, ReconcileError> {
        if text.is_empty() {
            return Err(ReconcileError::invalid("JSON number exponent is empty"));
        }
        let (negative, digits) = match text.as_bytes()[0] {
            b'+' => (false, &text[1..]),
            b'-' => (true, &text[1..]),
            _ => (false, text),
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(ReconcileError::invalid("JSON number exponent is invalid"));
        }
        let digits = digits.trim_start_matches('0');
        if digits.is_empty() {
            Ok(Self::zero())
        } else {
            Ok(Self {
                negative,
                digits: digits.to_owned(),
            })
        }
    }

    fn from_adjustment(negative: bool, magnitude: usize) -> Self {
        if magnitude == 0 {
            Self::zero()
        } else {
            Self {
                negative,
                digits: magnitude.to_string(),
            }
        }
    }

    fn add(&self, other: &Self) -> Self {
        if self.negative == other.negative {
            return Self {
                negative: self.negative,
                digits: add_magnitudes(&self.digits, &other.digits),
            }
            .canonical();
        }
        match compare_magnitudes(&self.digits, &other.digits) {
            Ordering::Equal => Self::zero(),
            Ordering::Greater => Self {
                negative: self.negative,
                digits: subtract_magnitudes(&self.digits, &other.digits),
            }
            .canonical(),
            Ordering::Less => Self {
                negative: other.negative,
                digits: subtract_magnitudes(&other.digits, &self.digits),
            }
            .canonical(),
        }
    }

    fn canonical(mut self) -> Self {
        let trimmed = self.digits.trim_start_matches('0');
        if trimmed.is_empty() {
            return Self::zero();
        }
        if trimmed.len() != self.digits.len() {
            self.digits = trimmed.to_owned();
        }
        self
    }
}

fn compare_magnitudes(left: &str, right: &str) -> Ordering {
    left.len()
        .cmp(&right.len())
        .then_with(|| left.as_bytes().cmp(right.as_bytes()))
}

fn add_magnitudes(left: &str, right: &str) -> String {
    let mut output = Vec::with_capacity(left.len().max(right.len()) + 1);
    let mut left = left.bytes().rev();
    let mut right = right.bytes().rev();
    let mut carry = 0u8;
    loop {
        let left_digit = left.next().map(|byte| byte - b'0');
        let right_digit = right.next().map(|byte| byte - b'0');
        if left_digit.is_none() && right_digit.is_none() && carry == 0 {
            break;
        }
        let sum = left_digit.unwrap_or(0) + right_digit.unwrap_or(0) + carry;
        output.push(b'0' + sum % 10);
        carry = sum / 10;
    }
    output.reverse();
    String::from_utf8(output).expect("decimal digits are UTF-8")
}

fn subtract_magnitudes(larger: &str, smaller: &str) -> String {
    debug_assert!(compare_magnitudes(larger, smaller) != Ordering::Less);
    let mut output = Vec::with_capacity(larger.len());
    let mut smaller = smaller.bytes().rev();
    let mut borrow = 0i8;
    for larger_digit in larger.bytes().rev() {
        let mut value = (larger_digit - b'0') as i8 - borrow;
        let subtract = smaller.next().map_or(0, |byte| (byte - b'0') as i8);
        if value < subtract {
            value += 10;
            borrow = 1;
        } else {
            borrow = 0;
        }
        output.push(b'0' + u8::try_from(value - subtract).expect("decimal subtraction digit"));
    }
    while output.len() > 1 && output.last() == Some(&b'0') {
        output.pop();
    }
    output.reverse();
    String::from_utf8(output).expect("decimal digits are UTF-8")
}

pub(super) fn reconcile_three_way(
    base_bytes: &[u8],
    current_bytes: &[u8],
    desired_bytes: &[u8],
) -> Result<ReconcileReport, ReconcileError> {
    run_on_json_stack(|| reconcile_three_way_inner(base_bytes, current_bytes, desired_bytes))
}

fn reconcile_three_way_inner(
    base_bytes: &[u8],
    current_bytes: &[u8],
    desired_bytes: &[u8],
) -> Result<ReconcileReport, ReconcileError> {
    let base = parse_document(base_bytes)
        .map_err(|error| ReconcileError::invalid(format!("base: {error}")))?;
    let current = parse_document(current_bytes)
        .map_err(|error| ReconcileError::invalid(format!("current: {error}")))?;
    let desired = parse_document(desired_bytes)
        .map_err(|error| ReconcileError::invalid(format!("desired: {error}")))?;

    let mut remote_pointers = Vec::new();
    collect_changed_pointers(&base.root, &desired.root, "", &mut remote_pointers);
    remote_pointers.sort();
    remote_pointers.dedup();

    let (merged, conflicts) = merge_three_way_value(
        Some(&base.root),
        Some(&current.root),
        Some(&desired.root),
        "",
    );
    if !conflicts.is_empty() {
        return Err(ReconcileError::conflict(conflicts));
    }
    let merged = merged.ok_or_else(|| {
        ReconcileError::invalid("three-way JSON reconciliation removed desired root")
    })?;
    if semantic_equal(&current.root, &merged) {
        return Ok(ReconcileReport {
            bytes: current_bytes.to_vec(),
            comparison: COMPARISON_SEMANTIC_EQUAL,
            changed_pointers: remote_pointers,
        });
    }

    let ordered = reconcile_node(&current.root, &merged);
    let bytes = marshal_with_header(&current.header, &ordered)?;
    validate_output(&bytes, &merged)?;
    Ok(ReconcileReport {
        bytes,
        comparison: COMPARISON_SEMANTIC_CHANGED,
        changed_pointers: remote_pointers,
    })
}

pub(super) fn reconcile_optional_base(
    current_bytes: Option<&[u8]>,
    desired_bytes: &[u8],
) -> Result<ReconcileReport, ReconcileError> {
    run_on_json_stack(|| reconcile_optional_base_inner(current_bytes, desired_bytes))
}

fn reconcile_optional_base_inner(
    current_bytes: Option<&[u8]>,
    desired_bytes: &[u8],
) -> Result<ReconcileReport, ReconcileError> {
    let desired = parse_document(desired_bytes)
        .map_err(|error| ReconcileError::invalid(format!("desired: {error}")))?;
    let Some(current_bytes) = current_bytes else {
        return Ok(ReconcileReport {
            bytes: desired_bytes.to_vec(),
            comparison: COMPARISON_SEMANTIC_CHANGED,
            changed_pointers: vec![String::new()],
        });
    };
    let current = parse_document(current_bytes)
        .map_err(|error| ReconcileError::invalid(format!("current: {error}")))?;
    let (merged, conflicts) =
        merge_three_way_value(None, Some(&current.root), Some(&desired.root), "");
    if !conflicts.is_empty() {
        return Err(ReconcileError::conflict(conflicts));
    }
    let merged = merged.ok_or_else(|| {
        ReconcileError::invalid("three-way JSON reconciliation removed desired root")
    })?;
    if semantic_equal(&current.root, &merged) {
        return Ok(ReconcileReport {
            bytes: current_bytes.to_vec(),
            comparison: COMPARISON_SEMANTIC_EQUAL,
            changed_pointers: vec![String::new()],
        });
    }
    Err(ReconcileError::invalid(
        "three-way JSON reconciliation produced unexpected missing-base merge",
    ))
}

fn run_on_json_stack(
    operation: impl FnOnce() -> Result<ReconcileReport, ReconcileError> + Send,
) -> Result<ReconcileReport, ReconcileError> {
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .name("shopify-theme-composer-json".to_owned())
            .stack_size(JSON_WORKER_STACK_BYTES)
            .spawn_scoped(scope, operation)
            .map_err(|error| {
                ReconcileError::invalid(format!("start JSON reconciliation worker: {error}"))
            })?;
        match worker.join() {
            Ok(result) => result,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    })
}

fn merge_three_way_value(
    base: Option<&Node>,
    current: Option<&Node>,
    desired: Option<&Node>,
    pointer: &str,
) -> (Option<Node>, Vec<String>) {
    let remote_changed = !optional_semantic_equal(base, desired);
    let current_changed = !optional_semantic_equal(base, current);
    if !remote_changed {
        return (current.cloned(), Vec::new());
    }
    if !current_changed {
        return (desired.cloned(), Vec::new());
    }
    if optional_semantic_equal(current, desired) {
        return (current.cloned(), Vec::new());
    }
    match (base, current, desired) {
        (Some(Node::Object(base)), Some(Node::Object(current)), Some(Node::Object(desired))) => {
            merge_three_way_object(base, current, desired, pointer)
        }
        _ => (None, vec![pointer.to_owned()]),
    }
}

fn merge_three_way_object(
    base: &[Member],
    current: &[Member],
    desired: &[Member],
    pointer: &str,
) -> (Option<Node>, Vec<String>) {
    let base_by_key = members_by_key(base);
    let current_by_key = members_by_key(current);
    let desired_by_key = members_by_key(desired);
    let keys = base_by_key
        .keys()
        .chain(current_by_key.keys())
        .chain(desired_by_key.keys())
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut merged_by_key = BTreeMap::<String, Node>::new();
    let mut conflicts = Vec::new();
    for key in keys {
        let child_pointer = format!("{pointer}/{}", escape_pointer_token(&key));
        let (merged, mut child_conflicts) = merge_three_way_value(
            base_by_key.get(&key).copied(),
            current_by_key.get(&key).copied(),
            desired_by_key.get(&key).copied(),
            &child_pointer,
        );
        conflicts.append(&mut child_conflicts);
        if let Some(merged) = merged {
            merged_by_key.insert(key, merged);
        }
    }
    if !conflicts.is_empty() {
        return (None, conflicts);
    }
    let mut members = Vec::with_capacity(merged_by_key.len());
    let mut added = BTreeSet::new();
    for member in desired.iter().chain(current.iter()) {
        if !added.insert(member.key.clone()) {
            continue;
        }
        if let Some(value) = merged_by_key.get(&member.key) {
            members.push(Member {
                key: member.key.clone(),
                value: value.clone(),
            });
        }
    }
    (Some(Node::Object(members)), Vec::new())
}

fn members_by_key(members: &[Member]) -> BTreeMap<String, &Node> {
    members
        .iter()
        .map(|member| (member.key.clone(), &member.value))
        .collect()
}

fn optional_semantic_equal(left: Option<&Node>, right: Option<&Node>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => semantic_equal(left, right),
        _ => false,
    }
}

fn semantic_equal(left: &Node, right: &Node) -> bool {
    match (left, right) {
        (Node::Null, Node::Null) => true,
        (Node::Bool(left), Node::Bool(right)) => left == right,
        (Node::Number(left), Node::Number(right)) => left.normalized == right.normalized,
        (Node::String(left), Node::String(right)) => left == right,
        (Node::Array(left), Node::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| semantic_equal(left, right))
        }
        (Node::Object(left), Node::Object(right)) => {
            if left.len() != right.len() {
                return false;
            }
            let right = members_by_key(right);
            left.iter().all(|member| {
                right
                    .get(&member.key)
                    .is_some_and(|right| semantic_equal(&member.value, right))
            })
        }
        _ => false,
    }
}

fn reconcile_node(current: &Node, desired: &Node) -> Node {
    match (current, desired) {
        (Node::Object(current), Node::Object(desired)) => reconcile_object(current, desired),
        _ => desired.clone(),
    }
}

fn reconcile_object(current: &[Member], desired: &[Member]) -> Node {
    let desired_by_key = members_by_key(desired);
    let current_keys = current
        .iter()
        .map(|member| member.key.clone())
        .collect::<BTreeSet<_>>();
    let mut members = current
        .iter()
        .filter_map(|member| {
            desired_by_key.get(&member.key).map(|desired| Member {
                key: member.key.clone(),
                value: reconcile_node(&member.value, desired),
            })
        })
        .collect::<Vec<_>>();

    for (desired_index, member) in desired.iter().enumerate() {
        if current_keys.contains(&member.key) {
            continue;
        }
        let following = desired[desired_index + 1..]
            .iter()
            .find_map(|following| member_index(&members, &following.key));
        let insert_at = following.unwrap_or_else(|| {
            desired[..desired_index]
                .iter()
                .rev()
                .find_map(|preceding| member_index(&members, &preceding.key).map(|index| index + 1))
                .unwrap_or(members.len())
        });
        members.insert(insert_at, member.clone());
    }
    Node::Object(members)
}

fn member_index(members: &[Member], key: &str) -> Option<usize> {
    members.iter().position(|member| member.key == key)
}

fn collect_changed_pointers(current: &Node, desired: &Node, pointer: &str, out: &mut Vec<String>) {
    match (current, desired) {
        (Node::Object(current), Node::Object(desired)) => {
            let current = members_by_key(current);
            let desired = members_by_key(desired);
            let keys = current
                .keys()
                .chain(desired.keys())
                .cloned()
                .collect::<BTreeSet<_>>();
            for key in keys {
                let child_pointer = format!("{pointer}/{}", escape_pointer_token(&key));
                match (current.get(&key), desired.get(&key)) {
                    (Some(current), Some(desired)) => {
                        collect_changed_pointers(current, desired, &child_pointer, out);
                    }
                    _ => out.push(child_pointer),
                }
            }
        }
        (Node::Array(_), Node::Array(_)) => {
            if !semantic_equal(current, desired) {
                out.push(pointer.to_owned());
            }
        }
        _ => {
            if !semantic_equal(current, desired) {
                out.push(pointer.to_owned());
            }
        }
    }
}

fn escape_pointer_token(value: &str) -> String {
    value.replace('~', "~0").replace('/', "~1")
}

fn validate_output(output: &[u8], desired: &Node) -> Result<(), ReconcileError> {
    let actual = parse_document(output)
        .map_err(|error| ReconcileError::invalid(format!("validate reconciled output: {error}")))?;
    if semantic_equal(&actual.root, desired) {
        Ok(())
    } else {
        Err(ReconcileError::invalid(
            "validate reconciled output: semantic mismatch with desired json",
        ))
    }
}

fn marshal_with_header(header: &[u8], root: &Node) -> Result<Vec<u8>, ReconcileError> {
    let mut output = Vec::new();
    output.extend_from_slice(header);
    write_node(&mut output, root, 0)?;
    output.push(b'\n');
    Ok(output)
}

fn write_node(output: &mut Vec<u8>, node: &Node, depth: usize) -> Result<(), ReconcileError> {
    match node {
        Node::Null => output.extend_from_slice(b"null"),
        Node::Bool(true) => output.extend_from_slice(b"true"),
        Node::Bool(false) => output.extend_from_slice(b"false"),
        Node::Number(number) => output.extend_from_slice(number.lexeme.as_bytes()),
        Node::String(value) => write_string(output, value)?,
        Node::Array(values) => {
            if values.is_empty() {
                output.extend_from_slice(b"[]");
                return Ok(());
            }
            output.extend_from_slice(b"[\n");
            for (index, value) in values.iter().enumerate() {
                write_indent(output, depth + 1);
                write_node(output, value, depth + 1)?;
                if index + 1 < values.len() {
                    output.push(b',');
                }
                output.push(b'\n');
            }
            write_indent(output, depth);
            output.push(b']');
        }
        Node::Object(members) => {
            if members.is_empty() {
                output.extend_from_slice(b"{}");
                return Ok(());
            }
            output.extend_from_slice(b"{\n");
            for (index, member) in members.iter().enumerate() {
                write_indent(output, depth + 1);
                write_string(output, &member.key)?;
                output.extend_from_slice(b": ");
                write_node(output, &member.value, depth + 1)?;
                if index + 1 < members.len() {
                    output.push(b',');
                }
                output.push(b'\n');
            }
            write_indent(output, depth);
            output.push(b'}');
        }
    }
    Ok(())
}

fn write_string(output: &mut Vec<u8>, value: &str) -> Result<(), ReconcileError> {
    let encoded = serde_json::to_string(value)
        .map_err(|error| ReconcileError::invalid(format!("format JSON string: {error}")))?;
    for character in encoded.chars() {
        match character {
            '\u{2028}' => output.extend_from_slice(b"\\u2028"),
            '\u{2029}' => output.extend_from_slice(b"\\u2029"),
            _ => {
                let mut bytes = [0u8; 4];
                output.extend_from_slice(character.encode_utf8(&mut bytes).as_bytes());
            }
        }
    }
    Ok(())
}

fn write_indent(output: &mut Vec<u8>, depth: usize) {
    for _ in 0..depth {
        output.extend_from_slice(b"  ");
    }
}

fn parse_document(input: &[u8]) -> Result<Document, ReconcileError> {
    let (header, body) = split_generated_header(input)?;
    let mut parser = Parser {
        input: body,
        cursor: 0,
    };
    parser.skip_whitespace();
    let root = parser.parse_value()?;
    parser.skip_whitespace();
    if parser.cursor != body.len() {
        return Err(ReconcileError::invalid(
            "parse json: unexpected trailing content",
        ));
    }
    Ok(Document { header, root })
}

fn split_generated_header(input: &[u8]) -> Result<(Vec<u8>, &[u8]), ReconcileError> {
    let leading = input
        .iter()
        .position(|byte| !is_json_whitespace(*byte))
        .unwrap_or(input.len());
    let trimmed = &input[leading..];
    if !trimmed.starts_with(b"/*") {
        return Ok((Vec::new(), input));
    }
    let Some(end) = trimmed.windows(2).position(|window| window == b"*/") else {
        return Err(ReconcileError::invalid(
            "parse json: invalid Shopify generated header",
        ));
    };
    let header = &trimmed[..end + 2];
    if !contains_bytes(header, HEADER_HYPHENS) || !contains_bytes(header, HEADER_GENERATED) {
        return Err(ReconcileError::invalid(
            "parse json: invalid Shopify generated header",
        ));
    }
    let mut body_start = leading + end + 2;
    while input
        .get(body_start)
        .is_some_and(|byte| is_json_whitespace(*byte))
    {
        body_start += 1;
    }
    if body_start == input.len() {
        return Err(ReconcileError::invalid(
            "parse json: generated header has no JSON body",
        ));
    }
    Ok((input[..body_start].to_vec(), &input[body_start..]))
}

struct Parser<'input> {
    input: &'input [u8],
    cursor: usize,
}

impl Parser<'_> {
    fn parse_value(&mut self) -> Result<Node, ReconcileError> {
        self.skip_whitespace();
        match self.input.get(self.cursor).copied() {
            Some(b'n') => {
                self.consume_literal(b"null")?;
                Ok(Node::Null)
            }
            Some(b't') => {
                self.consume_literal(b"true")?;
                Ok(Node::Bool(true))
            }
            Some(b'f') => {
                self.consume_literal(b"false")?;
                Ok(Node::Bool(false))
            }
            Some(b'"') => self.parse_string().map(Node::String),
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_object(),
            Some(b'-' | b'0'..=b'9') => self.parse_number().map(Node::Number),
            _ => Err(ReconcileError::invalid("parse json: invalid JSON value")),
        }
    }

    fn parse_array(&mut self) -> Result<Node, ReconcileError> {
        self.cursor += 1;
        self.skip_whitespace();
        let mut values = Vec::new();
        if self.consume_if(b']') {
            return Ok(Node::Array(values));
        }
        loop {
            values.push(self.parse_value()?);
            self.skip_whitespace();
            if self.consume_if(b']') {
                return Ok(Node::Array(values));
            }
            if !self.consume_if(b',') {
                return Err(ReconcileError::invalid("parse json: array is not closed"));
            }
        }
    }

    fn parse_object(&mut self) -> Result<Node, ReconcileError> {
        self.cursor += 1;
        self.skip_whitespace();
        let mut members = Vec::new();
        let mut seen = BTreeSet::new();
        if self.consume_if(b'}') {
            return Ok(Node::Object(members));
        }
        loop {
            if self.input.get(self.cursor) != Some(&b'"') {
                return Err(ReconcileError::invalid(
                    "parse json: object key is not a string",
                ));
            }
            let key = self.parse_string()?;
            if !seen.insert(key.clone()) {
                return Err(ReconcileError::invalid(format!(
                    "parse json: duplicate object key {key:?}"
                )));
            }
            self.skip_whitespace();
            if !self.consume_if(b':') {
                return Err(ReconcileError::invalid(
                    "parse json: object key has no value",
                ));
            }
            let value = self.parse_value()?;
            members.push(Member { key, value });
            self.skip_whitespace();
            if self.consume_if(b'}') {
                return Ok(Node::Object(members));
            }
            if !self.consume_if(b',') {
                return Err(ReconcileError::invalid("parse json: object is not closed"));
            }
            self.skip_whitespace();
        }
    }

    fn parse_string(&mut self) -> Result<String, ReconcileError> {
        let start = self.cursor;
        self.cursor += 1;
        loop {
            let Some(byte) = self.input.get(self.cursor).copied() else {
                return Err(ReconcileError::invalid("parse json: string is not closed"));
            };
            match byte {
                b'"' => {
                    self.cursor += 1;
                    break;
                }
                b'\\' => {
                    self.cursor += 1;
                    if self.cursor == self.input.len() {
                        return Err(ReconcileError::invalid(
                            "parse json: string escape is incomplete",
                        ));
                    }
                    self.cursor += 1;
                }
                0x00..=0x1f => {
                    return Err(ReconcileError::invalid(
                        "parse json: string contains an unescaped control byte",
                    ));
                }
                _ => self.cursor += 1,
            }
        }
        let raw = super::go_lossy_utf8(&self.input[start..self.cursor]);
        let compatible = replace_lone_surrogate_escapes(&raw);
        serde_json::from_str::<String>(&compatible)
            .map_err(|error| ReconcileError::invalid(format!("parse json: {error}")))
    }

    fn parse_number(&mut self) -> Result<Number, ReconcileError> {
        let start = self.cursor;
        self.consume_if(b'-');
        match self.input.get(self.cursor).copied() {
            Some(b'0') => {
                self.cursor += 1;
                if self.input.get(self.cursor).is_some_and(u8::is_ascii_digit) {
                    return Err(ReconcileError::invalid("parse json: invalid JSON number"));
                }
            }
            Some(b'1'..=b'9') => {
                self.cursor += 1;
                while self.input.get(self.cursor).is_some_and(u8::is_ascii_digit) {
                    self.cursor += 1;
                }
            }
            _ => return Err(ReconcileError::invalid("parse json: invalid JSON number")),
        }
        if self.consume_if(b'.') {
            let fraction_start = self.cursor;
            while self.input.get(self.cursor).is_some_and(u8::is_ascii_digit) {
                self.cursor += 1;
            }
            if self.cursor == fraction_start {
                return Err(ReconcileError::invalid("parse json: invalid JSON number"));
            }
        }
        if self
            .input
            .get(self.cursor)
            .is_some_and(|byte| matches!(byte, b'e' | b'E'))
        {
            self.cursor += 1;
            if self
                .input
                .get(self.cursor)
                .is_some_and(|byte| matches!(byte, b'+' | b'-'))
            {
                self.cursor += 1;
            }
            let exponent_start = self.cursor;
            while self.input.get(self.cursor).is_some_and(u8::is_ascii_digit) {
                self.cursor += 1;
            }
            if self.cursor == exponent_start {
                return Err(ReconcileError::invalid("parse json: invalid JSON number"));
            }
        }
        let lexeme = std::str::from_utf8(&self.input[start..self.cursor])
            .map_err(|_| ReconcileError::invalid("parse json: invalid JSON number"))?
            .to_owned();
        let normalized = normalize_number(&lexeme)?;
        Ok(Number { lexeme, normalized })
    }

    fn consume_literal(&mut self, literal: &[u8]) -> Result<(), ReconcileError> {
        if self.input[self.cursor..].starts_with(literal) {
            self.cursor += literal.len();
            Ok(())
        } else {
            Err(ReconcileError::invalid("parse json: invalid JSON literal"))
        }
    }

    fn consume_if(&mut self, expected: u8) -> bool {
        if self.input.get(self.cursor) == Some(&expected) {
            self.cursor += 1;
            true
        } else {
            false
        }
    }

    fn skip_whitespace(&mut self) {
        while self
            .input
            .get(self.cursor)
            .is_some_and(|byte| is_json_whitespace(*byte))
        {
            self.cursor += 1;
        }
    }
}

fn normalize_number(lexeme: &str) -> Result<NormalizedNumber, ReconcileError> {
    let (negative, unsigned) = lexeme
        .strip_prefix('-')
        .map_or((false, lexeme), |value| (true, value));
    let (mantissa, exponent_text) = unsigned.find(['e', 'E']).map_or((unsigned, "0"), |index| {
        (&unsigned[..index], &unsigned[index + 1..])
    });
    let exponent = SignedDecimal::parse(exponent_text)?;
    let (integer, fraction) = mantissa
        .split_once('.')
        .map_or((mantissa, ""), |(integer, fraction)| (integer, fraction));
    let combined = format!("{integer}{fraction}");
    let significant = combined.trim_start_matches('0');
    if significant.is_empty() {
        return Ok(NormalizedNumber {
            negative: false,
            coefficient: "0".to_owned(),
            decimal_exponent: SignedDecimal::zero(),
        });
    }
    let coefficient = significant.trim_end_matches('0');
    let trailing_zeroes = significant.len() - coefficient.len();
    let adjustment = if trailing_zeroes >= fraction.len() {
        SignedDecimal::from_adjustment(false, trailing_zeroes - fraction.len())
    } else {
        SignedDecimal::from_adjustment(true, fraction.len() - trailing_zeroes)
    };
    Ok(NormalizedNumber {
        negative,
        coefficient: coefficient.to_owned(),
        decimal_exponent: exponent.add(&adjustment),
    })
}

fn is_json_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}
