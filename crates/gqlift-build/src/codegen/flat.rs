//! Flat field tasks with direct parent borrows for synchronous metadata and
//! explicit publication signals for concurrent work.

use super::{
    Field, Output, Schema, TokenStream, columns::Execution, format_ident, inputs, models, output,
    parent_column, quote, types::model_type,
};

pub(super) fn indices(roots: &[usize], fields: &[Field]) -> Vec<usize> {
    let mut pending = roots.iter().rev().copied().collect::<Vec<_>>();
    let mut indices = Vec::new();
    while let Some(index) = pending.pop() {
        indices.push(index);
        pending.extend(fields[index].children().iter().rev());
    }
    indices
}

fn signal(index: usize, output: output::Object<'_>, owner: usize) -> proc_macro2::Ident {
    format_ident!("ready_{}", parent_column(index, output, owner))
}

/// Calls can only be emitted after local and shared field helpers are prepared.
pub(super) struct Tasks<'a> {
    schema: &'a Schema,
    fields: &'a [Field],
    has_inputs: bool,
    shared_calls: Vec<Option<TokenStream>>,
    ordered: bool,
}

impl<'a> Tasks<'a> {
    #[allow(
        clippy::too_many_lines,
        reason = "Each selected field contributes a bounded task helper."
    )]
    pub(super) fn generate(
        schema: &'a Schema,
        fields: &'a [Field],
        has_inputs: bool,
        bounds: &TokenStream,
        shared: &mut super::leaf::Helpers,
    ) -> (TokenStream, Self) {
        // Pure metadata operations have no asynchronous dependencies. Resolve
        // in parent-first order and borrow the completed stores directly.
        let ordered = fields.iter().all(|field| {
            super::invocation::ready_metadata(field)
                || (field.resolution.is_typename() && field.authorization.descriptor().is_none())
        });
        let mut shared_calls = vec![None; fields.len()];
        let helpers = fields.iter().filter_map(|field| {
            if let Some(function) = field.parent.as_ref().and_then(|parent| shared.intern(schema, field, parent, fields[parent.index()].ownership())) {
                shared_calls[field.index] = Some(function);
                return None;
            }
            let index = field.index;
            let function = format_ident!("__gqlift_field_{index}");
            let shape = field.shape(schema);
            let column_type = field.output().column_type(schema, &quote!('a));
            let output = if field.conditional {
                quote!(::std::option::Option<#column_type>)
            } else {
                column_type
            };
            let input = has_inputs.then(|| quote!(inputs: &'a Inputs<'a>,));
            let mut parameters = Vec::new();
            if matches!(&field.resolution, super::Resolution::SubscriptionEvent) {
                let output = super::subscriptions::event_type(schema, &field.output().ty());
                parameters.push(quote!(event: ::gqlift::Result<#output>,));
            }
            let mut publish_empty = Vec::new();
            let mut publish = Vec::new();
            let store = models(index);
            if let Some(selection) = field.composite() {
                let object = selection.output();
                let ty = object.store_type(schema, field.ownership());
                let lifetime = if ordered { quote!('run) } else { quote!('a) };
                parameters.push(quote!(#store: &#lifetime mut #ty,));
                for (owner, id) in object.composite().members().filter(|_| !ordered) {
                    let ready = signal(field.index, object, id);
                    let model = field.model_type(schema, owner);
                    let ty = object.parent_type(&model);
                    parameters.push(quote!(#ready: &'run ::gqlift::wiring::output::ParentValue<#ty>,));
                    let empty = if let output::Object::Single(_) = object {
                        quote!(::std::option::Option::None)
                    } else {
                        quote!(&[])
                    };
                    publish_empty.push(quote!(#ready.publish(#empty);));
                    let values = object.parent_borrow(schema, owner, &quote!(*#store));
                    publish.push(quote!(#ready.publish(#values);));
                }
            }
            let invocation = super::invocation::Builder::new(schema, field);
            let (wait, resolve, count) = if let Some(parent) = &field.parent {
                let parent_output = parent.output();
                let ready = signal(parent.index(), parent_output, field.owner_type);
                let parent_field = &fields[parent.index()];
                let model = parent_field.model_type(schema, &field.owner);
                let ty = parent_output.parent_type(&model);
                let model = model_type(schema, &field.owner, &quote!(A));
                let values = parent_output.parent_values(schema, parent_field.ownership(), &field.owner, &quote!(parents));
                let wait = if ordered {
                    parameters.push(quote!(parents: #ty,));
                    TokenStream::new()
                } else {
                    parameters.push(quote!(#ready: &'run ::gqlift::wiring::output::ParentValue<#ty>,));
                    quote!(let parents = #ready.wait().await;)
                };
                (
                    wait,
                    invocation.rows(&model, &values),
                    invocation.parent_count(),
                )
            } else {
                let call = invocation.call(&quote!(()));
                (TokenStream::new(), if matches!(field.output(), Output::ScalarCell(_)) { call } else if matches!(field.output(), Output::SingleObject(_)) {
                    quote!(::gqlift::wiring::output::map(#call, ::std::option::Option::Some))
                } else { quote!(::gqlift::wiring::output::one(#call)) }, quote!(1usize))
            };
            let value = match field.output() {
                Output::ScalarCell(_) if field.parent.is_none() => quote!(::gqlift::wiring::output::scalar_cell::<#shape>(#resolve.await)),
                Output::ScalarCell(_) => quote!(::gqlift::wiring::output::scalar_cell_rows::<#shape>(#resolve.await)),
                Output::ScalarRows(_) => quote!(::gqlift::wiring::output::publish::<#shape>(#resolve.await, &mut ()).into_scalar_response()),
                Output::SingleObject(named) => output::Object::Single(named).publish(&shape, &quote!(#resolve.await), &quote!(&mut *#store)),
                Output::ObjectRows(rows) => output::Object::Rows(rows).publish(&shape, &quote!(#resolve.await), &quote!(&mut *#store)),
            };
            let value = invocation.selection(value, &count, |error, count| {
                let errors = quote!((0..#count).map(|_| Err(#error.clone())));
                match field.output() {
                    Output::ScalarCell(_) if field.parent.is_none() => quote!(::gqlift::wiring::output::scalar_cell::<#shape>(Err(#error))),
                    Output::ScalarCell(_) => quote!(::gqlift::wiring::output::scalar_cell_rows::<#shape>(#errors)),
                    Output::ScalarRows(_) => quote!(::gqlift::wiring::output::publish::<#shape>(#errors, &mut ()).into_scalar_response()),
                    Output::SingleObject(named) => output::Object::Single(named).publish(&shape, &quote!(Some(Err(#error))), &quote!(&mut *#store)),
                    Output::ObjectRows(rows) => output::Object::Rows(rows).publish(&shape, &errors, &quote!(&mut *#store)),
                }
            });
            let excluded = field.conditional.then(|| quote! {
                if !inputs.selection.active(#index) {
                    #(#publish_empty)*
                    return ::std::option::Option::None;
                }
            });
            let result = if publish.is_empty() {
                if field.conditional { quote!(::std::option::Option::Some(#value)) } else { value }
            } else {
                let result = if field.conditional { quote!(::std::option::Option::Some(value)) } else { quote!(value) };
                quote!(let value = #value; #(#publish)* #result)
            };
            Some(quote! {
                fn #function<'a: 'run, 'run, A: #bounds>(
                    api: &'a A,
                    context: super::super::__GqliftExecutionContext<'a, A>,
                    budget: ::std::option::Option<&'a ::gqlift::execution::ExecutionBudget>,
                    #input #(#parameters)*
                ) -> impl ::std::future::Future<Output = #output> + ::std::marker::Send + 'run {
                    async move {
                        #excluded
                        #wait
                        #result
                    }
                }
            })
        }).collect::<Vec<_>>();
        (
            quote!(#(#helpers)*),
            Self {
                schema,
                fields,
                has_inputs,
                shared_calls,
                ordered,
            },
        )
    }

    pub(super) fn execution(&self, roots: &[usize]) -> Execution<'a> {
        let Self {
            schema,
            fields,
            has_inputs,
            shared_calls,
            ordered,
        } = self;
        let schema = *schema;
        let fields = *fields;
        let has_inputs = *has_inputs;
        let selected = indices(roots, fields);
        let mut declarations = Vec::new();
        let mut calls = Vec::new();
        for &index in &selected {
            let field = &fields[index];
            let (function, input) = if let Some(function) = &shared_calls[index] {
                let function = if field.conditional {
                    quote!(#function::<A, #index>)
                } else {
                    quote!(#function::<A>)
                };
                let active = field.conditional.then(|| quote!(&inputs.selection,));
                let arguments = (!field.argument_definitions.is_empty()).then(|| {
                    let slot = inputs::slot(index);
                    quote!(&inputs.#slot,)
                });
                (function, quote!(#active #arguments))
            } else {
                let function = format_ident!("__gqlift_field_{index}");
                let input = has_inputs.then(|| quote!(inputs,));
                (quote!(#function::<A>), quote!(#input))
            };
            let mut arguments = Vec::new();
            if matches!(&field.resolution, super::Resolution::SubscriptionEvent) {
                arguments.push(quote!(event));
            }
            if let Some(selection) = field.composite() {
                let object = selection.output();
                let store = models(index);
                arguments.push(quote!(#store));
                for (owner_name, owner) in object.composite().members().filter(|_| !*ordered) {
                    let ready = signal(field.index, object, owner);
                    let model = field.model_type(schema, owner_name);
                    let ty = object.parent_type(&model);
                    declarations.push(quote!(let #ready: ::gqlift::wiring::output::ParentValue<#ty> = ::gqlift::wiring::output::ParentValue::new();));
                    arguments.push(quote!(&#ready));
                }
            }
            if let Some(parent) = &field.parent {
                if *ordered {
                    let store = models(parent.index());
                    arguments.push(parent.output().parent_borrow(
                        schema,
                        &field.owner,
                        &quote!(*#store),
                    ));
                } else {
                    let ready = signal(parent.index(), parent.output(), field.owner_type);
                    arguments.push(quote!(&#ready));
                }
            }
            calls.push(Execution::column(
                field,
                quote!(#function(api, context, budget, #input #(#arguments,)*)),
            ));
        }
        if *ordered {
            Execution::sequence(&calls)
        } else {
            // Parents precede descendants so both can run in the same poll.
            Execution::join(&calls).scoped(&quote!(#(#declarations)*))
        }
    }
}
