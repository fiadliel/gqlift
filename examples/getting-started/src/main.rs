//! Execute a first GraphQL query: generate, implement, run.

use std::borrow::Cow;

use gqlift::ResolverContext;
use snafu::{ResultExt, Whatever};

mod schema {
    gqlift::include_schema!();
}

use schema::operations::greet;

struct Api;

// Request data is separate from the API and supplied to every resolver.
struct Request {
    salutation: &'static str,
}

impl schema::Schema for Api {
    type Request = Request;
    type Loaders = (); // No backend loading is needed for this query.
}

impl schema::objects::Query for Api {
    #[allow(
        clippy::unused_async_trait_impl,
        reason = "Real backends can await I/O here."
    )]
    async fn resolve_greeting<'a>(
        &'a self,
        cx: schema::objects::query::Greeting<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Owned(format!(
            "{}, {}!",
            cx.request.salutation, cx.args.name
        )))
    }
}

#[snafu::report]
fn main() -> Result<(), Whatever> {
    // Run validates variables before any resolver runs. An empty object
    // applies the operation's default; an explicit null is invalid for String!.
    let variables: serde_json::Value =
        serde_json::from_str(&std::env::args().nth(1).unwrap_or_else(|| "{}".into()))
            .whatever_context("Could not parse variables as JSON")?;

    let api = Api;
    let context = ResolverContext {
        request: Request {
            salutation: "Hello",
        },
        loaders: (),
    };
    let response = futures::executor::block_on(greet::run(&api, &context, &variables))
        .whatever_context("Could not run query")?;
    let body = std::str::from_utf8(&response.body)
        .whatever_context("Could not decode the response as UTF-8")?;
    println!("{body}");
    Ok(())
}
