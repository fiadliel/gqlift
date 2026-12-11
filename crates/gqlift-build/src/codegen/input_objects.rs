//! Native input objects, validated resolver values, and recursive descriptors.

use std::collections::{BTreeMap, BTreeSet};

use apollo_compiler::{
    ast::{Type, Value},
    schema::InputObjectType,
};
use quote::quote;

use super::{
    Error, Ident, Schema, TokenStream, format_ident, inputs, names,
    types::{named, nullable},
    unsupported,
};

mod one_of;

pub(super) fn definitions(schema: &Schema) -> impl Iterator<Item = &InputObjectType> {
    schema.types.values().filter_map(|ty| ty.as_input_object())
}

pub(super) fn descriptor_name(name: &str) -> Ident {
    format_ident!("TYPE_{name}")
}

// Only singular object fields contribute to recursive Rust layouts: Vec already
// breaks a layout cycle. Box edges within strongly connected components, leaving
// acyclic fields (including fields pointing into a recursive component) inline.
fn boxed_edges(schema: &Schema) -> BTreeSet<(String, String)> {
    fn visit(node: usize, graph: &[Vec<usize>], seen: &mut [bool], order: &mut Vec<usize>) {
        if std::mem::replace(&mut seen[node], true) {
            return;
        }
        for &next in &graph[node] {
            visit(next, graph, seen, order);
        }
        order.push(node);
    }
    let objects = definitions(schema).collect::<Vec<_>>();
    let indices = objects
        .iter()
        .enumerate()
        .map(|(index, object)| (object.name.as_str(), index))
        .collect::<BTreeMap<_, _>>();
    let mut graph = vec![Vec::new(); objects.len()];
    let mut reverse = graph.clone();
    for (index, object) in objects.iter().enumerate() {
        for field in object.fields.values() {
            if let Type::Named(name) | Type::NonNullNamed(name) = &*field.ty
                && let Some(&next) = indices.get(name.as_str())
            {
                graph[index].push(next);
                reverse[next].push(index);
            }
        }
    }
    let mut order = Vec::new();
    let mut seen = vec![false; objects.len()];
    for node in 0..objects.len() {
        visit(node, &graph, &mut seen, &mut order);
    }
    let mut components = vec![usize::MAX; objects.len()];
    for root in order.into_iter().rev() {
        if components[root] != usize::MAX {
            continue;
        }
        let mut pending = vec![root];
        components[root] = root;
        while let Some(node) = pending.pop() {
            for &next in &reverse[node] {
                if components[next] == usize::MAX {
                    components[next] = root;
                    pending.push(next);
                }
            }
        }
    }
    let mut boxed = BTreeSet::new();
    for (owner, children) in graph.iter().enumerate() {
        for &child in children {
            if components[owner] == components[child] {
                boxed.insert((
                    objects[owner].name.to_string(),
                    objects[child].name.to_string(),
                ));
            }
        }
    }
    boxed
}

fn field_type(
    schema: &Schema,
    ty: &Type,
    native: bool,
    prefix: &TokenStream,
    boxed: bool,
) -> TokenStream {
    let value = if native {
        inputs::native(schema, ty, true, prefix)
    } else {
        inputs::owned(schema, ty, true, prefix)
    };
    if boxed {
        quote!(::std::boxed::Box<#value>)
    } else {
        value
    }
}

// Apollo validates default literals but does not yet reject defaults whose
// omitted fields expand back into the same default. Detect those before emitting
// descriptors, so a request cannot recurse indefinitely while applying defaults.
fn validate_default(
    schema: &Schema,
    ty: &Type,
    value: &Value,
    active: &mut BTreeSet<(String, String)>,
) -> Result<(), Error> {
    if matches!(value, Value::Null) {
        return Ok(());
    }
    if let Type::List(inner) | Type::NonNullList(inner) = ty {
        if let Value::List(items) = value {
            for item in items {
                validate_default(schema, inner, item, active)?;
            }
        } else {
            validate_default(schema, inner, value, active)?;
        }
    } else if let Some(object) = schema.types[named(ty)].as_input_object() {
        let Value::Object(provided) = value else {
            return Ok(());
        };
        for field in object.fields.values() {
            if let Some((_, value)) = provided.iter().find(|(name, _)| *name == field.name) {
                validate_default(schema, &field.ty, value, active)?;
            } else if let Some(default) = &field.default_value {
                let key = (object.name.to_string(), field.name.to_string());
                if !active.insert(key.clone()) {
                    return Err(unsupported(format!(
                        "cyclic_input_default:{}.{}",
                        object.name, field.name
                    )));
                }
                validate_default(schema, &field.ty, default, active)?;
                active.remove(&key);
            }
        }
    }
    Ok(())
}

#[allow(
    clippy::too_many_lines,
    reason = "Keep the native, validated, and descriptor representations together."
)]
pub(super) fn generate(schema: &Schema, emit_reborrow: bool) -> Result<TokenStream, Error> {
    let boxed = boxed_edges(schema);
    let mut types = BTreeMap::new();
    let mut native_types = Vec::new();
    let mut value_types = Vec::new();
    let mut descriptors = Vec::new();
    for definition in definitions(schema) {
        let name = definition.name.as_str();
        names::register(
            &mut types,
            "inputs",
            names::type_name(name),
            name.to_owned(),
        )?;
        let ty = names::object_trait(name);
        let module = match names::object_module(name) {
            module if module == "values" => format_ident!("values_"),
            module => module,
        };
        names::register(&mut types, "inputs", module.to_string(), name.to_owned())?;
        let descriptor_name = descriptor_name(name);
        let lifetime = definition
            .fields
            .values()
            .any(|field| inputs::borrows(schema, &field.ty))
            .then(|| quote!(<'a>));
        if definition.is_one_of() {
            let (native, value, descriptor) = one_of::generate(one_of::Context {
                schema,
                definition,
                boxed: &boxed,
                ty: &ty,
                module: &module,
                lifetime: lifetime.as_ref(),
                emit_reborrow,
            })?;
            native_types.push(native);
            value_types.push(value);
            descriptors.push(descriptor);
            continue;
        }
        let mut names_seen = BTreeMap::new();
        let mut setter_names = super::native::Names::default();
        let mut native_fields = Vec::new();
        let mut has_required = false;
        let mut value_fields = Vec::new();
        let mut reborrow_fields = Vec::new();
        let mut into = Vec::new();
        let mut cached_decode = Vec::new();
        let mut fields = Vec::new();
        let emit_reborrow = emit_reborrow
            && definition
                .fields
                .values()
                .any(|field| inputs::has_custom(schema, &field.ty));
        for field in definition.fields.values() {
            let name = field.name.as_str();
            if let Some(default) = &field.default_value {
                let mut active = BTreeSet::from([(definition.name.to_string(), name.to_owned())]);
                validate_default(schema, &field.ty, default, &mut active)?;
            }
            let ident = names::input_field(name)?;
            names::register(
                &mut names_seen,
                &format!("inputs::{ty}"),
                ident.to_string(),
                name.to_owned(),
            )?;
            let descriptor = inputs::descriptor(schema, &field.ty, &quote!(super::))?;
            let recursive = matches!(&*field.ty, Type::Named(_) | Type::NonNullNamed(_))
                && boxed.contains(&(definition.name.to_string(), named(&field.ty).to_owned()));
            let native = field_type(schema, &field.ty, true, &quote!(super::super::), recursive);
            let own = field_type(schema, &field.ty, false, &quote!(super::super::), recursive);
            let default = inputs::default(field.default_value.as_ref())?;
            fields.push(quote!(::gqlift::wiring::input::ObjectField { name: #name, ty: #descriptor, default: #default }));
            let docs = format!("Input field `{name}` before defaults and validation.");
            let required = super::native::required(&field.ty, field.default_value.is_some());
            super::native::register_setters(
                &mut setter_names,
                &format!("inputs::{ty}::builder"),
                &ident,
                required,
                &format!("{}.{name}", definition.name),
            )?;
            has_required |= required;
            native_fields.push(super::native::field(&ident, &native, required, &docs));
            let mut codec = inputs::codec(schema, &field.ty, true, &quote!(super::super::));
            if recursive {
                codec = quote!(::gqlift::wiring::input::Boxed<#codec>);
            }
            let native_value = if required {
                quote!(::gqlift::input::Input::Value(value.#ident))
            } else {
                quote!(value.#ident)
            };
            into.push(quote!((::std::borrow::Cow::Borrowed(#name), ::gqlift::wiring::input::encode_with::<#codec>(#name, #native_value)?)));
            let next = quote!({
                // Shared coercion publishes every schema field in declaration order.
                let (name, value) = fields.next().expect("validated input object field");
                debug_assert_eq!(name, #name, "validated input object field order");
                value
            });
            let (own, policy) = if !nullable(&field.ty) {
                (own.clone(), "required after coercion")
            } else if field.default_value.is_some() {
                (
                    quote!(::std::option::Option<#own>),
                    "omission receives the schema default; null is None",
                )
            } else {
                (
                    quote!(::gqlift::input::Input<#own>),
                    "omission and null remain distinct",
                )
            };
            let docs = format!("Input field `{name}`; {policy}.");
            value_fields.push(quote!(#[doc = #docs] pub #ident: #own,));
            if emit_reborrow {
                let reborrowed = inputs::reborrow_field(
                    schema,
                    field,
                    &quote!(self.#ident),
                    &quote!(super::super::),
                    recursive,
                );
                reborrow_fields.push(quote!(#ident: #reborrowed,));
            }
            let cached = if !nullable(&field.ty) {
                quote!(::gqlift::wiring::input::required_cached::<#codec, _>(#name, #next, scalar_cache)?)
            } else if field.default_value.is_some() {
                quote!(::gqlift::wiring::input::defaulted_cached::<#codec, _>(#name, #next, scalar_cache)?)
            } else {
                quote!(::gqlift::wiring::input::decode_cached::<#codec, _>(#name, #next, scalar_cache)?)
            };
            cached_decode.push(quote!(#ident: #cached,));
        }
        let docs = format!(
            "Native `{name}` input. Missing fields receive schema defaults during binding."
        );
        let partial_eq = !definition
            .fields
            .values()
            .any(|field| inputs::has_custom(schema, &field.ty));
        let equality = partial_eq.then(|| quote!(, PartialEq));
        let contract = super::native::contract(
            &ty,
            lifetime.as_ref(),
            &native_fields,
            has_required,
            partial_eq,
            &docs,
        );
        native_types.push(quote! {
            /// Native input value and its required-field builder.
            pub mod #module {
                #contract
            }
            #[doc(inline)]
            pub use #module::#ty;
        });
        let docs = format!(
            "Validated `{name}` fields borrowed by resolver arguments. Text and lists are retained by the request inputs."
        );
        let field_count = definition.fields.len();
        let codec = format_ident!("Codec_{name}");
        let conversion = quote! {
            #[doc(hidden)]
            pub struct #codec;
            impl<'a> ::gqlift::wiring::input::Codec<'a> for #codec {
                type Native = super::#ty #lifetime;
                type Coerced = #ty #lifetime;
                fn encode(value: Self::Native) -> ::std::result::Result<::gqlift::input::Value<'a>, ::gqlift::input::InputError> {
                    ::std::result::Result::Ok(::gqlift::input::Value::Object(::std::vec![#(#into,)*]))
                }
                fn decode(value: ::gqlift::input::Value<'a>) -> ::std::result::Result<Self::Coerced, ::gqlift::input::InputError> {
                    <Self as ::gqlift::wiring::input::CachedDecode<'a, super::super::__gqlift_scalar_inputs::Store<'a>>>::decode_cached(
                        value, &super::super::__gqlift_scalar_inputs::Store::default(),
                    )
                }
            }
            impl<'a> ::gqlift::wiring::input::CachedDecode<'a, super::super::__gqlift_scalar_inputs::Store<'a>> for #codec {
                fn decode_cached(value: ::gqlift::input::Value<'a>, scalar_cache: &super::super::__gqlift_scalar_inputs::Store<'a>) -> ::std::result::Result<Self::Coerced, ::gqlift::input::InputError> {
                    let ::gqlift::input::Value::Object(fields) = value else {
                        return ::std::result::Result::Err(::gqlift::input::InputError::new(::gqlift::input::InputErrorKind::Type));
                    };
                    debug_assert_eq!(fields.len(), #field_count, "validated input object field count");
                    let mut fields = fields.into_iter();
                    ::std::result::Result::Ok(#ty { #(#cached_decode)* })
                }
            }
        };
        let reborrow_impl = emit_reborrow.then(|| {
            quote! {
                impl #ty<'_> {
                    #[doc(hidden)]
                    #[must_use]
                    pub fn __gqlift_reborrow<'__reborrow>(&'__reborrow self) -> #ty<'__reborrow> {
                        #ty { #(#reborrow_fields)* }
                    }
                }
            }
        });
        value_types.push(quote! {
            #[doc = #docs]
            #[derive(Clone, Debug #equality)]
            pub struct #ty #lifetime { #(#value_fields)* }
            #reborrow_impl
            #conversion
        });
        descriptors.push(quote! {
            #[doc(hidden)]
            pub const fn #descriptor_name() -> &'static ::gqlift::wiring::input::Object {
                &::gqlift::wiring::input::Object { name: #name, fields: &[#(#fields,)*], one_of: false }
            }
        });
    }
    Ok(quote! {
        /// Native input objects. Public fields preserve presence until binding applies defaults.
        pub mod inputs {
            #(#native_types)*
            /// Validated input objects, borrowed by field argument contexts.
            pub mod values { #(#value_types)* }
            #(#descriptors)*
        }
    })
}
