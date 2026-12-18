//! Optional schema-level dispatch. Concrete model types remain in generated enums.

mod emit;
mod entrypoints;
mod fields;
mod parents;
mod resolvers;
mod subscriptions;

use super::{
    BTreeSet, Ident, Schema, SchemaAnalysis, TokenStream, format_ident, quote,
    types::{members, named},
};

/// Keep disabled entry points resolvable so Rust can show the build setting.
/// The markers cannot execute queries or supply runtime schema metadata.
pub(super) fn disabled() -> TokenStream {
    quote! {
        #[doc(hidden)]
        #[allow(
            deprecated,
            reason = "Re-export disabled entry points so callers see the configuration hint."
        )]
        pub mod dynamic {
            // Deprecation notes are emitted at the use site, including imports.
            // An absent module would leave Rust with only an unresolved-name error.
            #[deprecated(note = "Runtime dispatch was not generated. Enable the `interpreter` Cargo feature, or set `.runtime_dispatch(true)` on `gqlift_build::Compiler::builder()` in build.rs and rebuild.")]
            pub struct __RuntimeDispatchDisabled;

            pub use self::__RuntimeDispatchDisabled as METADATA;
            pub use self::__RuntimeDispatchDisabled as Inputs;
            pub use self::__RuntimeDispatchDisabled as Storage;
            pub use self::__RuntimeDispatchDisabled as decode;
            pub use self::__RuntimeDispatchDisabled as execute;
            pub use self::__RuntimeDispatchDisabled as run;
            pub use self::__RuntimeDispatchDisabled as run_into;
            pub use self::__RuntimeDispatchDisabled as run_with_context;
            pub use self::__RuntimeDispatchDisabled as run_into_with_context;
            pub use self::__RuntimeDispatchDisabled as stream;
            pub use self::__RuntimeDispatchDisabled as stream_with_context;
            pub use self::__RuntimeDispatchDisabled as stream_with_options;
        }
    }
}

struct Invocation {
    async_guard: Option<Ident>,
    field: usize,
    body: TokenStream,
}

/// Resolver invocations sharing an output shape and its publication policy.
struct ResolverGroup {
    ty: TokenStream,
    check: TokenStream,
    async_resolvers: Vec<Invocation>,
    guarded_resolvers: Vec<Invocation>,
    ready_resolvers: Vec<Invocation>,
}

/// Schema inputs shared by the dispatch generators.
#[allow(
    clippy::struct_excessive_bools,
    reason = "Independent opt-in schema and execution capabilities."
)]
struct DispatchContext<'a> {
    schema: &'a Schema,
    root: &'a str,
    operation_roots: &'a BTreeSet<String>,
    names: &'a [&'a str],
    authorize_field: bool,
    authorize_operation: bool,
    emit_introspection: bool,
    introspection_visibility: bool,
    groups: &'a super::groups::Groups,
    argument_buffers: &'a super::inputs::ArgumentBuffers<'a>,
    instrumented_resolvers: &'a BTreeSet<(&'a str, &'a str)>,
    requested_lookahead: &'a BTreeSet<(&'a str, &'a str)>,
    guards: &'a super::guards::Generator,
    event_parents: &'a BTreeSet<String>,
    subscription_root: Option<(&'a str, usize)>,
    subscription_fields: &'a [(&'a str, super::Node<apollo_compiler::ast::FieldDefinition>)],
    has_custom_arguments: bool,
    operation_directives: bool,
    operation_context: bool,
}

struct ArgumentGroup {
    variant: Ident,
    values: TokenStream,
    fields: Vec<usize>,
}

/// Shared field-index space populated sequentially by `fields` and `subscriptions`.
///
/// Every entry is registered through [`Self::push`], which hands out the next
/// field index and updates `metadata`, argument dispatch (`no_arguments` or
/// `arguments`), and `guard_fields` together.
#[derive(Default)]
struct FieldTable {
    metadata: Vec<TokenStream>,
    guard_fields: Vec<TokenStream>,
    // Keyed by the fully qualified path to the shared buffer.
    arguments: std::collections::BTreeMap<String, ArgumentGroup>,
    no_arguments: Vec<usize>,
}

struct FieldEntry {
    index: usize,
    argument_variant: Option<Ident>,
}

impl FieldTable {
    fn push(
        &mut self,
        metadata: TokenStream,
        argument_values: Option<&TokenStream>,
        guard_field: Option<TokenStream>,
    ) -> FieldEntry {
        let index = self.metadata.len();
        self.metadata.push(metadata);
        let argument_variant = if let Some(values) = argument_values {
            let group = self
                .arguments
                .entry(values.to_string())
                .or_insert_with(|| ArgumentGroup {
                    variant: format_ident!("Field_{index}"),
                    values: values.clone(),
                    fields: Vec::new(),
                });
            group.fields.push(index);
            Some(group.variant.clone())
        } else {
            self.no_arguments.push(index);
            None
        };
        if let Some(guard) = guard_field {
            self.guard_fields.push(guard);
        }
        FieldEntry {
            index,
            argument_variant,
        }
    }
}

/// Generated column enum variants and their `complete`/`write` match arms.
#[derive(Default)]
struct ColumnCode {
    variants: Vec<TokenStream>,
    is_clean: Vec<TokenStream>,
    complete: Vec<TokenStream>,
    write: Vec<TokenStream>,
}

/// Generated dispatch pieces assembled by [`emit::generate`].
struct DispatchParts {
    field_table: FieldTable,
    parents: parents::Generated,
    fields: fields::Generated,
    subscriptions: subscriptions::Generated,
    resolvers: resolvers::Generated,
}

pub(super) fn generate(
    analysis: &SchemaAnalysis<'_>,
    guards: &super::guards::Generator,
) -> TokenStream {
    let schema = analysis.schema;
    let authorize_field = analysis.options.authorize_field;
    let emit_introspection = analysis.emit_introspection;
    let names = analysis
        .reachable
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let subscription_root = schema.schema_definition.subscription.as_ref().map(|root| {
        let owner = root.as_str();
        let id = names
            .iter()
            .position(|&name| name == owner)
            .expect("subscription root is reachable");
        (owner, id)
    });
    let subscription_fields = subscription_root.map_or_default(|(owner, _)| {
        super::object_fields(schema, owner, false)
            .into_iter()
            .collect::<Vec<_>>()
    });
    // Only source output models are shared. Descendant resolvers publish owned
    // models, so even their reachable types need no Shared parent representation.
    let mut event_parents = BTreeSet::new();
    for (_, field) in &subscription_fields {
        let name = named(&field.ty);
        if !super::types::is_leaf(schema, name) {
            event_parents.insert(name.to_owned());
            event_parents.extend(members(schema, name));
        }
    }
    let cx = DispatchContext {
        schema,
        root: analysis.root,
        operation_roots: &analysis.operation_roots,
        names: &names,
        authorize_field,
        authorize_operation: analysis.options.authorize_operation,
        emit_introspection,
        introspection_visibility: analysis.options.introspection_visibility,
        groups: &analysis.groups,
        argument_buffers: &analysis.argument_buffers,
        instrumented_resolvers: &analysis.instrumented_resolvers,
        requested_lookahead: &analysis.requested_lookahead,
        guards,
        event_parents: &event_parents,
        subscription_root,
        subscription_fields: &subscription_fields,
        has_custom_arguments: analysis.has_custom_arguments,
        operation_directives: analysis.options.operation_directives,
        operation_context: analysis.options.operation_context(),
    };
    let parents = parents::generate(&cx);
    let mut field_table = FieldTable::default();
    let fields = fields::generate(&cx, &mut field_table);
    let subscriptions = subscriptions::generate(&cx, &mut field_table);
    let resolvers = resolvers::generate(&fields.resolver_groups, cx.operation_context);
    emit::generate(
        &cx,
        &DispatchParts {
            field_table,
            parents,
            fields,
            subscriptions,
            resolvers,
        },
    )
}
