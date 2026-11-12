//! Opt-in guards use static descriptors and the application's typed request.

use super::{
    BTreeMap, BTreeSet, Ident, Schema, TokenStream, directives, format_ident, plan::Layout, quote,
    types,
};

/// A selection guard always owns its descriptor; disabled guards have no placement.
pub(super) enum Authorization {
    Disabled,
    Resolver(Ident),
    Selection(Ident),
}

impl Authorization {
    pub(super) fn new(descriptor: Option<Ident>, layout: Layout) -> Self {
        match (descriptor, layout) {
            (None, _) => Self::Disabled,
            (Some(descriptor), Layout::Nested) => Self::Resolver(descriptor),
            (Some(descriptor), Layout::Flat) => Self::Selection(descriptor),
        }
    }

    pub(super) fn descriptor(&self) -> Option<&Ident> {
        match self {
            Self::Disabled => None,
            Self::Resolver(descriptor) | Self::Selection(descriptor) => Some(descriptor),
        }
    }

    pub(super) fn inline(&self) -> Option<&Ident> {
        match self {
            Self::Resolver(descriptor) => Some(descriptor),
            Self::Disabled | Self::Selection(_) => None,
        }
    }

    pub(super) fn selection(&self) -> Option<&Ident> {
        match self {
            Self::Selection(descriptor) => Some(descriptor),
            Self::Disabled | Self::Resolver(_) => None,
        }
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
    enabled: bool,
    fields: BTreeMap<String, BTreeMap<String, Ident>>,
    entries: Vec<Entry>,
}

impl Generator {
    pub(super) fn new(
        schema: &Schema,
        reachable: &BTreeSet<String>,
        introspection: bool,
        enabled: bool,
        runtime_dispatch: bool,
        directives: &mut directives::Generator,
    ) -> Self {
        let mut generator = Self {
            enabled,
            ..Self::default()
        };
        if !enabled || !runtime_dispatch {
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

    /// Compiled-only schemas intern descriptors for actual collected fields.
    /// Dynamic schemas pre-register all possible fields before operation preparation.
    pub(super) fn register(
        &mut self,
        schema: &Schema,
        owner: &str,
        name: &str,
        directives: &mut directives::Generator,
    ) -> Option<Ident> {
        if !self.enabled {
            return None;
        }
        if let Some(field) = self.field(owner, name) {
            return Some(field.clone());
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
        self.fields
            .entry(owner.to_owned())
            .or_default()
            .insert(name.to_owned(), field.clone());
        Some(field)
    }

    pub(super) fn field(&self, owner: &str, name: &str) -> Option<&Ident> {
        self.fields.get(owner)?.get(name)
    }

    pub(super) fn definitions(&self) -> TokenStream {
        if !self.enabled {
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
        if !self.enabled {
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
        fn authorize_field(&self, request: &Self::Request, field: &'static FieldInfo, response: &::gqlift::ResponsePolicy) -> ::gqlift::Result<()>;
    }
}

/// Call sites supply their receiver and schema path explicitly; compiled object
/// helpers, operation modules, and dynamic dispatch use different module depths.
pub(super) fn check(
    guard: Option<&Ident>,
    api: &TokenStream,
    request: &TokenStream,
    response: &TokenStream,
    prefix: &TokenStream,
) -> Option<TokenStream> {
    guard.map(|field| quote!(#api.authorize_field(#request, &#prefix #field, #response)?;))
}

/// No wrapper or future-type change when guards are disabled. The enabled path
/// defers even resolver construction until authorization succeeds.
pub(super) fn future(check: Option<&TokenStream>, invoke: TokenStream) -> TokenStream {
    match check {
        None => invoke,
        Some(check) => quote!(async move {
            #check
            #invoke.await
        }),
    }
}
