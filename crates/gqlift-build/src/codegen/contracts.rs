//! Optional transport descriptions and root projection dispatch.
//! Reuses collected fields, coercion descriptors, and the normal value encoder.

use std::collections::{BTreeMap, BTreeSet};

use apollo_compiler::{ExecutableDocument, ast::Value, executable::Operation};

use super::{
    Field, Schema, TokenStream, column, flat, quote, response,
    types::{self, OutputType},
};

pub(super) fn validate_names(
    schema: &Schema,
    operation: &str,
    fields: &[Field],
) -> Result<(), crate::Error> {
    use apollo_compiler::schema::ExtendedType;
    for name in fields.iter().flat_map(|field| field.fragments.values()) {
        let kind = match schema.types.get(name.as_str()) {
            Some(ExtendedType::Enum(_)) => "enum",
            Some(ExtendedType::InputObject(_)) => "input object",
            Some(ExtendedType::Scalar(_))
                if !matches!(name.as_str(), "String" | "ID" | "Int" | "Float" | "Boolean") =>
            {
                "scalar"
            }
            _ => continue,
        };
        return Err(crate::CodegenError::ContractNameCollision {
            operation: operation.into(),
            fragment: name.clone(),
            kind,
        }
        .into());
    }
    Ok(())
}

// Identify a complete concrete branch covered by one user-named fragment.
// Fields outside that fragment (even __typename) would change the public shape.
fn branch_fragment<'a>(
    schema: &Schema,
    document: &'a apollo_compiler::ExecutableDocument,
    selections: &'a [apollo_compiler::executable::Selection],
    native: &str,
) -> Result<Option<&'a str>, ()> {
    use apollo_compiler::executable::Selection;
    let applies = |condition: &str| {
        gqlift_frontend::collect::concrete_types(schema, condition)
            .iter()
            .any(|name| name == native)
    };
    let mut candidate = None;
    for selection in selections {
        let name = match selection {
            Selection::Field(_) => return Err(()),
            Selection::FragmentSpread(spread) => {
                let fragment = &document.fragments[&spread.fragment_name];
                if !applies(fragment.type_condition().as_str()) {
                    continue;
                }
                if !spread.directives.is_empty()
                    || !fragment.directives.is_empty()
                    || fragment.type_condition().as_str() != native
                {
                    return Err(());
                }
                Some(spread.fragment_name.as_str())
            }
            Selection::InlineFragment(fragment) => {
                if fragment
                    .type_condition
                    .as_ref()
                    .is_some_and(|condition| !applies(condition.as_str()))
                {
                    continue;
                }
                if !fragment.directives.is_empty() {
                    return Err(());
                }
                branch_fragment(schema, document, &fragment.selection_set.selections, native)?
            }
        };
        if let Some(name) = name
            && candidate.replace(name).is_some()
        {
            return Err(());
        }
    }
    Ok(candidate)
}

pub(super) fn fragments(
    schema: &Schema,
    document: &apollo_compiler::ExecutableDocument,
    field: &gqlift_frontend::collect::CollectedField,
) -> std::collections::BTreeMap<String, String> {
    let mut names = std::collections::BTreeMap::new();
    let [children] = field.children.as_slice() else {
        return names;
    };
    if field.occurrences.len() != 1 {
        return names;
    }
    for native in gqlift_frontend::collect::concrete_types(schema, children.set.ty.as_str()) {
        let Ok(Some(name)) = branch_fragment(schema, document, &children.set.selections, &native)
        else {
            continue;
        };
        let fragment = &document.fragments[name];
        // Inherited guards can change the fragment's required fields. Keep those
        // context-specific selections inline rather than changing its public type.
        let conditions =
            gqlift_frontend::collect::condition_variables(document, &fragment.selection_set);
        if !children
            .guard
            .tests
            .iter()
            .any(|test| conditions.contains(&test.variable))
        {
            names.insert(native, name.into());
        }
    }
    names
}

pub(super) fn scalar_schemas<'a>(names: impl IntoIterator<Item = &'a str>) -> TokenStream {
    let entries = names.into_iter().map(|name| {
        let codec = super::names::type_ident(name);
        quote!(::gqlift::contract::Scalar {
            name: #name,
            json_input: <super::super::scalars::#codec as ::gqlift::contract::ScalarContract>::json_input,
            json_output: <super::super::scalars::#codec as ::gqlift::contract::ScalarContract>::json_output,
            text: <super::super::scalars::#codec as ::gqlift::contract::ScalarContract>::text,
        })
    });
    quote! {
        static __GQLIFT_SCALAR_SCHEMAS: &[::gqlift::contract::Scalar] = &[#(#entries,)*];
    }
}

fn optional(text: Option<&str>) -> TokenStream {
    text.map_or_else(|| quote!(None), |text| quote!(Some(#text)))
}

// `Field::conditional` selects storage for the entire operation. Occurrence
// guards also include ancestors: requiredness is relative to reaching the parent.
pub(super) fn conditional(field: &Field, fields: &[Field]) -> bool {
    let covered = |parent_tests: &[gqlift_frontend::collect::Test]| {
        field.occurrences.iter().any(|occurrence| {
            !occurrence.guard.never
                && occurrence
                    .guard
                    .tests
                    .iter()
                    .all(|test| parent_tests.contains(test))
        })
    };
    match &field.parent {
        Some(parent) => fields[parent.index()]
            .occurrences
            .iter()
            .filter(|occurrence| !occurrence.guard.never)
            .any(|occurrence| !covered(&occurrence.guard.tests)),
        None => !covered(&[]),
    }
}

fn output_type(schema: &Schema, fields: &[Field], field: &Field, ty: &OutputType) -> TokenStream {
    let inner = match ty {
        OutputType::List { inner, .. } => {
            let inner = output_type(schema, fields, field, inner);
            quote!(::gqlift::contract::Type::List(&#inner))
        }
        OutputType::Named { name, .. } => {
            if field.composite().is_some() {
                let mut variants = field.output().members().map(|(name, id)| {
                    let fragment = optional(field.fragments.get(name).map(String::as_str));
                    let children = field
                        .children()
                        .iter()
                        .copied()
                        .filter(|&index| fields[index].owner_type == id);
                    let fields = descriptions(schema, fields, children);
                    quote!(::gqlift::contract::Variant { name: #name, fragment: #fragment, fields: &[#(#fields,)*] })
                });
                if field.output().is_abstract() {
                    quote!(::gqlift::contract::Type::Abstract(&[#(#variants,)*]))
                } else {
                    let object = variants.next().expect("concrete object");
                    quote!(::gqlift::contract::Type::Object(&#object))
                }
            } else if let Some(enumeration) = schema.types[name].as_enum() {
                let values = enumeration.values.keys().map(apollo_compiler::Name::as_str);
                let name = name.as_str();
                quote!(::gqlift::contract::Type::Enum { name: #name, values: &[#(#values,)*] })
            } else {
                let name = name.as_str();
                quote!(::gqlift::contract::Type::Scalar(#name))
            }
        }
    };
    if ty.allows_domain_null() {
        quote!(::gqlift::contract::Type::Nullable(&#inner))
    } else {
        inner
    }
}

fn descriptions(
    schema: &Schema,
    fields: &[Field],
    indices: impl Iterator<Item = usize>,
) -> Vec<TokenStream> {
    indices
        .map(|index| {
            let field = &fields[index];
            let name = &field.key;
            let coordinate = format!("{}.{}", field.owner, field.name);
            let ty = output_type(schema, fields, field, &field.output().ty());
            let conditional = conditional(field, fields);
            let definition = schema
                .type_field(&field.owner, &field.name)
                .expect("validated field");
            let description = optional(
                definition
                    .description
                    .as_ref()
                    .map(apollo_compiler::Node::as_str),
            );
            let deprecated = definition
                .directives
                .iter()
                .any(|directive| directive.name == "deprecated");
            let deprecation_reason = deprecation_reason(schema, &definition.directives);
            let constant = optional(field.resolution.is_typename().then_some(field.owner.as_str()));
            quote!(::gqlift::contract::Field { name: #name, coordinate: #coordinate, ty: #ty, conditional: #conditional,
            description: #description, deprecated: #deprecated, deprecation_reason: #deprecation_reason, constant: #constant })
        })
        .collect()
}

pub(super) fn generate(
    schema: &Schema,
    document: &ExecutableDocument,
    prepared: &super::plan::Operation<'_>,
    has_inputs: bool,
    bounds: &TokenStream,
    operation_directives: bool,
    request_policy: bool,
) -> TokenStream {
    let operation = prepared.definition;
    let roots = prepared.roots.indices();
    let fields = &prepared.fields;
    let serial = prepared.roots.serial();
    let name = operation
        .name
        .as_ref()
        .expect("registered operation")
        .as_str();
    let description = optional(
        operation
            .description
            .as_ref()
            .map(apollo_compiler::Node::as_str),
    );
    let kind = match operation.operation_type {
        apollo_compiler::ast::OperationType::Query => quote!(Query),
        apollo_compiler::ast::OperationType::Mutation => quote!(Mutation),
        apollo_compiler::ast::OperationType::Subscription => quote!(Subscription),
    };
    let (variables, input_type) = if has_inputs {
        (quote!(VARIABLES), quote!(Inputs<'a>))
    } else {
        (quote!(&[]), quote!(()))
    };
    let decode_endpoint = endpoint_decoder(has_inputs);
    let execution = (operation.operation_type != apollo_compiler::ast::OperationType::Subscription)
        .then(|| execution_bridge(has_inputs, bounds));
    let contextual = (operation_directives
        && operation.operation_type != apollo_compiler::ast::OperationType::Subscription)
        .then(|| super::contextual::endpoint_bridge(bounds, has_inputs));
    let used = reachable_types(schema, operation, fields);
    let documentation = documentation(schema, document, operation, fields, &used);
    let scalar_schemas = scalar_schemas(
        used.iter()
            .map(String::as_str)
            .filter(|name| super::scalars::custom(schema, name)),
    );
    let descriptions = descriptions(schema, fields, roots.iter().copied());
    let encode_field = encode_field_method(roots, fields, serial);
    let field_outcome = field_outcome_method(roots, fields, serial);
    let projected_field_text = projected_field_text_method(roots, fields, serial);
    quote! {
        #decode_endpoint
        #scalar_schemas
        /// Unique compiled-operation identity for typed endpoint wiring.
        pub struct Op;
        impl ::gqlift::contract::OperationType for Op {
            const CONTRACT: &'static ::gqlift::contract::Operation = &CONTRACT;
            type Inputs<'a> = #input_type;
            fn decode(variables: &(impl ::gqlift::contract::EndpointInput + ?Sized)) -> Result<Self::Inputs<'_>, ::gqlift::input::InputError> { decode_endpoint(variables) }
        }
        #execution
        #contextual
        /// Wire contract shared by fixed-endpoint documentation and projection.
        pub static CONTRACT: ::gqlift::contract::Operation = ::gqlift::contract::Operation {
            name: #name, description: #description, kind: ::gqlift::operation::Kind::#kind,
            request_policy: #request_policy,
            scalars: __GQLIFT_SCALAR_SCHEMAS,
            variables: #variables, documentation: #documentation, fields: &[#(#descriptions,)*],
        };
        impl ::gqlift::contract::ResponseFields for Data<'_> {
            type Op = Op;
            const CONTRACT: &'static ::gqlift::contract::Operation = &CONTRACT;
            #encode_field
            #field_outcome
            #projected_field_text
        }
    }
}

fn encode_field_method(roots: &[usize], fields: &[Field], serial: bool) -> TokenStream {
    let arms = roots
        .iter()
        .filter(|&&index| !conditional(&fields[index], fields))
        .map(|&index| {
            let field = &fields[index];
            let key = &field.key;
            let columns = flat::indices(&[index], fields)
                .into_iter()
                .map(|col_index| {
                    if col_index == index {
                        load_root_column(field, serial)
                    } else {
                        let col = column(col_index);
                        if serial && !field.conditional {
                            quote!(let #col = self.#col.as_ref().expect("completed mutation field");)
                        } else {
                            quote!(let #col = &self.#col;)
                        }
                    }
                });
            let selection = field
                .conditional
                .then(|| quote!(let selection = self.selection;));
            let write = response::encoding_value(field, fields, &quote!(0));
            quote!(#key => { #(#columns)* #selection Some(#write) },)
        })
        .collect::<Vec<_>>();
    let encode_field = if arms.is_empty() {
        quote!(None)
    } else {
        quote!(match key { #(#arms)* _ => None })
    };
    quote! {
        fn encode_field(&self, key: &str, output: &mut ::gqlift::wiring::output::Buffer<'_>)
            -> Option<Result<(), ::gqlift::wiring::output::Aborted>> {
            #encode_field
        }
    }
}

fn projected_field_text_method(roots: &[usize], fields: &[Field], serial: bool) -> TokenStream {
    let arms = roots.iter().filter_map(|&index| {
        let root = &fields[index];
        if conditional(root, fields) || root.composite().is_none()
            || !matches!(root.output().ty(), OutputType::Named { .. }) {
            return None;
        }
        let key = &root.key;
        let col = column(index);
        let load = load_root_column(root, serial);
        let abstract_root = root.output().is_abstract();
        let children = root.children().iter().filter_map(|&child| {
            let field = &fields[child];
            if conditional(field, fields) || field.composite().is_some()
                || !matches!(field.output().ty(), OutputType::Named { .. }) {
                return None;
            }
            let name = &field.key;
            let child_col = column(child);
            let value = if serial || field.conditional {
                quote!(self.#child_col.as_ref()?)
            } else {
                quote!(self.#child_col)
            };
            Some(if abstract_root {
                let owner = field.owner_type;
                quote!((#owner, #name) => #value.text_value(row.index),)
            } else {
                quote!(#name => #value.text_value(row.0),)
            })
        });
        let target = if abstract_root { quote!((row.object, key)) } else { quote!(key) };
        Some(quote!(#key => { #load let row = #col.leaf(0)?; match #target { #(#children)* _ => None } },))
    });
    quote! {
        fn projected_field_text(&self, root: &str, key: &str) -> Option<String> {
            match root { #(#arms)* _ => None }
        }
    }
}

fn load_root_column(field: &Field, serial: bool) -> TokenStream {
    let col = column(field.index);
    if serial && !field.conditional {
        quote!(let #col = self.#col.as_ref().expect("completed mutation field");)
    } else if field.conditional {
        quote!(let #col = self.#col.as_ref().expect("unconditional root field");)
    } else {
        quote!(let #col = &self.#col;)
    }
}

fn field_outcome_method(roots: &[usize], fields: &[Field], serial: bool) -> Option<TokenStream> {
    let outcome_arms = roots
        .iter()
        .filter_map(|&index| {
            let field = &fields[index];
            if conditional(field, fields) {
                return None;
            }
            let ty = field.output().ty();
            let nullable = ty.allows_domain_null();
            let single_abstract = field.output().is_abstract()
                && !field.output().is_empty_abstract()
                && matches!(ty, OutputType::Named { .. });
            if !nullable && !single_abstract {
                return None;
            }
            let key = &field.key;
            let col = column(index);
            let load = load_root_column(field, serial);
            let non_null = if single_abstract {
                let members = field
                    .output()
                    .members()
                    .map(|(name, id)| quote!(#id => #name,));
                quote! {
                    #col.leaf(0).map_or(
                        ::gqlift::contract::FieldOutcome::Value,
                        |row| ::gqlift::contract::FieldOutcome::Abstract(match row.object {
                            #(#members)*
                            _ => unreachable!("abstract row tag"),
                        }),
                    )
                }
            } else {
                quote!(::gqlift::contract::FieldOutcome::Value)
            };
            let body = if nullable {
                quote! {
                    if #col.is_null(0) {
                        ::gqlift::contract::FieldOutcome::Null
                    } else {
                        #non_null
                    }
                }
            } else {
                non_null
            };
            Some(quote!(#key => { #load #body }))
        })
        .collect::<Vec<_>>();
    (!outcome_arms.is_empty()).then(|| {
        quote! {
            fn field_outcome(&self, key: &str) -> ::gqlift::contract::FieldOutcome {
                match key { #(#outcome_arms)* _ => ::gqlift::contract::FieldOutcome::Value }
            }
        }
    })
}

fn deprecation_reason(
    schema: &Schema,
    directives: &apollo_compiler::schema::DirectiveList,
) -> TokenStream {
    optional(
        directives
            .get("deprecated")
            .and_then(|directive| directive.argument_by_name("reason", schema).ok())
            .and_then(|value| value.as_str()),
    )
}

fn member_documentation(
    schema: &Schema,
    name: &str,
    description: Option<&str>,
    directives: &apollo_compiler::schema::DirectiveList,
) -> TokenStream {
    let description = optional(description);
    let deprecated = directives.get("deprecated").is_some();
    let deprecation_reason = deprecation_reason(schema, directives);
    quote!(::gqlift::contract::MemberDocumentation { name: #name, description: #description,
        deprecated: #deprecated, deprecation_reason: #deprecation_reason })
}

// Walk the authored arguments before concrete dispatch expands abstract fields.
// A second use, even in an undocumented argument, makes the fallback ambiguous.
fn argument_descriptions<'a>(
    document: &'a ExecutableDocument,
    operation: &'a Operation,
) -> BTreeMap<&'a str, Option<&'a str>> {
    let mut descriptions = BTreeMap::new();
    if operation.variables.iter().all(|v| v.description.is_some()) {
        return descriptions;
    }
    let mut pending = Vec::new();
    for field in operation.all_fields(document) {
        for argument in &field.arguments {
            pending.push(argument.value.as_ref());
            while let Some(value) = pending.pop() {
                match value {
                    Value::Variable(name) => {
                        // Only a variable supplying the entire argument can inherit its text.
                        let description = argument
                            .value
                            .as_variable()
                            .and_then(|_| field.definition.argument_by_name(argument.name.as_str()))
                            .and_then(|definition| definition.description.as_deref());
                        descriptions
                            .entry(name.as_str())
                            .and_modify(|previous| *previous = None)
                            .or_insert(description);
                    }
                    Value::List(items) => pending.extend(items.iter().map(AsRef::as_ref)),
                    Value::Object(items) => {
                        pending.extend(items.iter().map(|(_, item)| item.as_ref()));
                    }
                    _ => {}
                }
            }
        }
    }
    descriptions
}

fn documentation(
    schema: &Schema,
    document: &ExecutableDocument,
    operation: &Operation,
    fields: &[Field],
    reachable: &BTreeSet<String>,
) -> TokenStream {
    let arguments = argument_descriptions(document, operation);
    let variables = operation.variables.iter().map(|variable| {
        let name = variable.name.as_str();
        let description = optional(
            variable
                .description
                .as_deref()
                .or_else(|| arguments.get(name).copied().flatten()),
        );
        quote!(::gqlift::contract::MemberDocumentation { name: #name, description: #description,
            deprecated: false, deprecation_reason: None })
    });
    let names: BTreeSet<_> = fields
        .iter()
        .flat_map(|field| field.fragments.values())
        .collect();
    let fragments = names.into_iter().filter_map(|name| {
        let description = document.fragments[name.as_str()].description.as_deref()?;
        Some(quote!((#name, #description)))
    });
    let types = reachable.iter().filter_map(|name| {
        let (description, members): (_, Vec<_>) = match schema.types.get(name.as_str())? {
            apollo_compiler::schema::ExtendedType::Object(object) => (
                Some(object.description.as_deref()?), Vec::new(),
            ),
            apollo_compiler::schema::ExtendedType::InputObject(object) => (
                object.description.as_ref().map(apollo_compiler::Node::as_str),
                object.fields.values().map(|field| member_documentation(schema, field.name.as_str(),
                    field.description.as_ref().map(apollo_compiler::Node::as_str), &field.directives)).collect(),
            ),
            apollo_compiler::schema::ExtendedType::Enum(enumeration) => (
                enumeration.description.as_ref().map(apollo_compiler::Node::as_str),
                enumeration.values.values().map(|value| member_documentation(schema, value.value.as_str(),
                    value.description.as_ref().map(apollo_compiler::Node::as_str), &value.directives)).collect(),
            ),
            _ => return None,
        };
        let description = optional(description);
        Some(quote!(::gqlift::contract::TypeDocumentation { name: #name, description: #description, members: &[#(#members,)*] }))
    });
    quote!(::gqlift::contract::Documentation { variables: &[#(#variables,)*], types: &[#(#types,)*], fragments: &[#(#fragments,)*] })
}

fn reachable_types(
    schema: &Schema,
    operation: &Operation,
    fields: &[Field],
) -> std::collections::BTreeSet<String> {
    let mut visited = std::collections::BTreeSet::new();
    let mut pending: Vec<String> = operation
        .variables
        .iter()
        .map(|variable| types::named(&variable.ty).to_owned())
        .collect();
    // Field collection is flat and already includes every selected descendant,
    // so nested output enums are seeded here. Only input objects need traversal.
    pending.extend(fields.iter().map(|field| field.output().name().to_owned()));
    // Abstract output selections also expose their concrete object types.
    for field in fields {
        if field.output().is_abstract() {
            pending.extend(field.output().members().map(|(name, _)| name.to_owned()));
        }
    }
    while let Some(name) = pending.pop() {
        if !visited.insert(name.clone()) {
            continue;
        }
        if let Some(input) = schema
            .types
            .get(name.as_str())
            .and_then(|ty| ty.as_input_object())
        {
            pending.extend(
                input
                    .fields
                    .values()
                    .map(|field| types::named(&field.ty).to_owned()),
            );
        }
    }
    visited
}

fn execution_bridge(has_inputs: bool, bounds: &TokenStream) -> TokenStream {
    let input_arg = has_inputs.then(|| quote!(inputs,));
    let run_input = has_inputs.then(|| quote!(&inputs,));
    let run_bind = has_inputs.then(|| quote!(let inputs =));
    quote! {
        impl<A: #bounds> ::gqlift::contract::Execute<A> for Op {
            type Request = <A as Schema>::Request;
            type Loaders = <A as Schema>::Loaders;
            type Storage = Storage<A>;
            type Data<'a> = Data<'a> where A: 'a;
            fn run_into<'a>(
                api: &'a A,
                context: ::gqlift::BorrowedResolverContext<'a, Self::Request, Self::Loaders>,
                variables: &'a (impl ::gqlift::contract::EndpointInput + ?Sized),
                encoding: ::gqlift::contract::EndpointEncoding<'a>,
            ) -> impl ::std::future::Future<Output = Result<::gqlift::contract::EncodedEndpoint, ::gqlift::contract::ExecutionError>> + Send + 'a
            where A: 'a, Self::Request: 'a, Self::Loaders: 'a {
                async move {
                    #run_bind ::gqlift::__gqlift_phase!("variable_coercion", decode_endpoint(variables))?;
                    let mut storage = Storage::default();
                    let response = execute(api, context, #run_input &mut storage).await;
                    response.encode_endpoint_into(encoding)
                }
            }
            fn execute<'a>(api: &'a A, context: ::gqlift::BorrowedResolverContext<'a, Self::Request, Self::Loaders>, inputs: &'a Self::Inputs<'a>, storage: &'a mut Self::Storage)
                -> impl ::std::future::Future<Output = ::gqlift::Response<'a, Self::Data<'a>>> + Send + 'a
                where A: 'a, Self::Request: 'a, Self::Loaders: 'a, Self::Storage: 'a {
                execute(api, context, #input_arg storage)
            }
        }
    }
}

fn endpoint_decoder(has_inputs: bool) -> TokenStream {
    if has_inputs {
        quote! {
            /// Decode fixed-endpoint variables, requiring arrays for supplied list values.
            /// Defaults and operation literals retain GraphQL coercion. Keep the
            /// variable provider alive through execution and response encoding.
            ///
            /// # Errors
            /// Returns input errors before execution, including nested list paths.
            /// Field argument errors remain in Inputs for response completion.
            pub fn decode_endpoint<'a>(variables: &'a (impl ::gqlift::contract::EndpointInput + ?Sized))
                -> Result<Inputs<'a>, ::gqlift::input::InputError> {
                let mut scalar_cache = super::super::__gqlift_scalar_inputs::Store::default();
                let mut variables = ::gqlift::wiring::input::decode_endpoint_variables_cached(
                    VARIABLES, variables, &mut scalar_cache)?;
                prepare(&mut variables, &mut scalar_cache)
            }
        }
    } else {
        quote! {
            /// Validate the variable object for a fixed endpoint with no inputs.
            ///
            /// # Errors
            /// Rejects a non-object provider or any supplied variable name.
            pub fn decode_endpoint(variables: &(impl ::gqlift::contract::EndpointInput + ?Sized))
                -> Result<(), ::gqlift::input::InputError> {
                ::gqlift::contract::EndpointInput::validate_for(variables, &[])
            }
        }
    }
}
