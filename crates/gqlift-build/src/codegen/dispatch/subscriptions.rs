//! Subscription source setup and shared event execution.

use super::{
    super::{
        self as codegen, Ident, TokenStream, format_ident, inputs, quote,
        types::{OutputType, abstract_type, members, store_type},
    },
    ColumnCode, DispatchContext, FieldTable,
};

/// Generated subscription event columns, helpers, and source dispatch.
#[derive(Default)]
pub(super) struct Generated {
    pub columns: ColumnCode,
    pub helpers: Vec<TokenStream>,
    pub dispatch: Vec<TokenStream>,
}

struct Source<'a> {
    owner: &'a str,
    owner_id: usize,
    name: &'a str,
    definition: &'a apollo_compiler::ast::FieldDefinition,
    ty: OutputType,
    object_id: Option<usize>,
    shape: TokenStream,
    column: Ident,
    execution: Ident,
}

struct Event {
    execution: Ident,
    column: Ident,
    shape: TokenStream,
    response_shape: TokenStream,
    models: TokenStream,
    output: TokenStream,
    prepared: TokenStream,
    prepare: TokenStream,
    parents: TokenStream,
    leaf_complete: TokenStream,
    leaf_write: TokenStream,
    reset_models: Option<TokenStream>,
    value_expression: TokenStream,
    lookahead: Option<TokenStream>,
}

pub(super) fn generate(cx: &DispatchContext<'_>, table: &mut FieldTable) -> Generated {
    let mut out = Generated::default();
    let Some((owner, owner_id)) = cx.subscription_root else {
        return out;
    };
    let mut shapes = std::collections::BTreeMap::new();
    for (name, definition) in cx.subscription_fields {
        let ty = OutputType::from_field(cx.schema, definition);
        let object_id = cx.names.iter().position(|&name| name == ty.named());
        let shape = codegen::subscriptions::event_shape_at(cx.schema, &ty, &quote!(super::));
        let next_shape = shapes.len();
        let guarded = cx
            .guards
            .field(owner, name)
            .is_some_and(|field| field.asynchronous);
        let shape_id = *shapes
            .entry((shape.to_string(), object_id, guarded.then_some(name)))
            .or_insert(next_shape);
        let source = Source {
            owner,
            owner_id,
            name,
            definition,
            ty,
            object_id,
            shape,
            column: format_ident!("Event_{shape_id}"),
            execution: format_ident!("EventExecution_{shape_id}"),
        };
        let (index, args, guard) = source.register_field(cx, table);
        if shape_id == next_shape {
            let event = source.event(cx);
            event.register(&mut out.columns);
            out.helpers.push(event.emit(cx));
        }
        source.emit(cx, &mut out, index, &args, &guard);
    }
    out
}

impl Source<'_> {
    fn register_field(
        &self,
        cx: &DispatchContext<'_>,
        table: &mut FieldTable,
    ) -> (usize, TokenStream, TokenStream) {
        let DispatchContext {
            schema,
            names,
            authorize_field,
            guards,
            ..
        } = *cx;
        let owner = self.owner;
        let owner_id = self.owner_id;
        let name = self.name;
        let definition = self.definition;
        let object_id = self.object_id;
        let output_name = self.ty.named();
        let argument_values = (!definition.arguments.is_empty()).then(|| {
            inputs::values(
                owner,
                cx.argument_buffers.get(owner, name),
                &TokenStream::new(),
            )
        });
        let args_meta = argument_values
            .as_ref()
            .map_or_else(|| quote!(&[]), |values| quote!(#values::ARGUMENTS));
        let object_meta = object_id.map_or(quote!(None), |id| quote!(Some(#id)));
        let concrete_ids = members(schema, output_name)
            .iter()
            .map(|name| {
                names
                    .iter()
                    .position(|&candidate| candidate == name)
                    .unwrap()
            })
            .collect::<Vec<_>>();
        let metadata = quote!(::gqlift::dynamic::Field { owner: #owner_id, name: #name, arguments: #args_meta, output: #object_meta, objects: &[#(#concrete_ids),*] });
        let descriptor = guards.field(owner, name);
        let guard = descriptor.map_or_else(TokenStream::new, codegen::guards::Descriptor::setup);
        let guard_field =
            authorize_field.then(|| &descriptor.expect("source guard descriptor").ident);
        let entry = table.push(
            metadata,
            argument_values.as_ref(),
            guard_field.map(|field| quote!(&super::#field)),
        );
        let args = if let Some(variant) = entry.argument_variant {
            let view = inputs::view_method(owner, name);
            quote!({ let Arguments::#variant(values) = arguments else { unreachable!("source arguments") }; values.#view() })
        } else {
            quote!({
                let _ = arguments;
            })
        };
        (entry.index, args, guard)
    }

    fn event(&self, cx: &DispatchContext<'_>) -> Event {
        let DispatchContext {
            schema,
            authorize_field,
            requested_lookahead,
            ..
        } = *cx;
        let ty = &self.ty;
        let object_id = self.object_id;
        let output_name = ty.named();
        let output = codegen::types::rust_type(schema, ty, quote!(A), &quote!(super::));
        let prepared = codegen::subscriptions::event_type_at(schema, ty, &quote!(super::));
        let prepare = if !ty.allows_domain_null()
            && matches!(ty, OutputType::Named { name, .. } if codegen::types::query_root(schema, name))
        {
            quote!(let () = event;)
        } else {
            codegen::subscriptions::prepare_value_at(schema, ty, &quote!(event), &quote!(super::))
        };
        let models = object_id.map_or(quote!(()), |_| {
            store_type(schema, output_name, &quote!(super::__GqliftEventSchema<A>))
        });
        let (parents, leaf_complete, leaf_write) = self.topology(cx);
        let reset_models = object_id.map(|_| quote!(self.models.clear();));
        let clone_event = if codegen::scalars::custom(schema, output_name) {
            let borrow = codegen::subscriptions::borrow_scalar_at(ty, &quote!(super::));
            quote!(event.as_ref().map(#borrow).map_err(Clone::clone))
        } else {
            quote!(event.clone())
        };
        let lookahead = (!requested_lookahead.is_empty())
            .then(|| quote!(lookahead: ::gqlift::lookahead::Lookahead::empty(),));
        let list_check = codegen::invocation::list_check(ty);
        let authorize = authorize_field.then(|| {
            quote!(__gqlift_authorize::<A>(
                Api { resolver: api, context, budget, #lookahead },
                self.inputs.plan.execution_selections()[self.inputs.plan.roots()[0]].field,
            ))
        });
        let value_expression = if let Some(guard) = cx
            .guards
            .field(self.owner, self.name)
            .filter(|field| field.asynchronous)
        {
            let field = &guard.ident;
            let directives = cx.operation_context.then(|| quote!(context.operation,));
            let sync = authorize.map(|call| quote!(#call?;));
            quote!(::gqlift::execution::ready_async(budget, || async {
                #sync
                ::gqlift::wiring::drive_with(|| api.authorize_field_async(super::AuthorizationContext::__gqlift_new(
                    context.request, context.loaders, &super::#field, context.response, #directives
                )), context.loaders, context.request).await?;
                #clone_event
            }, #list_check).await)
        } else {
            let value = authorize.map_or_else(
                || clone_event.clone(),
                |call| quote!(#call.and_then(|()| #clone_event)),
            );
            quote!(::gqlift::execution::ready(budget, || #value, #list_check))
        };
        let response_shape = codegen::types::response_shape(schema, ty);
        Event {
            execution: self.execution.clone(),
            column: self.column.clone(),
            shape: self.shape.clone(),
            response_shape,
            models,
            output,
            prepared,
            prepare,
            parents,
            leaf_complete,
            leaf_write,
            reset_models,
            value_expression,
            lookahead,
        }
    }

    fn topology(&self, cx: &DispatchContext<'_>) -> (TokenStream, TokenStream, TokenStream) {
        let schema = cx.schema;
        let output_name = self.ty.named();
        let object_id = self.object_id;
        if let Some(id) = object_id {
            let parent = format_ident!("Shared_{id}");
            if abstract_type(schema, output_name) {
                (
                    quote!(Some(Parents::#parent(&self.models))),
                    quote!(|row, cx| object(*row, cx)),
                    quote!(|row, output| object(*row, output)),
                )
            } else {
                (
                    quote!(Some(Parents::#parent(&self.models))),
                    quote!(|row, cx| object(::gqlift::wiring::output::ObjectRow { object: #id, index: row.0 }, cx)),
                    quote!(|row, output| object(::gqlift::wiring::output::ObjectRow { object: #id, index: row.0 }, output)),
                )
            }
        } else {
            (
                quote!(None),
                quote!(|_, _| ::gqlift::wiring::output::CompletionStatus::Complete),
                quote!(|_, _| Ok(())),
            )
        }
    }

    fn emit(
        &self,
        cx: &DispatchContext<'_>,
        out: &mut Generated,
        index: usize,
        args: &TokenStream,
        guard: &TokenStream,
    ) {
        let owner = self.owner;
        let name = self.name;
        let execution = &self.execution;
        let module_output =
            codegen::types::rust_type(cx.schema, &self.ty, quote!(A), &quote!(super::super::));
        let module_prepared = codegen::subscriptions::event_type(cx.schema, &self.ty);
        let module = format_ident!("subscription_{}", codegen::names::snake_case(name));
        let owner_module = codegen::names::object_module(owner);
        let owner_trait = codegen::groups::path(owner, cx.groups.get(owner, name));
        let context = codegen::names::field_context(name);
        let method = codegen::subscriptions::method(name);
        out.dispatch.push(quote! {
            #index => {
                let mut setup_deadline = options.timeout.as_ref().map(::gqlift::subscription::Timeout::start);
                let (request, setup_loaders) = ::gqlift::wiring::subscription::with_deadline(
                    &mut setup_deadline,
                    resources(),
                )
                .await?
                .map_err(|source| ::gqlift::subscription::Error::Context { source })?;
                let mut runner = ::gqlift::wiring::subscription::with_deadline(
                    &mut setup_deadline,
                    #module::run(api, &request, &inputs, &setup_loaders, resources),
                )
                .await??;
                drop(setup_deadline);
                runner = runner.with_on_error(options.on_error);
                if let Some(limits) = options.limits { runner = runner.with_limits(limits); }
                if let Some(timeout) = options.timeout { runner = runner.with_timeout(timeout); }
                drop(setup_loaders);
                while let Some(response) = runner.next().await? {
                    if send(response).await.is_break() { break; }
                }
                Ok(())
            }
        });
        let operation_guard = codegen::guards::subscription_operation(cx.authorize_operation);
        let operation_field = cx
            .operation_context
            .then(|| quote!(operation: inputs.operation(), __selection: inputs.selected.occurrences(inputs.plan.roots()[0]),));
        out.helpers.push(quote! {
            /// Runtime selection execution for this subscription source.
            pub mod #module {
                use super::*;
                /// Shared typed event executor for this source's output shape.
                /// This entry point borrows inputs and source data for the same
                /// lifetime; the executor keeps those lifetimes independent internally.
                pub type Execution<'a, A> = super::#execution<'a, 'a, A>;
                /// Open this source using a runtime subscription plan and bound inputs.
                ///
                /// # Errors
                /// Returns input, request policy, or source setup failures.
                pub async fn run<'a, A, F, Fut>(api: &'a A, request: &'a <A as Schema>::Request, inputs: &'a Inputs<'a>, setup_loaders: &<A as Schema>::Loaders, resources: F)
                    -> Result<::gqlift::wiring::subscription::Runner<'a, #module_output, #module_prepared, Execution<'a, A>, F>, ::gqlift::subscription::Error>
                where A: AllResolvers, <A as Schema>::Request: Send, <A as Schema>::Loaders: Send,
                    F: FnMut() -> Fut + Send,
                    Fut: Future<Output = ::gqlift::Result<(<A as Schema>::Request, <A as Schema>::Loaders)>> + Send {
                    if inputs.plan.kind() != ::gqlift::operation::Kind::Subscription || inputs.plan.roots().len() != 1 || inputs.plan.execution_selections()[inputs.plan.roots()[0]].field != #index {
                        return Err(::gqlift::subscription::Error::NotSubscription);
                    }
                    if inputs.plan.uses_introspection() && !api.allow_introspection(request) {
                        return Err(::gqlift::subscription::Error::Request { source: ::gqlift::wiring::introspection_disabled_error() });
                    }
                    let arguments = inputs.arguments[inputs.plan.roots()[0]].as_ref().map_err(|source| ::gqlift::subscription::Error::Input { source: source.clone() })?;
                    let cx = objects::#owner_module::context::#context::<A> { parent: (), args: #args, request, #operation_field response: &::gqlift::ResponsePolicy::STREAM };
                    #operation_guard
                    #guard
                    let source = ::gqlift::wiring::drive_with(|| <A as objects::#owner_trait>::#method(api, cx, setup_loaders), setup_loaders, request).await.map_err(|source| ::gqlift::subscription::Error::Source { source })?;
                    Ok(::gqlift::wiring::subscription::Runner::new(source, Execution { api, inputs, storage: Storage::default(), models: Default::default(), event: ::std::marker::PhantomData }, resources))
                }
            }
        });
    }
}

impl Event {
    fn register(&self, columns: &mut ColumnCode) {
        let Self {
            column,
            response_shape,
            leaf_complete,
            leaf_write,
            ..
        } = self;
        columns
            .variants
            .push(quote!(#column(::gqlift::wiring::output::Column<'a, #response_shape>),));
        columns
            .is_clean
            .push(quote!(Self::#column(column) => column.is_clean(),));
        columns
            .complete
            .push(quote!(Self::#column(column) => column.complete(row, cx, #leaf_complete),));
        columns
            .write
            .push(quote!(Self::#column(column) => column.write(row, output, #leaf_write),));
    }

    fn event_arguments(has_custom_arguments: bool) -> (Option<TokenStream>, TokenStream) {
        let borrow_arguments = has_custom_arguments.then(|| {
            quote! {
                let reborrowed_arguments: ::std::vec::Vec<_> = self.inputs.arguments
                    .iter()
                    .map(|argument| argument.as_ref().map(Arguments::__gqlift_reborrow).map_err(::std::clone::Clone::clone))
                    .collect();
            }
        });
        let arguments = if has_custom_arguments {
            quote!(&reborrowed_arguments)
        } else {
            quote!(&self.inputs.arguments)
        };
        (borrow_arguments, arguments)
    }

    fn emit(&self, cx: &DispatchContext<'_>) -> TokenStream {
        let has_custom_arguments = cx.has_custom_arguments;
        let mask = cx.introspection_visibility.then(|| quote!(, visibility));
        let reject = quote! {
            let mut body = Vec::new();
            let result = ::gqlift::wiring::context_rejected::<::gqlift::dynamic::Data<Column<'_>>>(error).encode_into_budgeted(budget, &mut body)?;
            return Ok(::gqlift::subscription::EncodedResponse { body, status: result.status });
        };
        let prepare_visibility = cx.introspection_visibility.then(|| quote! {
            if self.inputs.plan.uses_introspection() {
                if let Err(error) = super::__gqlift_prepare_visibility(api, context.request, visibility, response_policy) {
                    #reject
                }
            }
            let context = context.with_introspection(visibility);
        });
        let Self {
            execution,
            models,
            output,
            prepared,
            prepare,
            reset_models,
            value_expression,
            shape,
            column,
            parents,
            lookahead,
            ..
        } = self;
        let attach_operation = cx.operation_context.then(|| {
            quote! {
                let operation = self.inputs.operation.__gqlift_reborrow();
                let root = self.inputs.plan.roots()[0];
                let context = context.with_operation(::gqlift::wiring::directives::ResolverDirectives::new(operation.context())
                    .with_occurrences(self.inputs.selected.occurrences(root)));
            }
        });
        let authorize = cx.authorize_operation.then(|| quote! {
            if let Err(error) = super::OperationAuthorizationContext::__gqlift_check(api, context.request, response_policy, context.operation.operation) {
                #reject
            }
        });
        let (borrow_arguments, arguments) = Self::event_arguments(has_custom_arguments);
        quote! {
            /// Typed event executor retained by the shared subscription runner.
            #[doc(hidden)]
            // Input/API borrows and source event borrows are independent.
            // Invariant custom scalar values retain their source lifetime;
            // each attempt reborrows them through the codec's borrow method.
            pub struct #execution<'a, 'event, A: Schema> {
                event: ::std::marker::PhantomData<&'event ()>,
                api: &'a A,
                inputs: &'a Inputs<'a>,
                storage: Storage<A>,
                models: #models,
            }
            impl<'a, A: AllResolvers> ::gqlift::wiring::subscription::Executor<#output> for #execution<'_, 'a, A>
            where <A as Schema>::Request: Send, <A as Schema>::Loaders: Send {
                type Request = <A as Schema>::Request;
                type Loaders = <A as Schema>::Loaders;
                type Event = #prepared;
                fn prepare(event: #output) -> Self::Event { #prepare }
                async fn execute(&mut self, context: ::gqlift::BorrowedResolverContext<'_, <A as Schema>::Request, <A as Schema>::Loaders>, event: &::gqlift::Result<Self::Event>, budget: Option<&::gqlift::execution::ExecutionBudget>) -> Result<::gqlift::subscription::EncodedResponse, ::gqlift::subscription::Error> {
                    let api = self.api;
                    if self.inputs.plan.uses_introspection() && !api.allow_introspection(context.request) {
                        let mut body = Vec::new();
                        let result = ::gqlift::wiring::introspection_disabled::<::gqlift::dynamic::Data<Column<'_>>>().encode_into_budgeted(budget, &mut body)?;
                        return Ok(::gqlift::subscription::EncodedResponse { body, status: result.status });
                    }
                    let (destinations, response_policy #mask) = self.storage.destinations(self.inputs.plan, &self.inputs.selected);
                    let context = context.with_response(response_policy);
                    #attach_operation
                    #authorize
                    #prepare_visibility
                    let event = #value_expression;
                    let column = ::gqlift::wiring::output::publish::<#shape>(::std::iter::once(event), &mut self.models).into_response();
                    let publication = ::gqlift::dynamic::Publication { column: Column::#column(column), parents: #parents };
                    #borrow_arguments
                    let operation = ::gqlift::dynamic::execute_event::<DynamicSchema<A>>(
                        Api { resolver: api, context, budget, #lookahead }, self.inputs.plan, &self.inputs.selected, #arguments, destinations, publication);
                    let response = ::gqlift::execution::drive(
                        operation,
                        context.loaders,
                        context.request,
                    ).await;
                    let mut body = Vec::new();
                    let response = ::gqlift::wiring::with_response_policy(response, response_policy, ::gqlift::operation::Kind::Subscription);
                    let result = response.encode_into_budgeted(budget, &mut body)?;
                    Ok(::gqlift::subscription::EncodedResponse { body, status: result.status })
                }
                fn reset(&mut self) { #reset_models self.storage.reset(); }
            }
        }
    }
}
