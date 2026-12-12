//! Shared typed flat scalar tasks, independent of operation-local input structs.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use super::{
    Field, Output, Parent, Schema, TokenStream, format_ident, inputs, names, output, quote, types,
};

#[derive(Default)]
pub(super) struct Helpers {
    names: BTreeMap<String, proc_macro2::Ident>,
    definitions: BTreeMap<String, Vec<TokenStream>>,
}

impl Helpers {
    pub(super) fn take(&mut self, owner: &str) -> TokenStream {
        let definitions = self.definitions.remove(owner).unwrap_or_default();
        quote!(#(#definitions)*)
    }

    pub(super) fn intern(
        &mut self,
        schema: &Schema,
        field: &Field,
        parent: &Parent,
        parent_ownership: output::Ownership,
    ) -> Option<TokenStream> {
        if !matches!(field.output(), Output::ScalarCell(_)) || types::builtin(&field.owner) {
            return None;
        }
        let module = names::object_module(&field.owner);
        let object = super::groups::path(&field.owner, field.group.as_deref());
        let bound = if field.resolution.requires_application() {
            quote!(super::#object)
        } else {
            quote!(super::super::Schema)
        };
        let parent_output = parent.output();
        let parent_model = output::model_type(schema, &field.owner, parent_ownership);
        let parent_type = parent_output.parent_type(&parent_model);
        let model = types::model_type(schema, &field.owner, &quote!(A));
        let values =
            parent_output.parent_values(schema, parent_ownership, &field.owner, &quote!(parents));
        let arguments = (!field.argument_definitions.is_empty()).then(|| {
            let values = inputs::values(&field.owner, &field.name, &quote!(super::super::));
            quote!(arguments: &'a ::std::result::Result<#values<'a>, ::gqlift::input::InputError>,)
        });
        let invocation =
            super::invocation::Builder::with_arguments(schema, field, quote!(arguments));
        let resolve = invocation.rows(&model, &values);
        let shape = field.shape(schema);
        let column = field.output().column_type(schema, &quote!('a));
        let value = quote!(::gqlift::wiring::output::scalar_cell_rows::<#shape>(#resolve.await));
        let value = invocation.selection(value, &invocation.parent_count(), |error, count| {
            quote!(::gqlift::wiring::output::scalar_cell_rows::<#shape>((0..#count).map(|_| Err(#error.clone()))))
        });
        // Keep inclusion in the poll body. The constant slot permits
        // specialization without capturing an operation-local Inputs struct.
        let (active, excluded, output, value) = if field.conditional {
            (
                quote!(selection: &'a ::gqlift::wiring::selection::Bound,),
                quote!(if !selection.active(INDEX) {
                    return ::std::option::Option::None;
                }),
                quote!(::std::option::Option<#column>),
                quote!(::std::option::Option::Some(#value)),
            )
        } else {
            (TokenStream::new(), TokenStream::new(), column, value)
        };
        let index = field.conditional.then(|| quote!(, const INDEX: usize));
        let signature = quote! {
            <'a: 'run, 'run, A: #bound #index>(
                api: &'a A,
                context: super::super::__GqliftExecutionContext<'a, A>,
                budget: ::std::option::Option<&'a ::gqlift::execution::ExecutionBudget>,
                #active #arguments
                ready_parent: &'run ::gqlift::wiring::output::ParentValue<#parent_type>,
            ) -> impl ::std::future::Future<Output = #output> + ::std::marker::Send + 'run {
                async move {
                    use super::super::{objects, enums, scalars};
                    #excluded
                    let parents = ready_parent.wait().await;
                    #value
                }
            }
        };
        // No selection indices, aliases, or operation Inputs appear in the key.
        // Content-derived private names also avoid renumbering unrelated fields.
        let key = signature.to_string();
        let name = self.names.entry(key.clone()).or_insert_with(|| {
            let hash = format!("{:x}", Sha256::digest(key.as_bytes()));
            let name = format_ident!("__gqlift_leaf_{}", &hash[..16]);
            self.definitions
                .entry(field.owner.clone())
                .or_default()
                .push(quote! {
                    pub(in super::super) fn #name #signature
                });
            name
        });
        Some(quote!(super::super::objects::#module::#name))
    }
}
