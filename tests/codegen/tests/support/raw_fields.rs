//! Independent reference for the exact spelling of top-level JSON values.

use std::collections::BTreeMap;

// Validate syntax and keys with Serde. Only the winning values need to be
// decoded when checking lazy lookups.
// Split the validated text lexically so the reference doesn't depend on
// RawValue's reserved keys or the production stream offsets.
pub fn fields(text: &str) -> Result<BTreeMap<String, &str>, ()> {
    #[expect(
        clippy::zero_sized_map_values,
        reason = "Serde needs a map to validate object keys while ignoring values"
    )]
    serde_json::from_str::<BTreeMap<String, serde::de::IgnoredAny>>(text).map_err(|_| ())?;
    let text = text.trim();
    let mut fields = BTreeMap::new();
    let mut depth = 0;
    let mut start = 1;
    let mut colon = 0;
    let mut quoted = false;
    let mut bytes = text.bytes().enumerate();
    while let Some((i, byte)) = bytes.next() {
        match byte {
            b'\\' if quoted => {
                bytes.next();
            }
            b'"' => quoted = !quoted,
            _ if quoted => {}
            b':' if depth == 1 => colon = i,
            b',' | b'}' if depth == 1 && colon > start => {
                let key = serde_json::from_str(&text[start..colon]).unwrap();
                fields.insert(key, text[colon + 1..i].trim());
                start = i + 1;
            }
            b'{' | b'[' => depth += 1,
            b'}' | b']' => depth -= 1,
            _ => {}
        }
    }
    Ok(fields)
}
