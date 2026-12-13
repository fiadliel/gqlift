//! Coercion descriptors and binding machinery used by generated code.

pub use crate::input::{
    EnumParseError, Input, InputError, InputErrorKind, Value, VariableValues, from_json,
};

mod binding;
mod cache;
mod coercion;
mod custom;
mod decode;
mod descriptor;

pub(crate) use binding::bind_evaluated_arguments;
pub(crate) use descriptor::TypeDisplay;

pub use binding::{
    bind_argument_expressions_cached, bind_argument_values_cached, bind_arguments,
    bind_arguments_cached, bind_variables, bind_variables_cached, decode_endpoint_variables_cached,
    decode_variables, decode_variables_cached, validate_variable_names,
};
pub use cache::{
    CachedDecode, NoCache, ScalarCache, ScalarRef, ScalarValues, decode_cached, defaulted_cached,
    invalid_binding, required_cached,
};
pub use coercion::{coerce_input, coerce_input_cached, expression, list_value};
pub use custom::{
    Boxed, Builtin, Codec, Custom, CustomScalar, List, Nullable, decode_with, defaulted_with,
    encode_with, parse_custom_cached, required_with, serialize_custom_cached, validate,
};
pub use decode::{Decode, IntoInput, defaulted, optional, required};
pub use descriptor::{
    Argument, Enum, Expr, Object, ObjectField, Scalar, Type, TypeKind, TypeShape, Variable,
};
