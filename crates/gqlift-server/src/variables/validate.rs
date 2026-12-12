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
