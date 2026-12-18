//! Locate JSON object members without interpreting their contents.

use std::{borrow::Cow, ops::Range};

use serde::{Deserialize, de::IgnoredAny};

#[derive(Deserialize)]
pub(crate) struct Text<'a>(#[serde(borrow)] pub Cow<'a, str>);

// Only the four JSON whitespace bytes are permitted between tokens.
fn whitespace(input: &[u8]) -> &[u8] {
    let count = input
        .iter()
        .take_while(|b| matches!(b, b' ' | b'\n' | b'\r' | b'\t'))
        .count();
    &input[count..]
}

// StreamDeserializer exposes the end of one token without reading the next
// member. Serde handles every key, value and nested delimiter.
fn token<'a, T: Deserialize<'a>>(input: &'a [u8]) -> Option<(T, &'a [u8])> {
    let mut stream = serde_json::Deserializer::from_slice(input).into_iter::<T>();
    let value = stream.next()?.ok()?;
    Some((value, &input[stream.byte_offset()..]))
}

// Keys and values use the caller's decoding policy. Both borrowed and
// movable inputs share delimiter handling and exact value boundaries.
pub(super) fn scan_object<'a, K: Deserialize<'a>, V: Deserialize<'a>>(
    bytes: &'a [u8],
    mut visit: impl FnMut(K, V, Range<usize>),
) -> Option<()> {
    let mut rest = whitespace(whitespace(bytes).strip_prefix(b"{")?);
    if !rest.starts_with(b"}") {
        loop {
            let (name, tail) = token::<K>(rest)?;
            let value = whitespace(whitespace(tail).strip_prefix(b":")?);
            let (parsed, tail) = token::<V>(value)?;
            let start = bytes.len() - value.len();
            let end = bytes.len() - tail.len();
            visit(name, parsed, start..end);

            rest = whitespace(tail);
            if rest.starts_with(b"}") {
                break;
            }
            rest = whitespace(rest.strip_prefix(b",")?);
        }
    }
    if !whitespace(rest.strip_prefix(b"}")?).is_empty() {
        return None;
    }
    Some(())
}

// IgnoredAny checks token syntax without imposing RawValue's reserved-key
// rules. Transports validate Unicode and depth across the entire document.
pub(super) fn visit_fields<'a>(
    text: &'a str,
    mut visit: impl FnMut(Cow<'a, str>, &'a str),
) -> Option<()> {
    scan_object(text.as_bytes(), |Text(name), _: IgnoredAny, range| {
        visit(name, &text[range]);
    })
}

// Protocol envelopes reject repeated recognized fields, even when the
// first occurrence is null. Unknown fields still undergo syntax checks.
pub(crate) fn unique_fields<'a, const N: usize>(
    text: &'a str,
    names: [&str; N],
) -> Option<[Option<&'a str>; N]> {
    let mut fields = [None; N];
    let mut duplicate = false;
    visit_fields(text, |name, raw| {
        if let Some(i) = names.iter().position(|&key| key == name) {
            duplicate |= fields[i].replace(raw).is_some();
        }
    })?;
    (!duplicate).then_some(fields)
}
