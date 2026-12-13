//! Schema contracts, input bindings, metadata, and operation code generation.
//! Execution and shape policies live in the runtime.

mod columns;
mod contextual;
mod contracts;
mod directives;
mod dispatch;
mod enums;
mod flat;
mod groups;
mod guards;
mod helpers;
mod input_objects;
mod inputs;
mod introspection;
mod invocation;
mod leaf;
mod mutations;
mod names;
mod native;
mod objects;
mod operation;
mod operations;
mod output;
mod plan;
mod registry;
mod resolution;
mod response;
mod scalars;
mod selection;
mod semantic_non_null;
mod snapshot;
mod subscriptions;
mod subtrees;
mod types;
use std::collections::{BTreeMap, BTreeSet};

use apollo_compiler::{ExecutableDocument, Node, Schema, ast::Type};
pub(crate) use names::is_rust_identifier;
use names::{method, model, object_trait};
use output::{Output, ParentCardinality};
use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};
use resolution::{FieldResolver, Resolution};
use selection::{CompositeSelection, Parent, Selection};
use snafu::ResultExt;
use types::{abstract_type, builtin, is_leaf, members, model_type, named};
pub(crate) use types::{output_allows_null, required_output_name};

use crate::{Error, GeneratedSyntaxSnafu, unsupported};

fn object_fields<'a>(
    schema: &'a Schema,
    owner: &'a str,
    introspection: bool,
) -> Vec<(&'a str, Node<apollo_compiler::ast::FieldDefinition>)> {
    let mut fields = schema.types[owner]
        .as_object()
        .unwrap()
        .fields
        .iter()
        .map(|(name, field)| (name.as_str(), field.clone()))
        .collect::<Vec<_>>();
    if introspection
        && schema
            .schema_definition
            .query
            .as_ref()
            .is_some_and(|query| query.as_str() == owner)
    {
        for name in ["__schema", "__type"] {
            fields.push((name, schema.type_field(owner, name).unwrap().clone()));
        }
    }
    fields
}
fn parent_column(index: usize, output: output::Object<'_>, owner: usize) -> Ident {
    if output.composite().is_abstract() {
        format_ident!("parents_{index}_{owner}")
    } else {
        parents(index)
    }
}

fn column(index: usize) -> Ident {
    format_ident!("column_{index}")
}
fn models(index: usize) -> Ident {
    format_ident!("models_{index}")
}
fn parents(index: usize) -> Ident {
    format_ident!("parents_{index}")
}

struct Field {
    authorization: guards::Authorization,
    index: usize,
    parent: Option<Parent>,
    owner: String,
    group: Option<String>,
    owner_type: usize,
    key: String,
    name: String,
    selection: Selection,
    fragments: BTreeMap<String, String>,
    conditional: bool,
    resolution: Resolution,
    occurrences: Vec<gqlift_frontend::collect::Occurrence>,
    argument_values: Vec<Node<apollo_compiler::ast::Argument>>,
    argument_definitions: Vec<Node<apollo_compiler::ast::InputValueDefinition>>,
}

impl Field {
    fn output(&self) -> Output<'_> {
        self.selection.output()
    }

    fn children(&self) -> &[usize] {
        self.selection.children()
    }

    fn composite(&self) -> Option<&CompositeSelection> {
        self.selection.composite()
    }

    fn model_type(&self, schema: &Schema, name: &str) -> TokenStream {
        output::model_type(schema, name, self.ownership())
    }

    fn ownership(&self) -> output::Ownership {
        self.resolution.ownership()
    }

    fn shape(&self, schema: &Schema) -> TokenStream {
        let ty = self.output().ty();
        if matches!(&self.resolution, Resolution::SubscriptionEvent) {
            subscriptions::event_shape(schema, &ty)
        } else {
            types::shape(schema, &ty)
        }
    }
}

fn resolver_bounds(fields: &[Field]) -> TokenStream {
    // Introspection and __typename use built-in expressions. Subscription roots
    // still require their source resolver, even though event execution injects a value.
    let owners = fields
        .iter()
        .filter(|field| field.resolution.requires_application())
        .map(|field| (field.owner.as_str(), field.group.as_deref()))
        .collect::<BTreeSet<_>>();
    let traits = owners
        .into_iter()
        .map(|(owner, group)| groups::path(owner, group))
        .collect::<Vec<_>>();
    quote!(Schema #( + super::super::objects::#traits )*)
}

fn execution<'a>(
    schema: &Schema,
    index: usize,
    fields: &'a [Field],
    shared: &leaf::Helpers,
) -> columns::Execution<'a> {
    let field = &fields[index];
    let invocation = invocation::Builder::new(schema, field);
    let call = invocation.call(&quote!(()));
    let shape = field.shape(schema);
    if field.parent.is_none() && matches!(field.output(), Output::ScalarCell(_)) {
        return columns::Execution::nested_column(
            field,
            quote!(::gqlift::wiring::output::map(#call, ::gqlift::wiring::output::scalar_cell::<#shape>)),
        );
    }
    let resolve = if let Some(parent) = &field.parent {
        let parent_output = parent.output();
        let parents = parent_column(parent.index(), parent_output, field.owner_type);
        let parent_field = &fields[parent.index()];
        let values = parent_output.parent_values(
            schema,
            parent_field.ownership(),
            &field.owner,
            &quote!(#parents),
        );
        if let Some(call) = shared.nested_call(field, &values) {
            return columns::Execution::nested_column(field, call);
        }
        let model = model_type(schema, &field.owner, &quote!(A));
        invocation.rows(&model, &values)
    } else if matches!(field.output(), Output::SingleObject(_)) {
        quote!(::gqlift::wiring::output::map(#call, ::std::option::Option::Some))
    } else {
        quote!(::gqlift::wiring::output::one(#call))
    };
    let Some(selection) = field.composite() else {
        if matches!(field.output(), Output::ScalarCell(_)) {
            return columns::Execution::nested_column(
                field,
                quote!(::gqlift::wiring::output::map(#resolve, ::gqlift::wiring::output::scalar_cell_rows::<#shape>)),
            );
        }
        return columns::Execution::nested_column(
            field,
            quote!(::gqlift::wiring::output::map(#resolve, |values| ::gqlift::wiring::output::publish::<#shape>(values, &mut ()).into_scalar_response())),
        );
    };
    let object = selection.output();
    let store = models(index);
    let publication = if let output::Object::Single(_) = object {
        let borrows = object.composite().members().map(|(name, id)| {
            let parents = parent_column(field.index, object, id);
            let model = field.model_type(schema, name);
            let value = object.parent_borrow(schema, name, &quote!(*#store));
            quote!(let #parents: ::std::option::Option<&'a #model> = #value;)
        });
        quote!(#(#borrows)*)
    } else if object.composite().is_abstract() {
        let slices = object.composite().members().map(|(name, id)| {
            let parents = parent_column(field.index, object, id);
            let model = field.model_type(schema, name);
            let member = format_ident!("type_{id}");
            quote!(let #parents: &'a [#model] = &#store.#member;)
        });
        quote!(#(#slices)*)
    } else {
        let parents = parents(index);
        let model = field.model_type(schema, field.output().name());
        quote!(let #parents: &'a [#model] = #store;)
    };
    let children = selection
        .children()
        .iter()
        .map(|&child| execution(schema, child, fields, shared))
        .collect::<Vec<_>>();
    let children = columns::Execution::join(&children);
    let publish = object.publish(&shape, &quote!(#resolve.await), &quote!(&mut *#store));
    columns::Execution::object(field, &publish, &publication, children)
}

fn abstracts(schema: &Schema, reachable: &BTreeSet<String>) -> TokenStream {
    let mut definitions = BTreeMap::<_, Vec<_>>::new();
    let contracts = reachable.iter().filter(|name| abstract_type(schema, name)).map(|name| {
        let union = object_trait(name); let module_name = names::abstract_module(schema, name);
        let module = format_ident!("{module_name}");
        let columns = format_ident!("Columns_{name}"); let layout = format_ident!("Layout_{name}");
        let names = members(schema, name);
        let params = (0..names.len()).map(|index| format_ident!("T{index}")).collect::<Vec<_>>();
        let mut variants = Vec::new(); let mut fields = Vec::new(); let mut defaults = Vec::new(); let mut clears = Vec::new(); let mut publish = Vec::new(); let mut types = Vec::new();
        let mut clone_cases = Vec::new(); let mut debug_cases = Vec::new(); let mut object_types = Vec::new();
        for (index, name) in names.iter().enumerate() {
            let id = reachable.iter().position(|candidate| candidate == name).unwrap();
            let param = &params[index]; let field = format_ident!("type_{id}"); let variant = object_trait(name); let model = model_type(schema, name, &quote!(A));
            let docs = format!("Concrete application model for GraphQL type `{name}`.");
            variants.push(quote!(#[doc = #docs] #variant(#model),));
            let label = variant.to_string();
            if types::query_root(schema, name) {
                clone_cases.push(quote!(Self::#variant(()) => Self::#variant(()),));
            } else {
                clone_cases.push(quote!(Self::#variant(value) => Self::#variant(::std::clone::Clone::clone(value)),));
            }
            debug_cases.push(quote!(Self::#variant(value) => formatter.debug_tuple(#label).field(value).finish(),));
            fields.push(quote!(#[doc(hidden)] pub #field: ::std::vec::Vec<#param>,)); defaults.push(quote!(#field: ::std::vec::Vec::new(),)); clears.push(quote!(self.#field.clear();)); types.push(model);
            publish.push(quote!(#module::#union::#variant(value) => { let index = store.#field.len(); store.#field.push(value); ::gqlift::wiring::output::ObjectRow { object: #id, index } },));
            let pattern = if types::query_root(schema, name) { quote!(()) } else { quote!(_) };
            object_types.push(quote!(#module::#union::#variant(#pattern) => #id,));
        }
        if names.iter().all(|name| types::query_root(schema, name)) {
            // Unit query models do not mention A. Keep the schema parameter used
            // without introducing an inhabited value, also for empty abstracts.
            variants.push(quote!(
                #[doc(hidden)]
                __Uninhabited(::std::convert::Infallible, ::std::marker::PhantomData<fn() -> A>),
            ));
            clone_cases.push(quote!(Self::__Uninhabited(never, _) => match *never {},));
            debug_cases.push(quote!(Self::__Uninhabited(never, _) => match *never {},));
            publish.push(quote!(#module::#union::__Uninhabited(never, _) => match never {},));
            object_types.push(quote!(#module::#union::__Uninhabited(never, _) => match *never {},));
        }
        let formatter = if names.is_empty() { quote!(_) } else { quote!(formatter) };
        let store = if names.is_empty() { quote!(_) } else { quote!(store) };
        let (derive_default, default_impl) = if names.is_empty() {
            clears.push(quote!(*self = Self {};));
            (quote!(#[derive(Default)]), TokenStream::new())
        } else {
            // Deriving Default would unnecessarily require every model to implement it.
            (TokenStream::new(), quote! {
                impl<#(#params),*> ::std::default::Default for #columns<#(#params),*> {
                    fn default() -> Self { Self { #(#defaults)* } }
                }
            })
        };
        let docs = format!("Application model alternatives for GraphQL abstract type `{name}`.");
        let definition = quote! {
            #[doc = #docs]
            pub enum #union<A: super::Schema + ?Sized> { #(#variants)* }
            impl<A: super::Schema + ?Sized> ::std::clone::Clone for #union<A>
            where #(#types: ::std::clone::Clone,)*
            {
                fn clone(&self) -> Self { match self { #(#clone_cases)* } }
            }
            impl<A: super::Schema + ?Sized> ::std::fmt::Debug for #union<A>
            where #(#types: ::std::fmt::Debug,)*
            {
                fn fmt(&self, #formatter: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                    match self { #(#debug_cases)* }
                }
            }
        };
        definitions.entry(module_name).or_default().push(definition);
        quote! {
            #[doc(hidden)]
            #derive_default
            pub struct #columns<#(#params),*> { #(#fields)* }
            #default_impl
            impl<#(#params),*> #columns<#(#params),*> {
                /// Drop retained models while retaining each concrete column's capacity.
                pub fn clear(&mut self) { #(#clears)* }
            }
            #[doc(hidden)]
            pub struct #layout<A: Schema>(::std::marker::PhantomData<fn() -> A>);
            impl<A: Schema> ::gqlift::wiring::output::AbstractLayout for #layout<A> {
                type Input = #module::#union<A>;
                type Store = #columns<#(#types),*>;
                fn clear(store: &mut Self::Store) { store.clear(); }
                fn publish(value: Self::Input, #store: &mut Self::Store) -> ::gqlift::wiring::output::ObjectRow { match value { #(#publish)* } }
            }
            impl<A: Schema> ::gqlift::wiring::output::SingleAbstractLayout for #layout<A> {
                fn object_type(value: &Self::Input) -> usize { match value { #(#object_types)* } }
            }
        }
    }).collect::<Vec<_>>();
    let unions = definitions.remove("unions").unwrap_or_default();
    let interfaces = definitions.remove("interfaces").unwrap_or_default();
    quote! {
        /// Schema-bound model alternatives for GraphQL union outputs.
        pub mod unions { #(#unions)* }
        /// Schema-bound model alternatives for GraphQL interface outputs.
        pub mod interfaces { #(#interfaces)* }
        #(#contracts)*
    }
}

#[derive(Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "Independent opt-in compiler capabilities."
)]
pub(super) struct Options<'a> {
    pub schema_groups: &'a [(String, std::path::PathBuf)],
    pub runtime_dispatch: bool,
    pub operation_directives: bool,
    pub operation_contracts: bool,
    pub contract_operations: &'a [String],
    pub endpoints: &'a [crate::endpoints::Endpoint],
    pub authorize_field: bool,
    pub introspection_enabled: bool,
    pub scalar_bindings: &'a [(String, String)],
    pub enum_mappings: &'a [(String, crate::EnumMapping)],
    pub requested_resolvers: &'a [String],
    pub lookahead_fields: &'a [String],
    pub fields_path: &'a syn::Path,
    pub schema_module: Option<&'a syn::Path>,
}

/// Validated schema reachability and field-level policies shared across emission stages.
struct SchemaAnalysis<'a> {
    schema: &'a Schema,
    root: &'a str,
    options: Options<'a>,
    scalar_bindings: Vec<scalars::Binding<'a>>,
    groups: groups::Groups,
    argument_buffers: inputs::ArgumentBuffers<'a>,
    operation_roots: BTreeSet<String>,
    reachable: BTreeSet<String>,
    /// Derived from `options.introspection_enabled` and whether runtime dispatch
    /// or any registered operation uses introspection.
    emit_introspection: bool,
    /// Emit codec-based reborrowing for invariant custom scalar values in
    /// operation directives, or in field arguments retained by subscriptions.
    has_custom_arguments: bool,
    instrumented_resolvers: BTreeSet<(&'a str, &'a str)>,
    requested_lookahead: BTreeSet<(&'a str, &'a str)>,
}

impl<'a> SchemaAnalysis<'a> {
    fn analyze(
        schema: &'a Schema,
        document: &ExecutableDocument,
        root: &'a str,
        options: Options<'a>,
    ) -> Result<Self, Error> {
        crate::endpoints::validate(schema, document, options.endpoints)?;
        let scalar_bindings = scalars::validate_bindings(schema, options.scalar_bindings)?;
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
        if registered_introspection && !options.introspection_enabled {
            return Err(unsupported("introspection_disabled"));
        }
        let emit_introspection =
            options.introspection_enabled && (options.runtime_dispatch || registered_introspection);
        let reachable = collect_reachable(schema, &operation_roots, emit_introspection)?;
        if options.schema_module.is_none() {
            scalars::validate_usage(schema, document, &reachable, &scalar_bindings)?;
        }
        let instrumented_resolvers = options
            .requested_resolvers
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

struct EmittedOperations {
    modules: Vec<TokenStream>,
    registered: Vec<registry::Definition>,
}

fn emit_operations(
    analysis: &SchemaAnalysis<'_>,
    document: &ExecutableDocument,
    prepared: &[plan::Operation<'_>],
    shared_leaf_helpers: &mut leaf::Helpers,
    shared_response_helpers: &mut response::Helpers,
) -> Result<EmittedOperations, Error> {
    let mut modules = Vec::with_capacity(prepared.len());
    let mut registered = Vec::with_capacity(prepared.len());
    for operation in prepared {
        let definition = operation.definition;
        registered.push(registry::Definition {
            name: definition
                .name
                .as_ref()
                .expect("validated named operation")
                .to_string(),
            kind: definition.operation_type,
        });
        modules.push(operation::emit(
            analysis.schema,
            document,
            operation,
            analysis.options,
            shared_leaf_helpers,
            shared_response_helpers,
        )?);
    }
    Ok(EmittedOperations {
        modules,
        registered,
    })
}

fn schema_fingerprint(analysis: &SchemaAnalysis<'_>) -> String {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    let sdl = analysis.schema.to_string();
    hasher.update((sdl.len() as u64).to_le_bytes());
    hasher.update(sdl.as_bytes());
    hasher.update([
        u8::from(analysis.options.authorize_field),
        u8::from(analysis.options.operation_directives),
        u8::from(analysis.options.introspection_enabled),
    ]);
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

struct GeneratedParts {
    introspection_metadata: Option<TokenStream>,
    model_contracts: Vec<(Ident, TokenStream)>,
    object_traits: Vec<TokenStream>,
    object_contracts: Vec<TokenStream>,
}

fn shard_tokens(
    analysis: &SchemaAnalysis<'_>,
    schema_module: &syn::Path,
    fingerprint: &str,
    guards: &guards::Generator,
    parts: &GeneratedParts,
) -> TokenStream {
    let schema = analysis.schema;
    let GeneratedParts {
        introspection_metadata,
        object_contracts,
        ..
    } = parts;
    let abstract_reexports = analysis
        .reachable
        .iter()
        .filter(|name| abstract_type(schema, name))
        .flat_map(|name| {
            [
                format_ident!("Columns_{name}"),
                format_ident!("Layout_{name}"),
            ]
        })
        .collect::<Vec<_>>();
    let field_info_reexport = analysis.options.authorize_field.then(|| quote!(FieldInfo,));
    let event_schema_reexport = schema
        .schema_definition
        .subscription
        .is_some()
        .then(|| quote!(__GqliftEventSchema,));
    let guard_definitions = guards.shard_definitions();
    let operation_reexport = analysis
        .options
        .operation_directives
        .then(|| quote!(OperationContext,));
    quote! {
        const _: () = {
            const MSG: &str = "gqlift schema_module fingerprint mismatch: schema SDL or schema-level compiler options (authorize_field, operation_directives, introspection, lookahead, schema groups) differ from the schema crate";
            const EXPECTED: &[u8] = #fingerprint.as_bytes();
            const ACTUAL: &[u8] = #schema_module::__GQLIFT_SCHEMA_FINGERPRINT.as_bytes();
            assert!(EXPECTED.len() == ACTUAL.len(), "{}", MSG);
            let mut index = 0;
            while index < EXPECTED.len() {
                assert!(EXPECTED[index] == ACTUAL[index], "{}", MSG);
                index += 1;
            }
        };
        use #schema_module as __gqlift_schema;
        #[doc(hidden)]
        pub use #schema_module::{
            Schema,
            Resolvers,
            enums,
            scalars,
            inputs,
            directives,
            #operation_reexport
            __GqliftExecutionContext,
            unions,
            interfaces,
            __gqlift_scalar_inputs,
            #(#abstract_reexports,)*
            #field_info_reexport
            #event_schema_reexport
        };
        #introspection_metadata
        #guard_definitions
        #[doc(hidden)]
        pub mod objects { #(#object_contracts)* }
    }
}

fn schema_tokens(
    analysis: &SchemaAnalysis<'_>,
    fingerprint: &str,
    guards: &guards::Generator,
    directive_generator: directives::Generator,
    schema_contracts: (TokenStream, TokenStream, TokenStream),
    parts: &GeneratedParts,
) -> Result<TokenStream, Error> {
    let schema = analysis.schema;
    let (scalar_contracts, enum_contracts, input_contracts) = schema_contracts;
    let GeneratedParts {
        introspection_metadata,
        model_contracts,
        object_traits,
        object_contracts,
    } = parts;
    let abstract_contracts = abstracts(schema, &analysis.reachable);
    let event_schema = subscriptions::event_schema(
        schema,
        &analysis.reachable,
        &analysis.operation_roots,
        analysis.options.authorize_field,
    );
    let guard_contracts = guards.definitions();
    let guard_method = guards::method(analysis.options.authorize_field);
    // Context emission registers its own directive entries. Validate and finish
    // directive generation after those registrations are complete.
    let directive_contracts = directive_generator.generate(
        schema,
        &analysis.scalar_bindings,
        analysis.options.operation_directives,
    )?;
    let operation_context = analysis.options.operation_directives.then(|| {
        quote!(
            pub use directives::OperationContext;
        )
    });
    let operation_type = analysis
        .options
        .operation_directives
        .then(|| quote!(, OperationContext<'a>));
    let associated_types = ["Request".to_owned(), "Loaders".to_owned()]
        .into_iter()
        .chain(model_contracts.iter().map(|(name, _)| name.to_string()))
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ");
    let schema_hint = format!(
        "Implement `Schema` from your generated schema module for `{{Self}}` and set associated types: {associated_types}. Use `()` for `Request` or `Loaders` when unused."
    );
    let model_contracts = model_contracts.iter().map(|(_, contract)| contract);
    Ok(quote! {
        #introspection_metadata
        #[doc(hidden)]
        pub const __GQLIFT_SCHEMA_FINGERPRINT: &str = #fingerprint;
        #abstract_contracts
        #enum_contracts
        #scalar_contracts
        #input_contracts
        #directive_contracts
        #operation_context
        #[doc(hidden)]
        pub type __GqliftExecutionContext<'a, A> = ::gqlift::wiring::ExecutionContext<'a, <A as Schema>::Request, <A as Schema>::Loaders #operation_type>;
        #guard_contracts
        /// Application binding trait shared by every object's resolver contract.
        ///
        /// Implement this trait on your API type to associate request data,
        /// loaders, and model types with the generated resolver contracts.
        ///
        /// Keep shared services on the implementing API value (`&self`), request
        /// data in `Request`, and batched read caches in `Loaders`. The caller
        /// chooses their lifetimes; these roles are ownership conventions.
        #[diagnostic::on_unimplemented(
            message = "`{Self}` must implement the generated `Schema` trait",
            label = "missing `Schema` implementation for `{Self}`",
            note = #schema_hint
        )]
        pub trait Schema: ::std::marker::Sync {
            /// Request data such as identity, tenant, deadlines, or a transaction.
            type Request: ::std::marker::Sync;
            /// The application's participating loader set.
            type Loaders: ::gqlift::execution::Serve<Self::Request>;
            /// Permit schema introspection for this request (default: true).
            ///
            /// Checked before resolver execution for operations containing `__schema`
            /// or `__type`, including aliases, fragments, and skipped fields.
            /// `__typename` is unaffected. Requires build-time introspection support.
            fn allow_introspection(&self, request: &Self::Request) -> bool { true }
            #guard_method
            #(#model_contracts)*
        }
        #event_schema
        /// One resolver trait per concrete GraphQL object.
        pub mod objects { #(#object_contracts)* }
        /// All object resolver contracts required to execute this schema.
        #[diagnostic::on_unimplemented(
            message = "`{Self}` must implement every generated resolver trait in this schema's `objects` module",
            note = "Implement `Schema` and each `objects` trait; `Resolvers` is implemented automatically."
        )]
        pub trait Resolvers: Schema #( + objects::#object_traits )* {}
        impl<A> Resolvers for A where A: Schema #( + objects::#object_traits )* {}
    })
}

enum OutputMode<'a> {
    Shard(&'a syn::Path),
    Full((TokenStream, TokenStream, TokenStream)),
}

fn output_mode<'a>(analysis: &SchemaAnalysis<'a>) -> Result<OutputMode<'a>, Error> {
    let schema = analysis.schema;
    Ok(match analysis.options.schema_module {
        Some(schema_module) => {
            if let Some((name, _)) = analysis.options.enum_mappings.first() {
                return Err(crate::ConfigError::EnumMapping {
                    name: name.clone(),
                    reason: crate::EnumMappingReason::ImportedSchema,
                }
                .into());
            }
            OutputMode::Shard(schema_module)
        }
        None => OutputMode::Full((
            scalars::generate(&analysis.scalar_bindings),
            enums::generate(schema, analysis.options.enum_mappings)?,
            input_objects::generate(schema, analysis.has_custom_arguments)?,
        )),
    })
}

pub(super) fn generate(
    schema: &Schema,
    document: &ExecutableDocument,
    root: &str,
    snapshot: Option<&mut String>,
    options: Options<'_>,
) -> Result<syn::File, Error> {
    semantic_non_null::validate(schema)?;
    let analysis = SchemaAnalysis::analyze(schema, document, root, options)?;
    let schema = analysis.schema;
    let fingerprint = schema_fingerprint(&analysis);
    let mode = output_mode(&analysis)?;
    let mut directive_generator = directives::Generator::new(schema);
    let mut guards = guards::Generator::new(
        schema,
        &analysis.reachable,
        analysis.emit_introspection,
        analysis.options.authorize_field,
        analysis.options.runtime_dispatch,
        &mut directive_generator,
    );
    names::validate(schema, &analysis.reachable)?;
    names::validate_operations(document)?;
    let prepared_operations =
        plan::prepare(&analysis, document, &mut guards, &mut directive_generator)?;
    let objects::Definitions {
        model_contracts,
        object_traits,
        object_contracts,
    } = objects::Emitter::new(&analysis, &prepared_operations, &guards)
        .generate(&mut directive_generator)?;
    let mut shared_leaf_helpers = leaf::Helpers::new(schema, &prepared_operations);
    let mut shared_response_helpers = response::Helpers::default();
    let EmittedOperations {
        modules: operation_modules,
        registered,
    } = emit_operations(
        &analysis,
        document,
        &prepared_operations,
        &mut shared_leaf_helpers,
        &mut shared_response_helpers,
    )?;
    let parser = (!model_contracts.is_empty()).then(helpers::parser);
    let parts = GeneratedParts {
        introspection_metadata: analysis
            .emit_introspection
            .then(|| introspection::generate(schema))
            .transpose()?,
        model_contracts,
        object_traits,
        object_contracts: parser
            .into_iter()
            .chain(
                object_contracts
                    .into_iter()
                    .map(|object| object.finish(&mut shared_leaf_helpers)),
            )
            .collect(),
    };
    let shared_response_helpers = shared_response_helpers.definitions();
    let registry = registry::generate(
        document,
        &registered,
        analysis.options.runtime_dispatch,
        analysis.options.operation_directives,
    )?;
    let dispatch = if analysis.options.runtime_dispatch {
        dispatch::generate(&analysis, &guards)
    } else {
        dispatch::disabled()
    };
    let schema_tokens = match mode {
        OutputMode::Shard(schema_module) => {
            shard_tokens(&analysis, schema_module, &fingerprint, &guards, &parts)
        }
        OutputMode::Full(schema_contracts) => schema_tokens(
            &analysis,
            &fingerprint,
            &guards,
            directive_generator,
            schema_contracts,
            &parts,
        )?,
    };
    let feature_check = analysis
        .options
        .operation_directives
        .then(|| quote!(::gqlift::__gqlift_require_operation_directives!();));
    // Keep execution code ahead of variable-length schema metadata. Moving
    // unchanged operations to new lines can invalidate rustc's incremental cache.
    let mut file: syn::File = syn::parse2(quote! {
        #feature_check
        /// Registered queries and mutations grouped by snake-case operation name.
        pub mod operations { #shared_response_helpers #(#operation_modules)* }
        #registry
        #dispatch
        #schema_tokens
    })
    .context(GeneratedSyntaxSnafu)?;
    for item in &mut file.items {
        names::allow_generated_lints(item);
    }
    if let Some(text) = snapshot {
        *text = snapshot::render(schema, &prepared_operations);
    }
    Ok(file)
}
