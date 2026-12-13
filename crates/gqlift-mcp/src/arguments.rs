//! Strict tool inputs with one container check and a reusable name index.

use std::collections::HashSet;

use gqlift::{
    contract::{EndpointInput, Variable},
    input::{Input, InputError, Value, VariableValues},
    wiring::input::validate_variable_names,
};

use crate::CallError;

pub(super) struct ArgumentIndex {
    declarations: &'static [Variable],
    names: HashSet<&'static str>,
}

impl ArgumentIndex {
    pub(super) fn new(declarations: &'static [Variable]) -> Option<Self> {
        // Keep small tools allocation-free at registration for this index.
        (declarations.len() > 4).then(|| Self {
            declarations,
            names: declarations.iter().map(|v| v.name).collect(),
        })
    }

    fn matches(&self, declarations: &[Variable]) -> bool {
        // Identical generated constants can have distinct addresses.
        std::ptr::eq(self.declarations, declarations)
            || self
                .declarations
                .iter()
                .map(|v| v.name)
                .eq(declarations.iter().map(|v| v.name))
    }
}

pub(super) struct Arguments<'a> {
    values: &'a dyn VariableValues,
    index: Option<&'a ArgumentIndex>,
    root: Option<gqlift_openapi::ObjectInput>,
}

impl<'a> Arguments<'a> {
    pub(super) fn new(
        values: &'a dyn VariableValues,
        index: Option<&'a ArgumentIndex>,
        root: Option<gqlift_openapi::ObjectInput>,
    ) -> Result<Self, CallError> {
        // Shape errors are JSON-RPC invalid params. Name and coercion errors
        // belong to execution and must remain visible as tool errors.
        values.validate().map_err(|_| CallError::InvalidArguments)?;
        Ok(Self {
            values,
            index,
            root,
        })
    }
}

impl EndpointInput for Arguments<'_> {
    fn validate_for(&self, declarations: &[Variable]) -> Result<(), InputError> {
        if let Some(root) = self.root {
            return match declarations {
                [v] if v.name == root.name() => Ok(()),
                _ => Err(InputError::new(
                    gqlift::input::InputErrorKind::SchemaMismatch,
                )),
            };
        }
        if let Some(index) = self.index.filter(|index| index.matches(declarations)) {
            validate_variable_names(self.values, |name| index.names.contains(name))
        } else {
            validate_variable_names(self.values, |name| {
                declarations.iter().any(|v| v.name == name)
            })
        }
    }

    fn get_at(&self, _: usize, name: &str) -> Result<Input<Value<'_>>, InputError> {
        if let Some(root) = self.root {
            return if root.name() == name {
                root.read(self.values)
            } else {
                Ok(Input::Missing)
            };
        }
        self.values.get(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gqlift::wiring::input::{Expr, Scalar, Type};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const fn int(name: &'static str) -> Variable {
        Variable {
            name,
            ty: Type::Scalar(Scalar::Int),
            default: Expr::Missing,
        }
    }
    static DECLARATIONS: &[Variable] = &[
        int("a"),
        int("b"),
        int("c"),
        int("d"),
        int("e"),
        int("f"),
        int("g"),
        int("h"),
    ];

    #[test]
    fn index_only_applies_to_matching_declarations() {
        let index = ArgumentIndex::new(DECLARATIONS).unwrap();
        let data = json!({"a": 1, "h": 2});
        let args = Arguments::new(&data, Some(&index), None).unwrap();
        args.validate_for(DECLARATIONS).unwrap();
        assert_eq!(
            json!(args.validate_for(&DECLARATIONS[..7]).unwrap_err().path()),
            json!(["h"])
        );
        assert!(args.validate_for(&[int("h"), int("a")]).is_ok());
        assert!(
            matches!(args.get_at(0, "h").unwrap(), Input::Value(Value::JsonNumber(n)) if n == "2")
        );
        assert!(matches!(
            Arguments::new(&json!([]), Some(&index), None),
            Err(CallError::InvalidArguments)
        ));
    }

    #[test]
    fn shape_checked_once_before_deterministic_name_errors() {
        #[derive(Default)]
        struct Names(AtomicUsize);
        impl VariableValues for Names {
            fn validate(&self) -> Result<(), InputError> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            fn visit_names(
                &self,
                visit: &mut dyn FnMut(&str) -> Result<(), InputError>,
            ) -> Result<(), InputError> {
                ["zzz", "a", "xxx", "b"].into_iter().try_for_each(visit)
            }
            fn get(&self, _: &str) -> Result<Input<Value<'_>>, InputError> {
                panic!("unexpected value lookup")
            }
        }
        let index = ArgumentIndex::new(DECLARATIONS).unwrap();
        for index in [None, Some(&index)] {
            let names = Names::default();
            let args = Arguments::new(&names, index, None).unwrap();
            let error = args.validate_for(DECLARATIONS).unwrap_err();
            assert_eq!(error.code(), "input_unknown_variable");
            assert_eq!(json!(error.path()), json!(["xxx"]));
            assert_eq!(names.0.load(Ordering::Relaxed), 1);
        }
    }
}
