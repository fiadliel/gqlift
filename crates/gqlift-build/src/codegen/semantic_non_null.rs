//! Validation and type-narrowing helpers for `@semanticNonNull`.
//!
//! Recognizes the standard GraphQL Semantic Nullability directive:
//! `directive @semanticNonNull(levels: [Int] = [0]) on FIELD_DEFINITION`
//!
//! Semantically non-null positions keep nullable GraphQL wire semantics (errors
//! are caught at the boundary and turned into `null` without bubbling up), while
//! narrowing generated Rust resolver return types and `OpenAPI` / contract wire
//! types to non-null.

use std::collections::BTreeSet;

use apollo_compiler::{
    Schema,
    ast::{DirectiveLocation, FieldDefinition, Type, Value},
    schema::ExtendedType,
};

use super::{
    Error,
    types::{Nullability, OutputType, builtin},
};
use crate::SemanticNonNullReason;

pub(super) const DIRECTIVE_NAME: &str = "semanticNonNull";

fn reject(target: impl Into<String>, reason: SemanticNonNullReason) -> Error {
    crate::CodegenError::SemanticNonNull {
        target: target.into(),
        reason,
    }
    .into()
}

fn list_depth(ty: &Type) -> usize {
    match ty {
        Type::Named(_) | Type::NonNullNamed(_) => 0,
        Type::List(inner) | Type::NonNullList(inner) => 1 + list_depth(inner),
    }
}

fn is_nullable_at(ty: &Type, depth: usize) -> bool {
    match (ty, depth) {
        (Type::Named(_) | Type::List(_), 0) => true,
        (Type::List(inner) | Type::NonNullList(inner), d) if d > 0 => is_nullable_at(inner, d - 1),
        _ => false,
    }
}

fn validate_definition(schema: &Schema) -> Result<bool, Error> {
    let Some(definition) = schema.directive_definitions.get(DIRECTIVE_NAME) else {
        return Ok(false);
    };
    let target = "@semanticNonNull";
    if definition.repeatable {
        return Err(reject(target, SemanticNonNullReason::Repeatable));
    }
    if definition.locations.len() != 1
        || !definition
            .locations
            .contains(&DirectiveLocation::FieldDefinition)
    {
        return Err(reject(target, SemanticNonNullReason::InvalidLocations));
    }
    let [argument] = definition.arguments.as_slice() else {
        return Err(reject(target, SemanticNonNullReason::InvalidSignature));
    };
    if argument.name != "levels" {
        return Err(reject(target, SemanticNonNullReason::InvalidSignature));
    }
    let valid_type = matches!(
        argument.ty.as_ref(),
        Type::List(inner) if matches!(inner.as_ref(), Type::Named(name) | Type::NonNullNamed(name) if name == "Int")
    );
    let valid_default = matches!(
        argument.default_value.as_deref(),
        Some(Value::List(items))
            if matches!(
                items.as_slice(),
                [item] if matches!(item.as_ref(), Value::Int(int) if int.try_to_i32() == Ok(0))
            )
    );
    if !valid_type || !valid_default {
        return Err(reject(target, SemanticNonNullReason::InvalidSignature));
    }
    Ok(true)
}

fn parse_levels(
    schema: &Schema,
    field: &FieldDefinition,
    coordinate: impl Fn() -> String,
) -> Result<BTreeSet<usize>, Error> {
    let Some(directive) = field.directives.get(DIRECTIVE_NAME) else {
        return Ok(BTreeSet::new());
    };
    let value = directive
        .argument_by_name("levels", schema)
        .map_err(|_| reject(coordinate(), SemanticNonNullReason::InvalidLevels))?;
    let items = match value.as_ref() {
        Value::List(items) => items.as_slice(),
        Value::Int(_) => std::slice::from_ref(value),
        _ => return Err(reject(coordinate(), SemanticNonNullReason::InvalidLevels)),
    };
    if items.is_empty() {
        return Err(reject(coordinate(), SemanticNonNullReason::EmptyLevels));
    }
    let max_depth = list_depth(&field.ty);
    let mut result = BTreeSet::new();
    for item in items {
        let Value::Int(int) = item.as_ref() else {
            return Err(reject(coordinate(), SemanticNonNullReason::InvalidLevels));
        };
        let raw = int.try_to_i32().map_err(|_| {
            reject(
                coordinate(),
                SemanticNonNullReason::InvalidLevel {
                    level: int.as_str().to_owned(),
                },
            )
        })?;
        if raw < 0 {
            return Err(reject(
                coordinate(),
                SemanticNonNullReason::InvalidLevel {
                    level: raw.to_string(),
                },
            ));
        }
        let level = usize::try_from(raw).expect("non-negative i32 fits in usize");
        if level > max_depth {
            return Err(reject(
                coordinate(),
                SemanticNonNullReason::LevelOutOfBounds {
                    level,
                    max_depth,
                    ty: field.ty.to_string(),
                },
            ));
        }
        if !is_nullable_at(&field.ty, level) {
            return Err(reject(
                coordinate(),
                SemanticNonNullReason::AlreadyNonNull {
                    level,
                    ty: field.ty.to_string(),
                },
            ));
        }
        if !result.insert(level) {
            return Err(reject(
                coordinate(),
                SemanticNonNullReason::DuplicateLevel { level },
            ));
        }
    }
    Ok(result)
}

/// Validate `@semanticNonNull` definition, field applications, and interface covariance.
pub(super) fn validate(schema: &Schema) -> Result<(), Error> {
    if !validate_definition(schema)? {
        return Ok(());
    }
    for (type_name, definition) in &schema.types {
        if builtin(type_name) {
            continue;
        }
        let fields = match definition {
            ExtendedType::Object(object) => &object.fields,
            ExtendedType::Interface(interface) => &interface.fields,
            _ => continue,
        };
        for (field_name, field) in fields {
            parse_levels(schema, field, || format!("{type_name}.{field_name}"))?;
        }
    }
    // Validate interface covariance: if an interface field is semantically non-null
    // at level `k`, any implementing object or interface field must be strictly
    // non-null (`!`) or semantically non-null at level `k`.
    for (type_name, definition) in &schema.types {
        if builtin(type_name) {
            continue;
        }
        let (fields, implements) = match definition {
            ExtendedType::Object(object) => (&object.fields, &object.implements_interfaces),
            ExtendedType::Interface(interface) => {
                (&interface.fields, &interface.implements_interfaces)
            }
            _ => continue,
        };
        for interface_name in implements {
            let Some(parent) = schema
                .types
                .get(interface_name.as_str())
                .and_then(ExtendedType::as_interface)
            else {
                continue;
            };
            for (field_name, parent_field) in &parent.fields {
                let parent_levels = levels(schema, parent_field);
                if parent_levels.is_empty() {
                    continue;
                }
                let Some(impl_field) = fields.get(field_name) else {
                    continue;
                };
                let impl_levels = levels(schema, impl_field);
                for level in parent_levels {
                    if is_nullable_at(&impl_field.ty, level) && !impl_levels.contains(&level) {
                        return Err(reject(
                            format!("{type_name}.{field_name}"),
                            SemanticNonNullReason::InterfaceCovariance {
                                interface: interface_name.to_string(),
                                field: field_name.to_string(),
                                level,
                            },
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Semantically non-null depths for a validated field definition.
fn levels(schema: &Schema, field: &FieldDefinition) -> BTreeSet<usize> {
    parse_levels(schema, field, || field.name.to_string())
        .expect("@semanticNonNull must be validated before lowering")
}

fn lower_type(ty: &Type, levels: &BTreeSet<usize>, depth: usize) -> OutputType {
    let nullability = |nullable: bool| {
        if !nullable {
            Nullability::Strict
        } else if levels.contains(&depth) {
            Nullability::Semantic
        } else {
            Nullability::Nullable
        }
    };
    match ty {
        Type::Named(name) => OutputType::Named {
            name: name.clone(),
            nullability: nullability(true),
        },
        Type::NonNullNamed(name) => OutputType::Named {
            name: name.clone(),
            nullability: nullability(false),
        },
        Type::List(inner) => OutputType::List {
            inner: Box::new(lower_type(inner, levels, depth + 1)),
            nullability: nullability(true),
        },
        Type::NonNullList(inner) => OutputType::List {
            inner: Box::new(lower_type(inner, levels, depth + 1)),
            nullability: nullability(false),
        },
    }
}

/// Lower a validated field definition into an [`OutputType`] with per-level [`Nullability`].
pub(super) fn lower(schema: &Schema, field: &FieldDefinition) -> OutputType {
    let levels = levels(schema, field);
    lower_type(&field.ty, &levels, 0)
}

#[cfg(test)]
mod tests {
    use crate::{CodegenError, Error, SemanticNonNullReason};

    const DIRECTIVE: &str = "directive @semanticNonNull(levels: [Int] = [0]) on FIELD_DEFINITION";

    fn check(schema: &str) -> Result<String, Error> {
        crate::generate(schema, "query Q { value }")
    }

    #[test]
    fn accepts_valid_directive_signatures_and_levels() {
        for level in [0, 1] {
            check(&format!(
                "{DIRECTIVE} type Query {{ value: [String] @semanticNonNull(levels: {level}) }}"
            ))
            .unwrap();
        }
        check(&format!(
            "{DIRECTIVE}
            interface Node {{ id: ID @semanticNonNull items: [String] @semanticNonNull(levels: [0, 1]) }}
            type Item implements Node {{ id: ID! items: [String] @semanticNonNull(levels: [0, 1]) }}
            type Query {{ value: String @semanticNonNull items: [[String]] @semanticNonNull(levels: [0, 2]) item: Item @semanticNonNull }}"
        ))
        .unwrap();

        // Non-null element list type `[Int!] = [0]` is also accepted.
        check(
            "directive @semanticNonNull(levels: [Int!] = [0]) on FIELD_DEFINITION
             type Query { value: String @semanticNonNull }",
        )
        .unwrap();
    }

    #[test]
    fn rejects_invalid_directive_definitions() {
        let cases = [
            (
                "directive @semanticNonNull(levels: [Int] = [0]) repeatable on FIELD_DEFINITION type Query { value: String }",
                SemanticNonNullReason::Repeatable,
            ),
            (
                "directive @semanticNonNull(levels: [Int] = [0]) on FIELD_DEFINITION | OBJECT type Query { value: String }",
                SemanticNonNullReason::InvalidLocations,
            ),
            (
                "directive @semanticNonNull on FIELD_DEFINITION type Query { value: String }",
                SemanticNonNullReason::InvalidSignature,
            ),
            (
                "directive @semanticNonNull(depth: [Int] = [0]) on FIELD_DEFINITION type Query { value: String }",
                SemanticNonNullReason::InvalidSignature,
            ),
            (
                "directive @semanticNonNull(levels: [String] = [\"0\"]) on FIELD_DEFINITION type Query { value: String }",
                SemanticNonNullReason::InvalidSignature,
            ),
            (
                "directive @semanticNonNull(levels: [Int]) on FIELD_DEFINITION type Query { value: String }",
                SemanticNonNullReason::InvalidSignature,
            ),
            (
                "directive @semanticNonNull(levels: [Int] = [1]) on FIELD_DEFINITION type Query { value: String }",
                SemanticNonNullReason::InvalidSignature,
            ),
        ];
        for (schema, expected) in cases {
            let error = check(schema).unwrap_err();
            std::assert_matches!(
                error,
                Error::Codegen {
                    source: CodegenError::SemanticNonNull { target, reason }
                } if target == "@semanticNonNull" && reason == expected,
                "{schema}: {error:?}"
            );
        }
    }

    #[test]
    fn rejects_invalid_levels_and_non_null_targets() {
        let cases = [
            (
                format!(
                    "{DIRECTIVE} type Query {{ value: String @semanticNonNull(levels: null) }}"
                ),
                SemanticNonNullReason::InvalidLevels,
            ),
            (
                format!(
                    "{DIRECTIVE} type Query {{ value: String @semanticNonNull(levels: [null]) }}"
                ),
                SemanticNonNullReason::InvalidLevels,
            ),
            (
                format!("{DIRECTIVE} type Query {{ value: String @semanticNonNull(levels: []) }}"),
                SemanticNonNullReason::EmptyLevels,
            ),
            (
                format!(
                    "{DIRECTIVE} type Query {{ value: String @semanticNonNull(levels: [-1]) }}"
                ),
                SemanticNonNullReason::InvalidLevel { level: "-1".into() },
            ),
            (
                format!("{DIRECTIVE} type Query {{ value: String @semanticNonNull(levels: [1]) }}"),
                SemanticNonNullReason::LevelOutOfBounds {
                    level: 1,
                    max_depth: 0,
                    ty: "String".into(),
                },
            ),
            (
                format!("{DIRECTIVE} type Query {{ value: String! @semanticNonNull }}"),
                SemanticNonNullReason::AlreadyNonNull {
                    level: 0,
                    ty: "String!".into(),
                },
            ),
            (
                format!(
                    "{DIRECTIVE} type Query {{ value: [String!] @semanticNonNull(levels: [0, 1]) }}"
                ),
                SemanticNonNullReason::AlreadyNonNull {
                    level: 1,
                    ty: "[String!]".into(),
                },
            ),
            (
                format!(
                    "{DIRECTIVE} type Query {{ value: [String] @semanticNonNull(levels: [0, 0]) }}"
                ),
                SemanticNonNullReason::DuplicateLevel { level: 0 },
            ),
        ];
        for (schema, expected) in cases {
            let error = check(&schema).unwrap_err();
            std::assert_matches!(
                error,
                Error::Codegen {
                    source: CodegenError::SemanticNonNull { target, reason }
                } if target == "Query.value" && reason == expected,
                "{schema}: {error:?}"
            );
        }
    }

    #[test]
    fn enforces_interface_covariance() {
        let error = check(&format!(
            "{DIRECTIVE}
            interface Node {{ name: String @semanticNonNull(levels: 0) }}
            type Item implements Node {{ name: String }}
            type Query {{ value: String item: Item }}"
        ))
        .unwrap_err();
        std::assert_matches!(
            error,
            Error::Codegen {
                source: CodegenError::SemanticNonNull {
                    target,
                    reason: SemanticNonNullReason::InterfaceCovariance {
                        interface,
                        field,
                        level: 0,
                    }
                }
            } if target == "Item.name" && interface == "Node" && field == "name"
        );
    }
}
