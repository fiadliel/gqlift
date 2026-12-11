//! Experimental lazy providers. Only test and benchmark targets depend on Sonic.
#[path = "hybrid.rs"]
mod hybrid;
pub use hybrid::Hybrid;

use gqlift::{
    PathSegment,
    input::{Input, InputError, InputErrorKind, Value, VariableValues},
};
use indexmap::IndexMap;
use serde::Deserialize;
use std::borrow::{Borrow, Cow};

pub trait Parser: Sync {
    type Raw<'a>: Deserialize<'a> + Sync;
    fn text<'a>(raw: &'a Self::Raw<'_>) -> &'a str;
    fn parse<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T, ()>;
    fn token<'a>(raw: Self::Raw<'a>) -> Cow<'a, str>;
}

pub struct Serde;
impl Parser for Serde {
    type Raw<'a> = &'a serde_json::value::RawValue;
    fn text<'a>(raw: &'a Self::Raw<'_>) -> &'a str {
        raw.get()
    }
    fn parse<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T, ()> {
        serde_json::from_str(text).map_err(|_| ())
    }
    fn token<'a>(raw: Self::Raw<'a>) -> Cow<'a, str> {
        Cow::Borrowed(raw.get())
    }
}

pub struct Sonic;
impl Parser for Sonic {
    type Raw<'a> = sonic_rs::LazyValue<'a>;
    fn text<'a>(raw: &'a Self::Raw<'_>) -> &'a str {
        raw.as_raw_str()
    }
    fn parse<'a, T: Deserialize<'a>>(text: &'a str) -> Result<T, ()> {
        sonic_rs::from_str(text).map_err(|_| ())
    }
    fn token<'a>(raw: Self::Raw<'a>) -> Cow<'a, str> {
        raw.as_raw_cow()
    }
}

#[derive(Deserialize, Eq, PartialEq, Hash)]
struct Text<'a>(#[serde(borrow)] Cow<'a, str>);

impl Borrow<str> for Text<'_> {
    fn borrow(&self) -> &str {
        self.0.as_ref()
    }
}

pub struct Tokens<'a, P: Parser> {
    fields: IndexMap<Text<'a>, P::Raw<'a>>,
}

impl<'a, P: Parser> Tokens<'a, P> {
    pub fn parse(text: &'a str) -> Result<Self, ()> {
        Ok(Self {
            fields: P::parse(text)?,
        })
    }
}

// Each container is parsed one level at a time. Bound recursion separately
// because each child starts a new parser with a fresh depth budget.
fn decode<P: Parser>(text: &str, depth: usize) -> Result<Value<'_>, ()> {
    let child = |raw| match P::token(raw) {
        Cow::Borrowed(s) => decode::<P>(s, depth + 1),
        Cow::Owned(s) => decode::<P>(&s, depth + 1).map(Value::into_owned),
    };
    Ok(match text.as_bytes().first().ok_or(())? {
        b'[' | b'{' if depth >= 127 => return Err(()),
        b'[' => Value::List(
            P::parse::<Vec<P::Raw<'_>>>(text)?
                .into_iter()
                .map(child)
                .collect::<Result<_, _>>()?,
        ),
        b'{' => {
            // Stable order, with the last value winning for duplicate keys.
            let fields = P::parse::<IndexMap<Text<'_>, P::Raw<'_>>>(text)?;
            Value::Object(
                fields
                    .into_iter()
                    .map(|(key, raw)| Ok((key.0, Input::Value(child(raw)?))))
                    .collect::<Result<_, ()>>()?,
            )
        }
        b'"' => Value::Text(P::parse::<Text<'_>>(text)?.0),
        b'n' => Value::Null,
        b't' => Value::Boolean(true),
        b'f' => Value::Boolean(false),
        b'-' | b'0'..=b'9' => Value::JsonNumber(Cow::Borrowed(text)),
        _ => return Err(()),
    })
}

impl<P: Parser> VariableValues for Tokens<'_, P> {
    fn validate(&self) -> Result<(), InputError> {
        Ok(())
    }
    fn visit_names(
        &self,
        visit: &mut dyn FnMut(&str) -> Result<(), InputError>,
    ) -> Result<(), InputError> {
        self.fields.keys().try_for_each(|key| visit(&key.0))
    }
    fn get(&self, name: &str) -> Result<Input<Value<'_>>, InputError> {
        let Some(text) = self.fields.get(name) else {
            return Ok(Input::Missing);
        };
        match decode::<P>(P::text(text), 0) {
            Ok(Value::Null) => Ok(Input::Null),
            Ok(value) => Ok(Input::Value(value)),
            Err(()) => Err(InputError::new(InputErrorKind::InvalidJson)
                .under(PathSegment::OwnedField(name.to_owned()))),
        }
    }
}
