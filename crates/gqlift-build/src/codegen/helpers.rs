//! Opt-in direct-member resolver implementations emitted in the application's crate.

use apollo_compiler::ast::FieldDefinition;

use super::types::{OutputType, is_leaf, rust_type};
use super::{Ident, Schema, TokenStream, method, names, quote};

fn project(schema: &Schema, ty: &OutputType, value: &TokenStream) -> TokenStream {
    if ty.allows_domain_null() {
        let inner = project(schema, &ty.required(), &quote!(value));
        return quote!((#value).as_ref().map(|value| #inner));
    }
    match ty {
        OutputType::List { inner, .. } => {
            let inner = project(schema, inner, &quote!(value));
            quote!((#value).iter().map(|value| #inner).collect())
        }
        OutputType::Named { name, .. } => {
            if matches!(name.as_str(), "String" | "ID") {
                // Preserve member deref coercions, including wrappers without AsRef<str>.
                return quote!(::std::borrow::Cow::<str>::Borrowed(#value));
            }
            if super::scalars::custom(schema, name) {
                let codec = names::object_trait(name);
                return quote!(<$($schema)::+::scalars::#codec as ::gqlift::scalar::Scalar>::borrow(#value));
            }
            quote!(*(#value))
        }
    }
}

struct Resolver {
    module: Ident,
    member: Ident,
    method: Ident,
    context: Ident,
    output: TokenStream,
}

impl Resolver {
    fn arm(&self, mode: &TokenStream, value: &TokenStream) -> TokenStream {
        let Self {
            module,
            member,
            method,
            context,
            output,
        } = self;
        quote! {
            (@field [$($schema:ident)::+] #member [$source:ident] [#mode]) => {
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
) -> Option<TokenStream> {
    let member = names::input_field(name).ok()?;
    if !field.arguments.is_empty() {
        let message = format!("{owner}.{name} takes arguments; write a resolver");
        return Some(quote! {
            (@field [$($schema:ident)::+] #member $($rest:tt)*) => {
                ::core::compile_error!(#message);
            };
        });
    }
    let ty = OutputType::from_field(schema, field);
    let resolver = Resolver {
        module: names::object_module(owner),
        member: member.clone(),
        method: method(name),
        context: names::field_context(name),
        output: rust_type(schema, &ty, quote!(Self), &quote!($($schema)::+::)),
    };
    let default = if is_leaf(schema, ty.named()) {
        let value = project(schema, &ty, &quote!(&cx.parent.$source));
        resolver.arm(&quote!(), &value)
    } else {
        let message = format!(
            "{owner}.{name} requires an expression; use {member} = |parent| expression to return the field value"
        );
        quote! {
            (@field [$($schema:ident)::+] #member [$source:ident] []) => {
                ::core::compile_error!(#message);
            };
        }
    };
    let expression = resolver.arm(
        &quote!(@expr $parent:ident, $value:expr),
        &quote!({ let $parent = cx.parent; $value }),
    );
    Some(quote! {
        #default
        #expression
    })
}

pub(super) fn fields(schema: &Schema, owner: &str) -> TokenStream {
    let module = names::object_module(owner);
    let object = schema.types[owner].as_object().unwrap();
    let arms = object
        .fields
        .iter()
        .filter_map(|(name, field)| field_arms(schema, owner, name, field));
    quote! {
        #[doc(hidden)]
        macro_rules! __gqlift_fields {
            #(#arms)*
            (@field [$($schema:ident)::+] $field:ident $($rest:tt)*) => {
                ::core::compile_error!(concat!("Unknown fields! field on ", #owner, ": ", stringify!($field), ". Use the snake-case GraphQL field name."));
            };
            (@entry [$($schema:ident)::+] $field:ident = $member:ident) => {
                $($schema)::+::objects::#module::fields!(@field [$($schema)::+] $field [$member] []);
            };
            (@entry [$($schema:ident)::+] $field:ident) => {
                $($schema)::+::objects::#module::fields!(@field [$($schema)::+] $field [$field] []);
            };
            (@entry [$($schema:ident)::+] $field:ident = |$parent:ident| $value:expr) => {
                $($schema)::+::objects::#module::fields!(@field [$($schema)::+] $field [$field] [@expr $parent, $value]);
            };
            (@entry [$($schema:ident)::+] $($invalid:tt)*) => {
                ::core::compile_error!("Invalid fields! entry; expected field, field = member, or field = |parent| expression");
            };
            (@fields $helper:path, $schema:tt; $(
                $field:ident $(= $($member:ident)? $(|$parent:ident| $value:expr)?)?
            ),* $(,)?) => {
                $(
                    $helper!(@entry $schema $field
                        $(= $($member)? $(|$parent| $value)?)?
                    );
                )*
            };
            (@fields $helper:path, $schema:tt; $($invalid:tt)*) => {
                ::core::compile_error!("Invalid fields! entry; expected field, field = member, or field = |parent| expression");
            };
            (in $($schema:ident)::+; $($fields:tt)*) => {
                $($schema)::+::objects::#module::fields!(
                    @fields $($schema)::+::objects::#module::fields, [$($schema)::+]; $($fields)*
                );
            };
            ($($fields:tt)*) => {
                schema::objects::#module::fields!(in schema; $($fields)*);
            };
        }
        /// Implement argument-free fields from scalar members or explicit values.
        ///
        /// Invoke inside the object trait impl: `fields!(id, name);`. Use snake-case
        /// GraphQL field names; rename members with `display_name = name`.
        /// Scalar and enum fields borrow text, borrow custom scalars through their
        /// codecs, and copy numbers, booleans, and enums. Nulls are preserved through
        /// nested lists. Each list allocates a new vector.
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
        /// Available within the crate including this schema. Import the generated
        /// module as `schema` at the invocation site, or pass its path explicitly:
        /// `fields!(in crate::bindings; id, children = |p| p.children.clone());`.
        #[doc(inline)]
        pub(crate) use __gqlift_fields as fields;
    }
}
