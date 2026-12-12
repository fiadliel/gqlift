//! Strict envelope validation without retaining a second tree of argument values.
use std::fmt;

use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, SeqAccess, Visitor},
};

/// Validate a complete JSON document before borrowing individual raw values.
///
/// REST and JSON-RPC reject malformed strings and excessive nesting even in
/// ignored fields. Serde's raw-value and ignored-value paths skip those checks.
///
/// # Errors
/// Returns the parser's syntax, Unicode or nesting error.
pub fn validate_json(bytes: &[u8]) -> Result<(), serde_json::Error> {
    serde_json::from_slice::<Checked<false>>(bytes).map(drop)
}

// serde_json rejects the 128th nested array or object.
pub(super) const MAX_DEPTH: u8 = 127;

// Only call after successful Serde decoding of a UTF-8 document. RawValue
// and IgnoredAny check syntax, including escape digits, but skip surrogate
// pairing and depth limits. Count actual containers, ignoring quoted text.
// Delegate possible surrogates to Serde's full string decoder.
pub(crate) fn valid_raw_strings_and_depth(text: &str) -> bool {
    let bytes = text.as_bytes();
    if memchr::memchr_iter(b'\\', bytes).any(|i| matches!(&bytes[i + 1..], [b'u', b'd' | b'D', ..]))
    {
        return validate_json(bytes).is_ok();
    }

    // Every container consumes at least two bytes and one opening delimiter.
    // These upper bounds let ordinary documents skip the exact depth walk.
    let limit = usize::from(MAX_DEPTH);
    if bytes.len() < 2 * (limit + 1) || memchr::memchr2_iter(b'[', b'{', bytes).nth(limit).is_none()
    {
        return true;
    }

    let mut depth = 0usize;
    let mut quoted = false;
    let mut chars = bytes.iter();
    while let Some(&byte) = chars.next() {
        match byte {
            b'"' => quoted = !quoted,
            b'\\' if quoted => {
                chars.next();
            }
            b'{' | b'[' if !quoted => {
                depth += 1;
                if depth > limit {
                    return false;
                }
            }
            b'}' | b']' if !quoted => depth -= 1,
            _ => {}
        }
    }
    true
}

// Whole-document validation already has Serde's recursion guard. Only
// individually parsed fields need to report depth to their enclosing object.
#[derive(Default)]
pub(super) struct Checked<const TRACK: bool> {
    pub(super) depth: u8,
}

impl<'de, const TRACK: bool> Deserialize<'de> for Checked<TRACK> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        de.deserialize_any(Self::default())
    }
}

impl<'de, const TRACK: bool> Visitor<'de> for Checked<TRACK> {
    type Value = Self;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self, A::Error> {
        let mut depth = 0;
        while let Some(value) = seq.next_element::<Self>()? {
            if TRACK {
                depth = depth.max(value.depth);
            }
        }
        Ok(Self { depth: depth + 1 })
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self, A::Error> {
        let mut depth = 0;
        while let Some((_, value)) = map.next_entry::<Self, Self>()? {
            if TRACK {
                depth = depth.max(value.depth);
            }
        }
        Ok(Self { depth: depth + 1 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nesting_budget_applies_to_the_entire_document() {
        for depth in [127, 128] {
            let text = format!("{}1.25e-4{}", "[".repeat(depth), "]".repeat(depth));
            assert_eq!(validate_json(text.as_bytes()).is_ok(), depth == 127);
        }
    }
}
