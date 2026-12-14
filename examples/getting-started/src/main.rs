//! Execute a first GraphQL query: generate, implement, run.

use std::borrow::Cow;

use gqlift::{ResolverContext, interpreter::Interpreter};
use snafu::{ResultExt, Whatever};

mod schema {
    gqlift::include_schema!();
}

use schema::dynamic;

struct Api;

impl schema::Schema for Api {
    type Request = ();
    type Loaders = (); // No backend loading is needed for this query.
}

impl schema::objects::query::Resolvers for Api {
    #[allow(
        clippy::unused_async_trait_impl,
        reason = "Real backends can await I/O here."
    )]
    async fn resolve_greeting(
        &self,
        cx: schema::objects::query::context::Greeting<'_, Self>,
    ) -> gqlift::Result<Cow<'_, str>> {
        Ok(format!("Hello, {}!", cx.args.name).into())
    }
}

#[snafu::report]
fn main() -> Result<(), Whatever> {
    let interpreter = Interpreter::new(&dynamic::METADATA)
        .whatever_context("Could not initialize the GraphQL interpreter")?;
    let plan = interpreter
        .prepare(
            "query Greet($name: String! = \"World\") { greeting(name: $name) }",
            Some("Greet"),
        )
        .whatever_context("Could not prepare query")?;
    // Run validates variables before any resolver runs. An empty object
    // applies the operation's default; an explicit null is invalid for String!.
    let variables: serde_json::Value =
        serde_json::from_str(&std::env::args().nth(1).unwrap_or_else(|| "{}".into()))
            .whatever_context("Could not parse variables as JSON")?;

    let context = ResolverContext::empty();
    let response = futures::executor::block_on(dynamic::run(&Api, &context, &plan, &variables))
        .whatever_context("Could not run query")?;
    println!(
        "{}",
        response
            .body_str()
            .whatever_context("Could not read the response body")?
    );
    Ok(())
}
