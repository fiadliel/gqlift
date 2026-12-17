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

pub(super) fn generate(groups: &[ResolverGroup], operation_directives: bool) -> Generated {
    let mut out = Generated::default();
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

            // Both paths publish the same row type. Only application resolvers
            // erase their futures before handing the rows to the runtime.
            let shape = &group.ty;
            let result = quote!(::std::result::Result<
                <#shape as ::gqlift::wiring::output::Shape<'a>>::Input, ::gqlift::ResolverError
            >);
            let (select_name, result, resolve) = match execution {
                Execution::Async => (
                    format_ident!("resolve_field_shape_{shape_id}"),
                    quote!(::gqlift::dynamic::Resolve<'a, #result>),
                    quote!(resolve),
                ),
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
            let selector = selector(shape_id, execution, fields);
            let select = resolver_selector(&selector, &select_name, &result);
            let Selector {
                ty,
                variant,
                definition,
                routes,
                ..
            } = selector;
            out.route_variants.push(quote!(#variant(#ty),));
            out.field_routes.extend(routes);
            out.shape_helpers.push(quote!(#definition #select));

            let publish = format_ident!("publish_shape_{shape_id}");
            let check = &group.check;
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
                    ::gqlift::dynamic::RowHooks { publish: #publish::<A>, check: #check },
                    #guard
                ),
            });
        }
    }
    out
}
