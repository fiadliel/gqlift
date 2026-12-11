//! Serde validates the variables object and records slices for each value.
//! Walk a requested slice once and decode escaped strings into their final storage.
use super::Text;
use gqlift::{
    PathSegment,
    input::{Input, InputError, InputErrorKind, Value, VariableValues},
};
use indexmap::IndexMap;
use serde_json::value::RawValue;
use std::{borrow::Cow, collections::HashMap};

pub struct Hybrid<'a>(HashMap<Text<'a>, &'a RawValue>);

impl<'a> Hybrid<'a> {
    pub fn parse(text: &'a str) -> Result<Self, ()> {
        serde_json::from_str(text).map(Self).map_err(|_| ())
    }
}

impl VariableValues for Hybrid<'_> {
    fn validate(&self) -> Result<(), InputError> {
        Ok(())
    }

    fn visit_names(
        &self,
        visit: &mut dyn FnMut(&str) -> Result<(), InputError>,
    ) -> Result<(), InputError> {
        self.0.keys().try_for_each(|name| visit(&name.0))
    }

    fn get(&self, name: &str) -> Result<Input<Value<'_>>, InputError> {
        let Some(raw) = self.0.get(name) else {
            return Ok(Input::Missing);
        };
        match Cursor::decode(raw) {
            Ok(Value::Null) => Ok(Input::Null),
            Ok(value) => Ok(Input::Value(value)),
            Err(()) => Err(InputError::new(InputErrorKind::InvalidJson)
                .under(PathSegment::OwnedField(name.to_owned()))),
        }
    }
}

// Input is always a validated RawValue. Only advance at ASCII boundaries.
// Keep the nesting limit of serde_json's default recursive value decoder.
struct Cursor<'a>(&'a str);

impl<'a> Cursor<'a> {
    fn decode(raw: &'a RawValue) -> Result<Value<'a>, ()> {
        let mut cursor = Self(raw.get());
        let value = cursor.value(0)?;
        if !cursor.0.is_empty() {
            return Err(());
        }
        Ok(value)
    }

    fn advance(&mut self, n: usize) {
        self.0 = self.0[n..].trim_ascii_start();
    }

    fn eat(&mut self, ch: u8) -> bool {
        if self.0.as_bytes().first() == Some(&ch) {
            self.advance(1);
            true
        } else {
            false
        }
    }

    fn string(&mut self) -> Result<Cow<'a, str>, ()> {
        // RawValue already checked the syntax. A quote before any escape
        // closes a string that can be borrowed verbatim, including UTF-8.
        let body = self.0.strip_prefix('"').ok_or(())?;
        let end = memchr::memchr2(b'"', b'\\', body.as_bytes()).ok_or(())?;
        if body.as_bytes()[end] == b'"' {
            self.advance(end + 2);
            return Ok(Cow::Borrowed(&body[..end]));
        }
        let (text, consumed) = unescape(body, end)?;
        self.advance(1 + consumed);
        Ok(Cow::Owned(text))
    }

    fn value(&mut self, depth: usize) -> Result<Value<'a>, ()> {
        match self.0.as_bytes().first().ok_or(())? {
            b'[' | b'{' if depth >= 127 => Err(()),
            b'[' => {
                self.advance(1);
                let mut values = Vec::new();
                while !self.eat(b']') {
                    values.push(self.value(depth + 1)?);
                    self.eat(b',');
                }
                Ok(Value::List(values))
            }
            b'{' => self.object(depth + 1),
            b'"' => self.string().map(Value::Text),
            b'n' => {
                self.advance(4);
                Ok(Value::Null)
            }
            b't' => {
                self.advance(4);
                Ok(Value::Boolean(true))
            }
            b'f' => {
                self.advance(5);
                Ok(Value::Boolean(false))
            }
            b'-' | b'0'..=b'9' => {
                let len = self
                    .0
                    .as_bytes()
                    .iter()
                    .position(|b| !matches!(b, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'))
                    .unwrap_or(self.0.len());
                let token = &self.0[..len];
                self.advance(len);
                Ok(Value::JsonNumber(Cow::Borrowed(token)))
            }
            _ => Err(()),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value<'a>, ()> {
        self.advance(1);
        let mut fields = Vec::new();
        // Keep small objects in their final storage. Switch to an ordered
        // map for wide objects to bound duplicate-key lookup costs.
        let mut wide: Option<IndexMap<_, _>> = None;
        while !self.eat(b'}') {
            let key = self.string()?;
            if !self.eat(b':') {
                return Err(());
            }
            let value = Input::Value(self.value(depth)?);
            if let Some(map) = &mut wide {
                map.insert(key, value);
            } else if let Some((_, old)) = fields.iter_mut().find(|(k, _)| *k == key) {
                *old = value;
            } else if fields.len() == 16 {
                let mut map: IndexMap<_, _> = fields.drain(..).collect();
                map.insert(key, value);
                wide = Some(map);
            } else {
                fields.push((key, value));
            }
            self.eat(b',');
        }
        if let Some(map) = wide {
            fields.extend(map);
        }
        Ok(Value::Object(fields))
    }
}

// RawValue has checked escape syntax. Decode directly into the returned
// string so each field owns its text without a temporary parser buffer.
fn unescape(body: &str, first: usize) -> Result<(String, usize), ()> {
    let mut text = String::new();
    let mut slash = first;
    loop {
        let mut start = slash + 2;
        let ch = match *body.as_bytes().get(slash + 1).ok_or(())? {
            byte @ (b'"' | b'/' | b'\\') => char::from(byte),
            b'b' => '\x08',
            b'f' => '\x0c',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => unicode_escape(body, &mut start)?,
            _ => return Err(()),
        };
        let rest = body.get(start..).ok_or(())?;
        let n = memchr::memchr2(b'"', b'\\', rest.as_bytes()).ok_or(())?;
        let finished = rest.as_bytes()[n] == b'"';
        if slash == first {
            // If another escape follows, leave room for its UTF-8 scalar.
            let extra = if finished { 0 } else { 4 };
            text.reserve_exact(first + ch.len_utf8() + n + extra);
            text.push_str(&body[..first]);
        }
        text.push(ch);
        text.push_str(&rest[..n]);
        if finished {
            return Ok((text, start + n + 1));
        }
        slash = start + n;
    }
}

fn unicode_escape(body: &str, start: &mut usize) -> Result<char, ()> {
    let unit =
        |offset| u16::from_str_radix(body.get(offset..offset + 4).ok_or(())?, 16).map_err(|_| ());
    let high = unit(*start)?;
    *start += 4;
    if let Some(ch) = char::from_u32(u32::from(high)) {
        return Ok(ch);
    }
    // A surrogate must form a valid UTF-16 pair with a second Unicode escape.
    if !body[*start..].starts_with("\\u") {
        return Err(());
    }
    let low = unit(*start + 2)?;
    *start += 6;
    char::decode_utf16([high, low])
        .next()
        .ok_or(())?
        .map_err(|_| ())
}
