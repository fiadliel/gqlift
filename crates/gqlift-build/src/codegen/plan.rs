//! Lower registered operations before emitting resolver helpers and execution.

use apollo_compiler::{ast::OperationType, executable::Operation as Definition};

use super::{
    Error, ExecutableDocument, Field, Resolution, SchemaAnalysis, directives, guards, selection,
    types, unsupported,
};

/// Root ordering and event injection are independent of the field-task layout.
pub(super) enum Roots {
    SingleResponse {
        kind: SingleResponse,
        indices: Vec<usize>,
    },
    Subscription {
        source: usize,
    },
}

#[derive(Clone, Copy)]
pub(super) enum SingleResponse {
    Query,
    Mutation,
}

impl Roots {
    pub(super) fn indices(&self) -> &[usize] {
        match self {
            Self::SingleResponse { indices, .. } => indices,
            Self::Subscription { source } => std::slice::from_ref(source),
        }
    }

    pub(super) fn serial(&self) -> bool {
        matches!(
            self,
            Self::SingleResponse {
                kind: SingleResponse::Mutation,
                ..
            }
        )
    }

    pub(super) fn event(&self) -> Option<usize> {
        match self {
            Self::Subscription { source } => Some(*source),
            Self::SingleResponse { .. } => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Layout {
    Nested,
    Flat,
}

impl Layout {
    // These thresholds choose a representation, not an accepted-query limit.
    fn choose(fields: &[Field]) -> Self {
        let mut depths = vec![0; fields.len()];
        for field in fields {
            depths[field.index] = field
                .parent
                .as_ref()
                .map_or(1, |parent| depths[parent.index()] + 1);
            // Introspection reaches rustc's type-query depth sooner. Ten keeps
            // its fixture within the default 2 MiB test-thread stack.
            let limit = if types::builtin(&field.owner) { 10 } else { 16 };
            if depths[field.index] > limit || field.children().len() > 32 {
                return Self::Flat;
            }
        }
        Self::Nested
    }
}

pub(super) struct Operation<'a> {
    pub definition: &'a Definition,
    pub roots: Roots,
    pub fields: Vec<Field>,
    pub layout: Layout,
    pub conditional: bool,
}

pub(super) fn prepare<'a>(
    analysis: &SchemaAnalysis<'_>,
    document: &'a ExecutableDocument,
    guards: &mut guards::Generator,
    directives: &mut directives::Generator,
) -> Result<Vec<Operation<'a>>, Error> {
    let schema = analysis.schema;
    let query_root = analysis.root;
    let mut context = selection::Context {
        executable_directives: analysis.options.operation_directives,
        track_occurrences: analysis.options.operation_context(),
        syntax: std::collections::HashMap::new(),
        reachable: &analysis.reachable,
        groups: &analysis.groups,
        instrumented: &analysis.instrumented_resolvers,
        lookahead: &analysis.requested_lookahead,
    };
    document
        .operations
        .iter()
        .map(|operation| {
            if operation.name.is_none() {
                return Err(unsupported("anonymous_operation"));
            }
            if !analysis.options.operation_directives && !operation.directives.is_empty() {
                return Err(unsupported("operation_directives_disabled"));
            }
            if !analysis.options.operation_directives
                && operation.variables.iter().any(|v| !v.directives.is_empty())
            {
                return Err(unsupported("variable_directives"));
            }
            let operation_root = match operation.operation_type {
                OperationType::Query => query_root,
                OperationType::Mutation => schema
                    .schema_definition
                    .mutation
                    .as_ref()
                    .expect("validated mutation root")
                    .as_str(),
                OperationType::Subscription => schema
                    .schema_definition
                    .subscription
                    .as_ref()
                    .expect("validated subscription root")
                    .as_str(),
            };
            let mut fields = Vec::new();
            let roots = selection::collect(
                schema,
                document,
                &[gqlift_frontend::collect::ConditionalSet::root(
                    &operation.selection_set,
                )],
                &[operation_root.to_owned()],
                None,
                &mut fields,
                &mut context,
            )?;
            let roots = match operation.operation_type {
                OperationType::Query => Roots::SingleResponse {
                    kind: SingleResponse::Query,
                    indices: roots,
                },
                OperationType::Mutation => Roots::SingleResponse {
                    kind: SingleResponse::Mutation,
                    indices: roots,
                },
                OperationType::Subscription => {
                    let [source] = roots.as_slice() else {
                        return Err(unsupported("subscription_root_count"));
                    };
                    fields[*source].resolution = Resolution::SubscriptionEvent;
                    Roots::Subscription { source: *source }
                }
            };
            let conditional = fields.iter().any(|field| {
                field
                    .occurrences
                    .iter()
                    .any(|occurrence| !occurrence.guard.tests.is_empty())
            });
            let layout = Layout::choose(&fields);
            for field in &mut fields {
                field.conditional = conditional;
                field.authorization = guards::Authorization::new(
                    guards.register(schema, &field.owner, &field.name, directives),
                    layout,
                );
            }
            Ok(Operation {
                definition: operation,
                roots,
                fields,
                layout,
                conditional,
            })
        })
        .collect()
}
