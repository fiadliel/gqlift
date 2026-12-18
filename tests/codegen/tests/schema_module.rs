//! End-to-end execution and cross-crate compilation tests for `.schema_module(...)`.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "Test fixtures use async fn resolvers for readability."
)]

use std::{fs, path::Path};

use gqlift::{
    ResolverContext, ResolverError, ResponsePolicy, input::Input, operation::Registered,
    scalars::BoundedU32,
};

#[path = "support/cargo.rs"]
mod cargo;

/// Shared schema contracts compiled without operations.
pub mod core_schema {
    gqlift::include_schema!("sharded-core.rs");
}

mod shard_a {
    gqlift::include_schema!("sharded-shard-a.rs");
}

mod dynamic_shard {
    gqlift::include_schema!("sharded-dynamic.rs");
}

mod local_fields {
    gqlift::include_schema!("sharded-local-fields.rs");
}

struct ItemModel {
    id: String,
    title: String,
    score: u32,
}

struct NoteModel {
    id: String,
    body: String,
}

struct Api;

impl core_schema::Schema for Api {
    type Request = bool;
    type Loaders = ();

    fn authorize_field(
        &self,
        request: &Self::Request,
        field: &'static core_schema::FieldInfo,
        _response: &ResponsePolicy,
    ) -> gqlift::Result<()> {
        if !*request && field.coordinate == "Item.score" {
            return Err(ResolverError::new("forbidden", "FORBIDDEN"));
        }
        Ok(())
    }
}

impl core_schema::Models for Api {
    type Item = ItemModel;
    type Note = NoteModel;
}

impl core_schema::objects::query::Resolvers for Api {
    async fn resolve_filter_supplied(
        &self,
        cx: core_schema::objects::query::context::FilterSupplied<'_, Self>,
    ) -> gqlift::Result<bool> {
        Ok(matches!(cx.args.filter, Input::Value(_)))
    }

    async fn resolve_items<'a>(
        &'a self,
        cx: core_schema::objects::query::context::Items<'a, Self>,
    ) -> Result<Vec<Self::Item>, ResolverError> {
        let min = match cx.args.filter {
            Input::Value(filter) => match filter.min {
                Input::Value(score) => score.get(),
                _ => 0,
            },
            _ => 0,
        };
        let wants_title = cx.lookahead.has_field("title");
        let title = if wants_title { "Alpha" } else { "Hidden" };
        let items = vec![
            ItemModel {
                id: "1".into(),
                title: title.into(),
                score: 80,
            },
            ItemModel {
                id: "2".into(),
                title: "Beta".into(),
                score: 30,
            },
        ];
        Ok(items.into_iter().filter(|i| i.score >= min).collect())
    }

    async fn resolve_pick<'a>(
        &'a self,
        cx: core_schema::objects::query::context::Pick<'a, Self>,
    ) -> Result<core_schema::unions::SearchResult<Self>, ResolverError> {
        match cx.args.choice {
            core_schema::inputs::values::Choice::ById(id) => {
                Ok(core_schema::unions::SearchResult::Item(ItemModel {
                    id: id.to_string(),
                    title: "Picked".into(),
                    score: 95,
                }))
            }
            core_schema::inputs::values::Choice::ByRole(_) => {
                Ok(core_schema::unions::SearchResult::Note(NoteModel {
                    id: "n1".into(),
                    body: "Role note".into(),
                }))
            }
        }
    }
}

impl core_schema::objects::item::Resolvers for Api {
    local_fields::objects::item::fields!(id, title);

    async fn resolve_score<'a>(
        &'a self,
        cx: core_schema::objects::item::context::Score<'a, Self>,
    ) -> Result<BoundedU32<0, 100>, ResolverError> {
        Ok(BoundedU32::new(cx.parent.score).unwrap())
    }
}

impl core_schema::objects::note::Resolvers for Api {
    dynamic_shard::objects::note::fields!(in crate::dynamic_shard; id, body);
}

impl core_schema::objects::mutation::Resolvers for Api {
    async fn resolve_rename<'a>(
        &'a self,
        cx: core_schema::objects::mutation::context::Rename<'a, Self>,
    ) -> Result<Self::Item, ResolverError> {
        Ok(ItemModel {
            id: cx.args.id.to_owned(),
            title: cx.args.title.to_owned(),
            score: 50,
        })
    }
}

impl core_schema::objects::subscription::Resolvers for Api {
    async fn subscribe_ticks<'a>(
        &'a self,
        cx: core_schema::objects::subscription::context::Ticks<'a, Self>,
        _setup_loaders: &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, i32>> {
        let base = match cx.args.min {
            Input::Value(score) => i32::try_from(score.get()).unwrap(),
            _ => 0,
        };
        Ok(Box::pin(futures::stream::iter([
            gqlift::subscription::SourceEvent::Event(Ok(base + 1)),
            gqlift::subscription::SourceEvent::Event(Ok(base + 2)),
        ])))
    }
}

fn json_vars(source: &str) -> gqlift_server::JsonVariables<'_> {
    gqlift_server::JsonVariables::parse(source).unwrap()
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "Exercises queries, mutations, subscriptions, guards, contracts, and dynamic dispatch together."
)]
fn sharded_operations_execute_queries_mutations_guards_and_introspection() {
    futures::executor::block_on(async {
        let api = Api;
        let allow = ResolverContext::borrowed(&true, &());
        let deny = ResolverContext::borrowed(&false, &());

        // Query with custom scalar input object, lookahead, and passing guard
        let vars = r#"{"filter": {"min": 50}}"#;
        let mut buf = Vec::new();
        shard_a::operations::list_items::run_into(&api, &allow, &json_vars(vars), &mut buf)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "data": {
                    "items": [{ "id": "1", "title": "Alpha", "score": 80, "__typename": "Item" }]
                }
            })
        );

        // Guard denial bubbles error cleanly through sharded FieldInfo
        buf.clear();
        shard_a::operations::list_items::run_into(&api, &deny, &json_vars(vars), &mut buf)
            .await
            .unwrap();
        let denied_json: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(denied_json["errors"][0]["message"], "forbidden");

        // @oneOf input + union abstract type
        let pick_vars = r#"{"choice": {"byRole": "ADMIN"}}"#;
        buf.clear();
        shard_a::operations::pick_result::run_into(&api, &allow, &json_vars(pick_vars), &mut buf)
            .await
            .unwrap();
        let picked_json: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(
            picked_json,
            serde_json::json!({
                "data": {
                    "pick": { "__typename": "Note", "id": "n1", "body": "Role note" }
                }
            })
        );

        // Introspection (__type) works in shard even when schema crate had no operations
        buf.clear();
        shard_a::operations::inspect_item::run_into(&api, &allow, &json_vars("{}"), &mut buf)
            .await
            .unwrap();
        let inspected_json: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(
            inspected_json,
            serde_json::json!({
                "data": { "__type": { "name": "Item" } }
            })
        );

        // Verify operation contract in shard preserves custom scalar schemas (e.g. Score)
        let score_contract = shard_a::operations::list_items::CONTRACT
            .scalars
            .iter()
            .find(|s| s.name == "Score")
            .expect("shard operation contract must retain custom scalar schema for Score");
        assert_eq!((score_contract.json_input)()["type"], "integer");
        assert_eq!((score_contract.json_input)()["maximum"], 100);
        assert_eq!((score_contract.json_output)()["type"], "integer");
        assert_eq!((score_contract.json_output)()["maximum"], 100);

        // Mutation via registered::Operation
        buf.clear();
        let op = shard_a::registered::Operation::by_name("RenameItem").unwrap();
        assert_eq!(op.name(), "RenameItem");
        let vars_json = r#"{"id": "7", "title": "Renamed"}"#;
        op.run_into(&api, &allow, &json_vars(vars_json), &mut buf)
            .await
            .unwrap();
        let mut_json: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(
            mut_json,
            serde_json::json!({
                "data": { "rename": { "id": "7", "title": "Renamed" } }
            })
        );

        // Dynamic-only shard (runtime_dispatch(true), no operations) executes ad-hoc queries
        let interpreter =
            gqlift::interpreter::Interpreter::new(&dynamic_shard::dynamic::METADATA).unwrap();
        let plan = interpreter
            .prepare(
                "query DynamicItems($filter: Filter) { filterSupplied items(filter: $filter) { id title score } }",
                None,
            )
            .unwrap();
        buf.clear();
        dynamic_shard::dynamic::run_into(&api, &allow, &plan, &json_vars(vars), &mut buf)
            .await
            .unwrap();
        let dyn_json: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(
            dyn_json,
            serde_json::json!({
                "data": {
                    "filterSupplied": false,
                    "items": [{ "id": "1", "title": "Alpha", "score": 80 }]
                }
            })
        );

        // Registered subscription with custom scalar argument (`min: Score`)
        let mut reg_events = Vec::new();
        shard_a::operations::watch_ticks::stream(
            &api,
            &json_vars(r#"{"min": 10}"#),
            || async { Ok((true, ())) },
            |encoded| {
                let value: serde_json::Value = serde_json::from_slice(&encoded.body).unwrap();
                reg_events.push(value);
                std::future::ready(std::ops::ControlFlow::Continue(()))
            },
        )
        .await
        .unwrap();
        assert_eq!(
            reg_events,
            vec![
                serde_json::json!({ "data": { "ticks": 11 } }),
                serde_json::json!({ "data": { "ticks": 12 } }),
            ]
        );

        // Dynamic subscription with custom scalar argument in the same schema
        let sub_plan = interpreter
            .prepare("subscription ($min: Score) { ticks(min: $min) }", None)
            .unwrap();
        let mut dyn_events = Vec::new();
        dynamic_shard::dynamic::stream(
            &api,
            &sub_plan,
            &json_vars(r#"{"min": 20}"#),
            || async { Ok((true, ())) },
            |encoded| {
                let value: serde_json::Value = serde_json::from_slice(&encoded.body).unwrap();
                dyn_events.push(value);
                std::future::ready(std::ops::ControlFlow::Continue(()))
            },
        )
        .await
        .unwrap();
        assert_eq!(
            dyn_events,
            vec![
                serde_json::json!({ "data": { "ticks": 21 } }),
                serde_json::json!({ "data": { "ticks": 22 } }),
            ]
        );
    });
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "Verifies schema crate, operation shard, dynamic shard, and mismatch together."
)]
fn cross_crate_sharding_compiles_and_rejects_fingerprint_mismatch() {
    let out_dir = Path::new(env!("OUT_DIR"));
    let work = tempfile::tempdir().unwrap();

    // Compile the shared schema as its own Cargo package.
    let core_rs = work.path().join("schema_core.rs");
    fs::write(
        &core_rs,
        format!(
            "#![forbid(unsafe_code)]\npub mod schema {{ include!({:?}); }}\n",
            out_dir.join("sharded-core.rs")
        ),
    )
    .unwrap();
    let core_dir = cargo::directory("schema_module", "schema_core");
    let core_manifest = cargo::package(&core_dir, "schema_core", &core_rs, &[]);
    let core_out = cargo::check(&core_manifest);
    assert!(
        core_out.status.success(),
        "schema_core failed to compile:\n{}",
        core_out.diagnostics
    );

    // Check an operation shard with a path dependency on the shared schema.
    let shard_rs = work.path().join("shard_a.rs");
    fs::write(
        &shard_rs,
        format!(
            "#![forbid(unsafe_code)]\npub mod ops {{ include!({:?}); }}\n",
            out_dir.join("sharded-cross-crate-shard.rs")
        ),
    )
    .unwrap();
    let shard_manifest = cargo::package(
        &cargo::directory("schema_module", "shard_a"),
        "shard_a",
        &shard_rs,
        &[("schema_core", &core_dir)],
    );
    let shard_out = cargo::check(&shard_manifest);
    assert!(
        shard_out.status.success(),
        "shard_a failed to compile against schema_core:\n{}",
        shard_out.diagnostics
    );

    // Check a runtime-only shard against the same shared schema.
    let dynamic_rs = work.path().join("dynamic_shard.rs");
    fs::write(
        &dynamic_rs,
        format!(
            "#![forbid(unsafe_code)]\npub mod dynamic_ops {{ include!({:?}); }}\n",
            out_dir.join("sharded-cross-crate-dynamic.rs")
        ),
    )
    .unwrap();
    let dynamic_manifest = cargo::package(
        &cargo::directory("schema_module", "dynamic_shard"),
        "dynamic_shard",
        &dynamic_rs,
        &[("schema_core", &core_dir)],
    );
    let dynamic_out = cargo::check(&dynamic_manifest);
    assert!(
        dynamic_out.status.success(),
        "dynamic_shard failed to compile against schema_core:\n{}",
        dynamic_out.diagnostics
    );

    // Generate only local field helpers in the application, importing the
    // already-compiled schema's contracts and contexts across a crate boundary.
    let application_rs = work.path().join("application.rs");
    let application = r"
        #![forbid(unsafe_code)]
        #![allow(dead_code)]
        pub mod local_fields { include!(GENERATED_SOURCE); }

        struct Api;
        struct Item {
            id: String,
            title: String,
            score: gqlift::scalars::BoundedU32<0, 100>,
        }
        struct Note { id: String, body: String }

        impl local_fields::Schema for Api {
            type Request = bool;
            type Loaders = ();

            fn authorize_field(
                &self,
                _: &bool,
                _: &'static local_fields::FieldInfo,
                _: &gqlift::ResponsePolicy,
            ) -> gqlift::Result<()> { Ok(()) }
        }

        impl local_fields::Models for Api {
            type Item = Item;
            type Note = Note;
        }

        impl local_fields::objects::item::Resolvers for Api {
            local_fields::objects::item::fields!(in crate::local_fields; id, title, score);
        }
        impl local_fields::objects::note::Resolvers for Api {
            local_fields::objects::note::fields!(in crate::local_fields; id, body);
        }
    ";
    fs::write(
        &application_rs,
        application.replace(
            "GENERATED_SOURCE",
            &format!("{:?}", out_dir.join("sharded-cross-crate-fields.rs")),
        ),
    )
    .unwrap();
    let application_manifest = cargo::package(
        &cargo::directory("schema_module", "application_fields"),
        "application_fields",
        &application_rs,
        &[("schema_core", &core_dir)],
    );
    let application_out = cargo::check(&application_manifest);
    assert!(
        application_out.status.success(),
        "application field helpers failed against schema_core:\n{}",
        application_out.diagnostics
    );

    // A shard with different schema options must fail its fingerprint check.
    let mismatch_rs = work.path().join("shard_mismatch.rs");
    fs::write(
        &mismatch_rs,
        format!(
            "#![forbid(unsafe_code)]\npub mod ops {{ include!({:?}); }}\n",
            out_dir.join("sharded-cross-crate-mismatch.rs")
        ),
    )
    .unwrap();
    let mismatch_manifest = cargo::package(
        &cargo::directory("schema_module", "shard_mismatch"),
        "shard_mismatch",
        &mismatch_rs,
        &[("schema_core", &core_dir)],
    );
    let mismatch_out = cargo::check(&mismatch_manifest);
    assert!(
        !mismatch_out.status.success(),
        "expected fingerprint mismatch to fail compilation"
    );
    let stderr = &mismatch_out.diagnostics;
    assert!(
        stderr.contains("gqlift schema_module fingerprint mismatch")
            && mismatch_out
                .errors
                .iter()
                .any(|error| error["code"]["code"] == "E0080"),
        "unexpected compiler error:\n{stderr}"
    );
}

mod groups {
    use super::{ResolverContext, json_vars};

    mod core_schema {
        gqlift::include_schema!("groups-core.rs");
    }

    mod shard {
        gqlift::include_schema!("groups-shard.rs");
    }

    use shard::objects::{mutation, query, subscription};

    struct Service<const FULL: bool>;

    impl<const FULL: bool> core_schema::Schema for Service<FULL> {
        type Request = ();
        type Loaders = ();
    }

    impl<const FULL: bool> query::groups::People for Service<FULL> {
        async fn resolve_people(&self, _: query::context::People<'_, Self>) -> gqlift::Result<i32> {
            Ok(3)
        }
    }

    impl query::groups::Projects for Service<true> {
        async fn resolve_projects(
            &self,
            _: query::context::Projects<'_, Self>,
        ) -> gqlift::Result<i32> {
            Ok(5)
        }
    }

    impl mutation::groups::Projects for Service<true> {
        async fn resolve_archive(
            &self,
            _: mutation::context::Archive<'_, Self>,
        ) -> gqlift::Result<bool> {
            Ok(true)
        }
    }

    impl shard::objects::mutation::Resolvers for Service<true> {
        async fn resolve_reset(
            &self,
            _: mutation::context::Reset<'_, Self>,
        ) -> gqlift::Result<bool> {
            Ok(false)
        }
    }

    impl subscription::groups::People for Service<true> {
        async fn subscribe_updates<'a>(
            &'a self,
            _: subscription::context::Updates<'a, Self>,
            _setup_loaders: &Self::Loaders,
        ) -> gqlift::Result<gqlift::subscription::Source<'a, i32>> {
            Ok(Box::pin(futures::stream::iter([
                gqlift::subscription::SourceEvent::Event(Ok(7)),
            ])))
        }
    }

    #[test]
    fn grouped_subscription_source() {
        futures::executor::block_on(async {
            let mut events = Vec::new();
            shard::operations::updates::stream(
                &Service::<true>,
                &json_vars("{}"),
                || async { Ok(((), ())) },
                |encoded| {
                    events.push(encoded.body);
                    std::future::ready(std::ops::ControlFlow::Continue(()))
                },
            )
            .await
            .unwrap();
            assert_eq!(events, [br#"{"data":{"updates":7}}"#]);
        });
    }

    #[test]
    fn registered_bounds_and_dynamic_dispatch() {
        futures::executor::block_on(async {
            let context = ResolverContext::borrowed(&(), &());
            let mut buf = Vec::new();
            shard::operations::count_people::run_into(
                &Service::<false>,
                &context,
                &json_vars("{}"),
                &mut buf,
            )
            .await
            .unwrap();
            assert_eq!(buf, br#"{"data":{"count":3}}"#);
            let interpreter =
                gqlift::interpreter::Interpreter::new(&shard::dynamic::METADATA).unwrap();
            for (document, expected) in [
                (
                    "{ people projects }",
                    r#"{"data":{"people":3,"projects":5}}"#,
                ),
                (
                    "mutation { reset archive }",
                    r#"{"data":{"reset":false,"archive":true}}"#,
                ),
            ] {
                let plan = interpreter.prepare(document, None).unwrap();
                buf.clear();
                shard::dynamic::run_into(
                    &Service::<true>,
                    &context,
                    &plan,
                    &json_vars("{}"),
                    &mut buf,
                )
                .await
                .unwrap();
                assert_eq!(buf, expected.as_bytes());
            }
        });
    }
}
