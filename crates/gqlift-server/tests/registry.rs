//! Operation lookup, normalization, and plan-cache policy, independent of HTTP.

#[cfg(gqlift_interpreter)]
use gqlift::dynamic;
use gqlift::operation::{self, Registered};
use gqlift_server::{Document, Error, OperationRequest, Resolved, Resolver};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Saved {
    Query,
    Ordered,
}

impl Registered for Saved {
    const ALL: &'static [Self] = &[Self::Query, Self::Ordered];
    fn name(self) -> &'static str {
        match self {
            Self::Query => "Saved",
            Self::Ordered => "Ordered",
        }
    }
    fn document_id(self) -> &'static str {
        self.name()
    }
    fn document(self) -> &'static str {
        match self {
            Self::Query => "query Saved { a }",
            Self::Ordered => "query Ordered { first: a second: a }",
        }
    }
    fn kind(self) -> operation::Kind {
        operation::Kind::Query
    }
}

struct TestSchema<const RUNTIME: bool = false>;
impl<const RUNTIME: bool> gqlift::schema::Definition for TestSchema<RUNTIME> {
    type Operation = Saved;
    #[cfg(gqlift_interpreter)]
    const RUNTIME_SCHEMA: Option<&'static dynamic::Metadata> = if RUNTIME {
        Some(&interpreter::SCHEMA)
    } else {
        None
    };
}

#[test]
fn registered_ids_need_no_document_parser_or_cache_entry() {
    let resolver = Resolver::<TestSchema>::builder()
        .capacity(1)
        .build()
        .unwrap();
    std::assert_matches!(
        resolver.resolve(OperationRequest {
            document: Document::Id("Saved"),
            operation_name: None
        }),
        Ok(Resolved::Registered(Saved::Query))
    );
    std::assert_matches!(
        resolver.resolve(OperationRequest {
            document: Document::Id("saved"),
            operation_name: None
        }),
        Err(Error::UnknownDocument)
    );
    std::assert_matches!(
        resolver.resolve(OperationRequest {
            document: Document::Text("query Saved { a }"),
            operation_name: None
        }),
        Ok(Resolved::Registered(Saved::Query))
    );
    std::assert_matches!(
        resolver.resolve(OperationRequest {
            document: Document::Id("Saved"),
            operation_name: Some("Other")
        }),
        Err(Error::UnknownOperation { .. })
    );
    assert_eq!(resolver.cache_stats().entries, 0);
    assert_eq!(resolver.cache_stats().hits, 0);
    assert_eq!(resolver.cache_stats().misses, 0);
}

#[test]
fn operation_selection_is_local_to_both_indexes_of_each_resolver() {
    let selected = Resolver::<TestSchema>::builder()
        .registered_operations([Saved::Ordered, Saved::Ordered])
        .build()
        .unwrap();
    let empty = Resolver::<TestSchema>::builder()
        .registered_operations([])
        .build()
        .unwrap();
    let default = Resolver::<TestSchema>::builder().build().unwrap();
    for &operation in Saved::ALL {
        let named = OperationRequest {
            document: Document::Id(operation.document_id()),
            operation_name: None,
        };
        for (resolver, allowed) in [
            (&default, true),
            (&selected, operation == Saved::Ordered),
            (&empty, false),
        ] {
            if allowed {
                std::assert_matches!(resolver.resolve(named), Ok(Resolved::Registered(op)) if op == operation);
            } else {
                std::assert_matches!(resolver.resolve(named), Err(Error::UnknownDocument));
            }
            for name in [None, Some(operation.name())] {
                let request = OperationRequest {
                    document: Document::Text(operation.document()),
                    operation_name: name,
                };
                if allowed {
                    std::assert_matches!(resolver.resolve(request), Ok(Resolved::Registered(op)) if op == operation);
                } else {
                    std::assert_matches!(resolver.resolve(request), Err(Error::DocumentsDisabled));
                }
            }
        }
    }
}

#[test]
fn registered_documents_require_exact_text_and_matching_operation_selection() {
    for capacity in [0, 1] {
        let resolver = Resolver::<TestSchema>::builder()
            .capacity(capacity)
            .build()
            .unwrap();
        for name in [None, Some("Saved")] {
            std::assert_matches!(
                resolver.resolve(OperationRequest {
                    document: Document::Text("query Saved { a }"),
                    operation_name: name
                }),
                Ok(Resolved::Registered(Saved::Query))
            );
        }
        for name in ["Missing", "saved", ""] {
            std::assert_matches!(
                resolver.resolve(OperationRequest { document: Document::Text("query Saved { a }"), operation_name: Some(name) }),
                Err(Error::UnknownOperation { name: actual }) if actual == name
            );
        }
        for text in [
            "query Saved{a}",
            "query Saved { missing }",
            "query Saved { a } query Other { a }",
            "query Saved { a } invalid",
            "{ a }",
            "{",
            "",
        ] {
            std::assert_matches!(
                resolver.resolve(OperationRequest {
                    document: Document::Text(text),
                    operation_name: Some("Saved")
                }),
                Err(Error::DocumentsDisabled),
                "{text}"
            );
        }
        assert_eq!(resolver.cache_stats().entries, 0);
        assert_eq!(resolver.cache_stats().hits, 0);
        assert_eq!(resolver.cache_stats().misses, 0);
    }
}

#[test]
fn runtime_subscriptions_require_explicit_runtime_documents() {
    for result in [
        Resolver::<TestSchema>::builder()
            .runtime_subscriptions(true)
            .build(),
        Resolver::<TestSchema>::builder()
            .runtime_documents(false)
            .runtime_subscriptions(true)
            .build(),
    ] {
        let error = result
            .err()
            .expect("contradictory runtime policy must fail at startup");
        std::assert_matches!(error, Error::RuntimeSubscriptionsRequireDocuments);
        assert!(error.to_string().contains(".runtime_documents(true)"));
    }
}

#[cfg(not(gqlift_interpreter))]
#[test]
fn runtime_options_compile_without_the_interpreter_and_name_the_feature() {
    use gqlift_server::ErrorDisclosure;

    let resolver = Resolver::<TestSchema>::builder()
        .runtime_documents(false)
        .error_disclosure(ErrorDisclosure::Detailed)
        .build()
        .unwrap();
    std::assert_matches!(
        resolver.resolve(OperationRequest {
            document: Document::Text("{ a }"),
            operation_name: None
        }),
        Err(Error::DocumentsDisabled)
    );
    let error = Resolver::<TestSchema>::builder()
        .runtime_documents(true)
        .build()
        .err()
        .unwrap();
    std::assert_matches!(error, Error::DynamicDisabled);
    assert!(error.to_string().contains("`interpreter` Cargo feature"));
}

#[cfg(gqlift_interpreter)]
mod interpreter {
    use std::sync::Arc;

    use super::*;

    pub(super) static SCHEMA: dynamic::Metadata = dynamic::Metadata {
        sdl: "type Query { a: String }",
        introspection: false,
        operation_directives: false,
        objects: &["Query"],
        query: 0,
        mutation: None,
        subscription: None,
        enums: &[],
        scalars: &[],
        input_objects: &[],
        fields: &[dynamic::Field {
            owner: 0,
            name: "a",
            arguments: &[],
            output: None,
            objects: &[],
        }],
    };

    fn resolver(capacity: usize) -> Resolver<TestSchema<true>> {
        Resolver::builder()
            .capacity(capacity)
            .runtime_documents(true)
            .build()
            .unwrap()
    }

    #[test]
    fn error_disclosure_is_configured_on_the_resolver() {
        use gqlift_server::{ErrorDisclosure, http::MediaType};

        assert_eq!(ErrorDisclosure::default(), ErrorDisclosure::Redacted);
        for disclosure in [ErrorDisclosure::Redacted, ErrorDisclosure::Detailed] {
            let resolver = Resolver::<TestSchema<true>>::builder()
                .runtime_documents(true)
                .error_disclosure(disclosure)
                .build()
                .unwrap();
            let error = resolver
                .resolve(OperationRequest {
                    document: Document::Text("{\n  missing\n}"),
                    operation_name: None,
                })
                .unwrap_err();
            let response = MediaType::Graphql.resolution_error(&error);
            let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            let message = body["errors"][0]["message"].as_str().unwrap();
            if disclosure == ErrorDisclosure::Redacted {
                assert_eq!(message, "The document is not valid for this schema.");
            } else {
                assert!(message.contains("missing"));
                assert!(message.contains("Query"));
            }
            assert_eq!(
                body["errors"][0]["locations"],
                serde_json::json!([{"line":2,"column":3}])
            );
            assert_eq!(resolver.cache_stats().entries, 0);
        }
        // Omitting the builder option keeps the default redacted policy.
        let error = resolver(1)
            .resolve(OperationRequest {
                document: Document::Text("{ missing }"),
                operation_name: None,
            })
            .unwrap_err();
        let response = MediaType::Graphql.resolution_error(&error);
        let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(
            body["errors"][0]["message"],
            "The document is not valid for this schema."
        );
    }

    fn dynamic_plan(resolver: &Resolver<TestSchema<true>>, text: &str) -> Arc<dynamic::Plan> {
        let Resolved::Dynamic(plan) = resolver
            .resolve(OperationRequest {
                document: Document::Text(text),
                operation_name: None,
            })
            .unwrap()
        else {
            panic!("expected dynamic plan for {text}");
        };
        plan
    }

    #[test]
    fn operation_selection_applies_to_normalization_and_cached_plans() {
        for (capacity, expected_hits) in [(0, 0), (4, 4), (8, 4)] {
            let resolver = Resolver::<TestSchema<true>>::builder()
                .runtime_documents(true)
                .capacity(capacity)
                .registered_operations([Saved::Ordered])
                .build()
                .unwrap();
            std::assert_matches!(
                resolver.resolve(OperationRequest {
                    document: Document::Id("Saved"),
                    operation_name: None
                }),
                Err(Error::UnknownDocument)
            );
            for _ in 0..2 {
                for text in [
                    Saved::Query.document(),
                    "query Saved{a}",
                    "query Saved { a } query Other { a }",
                ] {
                    std::assert_matches!(
                        resolver.resolve(OperationRequest {
                            document: Document::Text(text),
                            operation_name: Some("Saved")
                        }),
                        Ok(Resolved::Dynamic(_))
                    );
                }
                std::assert_matches!(
                    resolver.resolve(OperationRequest {
                        document: Document::Text("query Ordered{first:a second:a}"),
                        operation_name: None
                    }),
                    Ok(Resolved::Registered(Saved::Ordered))
                );
            }
            assert_eq!(resolver.cache_stats().hits, expected_hits);
        }
    }

    #[test]
    fn operation_selection_keeps_cached_matches_local_to_each_resolver() {
        let registered = Resolver::<TestSchema<true>>::builder()
            .registered_operations([Saved::Query])
            .runtime_documents(true)
            .build()
            .unwrap();
        let dynamic_only = Resolver::<TestSchema<true>>::builder()
            .registered_operations([])
            .runtime_documents(true)
            .build()
            .unwrap();
        let request = OperationRequest {
            document: Document::Text("query Saved{a}"),
            operation_name: None,
        };
        for _ in 0..2 {
            std::assert_matches!(
                registered.resolve(request),
                Ok(Resolved::Registered(Saved::Query))
            );
            std::assert_matches!(dynamic_only.resolve(request), Ok(Resolved::Dynamic(_)));
        }
        for resolver in [&registered, &dynamic_only] {
            let stats = resolver.cache_stats();
            assert_eq!((stats.entries, stats.hits, stats.misses), (1, 1, 1));
        }
        std::assert_matches!(
            dynamic_only.resolve(OperationRequest {
                document: Document::Id("Saved"),
                operation_name: None
            }),
            Err(Error::UnknownDocument)
        );
        std::assert_matches!(
            dynamic_only.resolve(OperationRequest {
                document: Document::Text(Saved::Query.document()),
                operation_name: None
            }),
            Ok(Resolved::Dynamic(_))
        );
    }

    #[test]
    fn formatting_variants_use_cache_and_exact_registered_text_bypasses_it() {
        let resolver = resolver(1);
        let document = Saved::Query.document();
        let formatted = "# client comment\nquery Saved{a}";
        for text in [document, document, formatted, formatted] {
            std::assert_matches!(
                resolver.resolve(OperationRequest {
                    document: Document::Text(text),
                    operation_name: Some("Saved")
                }),
                Ok(Resolved::Registered(Saved::Query))
            );
        }
        let stats = resolver.cache_stats();
        assert_eq!((stats.hits, stats.misses, stats.entries), (1, 1, 1));
    }

    #[test]
    fn operation_selection_and_whole_document_validation_precede_matching() {
        let resolver = resolver(1);
        let document = "query Saved { a } query Other { a }";
        for (text, name) in [
            (document, None),
            (document, Some("Missing")),
            ("query Saved { a } query Invalid { missing }", Some("Saved")),
        ] {
            std::assert_matches!(
                resolver.resolve(OperationRequest {
                    document: Document::Text(text),
                    operation_name: name
                }),
                Err(Error::Preparation { .. }),
                "{text}, {name:?}"
            );
        }
        assert_eq!(resolver.cache_stats().entries, 0);
    }

    #[test]
    fn clock_gives_reused_plans_a_second_chance() {
        let resolver = resolver(2);
        let a = dynamic_plan(&resolver, "{ a }");
        let b = dynamic_plan(&resolver, "{ b: a }");
        assert!(Arc::ptr_eq(&a, &dynamic_plan(&resolver, "{ a }")));
        dynamic_plan(&resolver, "{ c: a }");
        // The hand skipped A once and evicted B. A is now unmarked.
        assert!(!Arc::ptr_eq(&b, &dynamic_plan(&resolver, "{ b: a }")));
        assert!(!Arc::ptr_eq(&a, &dynamic_plan(&resolver, "{ a }")));
        let stats = resolver.cache_stats();
        assert_eq!((stats.entries, stats.hits, stats.misses), (2, 1, 5));
    }

    #[test]
    fn clock_wraps_when_every_plan_was_reused() {
        let resolver = resolver(2);
        let a = dynamic_plan(&resolver, "{ a }");
        let b = dynamic_plan(&resolver, "{ b: a }");
        dynamic_plan(&resolver, "{ a }");
        dynamic_plan(&resolver, "{ b: a }");
        dynamic_plan(&resolver, "{ c: a }");
        assert!(Arc::ptr_eq(&b, &dynamic_plan(&resolver, "{ b: a }")));
        assert!(!Arc::ptr_eq(&a, &dynamic_plan(&resolver, "{ a }")));
        assert_eq!(resolver.cache_stats().entries, 2);
    }

    #[test]
    fn cached_dynamic_plans_keep_source_locations_and_survive_eviction() {
        let resolver = resolver(1);
        let first = dynamic_plan(&resolver, "{ alias: a }");
        let cached = dynamic_plan(&resolver, "{ alias: a }");
        assert!(Arc::ptr_eq(&first, &cached));
        let formatted = dynamic_plan(&resolver, "{\n alias: a }");
        assert_eq!(resolver.cache_stats().entries, 1);
        assert_eq!(first.selections()[0].locations[0].line, 1);
        assert_eq!(formatted.selections()[0].locations[0].line, 2);
        assert!(!Arc::ptr_eq(&first, &formatted));
        assert_eq!(first.kind(), operation::Kind::Query);
    }

    #[test]
    fn normalization_keeps_aliases_and_field_order_distinct() {
        let resolver = resolver(1);
        for text in [
            "query Ordered { second: a first: a }",
            "query Ordered { other: a second: a }",
        ] {
            assert_ne!(text, Saved::Ordered.document());
            dynamic_plan(&resolver, text);
        }
    }

    #[test]
    fn concurrent_cache_misses_preserve_resolved_operations() {
        let resolver = Arc::new(resolver(1));
        let barrier = Arc::new(std::sync::Barrier::new(4));
        let threads = (0..4)
            .map(|_| {
                let resolver = Arc::clone(&resolver);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    assert_eq!(
                        dynamic_plan(&resolver, "{ alias: a }").selections().len(),
                        1
                    );
                })
            })
            .collect::<Vec<_>>();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(resolver.cache_stats().entries, 1);
    }

    #[test]
    fn runtime_documents_require_generated_metadata() {
        let error = Resolver::<TestSchema>::builder()
            .runtime_documents(true)
            .build()
            .err()
            .unwrap();
        std::assert_matches!(error, Error::DynamicDisabled);
        assert_eq!(
            error.to_string(),
            "Runtime documents require the `interpreter` Cargo feature, which also generates runtime dispatch. Enable it on `gqlift`, `gqlift-server`, or `gqlift-axum`, remove any `.runtime_dispatch(false)` from build.rs, and rebuild."
        );
    }

    #[test]
    fn runtime_dispatch_allows_registered_and_dynamic_documents() {
        let resolver = Resolver::<TestSchema<true>>::builder()
            .runtime_documents(true)
            .build()
            .unwrap();
        std::assert_matches!(
            resolver.resolve(OperationRequest {
                document: Document::Text("query Saved { a }"),
                operation_name: None
            }),
            Ok(Resolved::Registered(Saved::Query))
        );
        std::assert_matches!(
            resolver.resolve(OperationRequest {
                document: Document::Text("{ alias: a }"),
                operation_name: None
            }),
            Ok(Resolved::Dynamic(_))
        );
    }

    #[test]
    fn generated_metadata_does_not_enable_runtime_documents() {
        let resolver = Resolver::<TestSchema<true>>::builder().build().unwrap();
        std::assert_matches!(
            Resolver::<TestSchema<true>>::builder()
                .runtime_subscriptions(true)
                .build()
                .err(),
            Some(Error::RuntimeSubscriptionsRequireDocuments)
        );
        for text in ["{ alias: a }", "subscription { alias: a }"] {
            std::assert_matches!(
                resolver.resolve(OperationRequest {
                    document: Document::Text(text),
                    operation_name: None
                }),
                Err(Error::DocumentsDisabled)
            );
        }
        std::assert_matches!(
            resolver.resolve(OperationRequest {
                document: Document::Text("query Saved { a }"),
                operation_name: None
            }),
            Ok(Resolved::Registered(Saved::Query))
        );
        assert_eq!(resolver.cache_stats().misses, 0);
        assert_eq!(resolver.cache_stats().entries, 0);
    }

    #[test]
    fn runtime_documents_can_be_disabled_with_generated_metadata() {
        let resolver = Resolver::<TestSchema<true>>::builder()
            .runtime_documents(false)
            .build()
            .unwrap();
        std::assert_matches!(
            resolver.resolve(OperationRequest {
                document: Document::Text("{ alias: a }"),
                operation_name: None
            }),
            Err(Error::DocumentsDisabled)
        );
    }

    #[test]
    fn exact_registered_operations_bypass_all_preparation_limits_and_cache() {
        let limits = gqlift::interpreter::Limits::builder()
            .max_document_bytes(0)
            .max_tokens(0)
            .max_depth(0)
            .max_selections(0)
            .max_plan_selections(0)
            .build();
        let resolver = Resolver::<TestSchema<true>>::builder()
            .runtime_documents(true)
            .limits(limits)
            .build()
            .unwrap();
        for name in [None, Some("Saved")] {
            std::assert_matches!(
                resolver.resolve(OperationRequest {
                    document: Document::Text("query Saved { a }"),
                    operation_name: name
                }),
                Ok(Resolved::Registered(Saved::Query))
            );
        }
        std::assert_matches!(
            resolver.resolve(OperationRequest {
                document: Document::Id("Saved"),
                operation_name: None
            }),
            Ok(Resolved::Registered(Saved::Query))
        );
        std::assert_matches!(
            resolver.resolve(OperationRequest {
                document: Document::Text("query Saved { a }"),
                operation_name: Some("Other")
            }),
            Err(Error::UnknownOperation { .. })
        );
        assert_eq!(resolver.cache_stats().entries, 0);
        assert_eq!(resolver.cache_stats().misses, 0);
        // A formatting variant still requires parsing even though it could
        // eventually match the registered operation after normalization.
        std::assert_matches!(
            resolver.resolve(OperationRequest {
                document: Document::Text("query Saved{a}"),
                operation_name: None
            }),
            Err(Error::Preparation {
                source: gqlift::interpreter::Error::LimitExceeded {
                    resource: "document_bytes",
                    ..
                }
            })
        );
    }

    #[test]
    fn limits_apply_before_registry_normalization_and_failures_are_not_cached() {
        for capacity in [0, 2] {
            let resolver = Resolver::<TestSchema<true>>::builder()
                .capacity(capacity)
                .runtime_documents(true)
                .limits(
                    gqlift::interpreter::Limits::builder()
                        .max_selections(1)
                        .build(),
                )
                .build()
                .unwrap();
            let text = "query Saved{a} query Other{x:a y:a}";
            for _ in 0..2 {
                std::assert_matches!(
                    resolver.resolve(OperationRequest {
                        document: Document::Text(text),
                        operation_name: Some("Saved")
                    }),
                    Err(Error::Preparation {
                        source: gqlift::interpreter::Error::LimitExceeded {
                            resource: "expanded_selections",
                            ..
                        }
                    })
                );
                assert_eq!(resolver.cache_stats().entries, 0);
            }
            let text = "{ alias:a }";
            let first = resolver
                .resolve(OperationRequest {
                    document: Document::Text(text),
                    operation_name: None,
                })
                .unwrap();
            let second = resolver
                .resolve(OperationRequest {
                    document: Document::Text(text),
                    operation_name: None,
                })
                .unwrap();
            let (Resolved::Dynamic(first), Resolved::Dynamic(second)) = (first, second) else {
                panic!("dynamic plans");
            };
            assert_eq!(std::sync::Arc::ptr_eq(&first, &second), capacity != 0);
            assert_eq!(resolver.cache_stats().entries, usize::from(capacity != 0));
        }
    }
}
