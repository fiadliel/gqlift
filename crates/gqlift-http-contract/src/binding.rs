//! Resolve HTTP bindings in GraphQL declaration order for both build scripts and servers.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use crate::{Source, validate_body_bindings, validate_path_bindings};

/// GraphQL input shapes that HTTP text parameters can distinguish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// A non-null scalar or enum, including a custom scalar.
    Leaf,
    /// A nullable scalar or enum.
    NullableLeaf,
    /// A list of non-null scalars or enums. The list itself may be nullable.
    LeafList,
    /// A nullable or non-null input object.
    Object,
    /// Lists with nullable items, object items or nested lists.
    OtherList,
}

impl Shape {
    fn accepts(self, source: Source) -> bool {
        match source {
            Source::Body | Source::QueryJson => true,
            Source::BodyRoot => self == Self::Object,
            Source::Header => matches!(self, Self::Leaf | Self::NullableLeaf),
            Source::Path => self == Self::Leaf,
            Source::Query => matches!(self, Self::Leaf | Self::NullableLeaf | Self::LeafList),
        }
    }
}

/// A variable and the external HTTP name that supplies it.
#[derive(Clone, Copy, Debug)]
pub struct Binding<'a> {
    /// GraphQL variable name without `$`.
    pub variable: &'a str,
    /// Parameter or body property name. Whole-body bindings have no external name.
    pub name: &'a str,
    /// Where the client supplies the value.
    pub source: Source,
}

/// A binding failure before runtime scalar codec validation.
#[derive(Debug)]
pub enum Error {
    /// The operation doesn't declare this variable.
    UnknownVariable(String),
    /// The operation declares the same variable more than once.
    DuplicateDeclaration(String),
    /// The same variable occurs in multiple explicit bindings.
    DuplicateVariable(String),
    /// This variable needs an external parameter or property name.
    EmptyName(String),
    /// The variable at this declaration index cannot use the selected source.
    InvalidType(usize, Source),
    /// Two variables use the same external name in one namespace.
    DuplicateName(&'static str, String),
    /// A whole-body binding conflicts with another binding or the path doesn't match.
    Contract(crate::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownVariable(name) => write!(f, "Unknown variable binding: {name}"),
            Self::DuplicateDeclaration(name) => write!(f, "Duplicate variable declaration: {name}"),
            Self::DuplicateVariable(name) => write!(f, "Duplicate variable binding: {name}"),
            Self::EmptyName(name) => write!(f, "Empty binding name for variable: {name}"),
            Self::InvalidType(_, Source::BodyRoot) => {
                f.write_str("body_root requires an input object variable")
            }
            Self::InvalidType(index, source) => {
                write!(f, "Variable at index {index} cannot use {source} binding")
            }
            Self::DuplicateName(location, name) => {
                write!(f, "Duplicate {location} binding: {name}")
            }
            Self::Contract(_) => f.write_str("Invalid HTTP input bindings"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Contract(error) => Some(error),
            _ => None,
        }
    }
}

/// Resolve explicit bindings, same-named path parameters and implicit body properties.
///
/// Supply the operation's variables in declaration order. The returned bindings
/// follow the same order. For custom scalars, the runtime must also check that
/// the codec supports the requested text representation.
///
/// # Errors
/// Rejects invalid variables, incompatible shapes, duplicate names, conflicting
/// body bindings and paths that don't match the template.
pub fn resolve<'a>(
    placeholders: &BTreeSet<&str>,
    variables: impl IntoIterator<Item = (&'a str, Shape)>,
    bindings: impl IntoIterator<Item = Binding<'a>>,
) -> Result<Vec<Binding<'a>>, Error> {
    let mut variables: Vec<_> = variables
        .into_iter()
        .map(|(name, shape)| (name, shape, None))
        .collect();
    let mut indices = BTreeMap::new();
    for (index, &(name, _, _)) in variables.iter().enumerate() {
        if indices.insert(name, index).is_some() {
            return Err(Error::DuplicateDeclaration(name.into()));
        }
    }
    let mut headers = BTreeSet::new();
    let mut claimed = BTreeSet::new();
    for mut binding in bindings {
        let variable = binding.variable;
        let Some(&index) = indices.get(variable) else {
            return Err(Error::UnknownVariable(variable.into()));
        };
        let (_, shape, slot) = &mut variables[index];
        if slot.is_some() {
            return Err(Error::DuplicateVariable(variable.into()));
        }
        if binding.source == Source::BodyRoot {
            binding.name = "";
        } else if binding.name.is_empty() {
            return Err(Error::EmptyName(variable.into()));
        }
        if !shape.accepts(binding.source) {
            return Err(Error::InvalidType(index, binding.source));
        }
        if binding.source == Source::Header {
            let name = crate::headers::binding_name(binding.name).map_err(Error::Contract)?;
            if !headers.insert(name.as_str().to_owned()) {
                return Err(Error::DuplicateName("header", binding.name.into()));
            }
        } else {
            // Header names are case-insensitive and independent of URL placeholders.
            claimed.insert(binding.name);
        }
        *slot = Some(binding);
    }

    // Only infer a path after collecting the case-sensitive external names.
    let mut resolved = Vec::with_capacity(variables.len());
    for (index, (variable, shape, explicit)) in variables.into_iter().enumerate() {
        if let Some(binding) = explicit {
            resolved.push(binding);
            continue;
        }
        let source = if placeholders.contains(variable) && !claimed.contains(variable) {
            Source::Path
        } else {
            Source::Body
        };
        if !shape.accepts(source) {
            return Err(Error::InvalidType(index, source));
        }
        resolved.push(Binding {
            variable,
            name: variable,
            source,
        });
    }

    validate_body_bindings(resolved.iter().map(|b| b.source)).map_err(Error::Contract)?;
    let mut external = BTreeSet::new();
    for binding in &resolved {
        let location = binding.source.location();
        if !external.insert((location, binding.name)) {
            return Err(Error::DuplicateName(location, binding.name.into()));
        }
    }
    let paths = resolved
        .iter()
        .filter(|b| b.source == Source::Path)
        .map(|b| b.name);
    validate_path_bindings(placeholders, paths).map_err(Error::Contract)?;
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::placeholders;

    #[test]
    fn duplicate_declarations_cannot_split_a_variable_across_sources() {
        let variables = [("id", Shape::Object), ("id", Shape::Leaf)];
        let query = Binding {
            variable: "id",
            name: "key",
            source: Source::Query,
        };
        assert!(matches!(
            resolve(&BTreeSet::new(), variables, [query]),
            Err(Error::DuplicateDeclaration(name)) if name == "id"
        ));
    }

    #[test]
    fn missing_path_binding_retains_the_contract_error() {
        let path = placeholders("/items/{id}").unwrap();
        let error = resolve(&path, [], []).unwrap_err();
        assert_eq!(error.to_string(), "Invalid HTTP input bindings");
        let cause = std::error::Error::source(&error).unwrap();
        assert!(cause.is::<crate::Error>());
        assert!(cause.to_string().contains("id"));
    }

    #[test]
    fn inferred_paths_use_the_same_type_rules_as_explicit_paths() {
        let path = placeholders("/items/{id}").unwrap();
        let id = Binding {
            variable: "id",
            name: "id",
            source: Source::Path,
        };
        for shape in [
            Shape::Leaf,
            Shape::NullableLeaf,
            Shape::LeafList,
            Shape::OtherList,
            Shape::Object,
        ] {
            for bindings in [&[][..], &[id][..]] {
                let result = resolve(&path, [("id", shape)], bindings.iter().copied());
                assert_eq!(result.is_ok(), shape == Shape::Leaf, "{shape:?}");
            }
        }
    }

    #[test]
    fn root_has_no_external_name_and_keeps_declaration_order() {
        let path = placeholders("/items/{id}").unwrap();
        let bindings = [
            Binding {
                variable: "input",
                name: "id",
                source: Source::BodyRoot,
            },
            Binding {
                variable: "tags",
                name: "tag",
                source: Source::Query,
            },
        ];
        let resolved = resolve(
            &path,
            [
                ("tags", Shape::LeafList),
                ("id", Shape::Leaf),
                ("input", Shape::Object),
            ],
            bindings,
        )
        .unwrap();
        assert_eq!(
            resolved
                .iter()
                .map(|b| (b.source, b.name))
                .collect::<Vec<_>>(),
            [
                (Source::Query, "tag"),
                (Source::Path, "id"),
                (Source::BodyRoot, "")
            ]
        );
    }
}
