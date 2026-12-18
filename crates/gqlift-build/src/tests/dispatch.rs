use super::*;

#[test]
fn schema_definition_connects_generated_runtime_dispatch() {
    for enabled in [false, true] {
        let code = Options::builder()
            .runtime_dispatch(enabled)
            .build()
            .generate_text("type Query { a: String }", "query Saved { a }")
            .unwrap();
        assert!(code.contains("pub struct Definition;"));
        assert!(code.contains("impl ::gqlift::schema::Definition for Definition"));
        assert_eq!(code.contains("&dynamic::METADATA"), enabled);
        assert_eq!(code.contains("async fn run_dynamic_into("), enabled);
        assert!(code.contains("pub mod dynamic {"));
        assert_eq!(code.contains("pub static METADATA:"), enabled);
        assert_eq!(
            code.contains("Runtime dispatch was not generated"),
            !enabled
        );
        if !enabled {
            assert!(code.contains(".runtime_dispatch(true)"));
            assert!(code.contains("build.rs"));
        }
    }
}

fn assert_bounded_resolver_selectors(dynamic: &[syn::Item]) -> usize {
    let mut chunk_helpers = 0;
    for function in dynamic.iter().filter_map(|item| match item {
        syn::Item::Fn(function)
            if function
                .sig
                .ident
                .to_string()
                .starts_with("resolve_field_shape_")
                || function
                    .sig
                    .ident
                    .to_string()
                    .starts_with("ready_field_shape_") =>
        {
            Some(function)
        }
        _ => None,
    }) {
        let Some(syn::Stmt::Expr(expr, _)) = function.block.stmts.last() else {
            panic!("resolver selector expression")
        };
        match expr {
            syn::Expr::Match(select) => assert!(select.arms.len() <= 65),
            syn::Expr::MethodCall(call) if call.method == "resolve_bounded" => {
                // Both the inline and oversized paths must stay bounded.
                for factory in call.args.iter().take(2) {
                    let syn::Expr::Closure(factory) = factory else {
                        panic!("row factory")
                    };
                    let syn::Expr::Match(select) = &*factory.body else {
                        panic!("row selector")
                    };
                    assert!(select.arms.len() <= 25); // 24 fields and a fallback.
                }
            }
            _ => panic!("unexpected resolver selector"),
        }
        chunk_helpers += usize::from(function.sig.ident.to_string().contains("_chunk_"));
    }
    chunk_helpers
}

fn parse_field_routes(dynamic: &[syn::Item]) -> Vec<(usize, usize, bool)> {
    let routes = dynamic
        .iter()
        .find_map(|item| match item {
            syn::Item::Fn(item) if item.sig.ident == "field_route" => Some(&item.block),
            _ => None,
        })
        .unwrap();
    let Some(syn::Stmt::Expr(syn::Expr::Match(routes), _)) = routes.stmts.last() else {
        panic!("field route match")
    };
    let mut routes = routes
        .arms
        .iter()
        .filter_map(|arm| {
            let syn::Pat::Lit(syn::ExprLit {
                lit: syn::Lit::Int(value),
                ..
            }) = &arm.pat
            else {
                return None; // The schema-boundary wildcard rejects unknown IDs.
            };
            let index = value.base10_parse::<usize>().unwrap();
            let syn::Expr::Call(route) = &*arm.body else {
                panic!("typed field route")
            };
            let syn::Expr::Path(path) = &*route.func else {
                panic!("route variant")
            };
            let variant = path.path.segments.last().unwrap().ident.to_string();
            let (kind, shape) = variant.rsplit_once('_').unwrap();
            let syn::Expr::Path(selector) = &route.args[0] else {
                panic!("typed selector")
            };
            let mut segments = selector.path.segments.iter().rev();
            assert_eq!(segments.next().unwrap().ident, format!("Field_{index}"));
            assert_eq!(
                segments.next().unwrap().ident,
                format!("{kind}Fields_{shape}")
            );
            Some((index, shape.parse::<usize>().unwrap(), kind == "Ready"))
        })
        .collect::<Vec<_>>();
    routes.sort_unstable_by_key(|&(index, _, _)| index);
    routes
}

#[test]
fn dynamic_dispatch_shares_shapes_across_fields_and_owners() {
    let mut schema = String::from(
        "type Query { row: Wide! text: String! id: ID! optional: String many: [String!]! other: Other! } type Other { value: Int! } type Wide {",
    );
    for index in 0..180 {
        use std::fmt::Write as _;
        write!(schema, " field{index}: String!").unwrap();
    }
    schema.push('}');
    let code = Options::builder()
        .runtime_dispatch(true)
        .introspection(false)
        .build()
        .generate_text(&schema, "query Saved { row { field0 } }")
        .unwrap();
    let file = syn::parse_file(&code).unwrap();
    let dynamic = file
        .items
        .into_iter()
        .find_map(|item| match item {
            syn::Item::Mod(module) if module.ident == "dynamic" => Some(module.content.unwrap().1),
            _ => None,
        })
        .unwrap();
    let columns = dynamic
        .iter()
        .find_map(|item| match item {
            syn::Item::Enum(item) if item.ident == "Column" => Some(item),
            _ => None,
        })
        .unwrap();
    // All scalar shapes share `Scalar`, and both concrete object destinations
    // share one `Object_0` response topology (plus `Marker`).
    assert_eq!(columns.variants.len(), 2 + 1);
    assert_eq!(code.matches("::gqlift::dynamic::RowBatch {").count(), 1);
    assert_eq!(code.matches("fn expect_none(").count(), 1);
    for prefix in ["publish_shape_", "resolve_field_shape_"] {
        assert_eq!(
            dynamic
                .iter()
                .filter(|item| matches!(item,
                    syn::Item::Fn(function) if function.sig.ident.to_string().starts_with(prefix)
                        && !function.sig.ident.to_string().contains("_chunk_")
                ))
                .count(),
            6
        );
    }
    assert_eq!(assert_bounded_resolver_selectors(&dynamic), 8); // 182 async Text fields.
    let routes = parse_field_routes(&dynamic);
    let shapes: Vec<_> = routes.iter().map(|&(_, shape, _)| shape).collect();
    // Types are ordered Other, Query, Wide; each ends with __typename.
    // Query's String, ID, and __typename and all Wide fields share Text.
    assert_eq!(shapes.len(), 2 + 7 + 181);
    let text = shapes[3];
    assert_eq!(shapes[4], text);
    assert_eq!(shapes[8], text);
    assert!(shapes[9..].iter().all(|&shape| shape == text));
    assert_ne!(shapes[5], text); // Nullable Text.
    assert_ne!(shapes[6], text); // List Text.
    assert_ne!(shapes[2], shapes[7]); // Distinct object destinations.
    // Only __typename is ready in this fixture. The same Text shape also
    // contains asynchronous resolvers, represented by a different selector.
    for &(index, _, ready) in &routes {
        assert_eq!(ready, matches!(index, 1 | 8 | 189));
    }
}

#[test]
fn dynamic_dispatch_shares_introspection_parent_checks() {
    let code = Options::builder()
        .runtime_dispatch(true)
        .authorize_field(true)
        .build()
        .generate_text("type Query { greeting: String! }", "")
        .unwrap();
    // Multiple ready shapes share admission with application fields. Each
    // introspection object retains its own checked parent projection.
    assert_eq!(code.matches("::gqlift::dynamic::RowBatch {").count(), 1);
    assert!(code.matches(".resolve_ready(").count() > 1);
    let helpers = code.matches("fn introspection_parent_").count();
    assert!(helpers > 1);
    assert!(code.matches("introspection_parent_").count() > 2 * helpers);
}

#[test]
fn dynamic_dispatch_bounds_ready_and_async_selectors() {
    use std::fmt::Write as _;

    // Reach enough objects to split the shared __typename selector as well
    // as their Int resolvers, including a partial final chunk in each.
    let mut schema = String::from("type Query {");
    for index in 0..70 {
        write!(schema, " node{index}: Node{index}!").unwrap();
    }
    schema.push('}');
    for index in 0..70 {
        write!(schema, " type Node{index} {{ value: Int! }}").unwrap();
    }
    let code = Options::builder()
        .runtime_dispatch(true)
        .introspection(false)
        .authorize_field(true)
        .build()
        .generate_text(&schema, "query Saved { node0 { __typename value } }")
        .unwrap();
    let dynamic = syn::parse_file(&code)
        .unwrap()
        .items
        .into_iter()
        .find_map(|item| match item {
            syn::Item::Mod(module) if module.ident == "dynamic" => Some(module.content.unwrap().1),
            _ => None,
        })
        .unwrap();
    assert_eq!(assert_bounded_resolver_selectors(&dynamic), 5); // 3 async and 2 ready.
    assert_eq!(
            dynamic.iter().filter(|item| matches!(item,
                syn::Item::Fn(function) if function.sig.ident.to_string().starts_with("ready_field_shape_")
                    && function.sig.ident.to_string().contains("_chunk_")
            )).count(),
            2
        );
}

#[test]
fn dynamic_dispatch_omits_async_helpers_for_ready_only_shapes() {
    let code = Options::builder()
        .runtime_dispatch(true)
        .introspection(false)
        .build()
        .generate_text("type Query { answer: Int! }", "")
        .unwrap();
    let dynamic = syn::parse_file(&code)
        .unwrap()
        .items
        .into_iter()
        .find_map(|item| match item {
            syn::Item::Mod(module) if module.ident == "dynamic" => Some(module.content.unwrap().1),
            _ => None,
        })
        .unwrap();
    let functions = dynamic
        .iter()
        .filter_map(|item| match item {
            syn::Item::Fn(function) => Some(function.sig.ident.to_string()),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>();
    let ready = functions
        .iter()
        .filter_map(|name| name.strip_prefix("ready_field_shape_"))
        .collect::<Vec<_>>();
    assert_eq!(ready.len(), 1); // Text is used only by __typename.
    let shape = ready[0];
    assert_eq!(code.matches(".resolve_ready(").count(), 1);
    assert_eq!(code.matches("::gqlift::dynamic::RowBatch {").count(), 1);
    assert!(functions.contains(&format!("publish_shape_{shape}")));
    assert!(!functions.contains(&format!("resolve_field_shape_{shape}")));
    let route = dynamic
        .iter()
        .find_map(|item| match item {
            syn::Item::Enum(item) if item.ident == "FieldRoute" => Some(item),
            _ => None,
        })
        .unwrap();
    assert!(
        route
            .variants
            .iter()
            .any(|variant| variant.ident == format!("Ready_{shape}"))
    );
    assert!(
        !route
            .variants
            .iter()
            .any(|variant| variant.ident == format!("Async_{shape}"))
    );
}

#[test]
fn runtime_subscription_parents_exclude_unrelated_and_descendant_models() {
    let code = Options::builder()
        .runtime_dispatch(true)
        .introspection(false)
        .build()
        .generate_text(
            "type Query { unrelated: Unrelated }
             type Unrelated { name: String }
             type Child { name: String }
             type Event { child: Child }
             type Other { name: String }
             union Notice = Event | Other
             type Subscription { events: [Notice!]! }",
            "query Q { unrelated { name } }",
        )
        .unwrap();
    let file = syn::parse_file(&code).unwrap();
    let dynamic = file
        .items
        .iter()
        .find_map(|item| match item {
            syn::Item::Mod(module) if module.ident == "dynamic" => module.content.as_ref(),
            _ => None,
        })
        .unwrap();
    let parents = dynamic
        .1
        .iter()
        .find_map(|item| match item {
            syn::Item::Enum(item) if item.ident == "Parents" => Some(item),
            _ => None,
        })
        .unwrap();
    let shared = parents
        .variants
        .iter()
        .filter(|variant| variant.ident.to_string().starts_with("Shared_"))
        .collect::<Vec<_>>();
    assert_eq!(
        shared.len(),
        3,
        "only Notice, Event, and Other need shared parents"
    );
    let shared = quote::quote!(#(#shared)*).to_string();
    assert!(shared.contains("Models > :: Event"));
    assert!(shared.contains("Models > :: Other"));
    assert!(!shared.contains("Models > :: Child"));
    assert!(!shared.contains("Models > :: Unrelated"));
}
