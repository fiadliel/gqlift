//! Opt-in direct-member resolver implementations emitted in the application's crate.

use std::collections::{BTreeMap, BTreeSet};

use apollo_compiler::ast::FieldDefinition;

use super::{
    Ident, Schema, TokenStream, format_ident, method, names, quote,
    types::{OutputType, is_leaf, rust_type},
};

fn member_rule(schema: &Schema, ty: &OutputType) -> TokenStream {
    if ty.allows_domain_null() {
        let inner = member_rule(schema, &ty.required());
        return quote!(::gqlift::wiring::output::Nullable<#inner>);
    }
    match ty {
        OutputType::List { inner, .. } => {
            let inner = member_rule(schema, inner);
            quote!(::gqlift::wiring::output::List<#inner>)
        }
        OutputType::Named { name, .. } => {
            if matches!(name.as_str(), "String" | "ID") {
                return quote!(::gqlift::wiring::output::Text);
            }
            if super::scalars::custom(schema, name) {
                let codec = names::object_trait(name);
                return quote!(::gqlift::wiring::output::Custom<super::super::scalars::#codec>);
            }
            let value = rust_type(schema, ty, quote!(Self), &quote!(super::super::));
            quote!(::gqlift::wiring::output::__member::CopyValue<#value>)
        }
    }
}

fn member_helper(
    schema: &Schema,
    owner: &str,
    name: &str,
    field: &FieldDefinition,
    ty: &OutputType,
) -> (Ident, TokenStream) {
    let helper = format_ident!("__gqlift_member_{}", method(name));
    let bound = format_ident!("__GqliftMember{}", names::field_context(name));
    let output = rust_type(schema, ty, quote!(Self), &quote!(super::super::));
    let rule = member_rule(schema, ty);
    let message = format!(
        "fields! cannot resolve GraphQL field `{owner}.{name}` ({}) from model member `{{Self}}`",
        field.ty,
    );
    let label = format!("incompatible member for GraphQL field `{owner}.{name}`");
    let note = if matches!(ty.named(), "ID" | "String") {
        "Text fields require String, &str, or a type that dereferences to str. Format numeric IDs explicitly in a fields! expression."
    } else {
        "The member must match the field's scalar type and list shape. Use a fields! expression for an explicit conversion."
    };
    (
        helper.clone(),
        quote! {
            #[doc(hidden)]
            #[allow(non_camel_case_types)]
            #[diagnostic::on_unimplemented(message = #message, label = #label, note = #note)]
            pub(crate) trait #bound<'a, Mode> {
                fn project(&'a self) -> #output;
            }
            #[diagnostic::do_not_recommend]
            impl<'a, T: ?Sized, Mode> #bound<'a, Mode> for T
            where
                T: ::gqlift::wiring::output::__member::Project<'a, #rule, Mode, Value = #output>,
            {
                fn project(&'a self) -> #output {
                    <T as ::gqlift::wiring::output::__member::Project<'a, #rule, Mode>>::project(self)
                }
            }
            #[doc(hidden)]
            pub(crate) fn #helper<'a, T: ?Sized, Mode>(value: &'a T) -> #output
            where
                T: #bound<'a, Mode>,
            {
                <T as #bound<'a, Mode>>::project(value)
            }
        },
    )
}

struct Resolver {
    module: Ident,
    member: Ident,
    method: Ident,
    context: Ident,
    output: TokenStream,
}

impl Resolver {
    // Emit the intended method so rustc does not also report it as missing.
    fn error_arm(&self, mode: &TokenStream, message: &str) -> TokenStream {
        self.arm(mode, &quote!(::gqlift::wiring::error_at!($field #message)))
    }

    fn arm(&self, mode: &TokenStream, value: &TokenStream) -> TokenStream {
        let Self {
            module,
            member,
            method,
            context,
            output,
        } = self;
        quote! {
            (@field [$($schema:ident)::+] #member [$field:ident $source:ident] [#mode]) => {
                fn #method<'a>(&'a self, cx: $($schema)::+::objects::#module::#context<'a, Self>)
                    -> impl ::std::future::Future<Output = ::std::result::Result<#output, ::gqlift::ResolverError>> + ::std::marker::Send + 'a
                {
                    let value: #output = #value;
                    ::std::future::ready(::std::result::Result::Ok(value))
                }
            };
        }
    }
}

fn field_arms(
    schema: &Schema,
    owner: &str,
    name: &str,
    field: &FieldDefinition,
) -> Option<(TokenStream, TokenStream)> {
    let member = names::input_field(name).ok()?;
    let ty = OutputType::from_field(schema, field);
    let resolver = Resolver {
        module: names::object_module(owner),
        member: member.clone(),
        method: method(name),
        context: names::field_context(name),
        output: rust_type(schema, &ty, quote!(Self), &quote!($($schema)::+::)),
    };
    // All misspellings of this field share one method stub. The caller's
    // spelling is forwarded separately because matching a literal loses its span.
    let typo = resolver.arm(
        &quote!(@typo $message:literal),
        &quote!(::gqlift::wiring::error_at!($field $message)),
    );
    if !field.arguments.is_empty() {
        let message = format!(
            "{owner}.{name} takes arguments. Remove `{member}` from `fields!` and implement `{}`.",
            resolver.method
        );
        let error = resolver.error_arm(&quote!($($rest:tt)*), &message);
        return Some((quote!(#typo #error), TokenStream::new()));
    }
    let (default, helper) = if is_leaf(schema, ty.named()) {
        let (helper, definition) = member_helper(schema, owner, name, field, &ty);
        let module = &resolver.module;
        let value = quote!($($schema)::+::objects::#module::#helper(&cx.parent.$source));
        (resolver.arm(&quote!(), &value), definition)
    } else {
        let message = format!(
            "{owner}.{name} requires an expression; use {member} = |parent| expression to return the field value"
        );
        (resolver.error_arm(&quote!(), &message), TokenStream::new())
    };
    let expression = resolver.arm(
        &quote!(@expr $parent:ident, $value:expr),
        &quote!({ let $parent = cx.parent; $value }),
    );
    Some((
        quote! {
            #default
            #expression
            #typo
        },
        helper,
    ))
}

// Cover GraphQL spellings, missing characters, and adjacent transpositions
// without emitting every possible character substitution. Exact Rust field
// arms always take precedence.
fn typo_arms(schema: &Schema, owner: &str) -> Vec<TokenStream> {
    let module = names::object_module(owner);
    let object = schema.types[owner].as_object().unwrap();
    let fields: BTreeMap<_, _> = object
        .fields
        .keys()
        .filter_map(|name| {
            let member = names::input_field(name).ok()?.to_string();
            Some((member.trim_start_matches("r#").to_owned(), name.as_str()))
        })
        .collect();
    let mut candidates: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for member in fields.keys() {
        let bytes = member.as_bytes();
        for index in 0..bytes.len() {
            let mut missing = bytes.to_vec();
            missing.remove(index);
            let mut variants = vec![missing];
            if index + 1 < bytes.len() {
                let mut swapped = bytes.to_vec();
                swapped.swap(index, index + 1);
                variants.push(swapped);
            }
            for variant in variants {
                let typo = String::from_utf8(variant).expect("GraphQL names are ASCII");
                if !fields.contains_key(&typo) {
                    candidates.entry(typo).or_default().insert(member);
                }
            }
        }
    }
    for (member, graphql) in &fields {
        if *graphql != member.as_str() && !fields.contains_key(*graphql) {
            // The exact GraphQL spelling is stronger evidence than a typo.
            candidates.insert((*graphql).to_owned(), BTreeSet::from([member.as_str()]));
        }
    }
    candidates
        .into_iter()
        .filter_map(|(typo, matches)| {
            // Don't choose a required method when two corrections are plausible.
            if matches.len() != 1 {
                return None;
            }
            let correct = matches.into_iter().next()?;
            let member = syn::parse_str::<Ident>(&names::escape_keyword(typo.clone())).ok()?;
            let name = fields[correct];
            let suggestion = names::input_field(name).ok()?;
            let message = if typo == name {
                format!("`fields!({typo})`: use Rust field names for `{owner}`. Did you mean `{suggestion}`?")
            } else {
                format!("`fields!({typo})`: `{owner}` has no field `{typo}`. Did you mean `{suggestion}`?")
            };
            Some(quote! {
                (@field [$($schema:ident)::+] #member [$field:ident $source:ident] $mode:tt) => {
                    $($schema)::+::objects::#module::fields!(@field [$($schema)::+] #suggestion [$field $source] [@typo #message]);
                };
            })
        })
        .collect()
}

// Emit one parser per schema. Pass the original identifier alongside the
// dispatch key so errors still point at the field in `field = member`.
pub(super) fn parser() -> TokenStream {
    quote! {
        #[allow(unused_macros)]
        macro_rules! __gqlift_parse_fields {
            (@entry $helper:path, $schema:tt $field:ident = $member:ident) => {
                $helper!(@field $schema $field [$field $member] []);
            };
            (@entry $helper:path, $schema:tt $field:ident) => {
                $helper!(@field $schema $field [$field $field] []);
            };
            (@entry $helper:path, $schema:tt $field:ident = |$parent:ident| $value:expr) => {
                $helper!(@field $schema $field [$field $field] [@expr $parent, $value]);
            };
            (@entry $helper:path, $schema:tt $invalid:tt $($rest:tt)*) => {
                ::gqlift::wiring::error_at!($invalid "Invalid fields! entry; expected field, field = member, or field = |parent| expression");
            };
            (@fields $parser:path, $helper:path, $schema:tt; $(
                $field:ident $(= $($member:ident)? $(|$parent:ident| $value:expr)?)?
            ),* $(,)?) => {
                $(
                    $parser!(@entry $helper, $schema $field
                        $(= $($member)? $(|$parent| $value)?)?
                    );
                )*
            };
            // On malformed input, skip valid entries to locate the first bad one.
            (@fields $parser:path, $helper:path, $schema:tt; $field:ident $(= $($member:ident)? $(|$parent:ident| $value:expr)?)?, $($rest:tt)+) => {
                $parser!(@entry $helper, $schema $field $(= $($member)? $(|$parent| $value)?)?);
                $parser!(@fields $parser, $helper, $schema; $($rest)+);
            };
            (@fields $parser:path, $helper:path, $schema:tt; $invalid:tt $($rest:tt)*) => {
                ::gqlift::wiring::error_at!($invalid "Invalid fields! entry; expected field, field = member, or field = |parent| expression");
            };
        }
        #[allow(unused_imports)]
        pub(crate) use __gqlift_parse_fields;
    }
}

pub(super) fn fields(schema: &Schema, owner: &str, path: &syn::Path) -> TokenStream {
    let module = names::object_module(owner);
    let object = schema.types[owner].as_object().unwrap();
    let (arms, helpers): (Vec<_>, Vec<_>) = object
        .fields
        .iter()
        .filter_map(|(name, field)| field_arms(schema, owner, name, field))
        .unzip();
    let typos = typo_arms(schema, owner);
    quote! {
        #(#helpers)*
        #[doc(hidden)]
        macro_rules! __gqlift_fields {
            #(#arms)*
            #(#typos)*
            (@field [$($schema:ident)::+] $field:ident $($rest:tt)*) => {
                ::gqlift::wiring::error_at!($field ::core::concat!("`fields!(", ::core::stringify!($field), ")`: `", #owner, "` has no field `", ::core::stringify!($field), "`. Use the snake-case GraphQL field name."));
            };
            (in $($schema:ident)::+; $($fields:tt)*) => {
                $($schema)::+::objects::__gqlift_parse_fields!(
                    @fields $($schema)::+::objects::__gqlift_parse_fields,
                    $($schema)::+::objects::#module::fields, [$($schema)::+]; $($fields)*
                );
            };
            ($($fields:tt)*) => {
                #path::objects::#module::fields!(in #path; $($fields)*);
            };
        }
        /// Implement argument-free fields from scalar members or explicit values.
        ///
        /// Invoke inside the object trait impl: `fields!(id, name);`. Use snake-case
        /// GraphQL field names; rename members with `display_name = name`.
        /// Scalar and enum fields borrow text, borrow custom scalars through their
        /// codecs, and copy numbers, booleans, and enums. Nulls are preserved through
        /// nested lists. Nullable fields accept both optional and non-optional
        /// members, including at list boundaries. Each list allocates a new vector.
        ///
        /// Object, union, and interface fields require `field = |parent| expression`.
        /// This form also supports scalar and enum fields. The parent binding is a
        /// reference to the model. Return the exact field value, including `Option`
        /// and `Vec` wrappers, without `Ok(...)` or a future; the macro adds those.
        /// Expressions do not automatically borrow, clone, copy, or convert values.
        /// Borrow text explicitly as `Cow::Borrowed(...)`, clone shared handles,
        /// copy small values, or call a compatible handle's `project` method.
        /// Object values must match the schema's model bindings; they are not
        /// limited to references. Use handwritten resolvers for arguments,
        /// asynchronous work, fallible operations, or access to resolver context.
        ///
        /// Available within the crate including this schema. The short form uses
        /// the configured `fields_path` or looks up `schema` in scope. To override it:
        /// `fields!(in crate::bindings; id, children = |p| p.children.clone());`.
        #[doc(inline)]
        pub(crate) use __gqlift_fields as fields;
    }
}
