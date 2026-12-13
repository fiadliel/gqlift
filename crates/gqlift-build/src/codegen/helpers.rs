//! Opt-in direct-member resolver implementations emitted in the application's crate.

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

fn member_trait(
    schema: &Schema,
    owner: &str,
    name: &str,
    field: &FieldDefinition,
    ty: &OutputType,
) -> (Ident, TokenStream) {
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
        bound.clone(),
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
        },
    )
}

fn field_arm(
    schema: &Schema,
    owner: &str,
    name: &str,
    field: &FieldDefinition,
) -> Option<(TokenStream, TokenStream)> {
    let member = names::input_field(name).ok()?;
    let ty = OutputType::from_field(schema, field);
    let module = names::object_module(owner);
    let context = names::field_context(name);
    let method = method(name);
    let output = rust_type(schema, &ty, quote!(Self), &quote!($($schema)::+::));
    let (policy, helper) = if !field.arguments.is_empty() {
        let message = format!(
            "{owner}.{name} takes arguments. Remove `{member}` from `fields!` and implement `{method}`."
        );
        (quote!(args #message), TokenStream::new())
    } else if is_leaf(schema, ty.named()) {
        let (bound, definition) = member_trait(schema, owner, name, field, &ty);
        (quote!(leaf #bound), definition)
    } else {
        let message = format!(
            "{owner}.{name} requires an expression; use {member} = |parent| expression to return the field value"
        );
        (quote!(object #message), TokenStream::new())
    };
    let arm = quote! {
        (@field [$($schema:ident)::+] #member $names:tt $mode:tt) => {
            $($schema)::+::objects::__gqlift_parse_fields!(
                @method [$($schema)::+] #module #context #method [#output] $names $mode [#policy]
            );
        };
    };
    Some((arm, helper))
}

// Emit one parser per schema. Pass the original identifier alongside the
// dispatch key so errors still point at the field in `field = member`.
pub(super) fn parser() -> TokenStream {
    quote! {
        #[allow(unused_macros)]
        macro_rules! __gqlift_parse_fields {
            // Emit the method even for an invalid entry to avoid a secondary
            // missing-method error. Pass cx to @value with its binding's hygiene.
            (@method [$($schema:ident)::+] $module:ident $context:ident $method:ident
                [$out:ty] $names:tt $mode:tt $policy:tt) => {
                fn $method<'a>(&'a self, cx: $($schema)::+::objects::$module::$context<'a, Self>)
                    -> impl ::std::future::Future<Output = ::std::result::Result<$out, ::gqlift::ResolverError>> + ::std::marker::Send + 'a
                {
                    let value: $out = $($schema)::+::objects::__gqlift_parse_fields!(
                        @value cx $names $mode $policy [$($schema)::+::objects::$module]
                    );
                    ::std::future::ready(::std::result::Result::Ok(value))
                }
            };
            // A typo takes precedence over the suggested field's restrictions.
            // Fields with arguments reject even explicit expressions.
            (@value $cx:ident [$field:ident $source:ident] [$message:literal] $policy:tt $path:tt) => {
                ::gqlift::wiring::error_at!($field $message)
            };
            (@value $cx:ident [$field:ident $source:ident] $mode:tt [args $message:literal] $path:tt) => {
                ::gqlift::wiring::error_at!($field $message)
            };
            (@value $cx:ident $names:tt [@expr $parent:ident, $value:expr] $policy:tt $path:tt) => {{
                let $parent = $cx.parent;
                $value
            }};
            (@value $cx:ident [$field:ident $source:ident] [] [object $message:literal] $path:tt) => {
                ::gqlift::wiring::error_at!($field $message)
            };
            (@value $cx:ident [$field:ident $source:ident] [] [leaf $bound:ident] [$($path:ident)::+]) => {
                $($path)::+::$bound::project(::gqlift::wiring::member_ref!($source $cx.parent.$source))
            };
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
        .filter_map(|(name, field)| field_arm(schema, owner, name, field))
        .unzip();
    // Only the fallback needs the GraphQL-to-Rust spelling table. Forward the
    // helper path and dispatch prefix with the caller's original syntax contexts.
    let spellings = object.fields.keys().filter_map(|name| {
        let member = names::input_field(name).ok()?;
        let graphql = name.as_str();
        Some(quote!(#graphql #member))
    });
    quote! {
        #(#helpers)*
        #[doc(hidden)]
        macro_rules! __gqlift_fields {
            #(#arms)*
            (@field [$($schema:ident)::+] $field:ident $($rest:tt)*) => {
                ::gqlift::wiring::unknown_field! {
                    $field #owner
                    [$($schema)::+::objects::#module::fields!]
                    [@field [$($schema)::+]]
                    #(#spellings)*
                }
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
