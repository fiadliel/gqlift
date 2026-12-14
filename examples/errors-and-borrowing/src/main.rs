//! Runs a registered GraphQL query without a runtime compiler.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "Example resolvers retain the lazy async shape of application backends."
)]

use std::borrow::Cow;

use gqlift::{ResolverContext, ResolverError};

mod schema {
    gqlift::include_schema!();
}

struct Api {
    greeting: String,
    fail_greeting: bool,
}

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl schema::objects::query::Resolvers for Api {
    async fn resolve_greeting<'a>(
        &'a self,
        _cx: schema::objects::query::context::Greeting<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        if self.fail_greeting {
            return Err(ResolverError::from_code("greeting_unavailable"));
        }
        Ok(Cow::Borrowed(&self.greeting))
    }

    async fn resolve_note<'a>(
        &'a self,
        _cx: schema::objects::query::context::Note<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        Err(ResolverError::from_code("note_unavailable"))
    }

    async fn resolve_score(
        &self,
        _cx: schema::objects::query::context::Score<'_, Self>,
    ) -> gqlift::Result<Option<f64>> {
        Ok(Some(42.0))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let api = Api {
        greeting: "Hello, GraphQL!".into(),
        fail_greeting: false,
    };
    let context: ResolverContext = ResolverContext::default();
    let response = futures::executor::block_on(schema::operations::hello::run(
        &api,
        &context,
        &serde_json::json!({}),
    ))?;
    println!("{}", std::str::from_utf8(&response.body)?);
    Ok(())
}
