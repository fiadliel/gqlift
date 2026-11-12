//! Bounded ready and asynchronous resolver selection by output shape.

use super::{
    super::{TokenStream, format_ident, quote},
    DispatchContext, Invocation, ResolverGroup,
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
pub(super) enum Execution {
    Async,
    Ready,
}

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
        arms.push(quote!(#ty::#tag => #body,));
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
    const CHUNK_SIZE: usize = 64;
    let field_type = &selector.ty;
    let definition = |name: &proc_macro2::Ident, body: TokenStream| {
        quote! {
            fn #name<'a, A: Resolvers + 'a>(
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

pub(super) fn generate(cx: &DispatchContext<'_>, resolver_groups: &[ResolverGroup]) -> Generated {
    let mut out = Generated::default();
    asynchronous(cx, resolver_groups, &mut out);
    ready(cx, resolver_groups, &mut out);
    out
}

fn asynchronous(cx: &DispatchContext<'_>, resolver_groups: &[ResolverGroup], out: &mut Generated) {
    let authorize_field = cx.authorize_field;
    let Generated {
        shape_helpers,
        route_variants,
        field_routes,
        resolutions,
    } = out;
    for (shape_id, group) in resolver_groups.iter().enumerate() {
        if group.async_resolvers.is_empty() {
            continue;
        }
        let shape = &group.ty;
        let guard_parameter = authorize_field.then(|| quote!(field_index: usize,));
        let selector = selector(shape_id, Execution::Async, &group.async_resolvers);
        let resolve_field = format_ident!("resolve_field_shape_{shape_id}");
        let select = resolver_selector(
            &selector,
            &resolve_field,
            &quote!(::gqlift::dynamic::Resolve<'a, ::std::result::Result<<#shape as ::gqlift::wiring::output::Shape<'a>>::Input, ::gqlift::ResolverError>>),
        );
        let Selector {
            ty: field_type,
            variant,
            definition,
            routes,
            ..
        } = selector;
        route_variants.push(quote!(#variant(#field_type),));
        field_routes.extend(routes);
        let resolve_shape = format_ident!("resolve_shape_{shape_id}");
        let publish_shape = format_ident!("publish_shape_{shape_id}");
        resolutions.push(if authorize_field {
            quote!(FieldRoute::#variant(field) => #resolve_shape::<A>(adapter, field, field_index, parents, count, arguments, destination),)
        } else { quote!(FieldRoute::#variant(field) => #resolve_shape::<A>(adapter, field, parents, count, arguments, destination),) });
        let authorize = if authorize_field {
            quote!(::std::option::Option::Some((
                __gqlift_authorize::<A>,
                field_index
            )))
        } else {
            quote!(::std::option::Option::None)
        };
        let check = &group.check;
        let resolve_body = quote! {
            let root = matches!(parents, Parents::Root);
            ::gqlift::dynamic::RowBatch {
                context: adapter,
                root,
                parents,
                count,
                arguments,
                destination,
                budget: adapter.budget,
                authorize: #authorize,
            }
            .resolve(
                #resolve_field::<A>(field),
                ::gqlift::dynamic::RowHooks {
                    publish: #publish_shape::<A>,
                    check: #check,
                },
            )
        };
        // Erase the resolver future before the shared row runner sees it,
        // keeping its handle Unpin and sharing publication without emitting
        // unused async helpers for meta-only shapes.
        shape_helpers.push(quote! {
            #definition
                fn #resolve_shape<'a, A: Resolvers + 'a>(
                    adapter: Api<'a, A>, field: #field_type, #guard_parameter parents: Parents<'a, A>, count: usize,
                    arguments: &'a ::std::result::Result<Arguments<'a>, ::gqlift::input::InputError>,
                    destination: ::std::option::Option<Destination<'a, A>>,
                ) -> ::gqlift::dynamic::Resolve<'a, ::gqlift::dynamic::Publication<Column<'a>, Parents<'a, A>>> {
                    #resolve_body
                }
            #select
        });
    }
}

fn ready(cx: &DispatchContext<'_>, resolver_groups: &[ResolverGroup], out: &mut Generated) {
    let authorize_field = cx.authorize_field;
    let Generated {
        shape_helpers,
        route_variants,
        field_routes,
        resolutions,
    } = out;
    for (shape_id, group) in resolver_groups.iter().enumerate() {
        if group.ready_resolvers.is_empty() {
            continue;
        }
        let shape = &group.ty;
        let guard_parameter = authorize_field.then(|| quote!(field_index: usize,));
        let selector = selector(shape_id, Execution::Ready, &group.ready_resolvers);
        let ready_field = format_ident!("ready_field_shape_{shape_id}");
        let select = resolver_selector(
            &selector,
            &ready_field,
            &quote!(::std::result::Result<<#shape as ::gqlift::wiring::output::Shape<'a>>::Input, ::gqlift::ResolverError>),
        );
        let Selector {
            ty: field_type,
            variant,
            definition,
            routes,
            ..
        } = selector;
        route_variants.push(quote!(#variant(#field_type),));
        field_routes.extend(routes);
        let resolve_ready = format_ident!("resolve_ready_shape_{shape_id}");
        let publish_shape = format_ident!("publish_shape_{shape_id}");
        resolutions.push(if authorize_field {
            quote!(FieldRoute::#variant(field) => #resolve_ready::<A>(adapter, field, field_index, parents, count, arguments, destination),)
        } else { quote!(FieldRoute::#variant(field) => #resolve_ready::<A>(adapter, field, parents, count, arguments, destination),) });
        let authorize = if authorize_field {
            quote!(::std::option::Option::Some((
                __gqlift_authorize::<A>,
                field_index
            )))
        } else {
            quote!(::std::option::Option::None)
        };
        let check = &group.check;
        let resolve_body = quote! {
            let root = matches!(parents, Parents::Root);
            ::gqlift::dynamic::RowBatch {
                context: adapter,
                root,
                parents,
                count,
                arguments,
                destination,
                budget: adapter.budget,
                authorize: #authorize,
            }
            .resolve_ready(
                resolver,
                ::gqlift::dynamic::RowHooks {
                    publish: #publish_shape::<A>,
                    check: #check,
                },
            )
        };
        // Meta-fields are synchronous. Publish their rows directly without
        // allocating ready futures, join state, or a box for each parent.
        shape_helpers.push(quote! {
            #definition
            fn #resolve_ready<'a, A: Resolvers + 'a>(
                adapter: Api<'a, A>, field: #field_type, #guard_parameter parents: Parents<'a, A>, count: usize,
                arguments: &'a ::std::result::Result<Arguments<'a>, ::gqlift::input::InputError>,
                destination: ::std::option::Option<Destination<'a, A>>,
            ) -> ::gqlift::dynamic::Resolve<'a, ::gqlift::dynamic::Publication<Column<'a>, Parents<'a, A>>> {
                let resolver = #ready_field::<A>(field);
                #resolve_body
            }
            #select
        });
    }
}
