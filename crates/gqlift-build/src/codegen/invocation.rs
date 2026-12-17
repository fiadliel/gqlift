//! Build resolver invocations, admission, and selection authorization together.

use apollo_compiler::ast::FieldDefinition;

use super::{
    Field, FieldResolver, Ident, ParentCardinality, Resolution, Schema, TokenStream, format_ident,
    inputs, method, quote,
    resolution::Helper,
    types::{OutputType, model_type, query_root, rust_type as output_type},
};

#[derive(Clone, Copy)]
pub(super) enum Parent {
    Binding,
    Root,
}

/// Receiver and schema paths vary between object helpers and dynamic adapters.
pub(super) struct Target {
    pub api: TokenStream,
    pub context: TokenStream,
    pub schema: TokenStream,
    pub lookahead: Option<TokenStream>,
    pub operation_directives: bool,
}
impl Target {
    pub(super) fn application(
        &self,
        owner: &str,
        name: &str,
        group: Option<&str>,
        parent: Parent,
        args: &TokenStream,
        instrumented: bool,
    ) -> TokenStream {
        let Self {
            api,
            context,
            schema,
            lookahead,
            operation_directives,
        } = self;
        let operation_context = operation_directives
            .then(|| quote!(operation: #context.operation.operation, __selection: #context.operation.occurrences,));
        let lookahead = lookahead.as_ref().map(|value| quote!(lookahead: #value,));
        let object = super::groups::path(owner, group);
        let module = super::names::object_module(owner);
        let method = method(name);
        let field_context = super::names::field_context(name);
        let parent = match parent {
            Parent::Binding => quote!(parent),
            Parent::Root => quote!(parent: ()),
        };
        instrument(
            owner,
            name,
            instrumented,
            quote!(
                <A as #schema objects::#object>::#method(#api, #schema objects::#module::context::#field_context::<A> {
                    #parent, args: #args, request: #context.request, response: #context.response, #operation_context loaders: #context.loaders, #lookahead
                })
            ),
        )
    }
}

pub(super) fn ready_metadata(field: &Field) -> bool {
    field.authorization.descriptor().is_none()
        && matches!(
            field.resolution,
            Resolution::Field(FieldResolver::Introspection(_))
        )
}

/// Own the handoff between selection admission and each concrete invocation.
pub(super) struct Builder<'a> {
    schema: &'a Schema,
    field: &'a Field,
    arguments: TokenStream,
}
impl<'a> Builder<'a> {
    pub(super) fn new(schema: &'a Schema, field: &'a Field) -> Self {
        let slot = inputs::slot(field.index);
        Self::with_arguments(schema, field, quote!(&inputs.#slot))
    }
    pub(super) fn with_arguments(
        schema: &'a Schema,
        field: &'a Field,
        arguments: TokenStream,
    ) -> Self {
        Self {
            schema,
            field,
            arguments,
        }
    }
    pub(super) fn call(&self, parent: &TokenStream) -> TokenStream {
        let admitted = self.field.authorization.selection().map(|_| quote!(true));
        self.invoke(parent, admitted.as_ref())
    }
    fn invoke(&self, parent: &TokenStream, admitted: Option<&TokenStream>) -> TokenStream {
        let field = self.field;
        match &field.resolution {
            Resolution::Field(FieldResolver::Application(application)) => {
                self.helper_call(parent, application.lookahead, admitted)
            }
            Resolution::Field(FieldResolver::Introspection(_)) => {
                if ready_metadata(field) {
                    let body = self.metadata_body(parent);
                    quote!(async move #body)
                } else {
                    self.helper_call(parent, false, admitted)
                }
            }
            Resolution::Field(FieldResolver::Typename) => {
                let owner = &field.owner;
                self.ready(
                    quote!(::std::future::ready(::std::result::Result::<_, ::gqlift::ResolverError>::Ok(::std::borrow::Cow::Borrowed(#owner)))),
                    admitted,
                )
            }
            Resolution::SubscriptionEvent => {
                self.ready(quote!(::std::future::ready(event)), admitted)
            }
        }
    }
    fn metadata_body(&self, parent: &TokenStream) -> TokenStream {
        let call = self.helper_call(parent, false, None);
        // Like execution::ready_rows, this relies on the enclosing
        // boundary to cancel the call and report budget exhaustion.
        quote!({
            let result = #call;
            if ::gqlift::execution::stopped(budget) {
                ::std::future::pending::<()>().await;
            }
            result
        })
    }
    fn ready(&self, invoke: TokenStream, admitted: Option<&TokenStream>) -> TokenStream {
        let field = self.field;
        let invoke = super::guards::wrap(field.authorization.inline(), invoke);
        let value = counted(&field.output().ty(), &invoke, admitted);
        if field.authorization.inline().is_some() && field.needs_occurrences() {
            let selection = field.occurrence_view();
            quote!({ let context = context.with_operation(context.operation.with_occurrences(#selection)); #value })
        } else {
            value
        }
    }
    fn helper_call(
        &self,
        parent: &TokenStream,
        lookahead: bool,
        admitted: Option<&TokenStream>,
    ) -> TokenStream {
        let schema = self.schema;
        let field = self.field;
        let arguments = &self.arguments;
        let method = if field.authorization.selection().is_some() {
            format_ident!("__gqlift_task_resolve_{}", field.name)
        } else {
            format_ident!("__gqlift_resolve_{}", field.name)
        };
        let admitted = admitted.map(|admitted| quote!(#admitted,));
        let index = field.index;
        let lookahead =
            lookahead.then(|| quote!(::gqlift::lookahead::Lookahead::new(inputs, #index),));
        let module = super::names::object_module(&field.owner);
        let parent = if query_root(schema, &field.owner) {
            quote!(())
        } else {
            parent.clone()
        };
        let arguments = (!field.argument_definitions.is_empty()).then(|| quote!(, #arguments));
        let context = if field.authorization.selection().is_none() && field.needs_occurrences() {
            let selection = field.occurrence_view();
            quote!(context.with_operation(context.operation.with_occurrences(#selection)))
        } else {
            quote!(context)
        };
        quote!(super::super::objects::#module::#method::<A>(api, #context, budget, #lookahead #admitted #parent #arguments))
    }
    pub(super) fn rows(&self, model: &TokenStream, values: &TokenStream) -> TokenStream {
        if self.field.output().parents() == ParentCardinality::Single {
            let resolve = if ready_metadata(self.field) {
                let body = self.metadata_body(&quote!(parent));
                quote!(async move |parent: &'a #model| #body)
            } else {
                let call = self.call(&quote!(parent));
                quote!(|parent: &'a #model| #call)
            };
            quote!(::gqlift::wiring::output::OptionFuture::from(
                (#values).map(#resolve)
            ))
        } else if ready_metadata(self.field) {
            let call = self.helper_call(&quote!(parent), false, None);
            quote!(::gqlift::execution::ready_rows(budget, (#values).map(move |parent: &'a #model| #call)))
        } else if self.field.authorization.selection().is_some() {
            let call = self.invoke(&quote!(parent), Some(&quote!(row == 0)));
            quote!(::gqlift::wiring::rows((#values).enumerate().map(|(row, parent): (usize, &'a #model)| #call)))
        } else {
            let call = self.call(&quote!(parent));
            quote!(::gqlift::wiring::rows(#values.map(|parent: &'a #model| #call)))
        }
    }
    pub(super) fn parent_count(&self) -> TokenStream {
        match self.field.output().parents() {
            ParentCardinality::Single => quote!(usize::from(parents.is_some())),
            ParentCardinality::Rows => quote!(parents.len()),
        }
    }
    /// Place authorization inside the existing task and supply publication names
    /// explicitly; callers need no knowledge of admission or local identifiers.
    pub(super) fn selection(
        &self,
        value: TokenStream,
        count: &TokenStream,
        error_value: impl FnOnce(&Ident, &Ident) -> TokenStream,
    ) -> TokenStream {
        let field = self.field;
        let Some(descriptor) = field.authorization.selection() else {
            return value;
        };
        let error = format_ident!("error");
        let count_name = format_ident!("__gqlift_count");
        let error_value = error_value(&error, &count_name);
        let (arguments, admitted) = if field.argument_definitions.is_empty() {
            (quote!(::std::result::Result::Ok(())), quote!(()))
        } else {
            let arguments = &self.arguments;
            (quote!(::std::result::Result::as_ref(#arguments)), quote!(_))
        };
        let sync = if descriptor.sync {
            descriptor.sync_call()
        } else {
            quote!(::std::result::Result::Ok(()))
        };
        let asynchronous = descriptor.asynchronous.then(|| {
            let call = descriptor.async_call();
            quote!(.authorize_async(budget, __gqlift_count, || #call).await)
        });
        let selection = field.needs_occurrences().then(|| {
            let occurrences = field.occurrence_view();
            quote!(let context = context.with_operation(context.operation.with_occurrences(#occurrences));)
        });
        quote!({
            #selection
            let __gqlift_count = #count;
            match ::gqlift::execution::admit_selection(
                budget,
                __gqlift_count,
                #arguments,
                || #sync,
            ) #asynchronous {
                ::gqlift::execution::SelectionAdmission::Empty
                | ::gqlift::execution::SelectionAdmission::Admitted(#admitted) => { #value }
                ::gqlift::execution::SelectionAdmission::Denied(error) => { #error_value }
                ::gqlift::execution::SelectionAdmission::Stopped => ::std::future::pending().await,
            }
        })
    }
}

/// Selection tasks authorize outside the resolver future and reserve its first row.
#[derive(Clone, Copy)]
pub(super) enum ResolverGuard<'a> {
    None,
    Inline(&'a super::guards::Descriptor),
    Selection,
}

impl ResolverGuard<'_> {
    fn body(self, ty: &OutputType, invoke: TokenStream, has_arguments: bool) -> TokenStream {
        let invoke = self.wrap(invoke);
        let invoke = counted(
            ty,
            &invoke,
            matches!(self, Self::Selection)
                .then(|| quote!(admitted))
                .as_ref(),
        );
        if has_arguments {
            quote!(async move {
                match arguments {
                    ::std::result::Result::Ok(values) => #invoke.await,
                    ::std::result::Result::Err(error) => ::std::result::Result::Err(error.resolver_error()),
                }
            })
        } else {
            invoke
        }
    }

    fn wrap(self, invoke: TokenStream) -> TokenStream {
        match self {
            Self::Inline(field) => super::guards::wrap(Some(field), invoke),
            Self::None | Self::Selection => invoke,
        }
    }
}

fn metadata_resolver(
    helper: &Ident,
    parent: &TokenStream,
    argument: Option<&TokenStream>,
    output: &TokenStream,
    value: &TokenStream,
    ty: &OutputType,
) -> TokenStream {
    let check = list_check(ty);
    let bind = argument.is_some().then(|| {
        quote! {
            let values = arguments.as_ref().map_err(|error| error.resolver_error())?;
        }
    });
    quote! {
        pub(in super::super) fn #helper<'a, A: super::super::Schema>(
            api: &'a A,
            context: super::super::__GqliftExecutionContext<'a, A>,
            budget: ::std::option::Option<&'a ::gqlift::execution::ExecutionBudget>,
            parent: #parent,
            #argument
        ) -> ::std::result::Result<#output, ::gqlift::ResolverError> {
            #bind
            ::gqlift::execution::ready(budget, || ::std::result::Result::Ok(#value), #check)
        }
    }
}

/// Unguarded introspection is synchronous. Application and guarded helpers
/// expose an opaque future so callers can join independent work.
pub(super) fn resolver(
    analysis: &super::SchemaAnalysis<'_>,
    owner: &str,
    name: &str,
    field: &FieldDefinition,
    resolver: Helper<'_>,
    guard: ResolverGuard<'_>,
) -> TokenStream {
    let schema = analysis.schema;
    let group = analysis.groups.get(owner, name);
    let lookahead = match resolver {
        Helper::Application(application) => application.lookahead,
        Helper::Introspection(_) => false,
    };
    let lookahead_parameter =
        lookahead.then(|| quote!(selection_view: ::gqlift::lookahead::Lookahead<'a>,));
    let selection = matches!(guard, ResolverGuard::Selection);
    let admitted_parameter = selection.then(|| quote!(admitted: bool,));
    let has_arguments = !field.arguments.is_empty();
    let args = if has_arguments {
        let view = inputs::view_method(owner, name);
        quote!(values.#view())
    } else {
        quote!(())
    };
    let helper = if selection {
        format_ident!("__gqlift_task_resolve_{name}")
    } else {
        format_ident!("__gqlift_resolve_{name}")
    };
    let object = super::groups::path(owner, group);
    let context_type = super::names::field_context(name);
    let values = format_ident!("Values_{context_type}");
    let argument = has_arguments.then(
        || quote!(arguments: &'a ::std::result::Result<#values<'a>, ::gqlift::input::InputError>,),
    );
    let parent = if analysis.operation_roots.contains(owner) {
        quote!(())
    } else {
        let model = model_type(schema, owner, &quote!(A));
        quote!(&'a #model)
    };
    let semantic_ty = OutputType::from_field(schema, field);
    let output = output_type(schema, &semantic_ty, quote!(A), &quote!(super::super::));
    let (bound, invoke) = match resolver {
        Helper::Introspection(resolver) => {
            let visibility = analysis
                .options
                .introspection_visibility
                .then(|| quote!(context.introspection));
            let value = resolver.emit(
                &args,
                &quote!(super::super::__GQLIFT_INTROSPECTION),
                visibility.as_ref(),
            );
            if matches!(guard, ResolverGuard::None) {
                return metadata_resolver(
                    &helper,
                    &parent,
                    argument.as_ref(),
                    &output,
                    &value,
                    &semantic_ty,
                );
            }
            (
                quote!(super::super::Schema),
                quote!(::std::future::ready(::std::result::Result::Ok(#value))),
            )
        }
        Helper::Application(application) => {
            let invoke = Target {
                api: quote!(api),
                context: quote!(context),
                schema: quote!(super::super::),
                lookahead: lookahead.then(|| quote!(selection_view)),
                operation_directives: analysis.options.operation_context(),
            }
            .application(
                owner,
                name,
                group,
                Parent::Binding,
                &args,
                application.instrumented,
            );
            (quote!(super::#object), invoke)
        }
    };
    let body = guard.body(&semantic_ty, invoke, has_arguments);
    quote! {
        pub(in super::super) fn #helper<'a, A: #bound>(
            api: &'a A,
            context: super::super::__GqliftExecutionContext<'a, A>,
            budget: ::std::option::Option<&'a ::gqlift::execution::ExecutionBudget>,
            #lookahead_parameter
            #admitted_parameter
            parent: #parent,
            #argument
        ) -> impl ::std::future::Future<Output = ::std::result::Result<#output, ::gqlift::ResolverError>> + ::std::marker::Send + 'a {
            #body
        }
    }
}

pub(super) fn list_check(ty: &OutputType) -> TokenStream {
    fn lists(ty: &OutputType) -> TokenStream {
        let OutputType::List { inner, nullability } = ty else {
            return quote!(true);
        };
        let nested = matches!(inner.as_ref(), OutputType::List { .. }).then(|| {
            let check = lists(inner);
            quote!(&& value.iter().all(|value| #check))
        });
        let check = quote!(budget.list_items(value.len()) #nested);
        if nullability.allows_domain_null() {
            quote!(value.as_ref().is_none_or(|value| #check))
        } else {
            check
        }
    }
    let checks = lists(ty);
    quote!(|value, budget| #checks)
}

fn counted(ty: &OutputType, invoke: &TokenStream, admitted: Option<&TokenStream>) -> TokenStream {
    if !matches!(ty, OutputType::List { .. }) {
        return match admitted {
            None => quote!(::gqlift::execution::field_unchecked(budget, move || #invoke)),
            Some(admitted) => quote!({ let create = move || #invoke;
                if #admitted { ::gqlift::execution::admitted_field_unchecked(budget, create) }
                else { ::gqlift::execution::field_unchecked(budget, create) }
            }),
        };
    }
    let check = list_check(ty);
    match admitted {
        None => quote!(::gqlift::execution::field(budget, move || #invoke, #check)),
        Some(admitted) => quote!({ let create = move || #invoke;
            if #admitted { ::gqlift::execution::admitted_field(budget, create, #check) }
            else { ::gqlift::execution::field(budget, create, #check) }
        }),
    }
}

/// Emit no wrapper at all for unselected application resolvers.
pub(super) fn instrument(
    owner: &str,
    name: &str,
    selected: bool,
    invoke: TokenStream,
) -> TokenStream {
    if selected {
        let coordinate = format!("{owner}.{name}");
        quote!(::gqlift::__gqlift_resolver!(#owner, #name, #coordinate, #invoke))
    } else {
        invoke
    }
}
