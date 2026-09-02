//! Frozen Unicode 15.0.0 helpers used by source-compatible deploy contracts.

use unicode_general_category::{GeneralCategory, UNICODE_VERSION, get_general_category};

const _: [(); 15] = [(); UNICODE_VERSION.0 as usize];
const _: [(); 0] = [(); UNICODE_VERSION.1 as usize];
const _: [(); 0] = [(); UNICODE_VERSION.2 as usize];

pub fn trim_space(value: &str) -> &str {
    value.trim_matches(is_space)
}

pub fn trim_space_bytes(value: &[u8]) -> &[u8] {
    let mut start = 0;
    let mut end = value.len();
    while start < end {
        let Some((character, width)) = decode_first(&value[start..end]) else {
            break;
        };
        if !is_space(character) {
            break;
        }
        start += width;
    }
    while start < end {
        let Some((character, width)) = decode_last(&value[start..end]) else {
            break;
        };
        if !is_space(character) {
            break;
        }
        end -= width;
    }
    &value[start..end]
}

pub fn is_space(value: char) -> bool {
    matches!(
        value,
        '\u{0009}'
            | '\u{000a}'
            | '\u{000b}'
            | '\u{000c}'
            | '\u{000d}'
            | '\u{0020}'
            | '\u{0085}'
            | '\u{00a0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

pub fn equal_fold_ascii_key(actual: &str, expected: &str) -> bool {
    if actual == expected {
        return true;
    }
    let mut actual = actual.chars();
    let mut expected = expected.bytes();
    loop {
        match (actual.next(), expected.next()) {
            (None, None) => return true,
            (Some(left), Some(right)) if fold_ascii_equivalent(left) == Some(right) => {}
            _ => return false,
        }
    }
}

pub fn simple_lower(value: char) -> char {
    if get_general_category(value) == GeneralCategory::Unassigned {
        return value;
    }
    let mut mapped = value.to_lowercase();
    let first = mapped.next().unwrap_or(value);
    if mapped.next().is_none() {
        assigned_mapping_or_self(value, first)
    } else if value == '\u{0130}' {
        'i'
    } else {
        value
    }
}

pub fn simple_upper(value: char) -> char {
    if get_general_category(value) == GeneralCategory::Unassigned {
        return value;
    }
    let frozen_exception = match value as u32 {
        0x1f80..=0x1f87 | 0x1f90..=0x1f97 | 0x1fa0..=0x1fa7 => char::from_u32(value as u32 + 8),
        0x1fb3 => char::from_u32(0x1fbc),
        0x1fc3 => char::from_u32(0x1fcc),
        0x1ff3 => char::from_u32(0x1ffc),
        _ => None,
    };
    if let Some(mapped) = frozen_exception {
        return mapped;
    }
    let mut mapped = value.to_uppercase();
    let first = mapped.next().unwrap_or(value);
    if mapped.next().is_none() {
        assigned_mapping_or_self(value, first)
    } else {
        value
    }
}

fn assigned_mapping_or_self(source: char, mapped: char) -> char {
    if get_general_category(mapped) == GeneralCategory::Unassigned {
        source
    } else {
        mapped
    }
}

fn fold_ascii_equivalent(value: char) -> Option<u8> {
    match value {
        'A'..='Z' => Some(value as u8 + (b'a' - b'A')),
        'a'..='z' | '0'..='9' | '_' => Some(value as u8),
        '\u{017f}' => Some(b's'),
        '\u{212a}' => Some(b'k'),
        _ => None,
    }
}

fn decode_first(value: &[u8]) -> Option<(char, usize)> {
    let first = *value.first()?;
    let width = match first {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => return None,
    };
    let prefix = value.get(..width)?;
    let decoded = std::str::from_utf8(prefix).ok()?;
    let mut characters = decoded.chars();
    let character = characters.next()?;
    if characters.next().is_some() {
        return None;
    }
    Some((character, width))
}

fn decode_last(value: &[u8]) -> Option<(char, usize)> {
    let mut start = value.len().checked_sub(1)?;
    while start > 0 && value[start] & 0b1100_0000 == 0b1000_0000 && value.len() - start < 4 {
        start -= 1;
    }
    let suffix = &value[start..];
    let (character, width) = decode_first(suffix)?;
    (width == suffix.len()).then_some((character, width))
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::{equal_fold_ascii_key, simple_lower, simple_upper, trim_space_bytes};

    #[test]
    fn byte_trim_preserves_invalid_utf8_while_matching_unicode15_space_edges() {
        assert_eq!(
            trim_space_bytes("\u{205f}value\u{3000}".as_bytes()),
            b"value"
        );
        assert_eq!(trim_space_bytes(b" \x80 "), b"\x80");
        assert_eq!(trim_space_bytes(b"\x80 \x81"), b"\x80 \x81");
        assert_eq!(trim_space_bytes(b"\xc0 value "), b"\xc0 value");
    }

    #[test]
    fn full_domain_simple_case_mapping_matches_frozen_go_1_26_4_unicode_15() {
        let mut hasher = Sha256::new();
        let mut mapped_count = 0;

        for value in 0..=char::MAX as u32 {
            let Some(character) = char::from_u32(value) else {
                continue;
            };
            let lower = simple_lower(character);
            let upper = simple_upper(character);
            if lower == character && upper == character {
                continue;
            }

            hasher.update(format!("{value:X} {:X} {:X}\n", lower as u32, upper as u32));
            mapped_count += 1;
        }

        assert_eq!(mapped_count, 2_879);
        assert_eq!(
            format!("{:x}", hasher.finalize()),
            "eff01766cd64d7a23a5bbb1c64dec66ecc600159eed09a180af0e8349d5d4e35"
        );
    }

    #[test]
    fn non_ascii_equal_fold_matches_frozen_go_ascii_key_domain() {
        let mut matches = Vec::new();

        for value in 0..=char::MAX as u32 {
            let Some(character) = char::from_u32(value) else {
                continue;
            };
            if character.is_ascii() {
                continue;
            }
            let actual = character.to_string();
            for expected in b'a'..=b'z' {
                let expected_string = char::from(expected).to_string();
                if equal_fold_ascii_key(&actual, &expected_string) {
                    matches.push((value, expected));
                }
            }
        }

        assert_eq!(matches, vec![(0x017f, b's'), (0x212a, b'k')]);
    }
}
