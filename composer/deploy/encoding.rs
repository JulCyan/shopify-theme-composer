//! Go-compatible generic JSON and runtime-trace merging.

use std::collections::BTreeMap;
use std::fmt;

use serde::Serialize;

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct RuntimeTrace {
    pub capability: String,
    pub store: String,
    pub run_id: String,
    pub run_root: String,
    pub manifest_path: String,
    pub report_path: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EncodingError {
    context: String,
}

impl EncodingError {
    fn new(context: impl Into<String>) -> Self {
        Self {
            context: context.into(),
        }
    }
}

impl fmt::Display for EncodingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.context)
    }
}

impl std::error::Error for EncodingError {}

#[derive(Clone, Debug, PartialEq)]
enum GenericValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Self>),
    Object(BTreeMap<String, Self>),
}

pub fn encode_with_runtime(
    body: &impl Serialize,
    trace: &RuntimeTrace,
) -> Result<String, EncodingError> {
    let mut body = generic_object(body, "decode report as a generic JSON object")?;
    let trace = generic_object(trace, "decode runtime trace as a generic JSON object")?;
    for (key, value) in trace {
        body.insert(key, value);
    }
    let mut output = String::new();
    write_value(&GenericValue::Object(body), 0, &mut output)?;
    output.push('\n');
    Ok(output)
}

pub fn encode_struct(input: &impl Serialize) -> Result<String, EncodingError> {
    let encoded = serde_json::to_string_pretty(input)
        .map_err(|_| EncodingError::new("serialize structured JSON artifact"))?;
    let mut output = String::with_capacity(encoded.len() + 1);
    for character in encoded.chars() {
        match character {
            '<' => output.push_str("\\u003c"),
            '>' => output.push_str("\\u003e"),
            '&' => output.push_str("\\u0026"),
            '\u{2028}' => output.push_str("\\u2028"),
            '\u{2029}' => output.push_str("\\u2029"),
            _ => output.push(character),
        }
    }
    output.push('\n');
    Ok(output)
}

fn generic_object(
    input: &impl Serialize,
    context: &str,
) -> Result<BTreeMap<String, GenericValue>, EncodingError> {
    let value = serde_json::to_value(input).map_err(|_| EncodingError::new(context))?;
    match to_generic(value)? {
        GenericValue::Object(object) => Ok(object),
        _ => Err(EncodingError::new(context)),
    }
}

fn to_generic(value: serde_json::Value) -> Result<GenericValue, EncodingError> {
    match value {
        serde_json::Value::Null => Ok(GenericValue::Null),
        serde_json::Value::Bool(value) => Ok(GenericValue::Bool(value)),
        serde_json::Value::Number(value) => {
            let value = value
                .as_f64()
                .filter(|value| value.is_finite())
                .ok_or_else(|| EncodingError::new("decode JSON number as binary64"))?;
            Ok(GenericValue::Number(value))
        }
        serde_json::Value::String(value) => Ok(GenericValue::String(value)),
        serde_json::Value::Array(values) => values
            .into_iter()
            .map(to_generic)
            .collect::<Result<Vec<_>, _>>()
            .map(GenericValue::Array),
        serde_json::Value::Object(values) => values
            .into_iter()
            .map(|(key, value)| Ok((key, to_generic(value)?)))
            .collect::<Result<BTreeMap<_, _>, EncodingError>>()
            .map(GenericValue::Object),
    }
}

fn write_value(
    value: &GenericValue,
    depth: usize,
    output: &mut String,
) -> Result<(), EncodingError> {
    match value {
        GenericValue::Null => output.push_str("null"),
        GenericValue::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
        GenericValue::Number(value) => output.push_str(&format_go_float(*value)?),
        GenericValue::String(value) => write_string(value, output)?,
        GenericValue::Array(values) => {
            if values.is_empty() {
                output.push_str("[]");
            } else {
                output.push_str("[\n");
                for (index, value) in values.iter().enumerate() {
                    indent(depth + 1, output);
                    write_value(value, depth + 1, output)?;
                    if index + 1 != values.len() {
                        output.push(',');
                    }
                    output.push('\n');
                }
                indent(depth, output);
                output.push(']');
            }
        }
        GenericValue::Object(values) => {
            if values.is_empty() {
                output.push_str("{}");
            } else {
                output.push_str("{\n");
                for (index, (key, value)) in values.iter().enumerate() {
                    indent(depth + 1, output);
                    write_string(key, output)?;
                    output.push_str(": ");
                    write_value(value, depth + 1, output)?;
                    if index + 1 != values.len() {
                        output.push(',');
                    }
                    output.push('\n');
                }
                indent(depth, output);
                output.push('}');
            }
        }
    }
    Ok(())
}

fn write_string(value: &str, output: &mut String) -> Result<(), EncodingError> {
    let encoded = serde_json::to_string(value)
        .map_err(|_| EncodingError::new("encode generic JSON string"))?;
    for character in encoded.chars() {
        match character {
            '<' => output.push_str("\\u003c"),
            '>' => output.push_str("\\u003e"),
            '&' => output.push_str("\\u0026"),
            '\u{2028}' => output.push_str("\\u2028"),
            '\u{2029}' => output.push_str("\\u2029"),
            _ => output.push(character),
        }
    }
    Ok(())
}

fn indent(depth: usize, output: &mut String) {
    for _ in 0..depth {
        output.push_str("  ");
    }
}

fn format_go_float(value: f64) -> Result<String, EncodingError> {
    if !value.is_finite() {
        return Err(EncodingError::new("encode non-finite JSON number"));
    }
    let absolute = value.abs();
    if absolute != 0.0 && !(0.000_001..1_000_000_000_000_000_000_000.0).contains(&absolute) {
        return normalize_exponent(&format!("{value:e}"));
    }
    let formatted = value.to_string();
    if formatted.contains(['e', 'E']) {
        expand_exponent(&formatted)
    } else {
        Ok(formatted)
    }
}

fn normalize_exponent(value: &str) -> Result<String, EncodingError> {
    let (mantissa, exponent) = split_exponent(value)?;
    let exponent = exponent
        .parse::<i32>()
        .map_err(|_| EncodingError::new("encode binary64 exponent"))?;
    if exponent >= 0 {
        Ok(format!("{mantissa}e+{exponent}"))
    } else {
        Ok(format!("{mantissa}e{exponent}"))
    }
}

fn expand_exponent(value: &str) -> Result<String, EncodingError> {
    let (mantissa, exponent) = split_exponent(value)?;
    let exponent = exponent
        .parse::<i32>()
        .map_err(|_| EncodingError::new("encode binary64 exponent"))?;
    let negative = mantissa.starts_with('-');
    let unsigned = mantissa.strip_prefix('-').unwrap_or(mantissa);
    let decimal = unsigned.find('.').unwrap_or(unsigned.len());
    let digits = unsigned.replace('.', "");
    let decimal_position = i64::try_from(decimal)
        .map_err(|_| EncodingError::new("encode binary64 decimal position"))?
        + i64::from(exponent);
    let mut output = String::new();
    if negative {
        output.push('-');
    }
    if decimal_position <= 0 {
        output.push_str("0.");
        for _ in 0..-decimal_position {
            output.push('0');
        }
        output.push_str(&digits);
    } else {
        let decimal_position = usize::try_from(decimal_position)
            .map_err(|_| EncodingError::new("encode binary64 decimal position"))?;
        if decimal_position >= digits.len() {
            output.push_str(&digits);
            for _ in digits.len()..decimal_position {
                output.push('0');
            }
        } else {
            output.push_str(&digits[..decimal_position]);
            output.push('.');
            output.push_str(&digits[decimal_position..]);
        }
    }
    Ok(output)
}

fn split_exponent(value: &str) -> Result<(&str, &str), EncodingError> {
    value
        .split_once(['e', 'E'])
        .ok_or_else(|| EncodingError::new("encode binary64 exponent"))
}

#[cfg(test)]
mod tests {
    use super::format_go_float;

    #[test]
    fn binary64_format_matches_frozen_go_1_26_encoding_json_boundaries() {
        let cases = [
            (0x0000_0000_0000_0000, "0"),
            (0x8000_0000_0000_0000, "-0"),
            (0x3ff0_0000_0000_0000, "1"),
            (0xbff0_0000_0000_0000, "-1"),
            (0x3e7a_d7f2_9abc_af48, "1e-7"),
            (0x3eb0_c6f7_a0b5_ed8d, "0.000001"),
            (0x3eb4_b66d_c01e_c6fb, "0.0000012345678901234567"),
            (0x412e_847f_ffff_ffff, "999999.9999999999"),
            (0x4415_af1d_78b5_8c40, "100000000000000000000"),
            (0x441a_c53a_7e04_bcd9, "123456789012345670000"),
            (0x444b_1ae4_d6e2_ef50, "1e+21"),
            (0x0000_0000_0000_0001, "5e-324"),
            (0x7fef_ffff_ffff_ffff, "1.7976931348623157e+308"),
            (0x4340_0000_0000_0000, "9007199254740992"),
            (0xc340_0000_0000_0000, "-9007199254740992"),
        ];

        for (bits, expected) in cases {
            assert_eq!(
                format_go_float(f64::from_bits(bits)).expect("finite float"),
                expected,
                "bits={bits:016x}"
            );
        }
    }
}
