//! Support for compiling the user documentation through native rustdoc tests.

#![allow(
    missing_docs,
    clippy::unused_async_trait_impl,
    reason = "Tutorial snippets omit API docs and retain asynchronous resolver contracts."
)]

include!(concat!(env!("OUT_DIR"), "/application.rs"));

pub mod subscriptions {
    include!(concat!(env!("OUT_DIR"), "/subscription-library.rs"));
}

pub mod rest {
    include!(concat!(env!("OUT_DIR"), "/rest-library.rs"));
}

pub mod shared_field_schema {
    gqlift::include_schema!("local-fields-core.rs");
}

#[cfg(doctest)]
mod documentation {
    #[doc = include_str!("../../../crates/gqlift/src/include_schema.md")]
    mod include_schema {}

    #[doc = include_str!("../../../docs/tutorials/getting-started.md")]
    mod getting_started {}

    #[doc = include_str!("../../../docs/tutorials/serve-graphql.md")]
    mod serve_graphql {}

    #[doc = include_str!("../../../docs/tutorials/compiled-operations.md")]
    mod compiled_operations {}

    #[doc = include_str!(concat!(env!("OUT_DIR"), "/add-field.md"))]
    mod add_field {}

    #[doc = include_str!("../../../docs/how-to/expose-model-fields.md")]
    mod expose_model_fields {}

    #[doc = include_str!(concat!(env!("OUT_DIR"), "/authorize-fields.md"))]
    mod authorize_fields {}

    #[doc = include_str!("../../../docs/how-to/handle-errors.md")]
    mod handle_errors {}

    #[doc = include_str!("../../../docs/how-to/borrow-strings.md")]
    mod borrow_strings {}

    #[doc = include_str!("../../../docs/how-to/protect-server.md")]
    mod protect_server {}

    #[doc = include_str!("../../../docs/how-to/serve-composite-schemas.md")]
    mod serve_composite_schemas {}

    #[doc = include_str!("../../../docs/how-to/serve-websockets.md")]
    mod serve_websockets {}

    #[doc = include_str!(concat!(env!("OUT_DIR"), "/serve-subscriptions.md"))]
    mod serve_subscriptions {}

    #[doc = include_str!(concat!(env!("OUT_DIR"), "/rest-quickstart.md"))]
    mod rest_quickstart {}

    #[doc = include_str!(concat!(env!("OUT_DIR"), "/expose-rest-endpoints.md"))]
    mod expose_rest_endpoints {}

    #[doc = include_str!("../../../docs/reference/openapi.md")]
    mod openapi {}

    #[doc = include_str!("../../../docs/how-to/registered-operations.md")]
    mod registered_operations {}

    #[doc = include_str!("../../../docs/how-to/reuse-execution-buffers.md")]
    mod reuse_execution_buffers {}

    #[doc = include_str!("../../../docs/how-to/add-telemetry.md")]
    mod add_telemetry {}

    #[doc = include_str!("../../../docs/reference/compiler.md")]
    mod compiler {}

    #[doc = include_str!(concat!(env!("OUT_DIR"), "/speed-up-builds.md"))]
    mod speed_up_builds {}

    #[doc = include_str!("../../../docs/reference/http.md")]
    mod http {}

    #[doc = include_str!("../../../docs/reference/responses.md")]
    mod responses {}

    #[doc = include_str!("../../../docs/reference/loader.md")]
    mod loader {}

    #[doc = include_str!("../../../docs/explanation/state-and-borrowing.md")]
    mod state_and_borrowing {}
}

#[cfg(doctest)]
mod crate_readmes {
    #[doc = include_str!("../../../crates/gqlift/README.md")]
    mod runtime {}

    #[doc = include_str!("../../../crates/gqlift-build/README.md")]
    mod build {}

    #[doc = include_str!("../../../crates/gqlift-frontend/README.md")]
    mod frontend {}

    #[doc = include_str!("../../../crates/gqlift-http-contract/README.md")]
    mod http_contract {}

    #[doc = include_str!("../../../crates/gqlift-loader/README.md")]
    mod loader {}

    #[doc = include_str!("../../../crates/gqlift-server/README.md")]
    mod server {}

    #[doc = include_str!("../../../crates/gqlift-axum/README.md")]
    mod axum {}

    #[doc = include_str!("../../../crates/gqlift-openapi/README.md")]
    mod openapi {}

    #[doc = include_str!("../../../crates/gqlift-mcp/README.md")]
    mod mcp {}
}

#[cfg(doctest)]
mod context_contract {
    /// Owning contexts cannot be passed by value.
    ///
    /// ```compile_fail,E0277
    /// use gqlift::ResolverContext;
    /// use hello_api::{Api, schema::operations::greet};
    /// let context = ResolverContext::empty();
    /// let variables = serde_json::json!({});
    /// futures::executor::block_on(greet::run(&Api, context, &variables)).unwrap();
    /// ```
    ///
    /// Borrowed views can be passed by value.
    ///
    /// ```
    /// use gqlift::ResolverContext;
    /// use hello_api::{Api, schema::operations::greet};
    /// let context = ResolverContext::borrowed(&(), &());
    /// let variables = serde_json::json!({});
    /// futures::executor::block_on(greet::run(&Api, context, &variables)).unwrap();
    /// ```
    fn execution_context_ownership() {}
}
