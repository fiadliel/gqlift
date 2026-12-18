//! Bounded ready and asynchronous resolver selection by output shape.

use super::{
    super::{TokenStream, format_ident, quote},
    Invocation, ResolverGroup,
};

/// Generated resolver selectors, routes, and execution helpers.
#[derive(Default)]
pub(super) struct Generated {
    pub shape_helpers: Vec<TokenStream>,
    pub route_variants: Vec<TokenStream>,
    pub field_routes: Vec<TokenStream>,
    pub resolutions: Vec<TokenStream>,
}

#[derive(Clone, Copy)]
enum Execution {
    Async,
    Guarded,
    Ready,
}

const CHUNK_SIZE: usize = 64;
// Each async arm adds a distinct future type to the shared enum. Keep
// inference bounded without generating a scheduler for every field.
const ASYNC_CHUNK_SIZE: usize = 24;

struct Selector {
    ty: proc_macro2::Ident,
    variant: proc_macro2::Ident,
    definition: TokenStream,
    arms: Vec<TokenStream>,
    patterns: Vec<TokenStream>,
    routes: Vec<TokenStream>,
}

/// Each selector contains exactly the fields accepted by one shape/kind helper.
fn selector(shape: usize, execution: Execution, fields: &[Invocation]) -> Selector {
    let prefix = match execution {
        Execution::Async => "Async",
        Execution::Guarded => "Guarded",
        Execution::Ready => "Ready",
    };
    let ty = format_ident!("{prefix}Fields_{shape}");
    let variant = format_ident!("{prefix}_{shape}");
    let mut variants = Vec::new();
    let mut arms = Vec::new();
    let mut routes = Vec::new();
    let mut patterns = Vec::new();
    for invocation in fields {
        let index = invocation.field;
        let tag = format_ident!("Field_{index}");
        let body = &invocation.body;
        variants.push(quote!(#tag,));
        match execution {
            Execution::Async => arms.push(body.clone()),
            Execution::Guarded | Execution::Ready => {
                arms.push(quote!(#ty::#tag => |adapter, parents, row, arguments| #body,));
            }
        }
        patterns.push(quote!(#ty::#tag));
        routes.push(quote!(#index => FieldRoute::#variant(#ty::#tag),));
    }
    Selector {
        definition: quote!(
            #[derive(Clone, Copy)]
            enum #ty { #(#variants)* }
        ),
        ty,
        variant,
        arms,
        patterns,
        routes,
    }
}

/// Bound the inference body containing resolver closures. A single wide match
/// becomes expensive to type-check, especially with an async guard per arm.
fn resolver_selector(
    selector: &Selector,
    name: &proc_macro2::Ident,
    result: &TokenStream,
) -> TokenStream {
    let field_type = &selector.ty;
    let definition = |name: &proc_macro2::Ident, body: TokenStream| {
        quote! {
            fn #name<'a, A: AllResolvers + 'a>(
                field: #field_type,
            ) -> fn(Api<'a, A>, Parents<'a, A>, usize, &'a Arguments<'a>) -> #result {
                #body
            }
        }
    };
    let arms = &selector.arms;
    if arms.len() <= CHUNK_SIZE {
        return definition(name, quote!(match field { #(#arms)* }));
    }
    let mut helpers = Vec::new();
    let mut routes = Vec::new();
    for (chunk, (arms, patterns)) in arms
        .chunks(CHUNK_SIZE)
        .zip(selector.patterns.chunks(CHUNK_SIZE))
        .enumerate()
    {
        let helper = format_ident!("{name}_chunk_{chunk}");
        routes.push(quote!(#(#patterns)|* => #helper::<A>(field),));
        helpers.push(definition(
            &helper,
            quote!(match field {
                #(#arms)*
                // The exhaustive outer selector only forwards this chunk's fields.
                _ => unreachable!("resolver selector chunk"),
            }),
        ));
    }
    let select = definition(name, quote!(match field { #(#routes)* }));
    quote!(#select #(#helpers)*)
}

/// Store an already constructed future. An async match would defer the
/// resolver call until poll and change the order of synchronous side effects.
fn row_choice(width: usize) -> TokenStream {
    let choice = format_ident!("RowChoice{width}");
    let project = format_ident!("RowProject{width}");
    let variants: Vec<_> = (0..width).map(|i| format_ident!("F{i}")).collect();
    quote! {
        ::gqlift::dynamic::pin_project! {
            #[project = #project]
            enum #choice<#(#variants),*> {
                #(#variants { #[pin] future: #variants },)*
            }
        }
        impl<T, #(#variants: ::std::future::Future<Output = T>),*> ::std::future::Future for #choice<#(#variants),*> {
            type Output = T;
            fn poll(self: ::std::pin::Pin<&mut Self>, cx: &mut ::std::task::Context<'_>) -> ::std::task::Poll<T> {
                match self.project() {
                    #(#project::#variants { future } => future.poll(cx),)*
                }
            }
        }
    }
}

/// Select a bounded group once per batch. Only the chosen factory runs, and
/// neither the inline nor the boxed path needs to clone resolver arguments.
fn async_selector(
    selector: &Selector,
    name: &proc_macro2::Ident,
    hooks: &TokenStream,
    widths: &mut std::collections::BTreeSet<usize>,
) -> TokenStream {
    let ty = &selector.ty;
    let definition = |helper: &proc_macro2::Ident, body: TokenStream| {
        quote! {
            fn #helper<'a, A: AllResolvers + 'a>(
                field: #ty,
                batch: ::gqlift::dynamic::RowBatch<'a, Api<'a, A>, Parents<'a, A>, Arguments<'a>,
                    ::std::option::Option<Destination<'a, A>>>,
            ) -> ::gqlift::dynamic::Resolve<'a, ::gqlift::dynamic::Publication<Column<'a>, Parents<'a, A>>> {
                #body
            }
        }
    };
    let split = selector.arms.len() > ASYNC_CHUNK_SIZE;
    let mut helpers = Vec::new();
    let mut routes = Vec::new();
    for (chunk, (bodies, patterns)) in selector
        .arms
        .chunks(ASYNC_CHUNK_SIZE)
        .zip(selector.patterns.chunks(ASYNC_CHUNK_SIZE))
        .enumerate()
    {
        let helper = if split {
            format_ident!("{name}_chunk_{chunk}")
        } else {
            name.clone()
        };
        let width = bodies.len();
        if width > 1 && widths.insert(width) {
            helpers.push(row_choice(width));
        }
        let choice = format_ident!("RowChoice{width}");
        // Emit the invocation directly in both matches. Sharing it through
        // per-field closures makes rustc infer two large sets of captures.
        // The const size check in resolve_bounded selects one path.
        let mut inline = Vec::new();
        let mut boxed = Vec::new();
        for (index, (pattern, body)) in patterns.iter().zip(bodies).enumerate() {
            let variant = format_ident!("F{index}");
            let future = if width == 1 {
                body.clone()
            } else {
                quote!(#choice::#variant { future: #body })
            };
            inline.push(quote!(#pattern => #future,));
            boxed.push(quote!(#pattern => ::std::boxed::Box::pin(#body),));
        }
        let fallback = split.then(|| quote!(_ => unreachable!("resolver selector chunk"),));
        helpers.push(definition(
            &helper,
            quote! {
                batch.resolve_bounded(
                    move |adapter, parents, row, arguments| match field { #(#inline)* #fallback },
                    move |adapter, parents, row, arguments| match field { #(#boxed)* #fallback },
                    #hooks,
                )
            },
        ));
        routes.push(quote!(#(#patterns)|* => #helper::<A>(field, batch),));
    }
    if split {
        helpers.push(definition(name, quote!(match field { #(#routes)* })));
    }
    quote!(#(#helpers)*)
}

pub(super) fn generate(groups: &[ResolverGroup], operation_directives: bool) -> Generated {
    let mut out = Generated::default();
    let mut widths = std::collections::BTreeSet::new();
    for execution in [Execution::Async, Execution::Guarded, Execution::Ready] {
        for (shape_id, group) in groups.iter().enumerate() {
            let fields = match execution {
                Execution::Async => &group.async_resolvers,
                Execution::Guarded => &group.guarded_resolvers,
                Execution::Ready => &group.ready_resolvers,
            };
            if fields.is_empty() {
                continue;
            }

            let shape = &group.ty;
            let result = quote!(::std::result::Result<
                <#shape as ::gqlift::wiring::output::Shape<'a>>::Input, ::gqlift::ResolverError
            >);
            let selector = selector(shape_id, execution, fields);
            let Selector {
                ty,
                variant,
                definition,
                routes,
                ..
            } = &selector;
            out.route_variants.push(quote!(#variant(#ty),));
            out.field_routes.extend_from_slice(routes);
            out.shape_helpers.push(definition.clone());

            let publish = format_ident!("publish_shape_{shape_id}");
            let check = &group.check;
            let hooks =
                quote!(::gqlift::dynamic::RowHooks { publish: #publish::<A>, check: #check });
            let (select_name, result, resolve) = match execution {
                Execution::Async => {
                    let name = format_ident!("resolve_field_shape_{shape_id}");
                    let helpers = async_selector(&selector, &name, &hooks, &mut widths);
                    out.shape_helpers.push(helpers);
                    out.resolutions
                        .push(quote!(FieldRoute::#variant(field) => #name::<A>(field, batch),));
                    continue;
                }
                Execution::Guarded => (
                    format_ident!("resolve_guarded_shape_{shape_id}"),
                    quote!(::gqlift::dynamic::Resolve<'a, #result>),
                    quote!(resolve_guarded),
                ),
                Execution::Ready => (
                    format_ident!("ready_field_shape_{shape_id}"),
                    result,
                    quote!(resolve_ready),
                ),
            };
            out.shape_helpers
                .push(resolver_selector(&selector, &select_name, &result));
            let guard = matches!(execution, Execution::Guarded).then(|| {
                let directives = operation_directives.then(|| quote!(adapter.context.operation,));
                let descriptors = fields.iter().map(|invocation| {
                    let tag = format_ident!("Field_{}", invocation.field);
                    let descriptor = invocation.async_guard.as_ref().expect("guarded resolver");
                    quote!(#ty::#tag => &super::#descriptor,)
                });
                quote!(move || adapter.resolver.authorize_field_async(super::AuthorizationContext::__gqlift_new(
                    adapter.context.request, adapter.context.loaders,
                    match field { #(#descriptors)* }, adapter.context.response, #directives
                )))
            });
            out.resolutions.push(quote! {
                FieldRoute::#variant(field) => batch.#resolve(
                    #select_name::<A>(field),
                    #hooks,
                    #guard
                ),
            });
        }
    }
    out
}
