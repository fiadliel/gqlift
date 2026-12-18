//! Opt-in guards use static descriptors and the application's typed request.

use super::{
    BTreeMap, BTreeSet, Ident, Schema, TokenStream, directives, format_ident, plan::Layout, quote,
    types,
};

/// A selection guard always owns its descriptor; disabled guards have no placement.
pub(super) enum Authorization {
    Disabled,
    Resolver(Descriptor),
    Selection(Descriptor),
}

impl Authorization {
    pub(super) fn new(descriptor: Option<Descriptor>, layout: Layout) -> Self {
        match (descriptor, layout) {
            (None, _) => Self::Disabled,
            (Some(descriptor), Layout::Nested) => Self::Resolver(descriptor),
            (Some(descriptor), Layout::Flat) => Self::Selection(descriptor),
        }
    }

    pub(super) fn descriptor(&self) -> Option<&Descriptor> {
        match self {
            Self::Disabled => None,
            Self::Resolver(descriptor) | Self::Selection(descriptor) => Some(descriptor),
        }
    }

    pub(super) fn inline(&self) -> Option<&Descriptor> {
        match self {
            Self::Resolver(descriptor) => Some(descriptor),
            Self::Disabled | Self::Selection(_) => None,
        }
    }

    pub(super) fn selection(&self) -> Option<&Descriptor> {
        match self {
            Self::Selection(descriptor) => Some(descriptor),
            Self::Disabled | Self::Resolver(_) => None,
        }
    }
}

#[derive(Clone)]
pub(super) struct Descriptor {
    pub(super) ident: Ident,
    pub(super) sync: bool,
    pub(super) directives: bool,
    pub(super) asynchronous: bool,
}

impl Descriptor {
    pub(super) fn setup(&self) -> TokenStream {
        let field = &self.ident;
        let sync = if self.sync {
            quote! {
                api.authorize_field(request, &super::super::#field, &::gqlift::ResponsePolicy::STREAM)
                    .map_err(|source| ::gqlift::subscription::Error::Request { source })?;
            }
        } else {
            TokenStream::new()
        };
        let asynchronous = self.asynchronous.then(|| {
            // Setup loaders may be shorter lived than invariant operation inputs.
            let borrow = self.directives.then(|| quote!(let guard_operation = cx.operation.__gqlift_reborrow();));
            let directives = self.directives.then(|| quote!(
                ::gqlift::wiring::directives::ResolverDirectives::new(guard_operation.context()).with_occurrences(cx.__selection),
            ));
            quote! {
                #borrow
                ::gqlift::wiring::drive_with(
                    || api.authorize_field_async(super::super::AuthorizationContext::__gqlift_new(
                        request, setup_loaders, &super::super::#field, &::gqlift::ResponsePolicy::STREAM, #directives
                    )), setup_loaders, request,
                ).await.map_err(|source| ::gqlift::subscription::Error::Request { source })?;
            }
        });
        quote!(#sync #asynchronous)
    }

    pub(super) fn sync_call(&self) -> TokenStream {
        let field = &self.ident;
        quote!(api.authorize_field(context.request, &super::super::#field, context.response))
    }

    pub(super) fn async_call(&self) -> TokenStream {
        let field = &self.ident;
        let directives = self.directives.then(|| quote!(context.operation,));
        quote!(api.authorize_field_async(super::super::AuthorizationContext::__gqlift_new(
            context.request, context.loaders, &super::super::#field, context.response, #directives
        )))
    }
}

struct Entry {
    ident: Ident,
    owner: String,
    name: String,
    coordinate: String,
    element: Ident,
    owner_element: Ident,
}

#[derive(Default)]
pub(super) struct Generator {
    sync: bool,
    directives: bool,
    async_directives: BTreeSet<String>,
    fields: BTreeMap<String, BTreeMap<String, Descriptor>>,
    entries: Vec<Entry>,
}

impl Generator {
    pub(super) fn new(
        schema: &Schema,
        reachable: &BTreeSet<String>,
        introspection: bool,
        options: super::Options<'_>,
        directives: &mut directives::Generator,
    ) -> Self {
        let mut generator = Self {
            sync: options.authorize_field,
            directives: options.operation_context(),
            async_directives: options.async_guard_directives.iter().cloned().collect(),
            ..Self::default()
        };
        if !generator.enabled() || !options.runtime_dispatch {
            return generator;
        }
        for owner in reachable {
            if types::abstract_type(schema, owner) {
                continue;
            }
            for (name, _) in super::object_fields(schema, owner, introspection)
                .into_iter()
                .chain(std::iter::once((
                    "__typename",
                    schema.type_field(owner, "__typename").unwrap().clone(),
                )))
            {
                generator.register(schema, owner, name, directives);
            }
        }
        generator
    }

    fn enabled(&self) -> bool {
        self.sync || !self.async_directives.is_empty()
    }

    /// Compiled-only schemas intern descriptors for actual collected fields.
    /// Dynamic schemas pre-register all possible fields before operation preparation.
    pub(super) fn register(
        &mut self,
        schema: &Schema,
        owner: &str,
        name: &str,
        directives: &mut directives::Generator,
    ) -> Option<Descriptor> {
        if !self.enabled() {
            return None;
        }
        if let Some(field) = self.field(owner, name) {
            return Some(field.clone());
        }
        let asynchronous = !self.async_directives.is_empty()
            && !types::builtin(owner)
            && !types::builtin(name)
            && schema
                .type_field(owner, name)
                .unwrap()
                .directives
                .iter()
                .any(|directive| self.async_directives.contains(directive.name.as_str()));
        if !self.sync && !asynchronous {
            return None;
        }
        let empty = format_ident!("EMPTY_ELEMENT");
        let owner_element = if types::builtin(owner) {
            empty.clone()
        } else {
            directives.register(owner.to_owned(), schema.types[owner].directives())
        };
        let element = if types::builtin(owner) || types::builtin(name) {
            empty
        } else {
            directives.field(
                owner,
                name,
                &schema.type_field(owner, name).unwrap().directives,
            )
        };
        let coordinate = format!("{owner}.{name}");
        let field = format_ident!("__GQLIFT_FIELD_{}", self.entries.len());
        self.entries.push(Entry {
            ident: field.clone(),
            owner: owner.to_owned(),
            name: name.to_owned(),
            coordinate,
            element,
            owner_element,
        });
        let field = Descriptor {
            ident: field,
            sync: self.sync,
            directives: self.directives,
            asynchronous,
        };
        self.fields
            .entry(owner.to_owned())
            .or_default()
            .insert(name.to_owned(), field.clone());
        Some(field)
    }

    pub(super) fn field(&self, owner: &str, name: &str) -> Option<&Descriptor> {
        self.fields.get(owner)?.get(name)
    }

    pub(super) fn definitions(&self) -> TokenStream {
        if !self.enabled() {
            return TokenStream::new();
        }
        let definitions = self.entries.iter().map(|entry| {
            let Entry {
                ident,
                owner,
                name,
                coordinate,
                element,
                owner_element,
            } = entry;
            quote! {
                static #ident: FieldInfo = FieldInfo {
                    owner: #owner,
                    name: #name,
                    coordinate: #coordinate,
                    field: &directives::#element,
                    owner_element: &directives::#owner_element,
                };
            }
        });
        quote! {
            /// Static identity and annotations of a concrete schema field.
            ///
            /// Names describe the schema, independently of aliases or response paths.
            /// Annotations are not inherited from interfaces, owners, or the schema.
            pub struct FieldInfo {
                /// Concrete GraphQL object declaring the field.
                pub owner: &'static str,
                /// GraphQL field name, including built-in meta-fields.
                pub name: &'static str,
                /// Schema coordinate, for example `Person.email`.
                pub coordinate: &'static str,
                field: &'static directives::Element,
                owner_element: &'static directives::Element,
            }
            impl FieldInfo {
                #[doc(hidden)]
                #[must_use]
                pub const fn __gqlift_new(
                    owner: &'static str,
                    name: &'static str,
                    coordinate: &'static str,
                    field: &'static directives::Element,
                    owner_element: &'static directives::Element,
                ) -> Self {
                    Self {
                        owner,
                        name,
                        coordinate,
                        field,
                        owner_element,
                    }
                }
                /// Typed, cached annotations applied directly to this field.
                ///
                /// # Errors
                /// Returns invalid schema annotation values, including custom scalars.
                pub fn directives(&self) -> ::gqlift::Result<&'static directives::Applications<'static>> {
                    directives::field(self.field)
                }
                /// Typed, cached annotations applied directly to the concrete owner.
                ///
                /// # Errors
                /// Returns invalid schema annotation values, including custom scalars.
                pub fn owner_directives(&self) -> ::gqlift::Result<&'static directives::Applications<'static>> {
                    directives::field(self.owner_element)
                }
            }
            #(#definitions)*
        }
    }

    pub(super) fn shard_definitions(&self) -> TokenStream {
        if !self.enabled() {
            return TokenStream::new();
        }
        let definitions = self.entries.iter().map(|entry| {
            let Entry {
                ident,
                owner,
                name,
                coordinate,
                element,
                owner_element,
            } = entry;
            quote! {
                static #ident: FieldInfo = FieldInfo::__gqlift_new(
                    #owner,
                    #name,
                    #coordinate,
                    &directives::#element,
                    &directives::#owner_element,
                );
            }
        });
        quote!(#(#definitions)*)
    }
}

fn selection_fields() -> TokenStream {
    quote! {
        /// Selected operation and variable annotations.
        pub operation: OperationContext<'a>,
        occurrences: ::gqlift::wiring::directives::Occurrences,
    }
}

fn selection_methods() -> TokenStream {
    quote! {
        /// Active occurrences of this concrete field under the current response name.
        pub fn selections(&self) -> impl ExactSizeIterator<Item = directives::FieldSelection<'a>> + use<'a, A> {
            self.operation.__selections(self.occurrences)
        }
    }
}

pub(super) fn operation_policy(enabled: bool) -> (TokenStream, TokenStream) {
    if !enabled {
        return Default::default();
    }
    let context = quote! {
        /// Request-wide guard inputs available after variable and directive coercion.
        #[non_exhaustive]
        pub struct OperationAuthorizationContext<'a, A: Schema + ?Sized> {
            /// Request resources for this execution.
            pub request: &'a <A as Schema>::Request,
            /// Selected operation and typed variable annotations.
            pub operation: OperationContext<'a>,
            /// Cache and variation constraints for this response.
            pub response: &'a ::gqlift::ResponsePolicy,
        }
        impl<'a, A: Schema + ?Sized> OperationAuthorizationContext<'a, A> {
            #[doc(hidden)]
            pub fn __gqlift_check(api: &A, request: &'a <A as Schema>::Request, response: &'a ::gqlift::ResponsePolicy, operation: OperationContext<'a>) -> ::gqlift::Result<()> {
                api.authorize_operation(Self { request, response, operation })
            }
        }
    };
    let method = quote! {
        /// Check each execution before any resolver, including subscription setup and each event.
        ///
        /// # Errors
        /// A denial rejects the request before field execution.
        fn authorize_operation(&self, cx: OperationAuthorizationContext<'_, Self>) -> ::gqlift::Result<()>;
    };
    (context, method)
}

pub(super) fn subscription_operation(enabled: bool) -> Option<TokenStream> {
    enabled.then(|| quote! {
        super::super::OperationAuthorizationContext::__gqlift_check(api, request, cx.response, cx.operation)
            .map_err(|source| ::gqlift::subscription::Error::Request { source })?;
    })
}

pub(super) fn operation_work(
    enabled: bool,
    introspection: bool,
    prepare: Option<&TokenStream>,
    work: &TokenStream,
    kind: &TokenStream,
) -> TokenStream {
    let complete = quote! {
        let work = #work;
        ::gqlift::wiring::output::map(work, move |result| ::gqlift::wiring::with_response_policy(result, response, #kind))
    };
    if !enabled && !introspection {
        return complete;
    }
    let check = introspection.then(|| {
        quote! {
            if !api.allow_introspection(context.request) {
                return ::gqlift::wiring::introspection_disabled();
            }
        }
    });
    let authorize = enabled.then(|| quote! {
        if let Err(error) = super::super::OperationAuthorizationContext::__gqlift_check(api, context.request, response, context.operation.operation) {
            return ::gqlift::wiring::context_rejected(error);
        }
    });
    quote! {
        async move {
            #check
            #authorize
            #prepare
            { #complete }.await
        }
    }
}

pub(super) fn async_context(directives: bool) -> TokenStream {
    let fields = directives.then(selection_fields);
    let methods = directives.then(selection_methods);
    let parameter = directives.then(|| quote!(directives: ::gqlift::wiring::directives::ResolverDirectives<OperationContext<'a>>,));
    let init = directives
        .then(|| quote!(operation: directives.operation, occurrences: directives.occurrences,));
    quote! {
        /// Inputs for an asynchronous field permission check.
        #[non_exhaustive]
        pub struct AuthorizationContext<'a, A: Schema + ?Sized> {
            /// Verified request data supplied by the application.
            pub request: &'a <A as Schema>::Request,
            /// This execution's cooperative loaders.
            pub loaders: &'a <A as Schema>::Loaders,
            /// Concrete field and its schema annotations.
            pub field: &'static FieldInfo,
            /// Idempotent cache and variation constraints.
            pub response: &'a ::gqlift::ResponsePolicy,
            #fields
            // Bindings are often generated in the same crate as the application.
            _private: (),
        }
        impl<'a, A: Schema + ?Sized> AuthorizationContext<'a, A> {
            #methods
            #[doc(hidden)]
            #[must_use]
            pub const fn __gqlift_new(
                request: &'a <A as Schema>::Request,
                loaders: &'a <A as Schema>::Loaders,
                field: &'static FieldInfo,
                response: &'a ::gqlift::ResponsePolicy,
                #parameter
            ) -> Self {
                Self { request, loaders, field, response, #init _private: () }
            }
        }
    }
}

pub(super) fn async_method() -> TokenStream {
    quote! {
        /// Check a field selected by an async guard directive after synchronous
        /// authorization and before constructing its resolver. Decisions must be
        /// stable for a request and field. Checks may be repeated or shared.
        /// Keep logging and metering outside this hook.
        ///
        /// # Errors
        /// Denials become field errors, or request errors during subscription setup.
        fn authorize_field_async(&self, cx: AuthorizationContext<'_, Self>)
            -> impl ::std::future::Future<Output = ::gqlift::Result<()>> + ::std::marker::Send;
    }
}

pub(super) fn method(enabled: bool) -> TokenStream {
    if !enabled {
        return TokenStream::new();
    }
    quote! {
        /// Authorize one reached field before constructing its resolver future.
        ///
        /// Use already-prepared request data; this hook is synchronous. Decisions
        /// must be stable for the request and field within an execution. Checks may
        /// be repeated or reused; invocation counts are not an API guarantee.
        /// Keep this predicate cheap; executor layout can change invocation counts.
        /// Response constraints may be contributed through `response`; their join is
        /// idempotent. Keep logging, metering, and other execution side effects outside it.
        /// Covers built-ins, subscription setup, and each event's fresh request.
        /// Skipped fields and fields below absent parents do not call the hook.
        ///
        /// # Errors
        /// A denial uses ordinary field errors and null bubbling. Subscription setup
        /// denial returns a request error before constructing the source.
        fn authorize_field(&self, request: &<Self as Schema>::Request, field: &'static FieldInfo, response: &::gqlift::ResponsePolicy) -> ::gqlift::Result<()>;
    }
}

/// Inline checks execute inside the compiled resolver or event future.
pub(super) fn wrap(guard: Option<&Descriptor>, invoke: TokenStream) -> TokenStream {
    let Some(descriptor) = guard else {
        return invoke;
    };
    let sync = descriptor.sync.then(|| {
        let call = descriptor.sync_call();
        quote!(#call?;)
    });
    let asynchronous = descriptor.asynchronous.then(|| {
        let call = descriptor.async_call();
        quote!(#call.await?;)
    });
    quote!(async move {
        #sync
        #asynchronous
        #invoke.await
    })
}
