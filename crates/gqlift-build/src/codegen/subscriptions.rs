//! Registered source setup; event execution uses the ordinary shape machinery.

use super::{
    Error, Field, Ident, Schema, TokenStream, format_ident, names, quote, scalars,
    types::{self, OutputType},
};

pub(super) fn event_schema(
    schema: &Schema,
    models: &[Ident],
    options: super::Options<'_>,
) -> TokenStream {
    if schema.schema_definition.subscription.is_none() {
        return TokenStream::new();
    }
    let event_models = (!models.is_empty()).then(|| {
        quote! {
            impl<A: Schema> Models for __GqliftEventSchema<A> {
                #(type #models = ::std::sync::Arc<<A as Models>::#models>;)*
            }
        }
    });
    let asynchronous = (!options.async_guard_directives.is_empty()).then(|| quote! {
        async fn authorize_field_async(&self, _: AuthorizationContext<'_, Self>) -> ::gqlift::Result<()> {
            match self { Self::__Uninhabited(never, _) => match *never {} }
        }
    });
    // This uninhabited type only supplies shared event model layouts.
    // Event execution always invokes guards on the real application API.
    let visibility = options.introspection_visibility.then(|| quote! {
        fn visible_in_introspection(&self, _: &<Self as Schema>::Request, _: &'static TypeInfo) -> ::gqlift::Result<bool> {
            match self { Self::__Uninhabited(never, _) => match *never {} }
        }
    });
    let operation_guard = options.authorize_operation.then(|| quote! {
        fn authorize_operation(&self, _: OperationAuthorizationContext<'_, Self>) -> ::gqlift::Result<()> {
            match self { Self::__Uninhabited(never, _) => match *never {} }
        }
    });
    let guard = options.authorize_field.then(|| quote! {
        fn authorize_field(&self, _: &<Self as Schema>::Request, _: &'static FieldInfo, _: &::gqlift::ResponsePolicy) -> ::gqlift::Result<()> {
            match self { Self::__Uninhabited(never, _) => match *never {} }
        }
    });
    quote! {
        #[doc(hidden)]
        pub enum __GqliftEventSchema<A> {
            __Uninhabited(!, ::std::marker::PhantomData<fn() -> A>),
        }
        impl<A: Schema> Schema for __GqliftEventSchema<A> {
            type Request = <A as Schema>::Request;
            type Loaders = <A as Schema>::Loaders;
            #guard
            #operation_guard
            #asynchronous
            #visibility
        }
        #event_models
    }
}

pub(super) fn event_type(schema: &Schema, ty: &OutputType) -> TokenStream {
    event_type_at(schema, ty, &quote!(super::super::))
}
pub(super) fn event_shape(schema: &Schema, ty: &OutputType) -> TokenStream {
    event_shape_at(schema, ty, &quote!(super::super::))
}

pub(super) fn event_type_at(schema: &Schema, ty: &OutputType, prefix: &TokenStream) -> TokenStream {
    shared_type(schema, ty, false, prefix)
}
pub(super) fn event_shape_at(
    schema: &Schema,
    ty: &OutputType,
    prefix: &TokenStream,
) -> TokenStream {
    shared_type(schema, ty, true, prefix)
}
/// Unit query models and abstracts containing only those models need no sharing.
pub(super) fn shared_models(schema: &Schema, ty: &OutputType) -> bool {
    let name = ty.named();
    !types::is_leaf(schema, name)
        && !types::query_root(schema, name)
        && (!types::abstract_type(schema, name)
            || types::members(schema, name)
                .iter()
                .any(|member| !types::query_root(schema, member)))
}

fn shared_type(schema: &Schema, ty: &OutputType, shape: bool, prefix: &TokenStream) -> TokenStream {
    if !shared_models(schema, ty) {
        return if shape {
            types::shape(schema, ty)
        } else {
            types::rust_type(schema, ty, quote!(A), prefix)
        };
    }
    let required = match ty {
        OutputType::List { inner, .. } => {
            let inner = shared_type(schema, inner, shape, prefix);
            if shape {
                quote!(::gqlift::wiring::output::List<#inner>)
            } else {
                quote!(::std::vec::Vec<#inner>)
            }
        }
        OutputType::Named { name, .. } if types::abstract_type(schema, name) => {
            if shape {
                let layout = format_ident!("Layout_{name}");
                quote!(::gqlift::wiring::output::Abstract<#layout<#prefix __GqliftEventSchema<A>>>)
            } else {
                let module = format_ident!("{}", names::abstract_module(schema, name));
                let ty = names::type_ident(name);
                quote!(#prefix #module::#ty<#prefix __GqliftEventSchema<A>>)
            }
        }
        OutputType::Named { name, .. } => {
            let model = types::model_type_at(schema, name, &quote!(A), prefix);
            if shape {
                quote!(::gqlift::wiring::output::Object<::std::sync::Arc<#model>>)
            } else {
                quote!(::std::sync::Arc<#model>)
            }
        }
    };
    if shape {
        ty.nullability().wrap_shape(required)
    } else if ty.allows_domain_null() {
        quote!(::std::option::Option<#required>)
    } else {
        required
    }
}

fn prepare_mapper(schema: &Schema, ty: &OutputType, prefix: &TokenStream) -> TokenStream {
    if !ty.allows_domain_null()
        && let OutputType::Named { name, .. } = ty
        && !types::is_leaf(schema, name)
        && !types::abstract_type(schema, name)
    {
        quote!(::std::sync::Arc::new)
    } else {
        let value = prepare_value_at(schema, ty, &quote!(value), prefix);
        quote!(|value| #value)
    }
}

pub(super) fn prepare_value(schema: &Schema, ty: &OutputType, value: &TokenStream) -> TokenStream {
    prepare_value_at(schema, ty, value, &quote!(super::super::))
}
pub(super) fn prepare_value_at(
    schema: &Schema,
    ty: &OutputType,
    value: &TokenStream,
    prefix: &TokenStream,
) -> TokenStream {
    if !shared_models(schema, ty) {
        return value.clone();
    }
    if ty.allows_domain_null() {
        let mapper = prepare_mapper(schema, &ty.required(), prefix);
        return quote!(#value.map(#mapper));
    }
    match ty {
        OutputType::List { inner, .. } => {
            let mapper = prepare_mapper(schema, inner, prefix);
            quote!(#value.into_iter().map(#mapper).collect())
        }
        OutputType::Named { name, .. } if types::abstract_type(schema, name) => {
            let module = format_ident!("{}", names::abstract_module(schema, name));
            let ty = names::type_ident(name);
            let members = types::members(schema, name);
            let cases = members.iter().map(|name| {
                let variant = names::type_ident(name);
                let value = if types::query_root(schema, name) { quote!(value) } else { quote!(::std::sync::Arc::new(value)) };
                quote!(#prefix #module::#ty::#variant(value) => #prefix #module::#ty::#variant(#value),)
            }).collect::<Vec<_>>();
            quote!(match #value { #(#cases)* })
        }
        OutputType::Named { .. } => quote!(::std::sync::Arc::new(#value)),
    }
}

pub(super) fn method(name: &str) -> Ident {
    format_ident!("subscribe_{}", names::snake_case(name))
}

pub(super) fn borrow_scalar(ty: &OutputType) -> TokenStream {
    borrow_scalar_at(ty, &quote!(super::super::))
}
pub(super) fn borrow_scalar_at(ty: &OutputType, prefix: &TokenStream) -> TokenStream {
    let required = match ty {
        OutputType::List { inner, .. } => {
            let item = borrow_scalar_at(inner, prefix);
            quote!(|value| value.iter().map(#item).collect::<::std::vec::Vec<_>>())
        }
        OutputType::Named { name, .. } => {
            let codec = names::type_ident(name);
            quote!(<#prefix scalars::#codec as ::gqlift::scalar::Scalar>::borrow)
        }
    };
    if ty.allows_domain_null() {
        quote!(|value| value.as_ref().map(#required))
    } else {
        required
    }
}

fn arguments(root: &Field) -> TokenStream {
    if root.argument_definitions.is_empty() {
        quote!(())
    } else {
        let slot = format_ident!("arguments_{}", root.index);
        let view = super::inputs::view_method(&root.owner, &root.name);
        quote!(inputs.#slot.as_ref()
            .map_err(|source| ::gqlift::subscription::Error::Input { source: source.clone() })?.#view())
    }
}

#[derive(Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "Independent opt-in schema and execution capabilities."
)]
pub(super) struct Subscription<'a> {
    pub contracts: bool,
    pub operation_directives: bool,
    pub authorize_operation: bool,
    pub schema: &'a Schema,
    pub name: &'a str,
    pub root: &'a Field,
    pub input_parameter: &'a TokenStream,
    pub reborrow_inputs: bool,
    pub body: &'a TokenStream,
    pub uses_introspection: bool,
    pub bounds: &'a TokenStream,
}

/// Keep the default callback API identical apart from the runtime plan.
pub(super) fn default_stream(bounds: &TokenStream, dynamic: bool) -> TokenStream {
    let plan_parameter = dynamic.then(|| quote!(plan: &::gqlift::dynamic::Plan,));
    let plan_argument = dynamic.then(|| quote!(plan,));
    quote! {
        /// Decode variables and forward events with owned setup and event resources.
        /// The factory runs for setup and each event. Awaiting `send` applies
        /// backpressure; returning `ControlFlow::Break(())` unsubscribes.
        /// Drop this future to cancel setup, source polling, or event execution.
        ///
        /// # Errors
        /// Returns request policy, input, resource, source, or encoding failures.
        pub async fn stream<A, F, Fut, S, SendFut>(
            api: &A,
            #plan_parameter
            variables: &(impl ::gqlift::input::VariableValues + ?Sized),
            resources: F,
            send: S,
        ) -> ::std::result::Result<(), ::gqlift::subscription::Error>
        where
            A: #bounds,
            <A as Schema>::Request: ::std::marker::Send,
            <A as Schema>::Loaders: ::std::marker::Send,
            F: FnMut() -> Fut + ::std::marker::Send,
            Fut: ::std::future::Future<Output = ::gqlift::Result<(<A as Schema>::Request, <A as Schema>::Loaders)>> + ::std::marker::Send,
            S: FnMut(::gqlift::subscription::EncodedResponse) -> SendFut + ::std::marker::Send,
            SendFut: ::std::future::Future<Output = ::std::ops::ControlFlow<()>> + ::std::marker::Send,
        {
            stream_with_options(api, #plan_argument variables, ::gqlift::subscription::Options::default(), resources, send).await
        }
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "Keep source setup and the typed runner's generated contract together."
)]
pub(super) fn generate(sub: Subscription<'_>) -> Result<TokenStream, Error> {
    let Subscription {
        contracts,
        operation_directives,
        authorize_operation,
        schema,
        name,
        root,
        input_parameter,
        reborrow_inputs,
        body,
        uses_introspection,
        bounds,
    } = sub;
    let introspection_policy = uses_introspection.then(|| {
        quote! {
            if !api.allow_introspection(request) {
                return Err(::gqlift::subscription::Error::Request {
                    source: ::gqlift::wiring::introspection_disabled_error(),
                });
            }
        }
    });
    let operation_guard = super::guards::subscription_operation(authorize_operation);
    let guard = root
        .authorization
        .descriptor()
        .map(super::guards::Descriptor::setup);
    let module = names::operation(name)?;
    let object = super::groups::path(&root.owner, root.group.as_deref());
    let owner = names::object_module(&root.owner);
    let context = names::field_context(&root.name);
    let method = method(&root.name);
    let ty = root.output().ty();
    let output = types::rust_type(schema, &ty, quote!(A), &quote!(super::super::));
    let prepared = event_type(schema, &ty);
    let prepare = prepare_value(schema, &ty, &quote!(value));
    let sharing = shared_models(schema, &ty);
    let prepare_function = sharing.then(|| {
        quote! {
            fn __gqlift_prepare_value<A: Schema>(value: #output) -> #prepared { #prepare }
        }
    });
    let prepare_event = if sharing {
        quote!(__gqlift_prepare_value::<A>(event))
    } else if !ty.allows_domain_null()
        && matches!(&ty, OutputType::Named { name, .. } if types::query_root(schema, name))
    {
        // Keep the unit type check explicit; a bare `event` tail expression triggers
        // Clippy's semicolon_if_nothing_returned lint in the generated method.
        quote!(let () = event;)
    } else {
        quote!(event)
    };
    let args = arguments(root);
    let operation = if input_parameter.is_empty() {
        quote!(operation())
    } else {
        quote!(inputs.operation())
    };
    let selection = root.occurrence_view();
    let operation_field =
        operation_directives.then(|| quote!(operation: #operation, __selection: #selection,));
    let unused_inputs = (root.argument_definitions.is_empty() && !input_parameter.is_empty())
        .then(|| quote!(let _ = inputs;));
    let has_inputs = !input_parameter.is_empty();
    let input_argument = has_inputs.then(|| quote!(inputs,));
    let stream_input = has_inputs.then(|| quote!(&inputs,));
    let decode = if has_inputs {
        quote!(let inputs = decode(variables)?;)
    } else {
        quote!(::gqlift::input::VariableValues::validate(variables)?;)
    };
    let input_field = has_inputs.then(|| quote!(inputs: &'a Inputs<'a>,));
    let endpoint_decode = if has_inputs {
        quote!(let inputs = <Self as ::gqlift::contract::OperationType>::decode(variables)?;)
    } else {
        quote!(<Self as ::gqlift::contract::OperationType>::decode(variables)?;)
    };
    let endpoint_inputs = has_inputs.then(|| quote!(inputs: &inputs,));
    let borrow_inputs = (has_inputs && reborrow_inputs)
        .then(|| quote!(let reborrowed_inputs = self.inputs.__gqlift_reborrow();));
    let event_inputs = if !has_inputs {
        None
    } else if reborrow_inputs {
        Some(quote!(&reborrowed_inputs,))
    } else {
        Some(quote!(self.inputs,))
    };
    let custom = scalars::custom(schema, ty.named());
    let borrow_event = custom.then(|| {
        let value = borrow_scalar(&ty);
        quote!(let borrowed_event = event.as_ref().map(#value).map_err(::std::clone::Clone::clone);)
    });
    let event_value = if custom {
        quote!(borrowed_event)
    } else {
        quote!(::std::clone::Clone::clone(event))
    };
    let event_execution = quote! {
        #borrow_inputs
        #borrow_event
        let event = #event_value;
        let response = ::gqlift::execution::optional_query(budget, ::gqlift::wiring::drive_with(
            || __gqlift_work::<A>(self.api, context, budget, #event_inputs event, &mut self.storage),
            context.loaders, context.request,
        )).await;
    };
    let endpoint_bridge = contracts.then(|| quote! {
        impl<A: #bounds> ::gqlift::contract::Subscribe<A> for Op
        where <A as Schema>::Request: Send, <A as Schema>::Loaders: Send {
            type Request = <A as Schema>::Request;
            type Loaders = <A as Schema>::Loaders;
            async fn stream<F, Fut, S, SendFut>(
                api: &A,
                variables: &(impl ::gqlift::contract::EndpointInput + ?Sized),
                projection: Option<::gqlift::contract::Projection>,
                options: ::gqlift::subscription::Options,
                mut resources: F,
                mut send: S,
            ) -> Result<(), ::gqlift::subscription::Error>
            where
                F: FnMut() -> Fut + Send,
                Fut: Future<Output = ::gqlift::Result<(<A as Schema>::Request, <A as Schema>::Loaders)>> + Send,
                S: FnMut(::gqlift::contract::SubscriptionEvent) -> SendFut + Send,
                SendFut: Future<Output = ::std::ops::ControlFlow<()>> + Send,
            {
                struct EndpointExecution<'a, A: Schema> {
                    api: &'a A,
                    #input_field
                    storage: Storage<A>,
                    projection: Option<::gqlift::contract::Projection>,
                }
                impl<'a, A: #bounds> ::gqlift::wiring::subscription::Executor<#output> for EndpointExecution<'a, A>
                where <A as Schema>::Request: Send, <A as Schema>::Loaders: Send {
                    type Request = <A as Schema>::Request;
                    type Loaders = <A as Schema>::Loaders;
                    type Event = #prepared;
                    fn prepare(event: #output) -> Self::Event { #prepare_event }
                    async fn execute(
                        &mut self,
                        context: ::gqlift::BorrowedResolverContext<'_, <A as Schema>::Request, <A as Schema>::Loaders>,
                        event: &::gqlift::Result<Self::Event>,
                        budget: Option<&::gqlift::execution::ExecutionBudget>,
                    ) -> Result<::gqlift::subscription::EncodedResponse, ::gqlift::subscription::Error> {
                        #event_execution
                        let mut body = Vec::new();
                        response.encode_endpoint_into(::gqlift::contract::EndpointEncoding::builder(&mut body).maybe_projection(self.projection.as_ref()).maybe_encoding_budget(budget).build())
                            .map_err(|source| ::gqlift::subscription::Error::Endpoint { source })?;
                        Ok(::gqlift::subscription::EncodedResponse { body, status: ::gqlift::operation::ExecutionStatus::Success })
                    }
                    fn reset(&mut self) { self.storage.reset(); }
                }
                #endpoint_decode
                let mut setup_deadline = options.timeout.as_ref().map(::gqlift::subscription::Timeout::start);
                let (request, setup_loaders) = ::gqlift::wiring::subscription::with_deadline(
                    &mut setup_deadline,
                    resources(),
                )
                .await?
                .map_err(|source| ::gqlift::subscription::Error::Context { source })?;
                let source = ::gqlift::wiring::subscription::with_deadline(
                    &mut setup_deadline,
                    subscribe(api, &request, #stream_input &setup_loaders),
                )
                .await??;
                drop(setup_deadline);
                let execution = EndpointExecution { api, #endpoint_inputs storage: Storage::default(), projection };
                let mut runner = ::gqlift::wiring::subscription::Runner::new(source, execution, resources);
                runner = runner.with_on_error(options.on_error);
                if let Some(limits) = options.limits { runner = runner.with_limits(limits); }
                if let Some(timeout) = options.timeout { runner = runner.with_timeout(timeout); }
                drop(setup_loaders);
                if send(::gqlift::contract::SubscriptionEvent::Ready).await.is_break() { return Ok(()); }
                while let Some(response) = runner.next().await? {
                    if send(::gqlift::contract::SubscriptionEvent::Data(response.body)).await.is_break() { break; }
                }
                Ok(())
            }
        }
    });
    let stream_execution = quote! {
                let mut setup_deadline = options.timeout.as_ref().map(::gqlift::subscription::Timeout::start);
                let (request, setup_loaders) = ::gqlift::wiring::subscription::with_deadline(
                    &mut setup_deadline,
                    resources(),
                )
                .await?
                .map_err(|source| ::gqlift::subscription::Error::Context { source })?;
                let mut subscription = ::gqlift::wiring::subscription::with_deadline(
                    &mut setup_deadline,
                    run(api, &request, #stream_input &setup_loaders, resources),
                )
                .await??;
                drop(setup_deadline);
                subscription = subscription.with_on_error(options.on_error);
                if let Some(limits) = options.limits { subscription = subscription.with_limits(limits); }
                if let Some(timeout) = options.timeout { subscription = subscription.with_timeout(timeout); }
                drop(setup_loaders);
                while let Some(response) = subscription.next().await? {
                    if send(response).await.is_break() { break; }
                }
                Ok(())
    };
    let default_stream = default_stream(bounds, false);
    let stream_body = if operation_directives {
        quote!(stream_with_context(api, variables, options, move |_| resources(), send).await)
    } else {
        quote!(#decode #stream_execution)
    };
    let contextual_stream = operation_directives.then(|| {
        quote! {
                /// Stream with typed operation directives available to setup and per-event resource factories.
                /// Directive coercion finishes before the first resource factory call.
                ///
                /// # Errors
                /// Returns input, policy, source, resource, timeout, or encoding failures.
                pub async fn stream_with_context<A, F, Fut, S, SendFut>(
                    api: &A,
                    variables: &(impl ::gqlift::input::VariableValues + ?Sized),
                    options: ::gqlift::subscription::Options,
                    mut resources: F,
                    mut send: S,
                ) -> ::std::result::Result<(), ::gqlift::subscription::Error>
                where A: #bounds, <A as Schema>::Request: Send, <A as Schema>::Loaders: Send,
                    F: for<'input> FnMut(super::super::OperationContext<'input>) -> Fut + Send,
                    Fut: Future<Output = ::gqlift::Result<(<A as Schema>::Request, <A as Schema>::Loaders)>> + Send,
                    S: FnMut(::gqlift::subscription::EncodedResponse) -> SendFut + Send,
                    SendFut: Future<Output = ::std::ops::ControlFlow<()>> + Send,
                {
                    #decode
                    let operation = #operation;
                    let mut resources = || resources(operation);
                    #stream_execution
                }

        }
    });
    Ok(quote! {
        /// A registered subscription. Bind inputs and call `run` with setup loaders
        /// and an async event-resource factory. The returned runner's `next` method
        /// executes and encodes one event. Drop the runner to unsubscribe.
        /// `subscribe` and `execute_event` expose the same lifecycle at a lower level.
        pub mod #module {
            #body

            #endpoint_bridge

            #prepare_function

            #default_stream
            /// Stream with optional fresh execution limits and setup/event timeouts.
            ///
            /// # Errors
            /// Returns input, policy, source, resource, timeout, or encoding failures.
            pub async fn stream_with_options<A, F, Fut, S, SendFut>(
                api: &A,
                variables: &(impl ::gqlift::input::VariableValues + ?Sized),
                options: ::gqlift::subscription::Options,
                mut resources: F,
                mut send: S,
            ) -> ::std::result::Result<(), ::gqlift::subscription::Error>
            where
                A: #bounds,
                <A as Schema>::Request: ::std::marker::Send,
                <A as Schema>::Loaders: ::std::marker::Send,
                F: FnMut() -> Fut + ::std::marker::Send,
                Fut: ::std::future::Future<Output = ::gqlift::Result<(<A as Schema>::Request, <A as Schema>::Loaders)>> + ::std::marker::Send,
                S: FnMut(::gqlift::subscription::EncodedResponse) -> SendFut + ::std::marker::Send,
                SendFut: ::std::future::Future<Output = ::std::ops::ControlFlow<()>> + ::std::marker::Send,
            {
                #stream_body
            }

            #contextual_stream

            /// Establish the event source. Keep the API, request, and inputs alive
            /// until the source is dropped. This function starts no background task.
            /// Setup loaders are driven until setup completes and may then be dropped.
            /// The returned source cannot borrow those loaders. Source polling uses
            /// application services directly; event execution gets its own loaders.
            ///
            /// # Errors
            /// Returns request policy denial, invalid root arguments, or the application's setup failure.
            pub async fn subscribe<'a, A: #bounds>(
                api: &'a A,
                request: &'a <A as Schema>::Request,
                #input_parameter
                setup_loaders: &<A as Schema>::Loaders,
            ) -> ::std::result::Result<::gqlift::subscription::Source<'a, #output>, ::gqlift::subscription::Error> {
                #introspection_policy
                #unused_inputs
                let cx = super::super::objects::#owner::context::#context::<A> {
                    parent: (), args: #args, request, #operation_field response: &::gqlift::ResponsePolicy::STREAM,
                };
                #operation_guard
                #guard
                ::gqlift::wiring::drive_with(
                    || <A as super::super::objects::#object>::#method(api, cx, setup_loaders),
                    setup_loaders, request,
                ).await.map_err(|source| ::gqlift::subscription::Error::Source { source })
            }

            struct Execution<'a, A: Schema> {
                api: &'a A,
                #input_field
                storage: Storage<A>,
            }
            impl<'a, A: #bounds> ::gqlift::wiring::subscription::Executor<#output> for Execution<'a, A>
            where <A as Schema>::Request: ::std::marker::Send, <A as Schema>::Loaders: ::std::marker::Send {
                type Request = <A as Schema>::Request;
                type Loaders = <A as Schema>::Loaders;
                type Event = #prepared;
                fn prepare(event: #output) -> Self::Event { #prepare_event }
                async fn execute(
                    &mut self,
                    context: ::gqlift::BorrowedResolverContext<'_, <A as Schema>::Request, <A as Schema>::Loaders>,
                    event: &::gqlift::Result<Self::Event>,
                    budget: Option<&::gqlift::execution::ExecutionBudget>,
                ) -> ::std::result::Result<::gqlift::subscription::EncodedResponse, ::gqlift::subscription::Error> {
                    #event_execution
                    let mut body = Vec::new();
                    let status = response.encode_into_budgeted(budget, &mut body)?.status;
                    Ok(::gqlift::subscription::EncodedResponse { body, status })
                }
                fn reset(&mut self) { self.storage.reset(); }
            }

            /// Own a source and reusable storage while borrowing subscription-lived state.
            /// Call `next` to obtain owned response bytes; dropping the runner unsubscribes.
            pub struct Subscription<'a, A: Schema, F>(
                ::gqlift::wiring::subscription::Runner<'a, #output, #prepared, Execution<'a, A>, F>,
            );

            impl<A, F, Fut> Subscription<'_, A, F>
            where
                A: #bounds,
                <A as Schema>::Request: ::std::marker::Send,
                <A as Schema>::Loaders: ::std::marker::Send,
                F: FnMut() -> Fut + ::std::marker::Send,
                Fut: ::std::future::Future<Output = ::gqlift::Result<(<A as Schema>::Request, <A as Schema>::Loaders)>> + ::std::marker::Send,
            {
                /// Select GraphQL error behavior for every event and retry.
                #[must_use]
                pub fn with_on_error(mut self, on_error: ::gqlift::execution::ErrorBehavior) -> Self {
                    self.0 = self.0.with_on_error(on_error);
                    self
                }
                /// Apply fresh execution limits to every event and retry.
                #[must_use]
                pub fn with_limits(mut self, limits: ::gqlift::execution::ExecutionLimits) -> Self {
                    self.0 = self.0.with_limits(limits);
                    self
                }
                /// Apply a fresh per-event execution timeout (not applied while awaiting source events).
                #[must_use]
                pub fn with_timeout(mut self, timeout: ::gqlift::subscription::Timeout) -> Self {
                    self.0 = self.0.with_timeout(timeout);
                    self
                }
                /// Await one source item, create fresh resources, execute, and encode.
                /// Events execute sequentially in source order. The runner does not prefetch;
                /// a slow event delays subsequent events on this subscription.
                /// Event resources and retained models are released before returning bytes.
                /// This method is cancellation safe: dropping its future releases attempt-local
                /// resources and retains the received event. The next call retries that event
                /// with fresh resources before polling the source again. Resolver and factory
                /// side effects may therefore run more than once. The pending event is released
                /// after an encoded response, terminal failure, or dropping the runner.
                /// Dropping the runner cancels the source too. No background work is spawned.
                ///
                /// # Errors
                /// Source, resource-factory, and encoding failures terminate the runner.
                /// GraphQL field errors are encoded in a successful event response.
                pub fn next(&mut self) -> impl ::std::future::Future<Output = ::std::result::Result<::std::option::Option<::gqlift::subscription::EncodedResponse>, ::gqlift::subscription::Error>> + ::std::marker::Send {
                    self.0.next()
                }
            }

            /// Establish a source and let an asynchronous factory supply fresh event resources.
            /// When inputs are present, callers bind and retain them: unlike query/mutation
            /// execution with temporary decoded inputs, a source can borrow inputs for the
            /// entire subscription, so owning them inside the runner would be self-referential.
            /// The setup loaders are separate and may be dropped when this call returns.
            ///
            /// # Errors
            /// Returns request policy denial, invalid root arguments, or the application's setup failure.
            pub async fn run<'a, A, F, Fut>(
                api: &'a A,
                request: &'a <A as Schema>::Request,
                #input_parameter
                setup_loaders: &<A as Schema>::Loaders,
                event_context: F,
            ) -> ::std::result::Result<Subscription<'a, A, F>, ::gqlift::subscription::Error>
            where
                A: #bounds,
                <A as Schema>::Request: ::std::marker::Send,
                <A as Schema>::Loaders: ::std::marker::Send,
                F: FnMut() -> Fut + ::std::marker::Send,
                Fut: ::std::future::Future<Output = ::gqlift::Result<(<A as Schema>::Request, <A as Schema>::Loaders)>> + ::std::marker::Send,
            {
                let source = subscribe(api, request, #input_argument setup_loaders).await?;
                let execution = Execution { api, #input_argument storage: Storage::default() };
                Ok(Subscription(::gqlift::wiring::subscription::Runner::new(source, execution, event_context)))
            }
        }
    })
}
