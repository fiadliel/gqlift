//! Response traversal, assembly, and shared completion and encoding helpers.

use super::{Field, Schema, TokenStream, column, columns, flat, format_ident, quote};

/// Share traversal groups across registered operations. Conditional groups keep
/// their operation-local selection indices as literals in the signature key.
#[derive(Default)]
pub(super) struct Helpers {
    names: std::collections::BTreeMap<String, proc_macro2::Ident>,
    definitions: Vec<TokenStream>,
}

impl Helpers {
    fn intern(&mut self, signature: &TokenStream) -> proc_macro2::Ident {
        let key = signature.to_string();
        if let Some(name) = self.names.get(&key) {
            return name.clone();
        }
        let name = format_ident!("__gqlift_response_{}", self.definitions.len());
        self.names.insert(key, name.clone());
        self.definitions.push(quote! {
            #[inline]
            fn #name #signature
        });
        name
    }

    pub(super) fn definitions(self) -> TokenStream {
        let definitions = self.definitions;
        quote!(#(#definitions)*)
    }
}

/// Name the large tuple-to-response conversion so execution future inference
/// does not also infer a closure destructuring every completed column.
pub(super) fn assembly(
    schema: &Schema,
    fields: &[Field],
    layout: &columns::Layout<'_>,
) -> TokenStream {
    let columns_type = layout.ty(schema);
    let pattern = layout.pattern();
    let columns = fields
        .iter()
        .map(|field| column(field.index))
        .collect::<Vec<_>>();
    let conditional = fields.iter().any(|field| field.conditional);
    let selection_parameter =
        conditional.then(|| quote!(selection: &'a ::gqlift::wiring::selection::Bound,));
    let selection_init = conditional.then(|| quote!(selection,));
    quote! {
        #[inline]
        fn __gqlift_assemble<'a>(
            columns: #columns_type,
            on_error: ::gqlift::execution::ErrorBehavior,
            #selection_parameter
        ) -> ::gqlift::Response<'a, Data<'a>> {
            let #pattern = columns;
            ::gqlift::wiring::complete(Data { #(#columns,)* #selection_init _types: ::std::marker::PhantomData }, on_error)
        }
    }
}

fn selected(field: &Field, fields: &[Field], owner: Option<usize>) -> Vec<usize> {
    field
        .children()
        .iter()
        .copied()
        .filter(|&index| owner.is_none_or(|owner| fields[index].owner_type == owner))
        .collect()
}

fn name(field: &Field, owner: Option<usize>, encode: bool) -> proc_macro2::Ident {
    let mode = if encode { "encode" } else { "complete" };
    owner.map_or_else(
        || format_ident!("__gqlift_{mode}_{}", field.index),
        |owner| format_ident!("__gqlift_{mode}_{}_{owner}", field.index),
    )
}

/// Rename generated bindings without touching response keys, type tags, or other
/// literals. Child helper names already identify their normalized definitions.
fn normalize(
    tokens: TokenStream,
    names: &std::collections::BTreeMap<String, proc_macro2::Ident>,
) -> TokenStream {
    tokens
        .into_iter()
        .map(|token| match token {
            proc_macro2::TokenTree::Ident(ident) => names
                .get(&ident.to_string())
                .cloned()
                .unwrap_or(ident)
                .into(),
            proc_macro2::TokenTree::Group(group) => {
                let mut normalized =
                    proc_macro2::Group::new(group.delimiter(), normalize(group.stream(), names));
                normalized.set_span(group.span());
                normalized.into()
            }
            token => token,
        })
        .collect()
}

fn call(
    field: &Field,
    fields: &[Field],
    owner: Option<usize>,
    row: &TokenStream,
    cx: &TokenStream,
    encode: bool,
) -> TokenStream {
    let children = selected(field, fields, owner);
    if children.is_empty() {
        return if encode {
            encoding(&[], fields, row, cx)
        } else {
            quote!(::gqlift::wiring::output::CompletionStatus::Complete)
        };
    }
    let function = name(field, owner, encode);
    let indices = flat::indices(&children, fields);
    let columns = indices.into_iter().map(column).collect::<Vec<_>>();
    let selection = field.conditional.then(|| quote!(selection,));
    if encode {
        quote!(#function (#(#columns,)* #selection #row, #cx))
    } else {
        quote!(#function (#(&mut *#columns,)* #selection #row, #cx))
    }
}

pub(super) fn helpers(schema: &Schema, fields: &[Field], shared: &mut Helpers) -> TokenStream {
    let mut helpers = Vec::new();
    let mut dependencies = std::collections::BTreeMap::new();
    // Fields are collected parent first. Intern descendants before their
    // parents, so nested groups refer directly to shared child definitions.
    for field in fields
        .iter()
        .rev()
        .filter(|field| field.composite().is_some())
    {
        let owners = if field.output().is_abstract() {
            field
                .output()
                .members()
                .map(|(_, id)| Some(id))
                .collect::<Vec<_>>()
        } else {
            vec![None]
        };
        for owner in owners {
            let children = selected(field, fields, owner);
            if children.is_empty() {
                continue;
            }
            let indices = flat::indices(&children, fields);
            for encode in [false, true] {
                let function = name(field, owner, encode);
                let parameters = indices
                    .iter()
                    .map(|&index| {
                        let field = &fields[index];
                        let col = column(index);
                        let ty = field.output().column_type(schema, &quote!('_));
                        let ty = if field.conditional {
                            quote!(::std::option::Option<#ty>)
                        } else {
                            ty
                        };
                        let mutable = (!encode).then(|| quote!(mut));
                        quote!(#col: &#mutable #ty,)
                    })
                    .collect::<Vec<_>>();
                let selection = field
                    .conditional
                    .then(|| quote!(selection: &::gqlift::wiring::selection::Bound,));
                let (cx, output, body) = if encode {
                    (
                        quote!(output: &mut ::gqlift::wiring::output::Buffer<'_>),
                        quote!(::std::result::Result<(), ::gqlift::wiring::output::Aborted>),
                        encoding(&children, fields, &quote!(row), &quote!(output)),
                    )
                } else {
                    (
                        quote!(completion: &mut ::gqlift::wiring::output::Completion<'_>),
                        quote!(::gqlift::wiring::output::CompletionStatus),
                        completion(&children, fields, &quote!(row), &quote!(completion)),
                    )
                };
                let mut names = dependencies.clone();
                names.extend(
                    indices
                        .iter()
                        .enumerate()
                        .map(|(local, &index)| (column(index).to_string(), column(local))),
                );
                // Only identifiers are normalized. Selection group and field
                // indices remain part of the key, so shifted conditional groups
                // cannot reuse a helper that reads different selection slots.
                let signature = normalize(
                    quote!((#(#parameters)* #selection row: usize, #cx) -> #output { #body }),
                    &names,
                );
                let shared = shared.intern(&signature);
                dependencies.insert(function.to_string(), shared.clone());
                if field.parent.is_none() {
                    helpers.push(quote!(use super::#shared as #function;));
                }
            }
        }
    }
    quote!(#(#helpers)*)
}

fn selected_dispatch(selected: &[usize], fields: &[Field], bodies: &[TokenStream]) -> TokenStream {
    let group = fields[selected[0]]
        .parent
        .as_ref()
        .map_or(0, |parent| parent.index() + 1);
    if let [index] = selected {
        let body = &bodies[0];
        quote!(for &index in selection.fields(#group) { if index == #index { #body } })
    } else {
        let cases = selected
            .iter()
            .zip(bodies)
            .map(|(index, body)| quote!(#index => { #body }));
        quote!(for &index in selection.fields(#group) { match index { #(#cases,)* _ => {} } })
    }
}

/// Non-short-circuit clean check across all columns in an operation or mutation root.
/// Emits `clean &= ...;` statements rather than a chained `&` expression so wide
/// operations stay O(1) in Rust AST depth.
pub(super) fn clean(indices: impl IntoIterator<Item = usize>, fields: &[Field]) -> TokenStream {
    let checks = indices
        .into_iter()
        .map(|index| {
            let col = column(index);
            if fields[index].conditional {
                quote!(clean &= #col.as_ref().is_none_or(|column| column.is_clean());)
            } else {
                quote!(clean &= #col.is_clean();)
            }
        })
        .collect::<Vec<_>>();
    if checks.is_empty() {
        quote!(let clean = true;)
    } else {
        quote!(let mut clean = true; #(#checks)*)
    }
}

pub(super) fn completion(
    selected: &[usize],
    fields: &[Field],
    row: &TokenStream,
    cx: &TokenStream,
) -> TokenStream {
    if selected.is_empty() {
        return quote!(::gqlift::wiring::output::CompletionStatus::Complete);
    }
    let values = selected.iter().map(|&index| {
        let field = &fields[index]; let col = column(index); let key = &field.key;
        let leaf = if field.output().is_empty_abstract() {
            quote!(|_, _| unreachable!("abstract output has no concrete types"))
        } else if field.output().is_abstract() {
            let branches = field.output().members().map(|(_, id)| {
                let body = call(field, fields, Some(id), &quote!(row.index), &quote!(cx), false);
                quote!(#id => #body,)
            });
            quote!(|row: &mut ::gqlift::wiring::output::ObjectRow, cx: &mut ::gqlift::wiring::output::Completion<'_>| { match row.object { #(#branches)* _ => unreachable!("abstract row tag") } })
        } else if field.composite().is_some() {
            let children = call(field, fields, None, &quote!(row.0), &quote!(cx), false);
            quote!(|row: &mut ::gqlift::wiring::output::RowId, cx: &mut ::gqlift::wiring::output::Completion<'_>| { #children })
        } else { quote!(|_, _| ::gqlift::wiring::output::CompletionStatus::Complete) };
        let complete = if field.composite().is_some() {
            quote!(#col.complete(#row, cx, #leaf))
        } else {
            quote!(#col.complete(#row, cx))
        };
        let body = quote!(status.merge(#cx.field(#key, |cx| #complete)););
        if field.conditional {
            quote!(let #col = #col.as_mut().expect("included field column"); #body)
        } else { body }
    }).collect::<Vec<_>>();
    if fields[selected[0]].conditional {
        let visit = selected_dispatch(selected, fields, &values);
        quote!({ let mut status = ::gqlift::wiring::output::CompletionStatus::Complete; #visit status })
    } else {
        quote!({ let mut status = ::gqlift::wiring::output::CompletionStatus::Complete; #(#values)* status })
    }
}

pub(super) fn encoding_value(field: &Field, fields: &[Field], row: &TokenStream) -> TokenStream {
    let col = column(field.index);
    let leaf = if field.output().is_empty_abstract() {
        quote!(|_, _| unreachable!("abstract output has no concrete types"))
    } else if field.output().is_abstract() {
        let branches = field.output().members().map(|(_, id)| {
            let body = call(
                field,
                fields,
                Some(id),
                &quote!(row.index),
                &quote!(output),
                true,
            );
            quote!(#id => #body,)
        });
        quote!(|row: &::gqlift::wiring::output::ObjectRow, output: &mut ::gqlift::wiring::output::Buffer<'_>| { match row.object { #(#branches)* _ => unreachable!("abstract row tag") } })
    } else if field.composite().is_some() {
        let children = call(field, fields, None, &quote!(row.0), &quote!(output), true);
        quote!(|row: &::gqlift::wiring::output::RowId, output: &mut ::gqlift::wiring::output::Buffer<'_>| { #children })
    } else {
        quote!(|_, _| ::std::result::Result::Ok(()))
    };
    if field.composite().is_some() {
        quote!(#col.write(#row, output, #leaf))
    } else {
        quote!(#col.write(#row, output))
    }
}

pub(super) fn encoding(
    selected: &[usize],
    fields: &[Field],
    row: &TokenStream,
    output: &TokenStream,
) -> TokenStream {
    let values = selected
        .iter()
        .map(|&index| {
            let field = &fields[index];
            let col = column(index);
            // GraphQL response names contain only identifier characters.
            let key = proc_macro2::Literal::byte_string(format!("\"{}\":", field.key).as_bytes());
            let write = encoding_value(field, fields, row);
            let body = quote!(writer.field_literal(#key, |output| #write)?;);
            if field.conditional {
                quote!(let #col = #col.as_ref().expect("included field column"); #body)
            } else {
                body
            }
        })
        .collect::<Vec<_>>();
    let body = if selected
        .first()
        .is_some_and(|&index| fields[index].conditional)
    {
        selected_dispatch(selected, fields, &values)
    } else {
        quote!(#(#values)*)
    };
    let mutable = (!selected.is_empty()).then(|| quote!(mut));
    quote!({
        let #mutable writer = ::gqlift::wiring::output::ObjectWriter::new(#output);
        #body
        writer.finish()
    })
}
