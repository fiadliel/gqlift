//! Validate schema-level policies and compute the shared schema fingerprint.

use super::{
    BTreeSet, Error, ExecutableDocument, ModulePaths, Options, Schema, abstract_type, builtin,
    directives, groups, inputs, is_leaf, members, named, scalars, types, unsupported,
};

/// Validated schema reachability and field-level policies shared across emission stages.
pub(super) struct SchemaAnalysis<'a> {
    pub(super) paths: &'a ModulePaths,
    pub(super) schema: &'a Schema,
    pub(super) root: &'a str,
    pub(super) options: Options<'a>,
    pub(super) scalar_bindings: Vec<scalars::Binding<'a>>,
    pub(super) groups: groups::Groups,
    pub(super) argument_buffers: inputs::ArgumentBuffers<'a>,
    pub(super) operation_roots: BTreeSet<String>,
    pub(super) reachable: BTreeSet<String>,
    /// Derived from `options.introspection` and whether runtime dispatch
    /// or any registered operation uses introspection.
    pub(super) emit_introspection: bool,
    /// Emit codec-based reborrowing for invariant custom scalar values in
    /// operation directives, or in field arguments retained by subscriptions.
    pub(super) has_custom_arguments: bool,
    pub(super) instrumented_resolvers: BTreeSet<(&'a str, &'a str)>,
    pub(super) requested_lookahead: BTreeSet<(&'a str, &'a str)>,
}

impl<'a> SchemaAnalysis<'a> {
    pub(super) fn analyze(
        schema: &'a Schema,
        document: &ExecutableDocument,
        paths: &'a ModulePaths,
        options: Options<'a>,
    ) -> Result<Self, Error> {
        let root = schema
            .schema_definition
            .query
            .as_ref()
            .ok_or_else(|| unsupported("missing_query_root"))?
            .as_str();
        super::semantic_non_null::validate(schema)?;
        crate::endpoints::validate(schema, document, options.endpoints)?;
        let scalar_bindings = scalars::validate_bindings(schema, options.scalars)?;
        for name in options.contract_operations {
            if document.operations.get(Some(name)).is_err() {
                return Err(crate::ConfigError::MissingOperation { name: name.clone() }.into());
            }
        }
        let operation_roots = schema
            .schema_definition
            .query
            .iter()
            .chain(schema.schema_definition.mutation.iter())
            .chain(schema.schema_definition.subscription.iter())
            .map(ToString::to_string)
            .collect::<BTreeSet<_>>();
        let registered_introspection = document
            .operations
            .iter()
            .any(|operation| gqlift_frontend::uses_introspection(document, operation));
        if options.introspection_visibility && !options.introspection {
            return Err(unsupported(
                "introspection_visibility_requires_introspection",
            ));
        }
        if registered_introspection && !options.introspection {
            return Err(unsupported("introspection_disabled"));
        }
        let emit_introspection =
            options.introspection && (options.runtime_dispatch || registered_introspection);
        let reachable = collect_reachable(schema, &operation_roots, emit_introspection)?;
        if paths.schema_module.is_none() {
            scalars::validate_usage(schema, document, &reachable, &scalar_bindings)?;
        }
        let instrumented_resolvers = options
            .instrumented_resolvers
            .iter()
            .map(|coordinate| {
                validate_coordinate(schema, &reachable, coordinate, false).map_err(|reason| {
                    Error::from(crate::ConfigError::Instrumentation {
                        coordinate: coordinate.clone(),
                        reason,
                    })
                })
            })
            .collect::<Result<BTreeSet<_>, _>>()?;
        let requested_lookahead = options
            .lookahead_fields
            .iter()
            .map(|coordinate| {
                validate_coordinate(schema, &reachable, coordinate, true).map_err(|reason| {
                    Error::from(crate::ConfigError::Lookahead {
                        coordinate: coordinate.clone(),
                        reason,
                    })
                })
            })
            .collect::<Result<BTreeSet<_>, _>>()?;
        let has_custom_arguments = (options.operation_directives
            && directives::has_custom_operation_arguments(schema))
            || (schema.schema_definition.subscription.is_some()
                && reachable.iter().any(|owner| {
                    schema.types[owner.as_str()]
                        .as_object()
                        .is_some_and(|object| {
                            object.fields.values().any(|field| {
                                field
                                    .arguments
                                    .iter()
                                    .any(|argument| inputs::has_custom(schema, &argument.ty))
                            })
                        })
                }));
        Ok(Self {
            schema,
            root,
            paths,
            options,
            scalar_bindings,
            groups: groups::Groups::new(schema, &operation_roots, options.schema_groups)?,
            argument_buffers: inputs::ArgumentBuffers::new(schema, &reachable),
            operation_roots,
            reachable,
            emit_introspection,
            has_custom_arguments,
            instrumented_resolvers,
            requested_lookahead,
        })
    }
}

fn collect_reachable(
    schema: &Schema,
    operation_roots: &BTreeSet<String>,
    introspection: bool,
) -> Result<BTreeSet<String>, Error> {
    let mut reachable = BTreeSet::new();
    let mut pending = operation_roots.iter().cloned().collect::<Vec<_>>();
    if introspection {
        pending.extend(["__Schema".to_owned(), "__Type".to_owned()]);
    }
    while let Some(owner) = pending.pop() {
        if !reachable.insert(owner.clone()) {
            continue;
        }
        if abstract_type(schema, &owner) {
            let concrete = members(schema, &owner);
            if concrete
                .iter()
                .any(|name| types::non_query_root(schema, name))
            {
                return Err(unsupported("non_query_root_output"));
            }
            pending.extend(concrete);
            continue;
        }
        let object = schema.types[owner.as_str()]
            .as_object()
            .ok_or_else(|| unsupported(format!("output_type:{owner}")))?;
        for field in object.fields.values() {
            let leaf = named(&field.ty);
            if is_leaf(schema, leaf) {
                continue;
            }
            if types::non_query_root(schema, leaf) {
                return Err(unsupported("non_query_root_output"));
            }
            pending.push(leaf.to_owned());
        }
    }
    Ok(reachable)
}

fn validate_coordinate<'a>(
    schema: &Schema,
    reachable: &BTreeSet<String>,
    coordinate: &'a str,
    require_composite: bool,
) -> Result<(&'a str, &'a str), crate::CoordinateReason> {
    use crate::CoordinateReason;

    let (owner, name) = coordinate
        .split_once('.')
        .ok_or(CoordinateReason::Malformed)?;
    if builtin(owner) || builtin(name) {
        return Err(CoordinateReason::Introspection);
    }
    if types::subscription_root(schema, owner) {
        return Err(CoordinateReason::SubscriptionSource);
    }
    if !reachable.contains(owner) {
        return Err(CoordinateReason::UnknownType);
    }
    let object = schema
        .types
        .get(owner)
        .and_then(|ty| ty.as_object())
        .ok_or(CoordinateReason::NotObjectType)?;
    let field = object
        .fields
        .get(name)
        .ok_or(CoordinateReason::UnknownField)?;
    if require_composite {
        let output = types::named(&field.ty);
        if schema.types[output].as_object().is_none() && !types::abstract_type(schema, output) {
            return Err(CoordinateReason::LeafOutput);
        }
    }
    Ok((owner, name))
}

pub(super) fn schema_fingerprint(analysis: &SchemaAnalysis<'_>) -> String {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    let sdl = analysis.schema.to_string();
    hasher.update((sdl.len() as u64).to_le_bytes());
    hasher.update(sdl.as_bytes());
    hasher.update([
        u8::from(analysis.options.authorize_field),
        u8::from(analysis.options.operation_directives),
        u8::from(analysis.options.introspection),
    ]);
    if analysis.options.introspection_visibility {
        hasher.update(b"introspection_visibility");
    }
    hasher.update((analysis.requested_lookahead.len() as u64).to_le_bytes());
    for (owner, field) in &analysis.requested_lookahead {
        hasher.update((owner.len() as u64).to_le_bytes());
        hasher.update(owner.as_bytes());
        hasher.update((field.len() as u64).to_le_bytes());
        hasher.update(field.as_bytes());
    }
    analysis.groups.fingerprint(&mut hasher);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}
