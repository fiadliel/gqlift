//! Typed parent representations and reusable model storage.

use super::{
    super::{
        Ident, TokenStream, format_ident, quote,
        types::{
            abstract_type, members, model_type, non_query_root, store_type, subscription_root,
        },
    },
    DispatchContext,
};

/// Generated parent representations, model storage, and destination routing.
#[derive(Default)]
pub(super) struct Generated {
    pub destinations: Vec<TokenStream>,
    pub parents: Vec<TokenStream>,
    pub parent_debug: Vec<TokenStream>,
    pub parent_rows: Vec<TokenStream>,
    pub parent_projections: Vec<TokenStream>,
    pub model_columns: Vec<TokenStream>,
    pub model_initializers: Vec<TokenStream>,
    pub model_outputs: Vec<TokenStream>,
    pub model_clear: Vec<TokenStream>,
    pub model_destinations: Vec<TokenStream>,
}

pub(super) fn generate(cx: &DispatchContext<'_>) -> Generated {
    let DispatchContext {
        schema,
        names,
        operation_roots,
        event_parents,
        ..
    } = *cx;
    let mut out = Generated::default();
    for (type_id, owner) in names
        .iter()
        .enumerate()
        .filter(|(_, name)| !non_query_root(schema, name))
    {
        let variant = format_ident!("Type_{type_id}");
        let store_type = store_type(schema, owner, &quote!(A));
        out.destinations
            .push(quote!(#variant(&'a mut #store_type),));
        out.parents
            .push(representation(cx, owner, &variant, &quote!(A)));
        out.parent_debug.push(debug_variant(&variant));
        rows(cx, type_id, owner, false, &mut out);
        if event_parents.contains(*owner) {
            let shared = format_ident!("Shared_{type_id}");
            out.parents.push(representation(
                cx,
                owner,
                &shared,
                &quote!(<super::__GqliftEventSchema<A> as Schema>),
            ));
            out.parent_debug.push(debug_variant(&shared));
            rows(cx, type_id, owner, true, &mut out);
        }
        // Abstract stores can contain many concrete columns. Box them so their
        // fanout does not inflate every slot in plan-shaped storage.
        let (payload, borrow) = if abstract_type(schema, owner) {
            (
                quote!(::std::boxed::Box<#store_type>),
                quote!(models.as_mut()),
            )
        } else {
            (store_type, quote!(models))
        };
        out.model_columns.push(quote!(#variant(#payload),));
        out.model_initializers.push(quote!(::std::option::Option::Some(#type_id) => Self::#variant(::std::default::Default::default()),));
        out.model_outputs
            .push(quote!(Self::#variant(_) => ::std::option::Option::Some(#type_id),));
        out.model_clear
            .push(quote!(Self::#variant(models) => models.clear(),));
        out.model_destinations.push(quote!(Self::#variant(models) => ::std::option::Option::Some(Destination::#variant(#borrow)),));
    }
    let root_owners = names
        .iter()
        .enumerate()
        .filter(|(_, name)| operation_roots.contains(**name) && !subscription_root(schema, name))
        .map(|(type_id, _)| type_id)
        .collect::<Vec<_>>();
    if !root_owners.is_empty() {
        out.parent_rows.push(
            quote!(Parents::Root if ::std::matches!(owner, #(#root_owners)|*) => (1, owner),),
        );
    }
    out
}

pub(super) fn select_parent(cx: &DispatchContext<'_>, owner_id: usize, owner: &str) -> TokenStream {
    let DispatchContext {
        schema,
        root,
        event_parents,
        ..
    } = *cx;
    if non_query_root(schema, owner) {
        return quote!(::std::assert_matches!(parents, Parents::Root););
    }
    let parent_variant = format_ident!("Type_{owner_id}");
    let shared_variant = format_ident!("Shared_{owner_id}");
    if owner == root {
        if event_parents.contains(owner) {
            quote!(::std::assert_matches!(parents, Parents::Root | Parents::#parent_variant(_) | Parents::#shared_variant(_));)
        } else {
            quote!(::std::assert_matches!(parents, Parents::Root | Parents::#parent_variant(_));)
        }
    } else {
        let model = model_type(schema, owner, &quote!(A));
        if event_parents.contains(owner) {
            quote!(let parent: &'a #model = match parents { Parents::#parent_variant(values) => &values[row], Parents::#shared_variant(values) => &values[row], _ => unreachable!("schema parent tag") };)
        } else {
            quote!(let Parents::#parent_variant(values) = parents else { unreachable!("schema parent tag") }; let parent: &'a #model = &values[row];)
        }
    }
}

fn debug_variant(variant: &Ident) -> TokenStream {
    quote!(Self::#variant(_) => stringify!(#variant),)
}

fn representation(
    cx: &DispatchContext<'_>,
    owner: &str,
    variant: &Ident,
    schema_model: &TokenStream,
) -> TokenStream {
    if !abstract_type(cx.schema, owner) {
        let model = model_type(cx.schema, owner, schema_model);
        return quote!(#variant(&'a [#model]),);
    }
    // Borrow the whole abstract store so its member count does not inflate
    // every parent tag and the futures carrying it.
    let columns = store_type(cx.schema, owner, schema_model);
    quote!(#variant(&'a #columns),)
}

fn rows(cx: &DispatchContext<'_>, type_id: usize, owner: &str, shared: bool, out: &mut Generated) {
    let prefix = if shared { "Shared" } else { "Type" };
    let variant = format_ident!("{prefix}_{type_id}");
    if !abstract_type(cx.schema, owner) {
        out.parent_rows
            .push(quote!(Parents::#variant(values) => (values.len(), #type_id),));
        return;
    }
    let helper = if shared {
        format_ident!("project_shared_{type_id}")
    } else {
        format_ident!("project_type_{type_id}")
    };
    let schema_model = if shared {
        quote!(<super::__GqliftEventSchema<A> as Schema>)
    } else {
        quote!(A)
    };
    let columns = store_type(cx.schema, owner, &schema_model);
    let mut projections = Vec::new();
    for name in members(cx.schema, owner).iter().filter(|name| {
        !non_query_root(cx.schema, name) && (!shared || cx.event_parents.contains(name.as_str()))
    }) {
        let id = cx
            .names
            .iter()
            .position(|&candidate| candidate == name)
            .unwrap();
        let target = format_ident!("{prefix}_{id}");
        let field = format_ident!("type_{id}");
        projections.push(quote! {
            #id => {
                let values = &columns.#field;
                (Parents::#target(values), values.len())
            },
        });
    }
    let parameter = if projections.is_empty() {
        quote!(_)
    } else {
        quote!(columns)
    };
    out.parent_rows
        .push(quote!(Parents::#variant(columns) => return Self::#helper(columns, owner),));
    out.parent_projections.push(quote! {
        fn #helper(#parameter: &'a #columns, owner: usize) -> (Self, usize) {
            match owner { #(#projections)* _ => unreachable!("schema parent tag") }
        }
    });
}
