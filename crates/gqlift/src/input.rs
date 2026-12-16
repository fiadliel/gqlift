//! Application input presence, errors, and variable providers.
//!
//! Generated arguments and native variables use [`Input`] to distinguish omission
//! from null. JSON variables can use `serde_json::Value` directly; other transports
//! implement [`VariableValues`] using the documented [`Value`] vocabulary.
//! Coercion descriptors and generated binding machinery live in `crate::wiring`.

mod error;
mod presence;
mod value;
pub(crate) use value::bounded_variable;
mod wire;

pub use error::{EnumParseError, InputError, InputErrorKind, InputTypeMismatch};
pub use presence::Input;
pub use value::{Value, VariableValues, from_json};
pub use wire::parse_json;
