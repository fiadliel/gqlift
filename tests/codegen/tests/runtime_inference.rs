//! Cargo feature inference across runtime, generation, and server setup.

use std::{fs, path::Path};

#[path = "support/cargo.rs"]
#[allow(
    dead_code,
    reason = "This suite uses the shared fixture and test runner only."
)]
mod cargo;

#[test]
fn interpreter_feature_controls_capabilities_without_enabling_server_policy() {
    let directory = cargo::directory("runtime_inference", "runtime_inference_fixture");
    fs::create_dir_all(&directory).unwrap();
    let source = directory.join("source.rs");
    fs::write(&source, r#"
        mod schema { gqlift::include_schema!(); }
        #[test]
        fn inferred_capabilities_and_overrides() {
            use gqlift::schema::Definition as _;
            use gqlift_server::{Error, OperationRequest, Resolved, Resolver};
            let enabled = cfg!(feature = "runtime") && !cfg!(feature = "no-dispatch");
            assert_eq!(schema::Definition::RUNTIME_SCHEMA.is_some(), enabled);
            let resolver = Resolver::<schema::Definition>::builder().build().unwrap();
            assert!(matches!(resolver.resolve(OperationRequest { document: gqlift_server::Document::Id(gqlift::operation::Registered::document_id(schema::operations::saved::OPERATION)), operation_name: None }), Ok(Resolved::Registered(_))));
            for text in ["{ alias: greeting }", "subscription { alias: tick }"] {
                let result = resolver.resolve(OperationRequest { document: gqlift_server::Document::Text(text), operation_name: None });
                assert!(matches!(result, Err(Error::DocumentsDisabled)), "{result:?}");
            }
            let subscriptions_only = Resolver::<schema::Definition>::builder().runtime_subscriptions(true).build();
            assert!(matches!(subscriptions_only, Err(Error::RuntimeSubscriptionsRequireDocuments)));
            #[cfg(feature = "runtime")]
            if enabled {
                let queries = Resolver::<schema::Definition>::builder().runtime_documents(true).build().unwrap();
                assert!(matches!(queries.resolve(OperationRequest { document: gqlift_server::Document::Text("{ alias: greeting }"), operation_name: None }), Ok(Resolved::Dynamic(_))));
                assert!(matches!(queries.resolve(OperationRequest { document: gqlift_server::Document::Text("subscription { alias: tick }"), operation_name: None }), Err(Error::RuntimeSubscriptionsDisabled)));
                let subscriptions = Resolver::<schema::Definition>::builder().runtime_documents(true).runtime_subscriptions(true).build().unwrap();
                assert!(matches!(subscriptions.resolve(OperationRequest { document: gqlift_server::Document::Text("subscription { alias: tick }"), operation_name: None }), Ok(Resolved::Dynamic(_))));
                let registered = Resolver::<schema::Definition>::builder().runtime_documents(false).runtime_subscriptions(false).build().unwrap();
                assert!(matches!(registered.resolve(OperationRequest { document: gqlift_server::Document::Text("{ alias: greeting }"), operation_name: None }), Err(Error::DocumentsDisabled)));
            } else {
                assert!(matches!(Resolver::<schema::Definition>::builder().runtime_documents(true).build().err(), Some(Error::DynamicDisabled)));
            }
        }
    "#).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let manifest = cargo::package(
        &directory,
        "runtime_inference_fixture",
        &source,
        &[("gqlift-server", &root.join("crates/gqlift-server"))],
    );
    let contents = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, format!(
        "{contents}\n[features]\nruntime = [\"gqlift/interpreter\"]\nno-dispatch = []\n[build-dependencies]\ngqlift-build = {{ path = {} }}\n",
        serde_json::to_string(&root.join("crates/gqlift-build")).unwrap(),
    )).unwrap();
    fs::write(
        directory.join("schema.graphql"),
        "type Query { greeting: String } type Subscription { tick: Int }",
    )
    .unwrap();
    fs::write(
        directory.join("operations.graphql"),
        "query Saved { greeting }",
    )
    .unwrap();
    fs::write(directory.join("build.rs"), r#"
        fn main() {
            let compiler = gqlift_build::Compiler::builder().schema("schema.graphql").operations("operations.graphql");
            if cfg!(feature = "no-dispatch") { compiler.runtime_dispatch(false).build().compile_or_exit(); }
            else { compiler.build().compile_or_exit(); }
        }
    "#).unwrap();
    // Feature transitions verify Cargo invalidates generated output when the
    // dependency's capability changes, without manually tracked DEP variables.
    for features in [
        &[][..],
        &["runtime"][..],
        &[][..],
        &["runtime", "no-dispatch"][..],
        &["runtime"][..],
    ] {
        let output = cargo::run_tests(&manifest, features);
        assert!(
            output.status.success(),
            "features {features:?}:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
