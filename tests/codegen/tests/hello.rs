//! Runs a registered GraphQL query without a runtime compiler.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "Example and test resolvers retain the lazy async shape of application backends."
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

impl schema::objects::Query for Api {
    async fn resolve_greeting<'a>(
        &'a self,
        _cx: schema::objects::query::Greeting<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        if self.fail_greeting {
            return Err(ResolverError::from_code("greeting_unavailable"));
        }
        Ok(Cow::Borrowed(&self.greeting))
    }

    async fn resolve_note<'a>(
        &'a self,
        _cx: schema::objects::query::Note<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        Err(ResolverError::from_code("note_unavailable"))
    }

    async fn resolve_score(
        &self,
        _cx: schema::objects::query::Score<'_, Self>,
    ) -> gqlift::Result<Option<f64>> {
        Ok(Some(42.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send<T: Send>(_: &T) {}

    #[test]
    fn runtime_metadata_names_preserve_plan_identity() {
        use gqlift::interpreter::{Interpreter, Schema};

        let metadata: &gqlift::dynamic::Metadata = &schema::dynamic::METADATA;
        let previous_name: &gqlift::dynamic::Schema = &schema::dynamic::SCHEMA;
        assert!(std::ptr::eq(metadata, previous_name));

        for interpreter in [
            Interpreter::new(metadata).unwrap(),
            Schema::new(previous_name).unwrap(),
        ] {
            let plan = interpreter.prepare("{ greeting }", None).unwrap();
            assert!(std::ptr::eq(plan.schema(), metadata));
            let variables = serde_json::json!({});
            // Both names must produce plans accepted by generated dispatch,
            // which checks the address of the original metadata static.
            assert!(schema::dynamic::decode(&plan, &variables).is_ok());
        }
    }

    #[test]
    fn constructing_or_dropping_an_operation_does_not_call_resolvers() {
        struct LazyApi(std::sync::atomic::AtomicUsize);

        impl schema::Schema for LazyApi {
            type Request = ();
            type Loaders = ();
        }

        impl schema::objects::Query for LazyApi {
            fn resolve_greeting<'a>(
                &'a self,
                _cx: schema::objects::query::Greeting<'a, Self>,
            ) -> impl Future<Output = gqlift::Result<Cow<'a, str>>> + Send {
                self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                std::future::ready(Ok(Cow::Borrowed("hello")))
            }

            async fn resolve_note<'a>(
                &'a self,
                _cx: schema::objects::query::Note<'a, Self>,
            ) -> gqlift::Result<Option<Cow<'a, str>>> {
                Ok(None)
            }

            async fn resolve_score(
                &self,
                _cx: schema::objects::query::Score<'_, Self>,
            ) -> gqlift::Result<Option<f64>> {
                Ok(None)
            }
        }

        let api = LazyApi(std::sync::atomic::AtomicUsize::new(0));
        let mut storage = schema::operations::hello::Storage::default();
        let context = ResolverContext::new(&(), &());
        drop(schema::operations::hello::execute(
            &api,
            &context,
            &mut storage,
        ));
        assert_eq!(api.0.load(std::sync::atomic::Ordering::Relaxed), 0);
        let context = ResolverContext::new(&(), &());
        let response = futures::executor::block_on(schema::operations::hello::execute(
            &api,
            &context,
            &mut storage,
        ));
        assert!(response.errors().is_empty());
        assert_eq!(api.0.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    #[test]
    fn empty_selection_completes_without_resolving_fields() {
        let api = Api {
            greeting: String::new(),
            fail_greeting: true,
        };
        let mut storage = schema::operations::empty::Storage::default();
        let context = ResolverContext::new(&(), &());
        let response = futures::executor::block_on(schema::operations::empty::execute(
            &api,
            &context,
            &mut storage,
        ));
        assert!(response.errors().is_empty());
        let mut output = Vec::new();
        response.encode_into(&mut output).unwrap();
        assert_eq!(output, br#"{"data":{}}"#);
    }

    #[test]
    fn completes_nullable_errors_and_escapes_borrowed_text() {
        let api = Api {
            greeting: "hello \"borrowed\"\n☃".into(),
            fail_greeting: false,
        };
        let mut storage = schema::operations::hello::Storage::default();
        let context = ResolverContext::new(&(), &());
        let response = futures::executor::block_on(schema::operations::hello::execute(
            &api,
            &context,
            &mut storage,
        ));
        let mut output = Vec::new();
        response.encode_into(&mut output).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "data": { "message": api.greeting, "note": null, "score": 42.0 },
                "errors": [{ "message": "note_unavailable", "path": ["note"], "extensions":{"code":"note_unavailable"} }]
            })
        );
    }

    #[test]
    fn required_failure_nulls_root_and_preserves_sibling_errors() {
        let api = Api {
            greeting: String::new(),
            fail_greeting: true,
        };
        let mut storage = schema::operations::hello::Storage::default();
        let context = ResolverContext::new(&(), &());
        let response = futures::executor::block_on(schema::operations::hello::execute(
            &api,
            &context,
            &mut storage,
        ));
        assert_eq!(response.errors().len(), 2);
        assert_eq!(response.errors()[0].path, ["message"]);
        let mut output = Vec::new();
        response.encode_into(&mut output).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert!(json["data"].is_null());
        assert_eq!(json["errors"][1]["path"][0], "note");
    }
    #[test]
    fn scalar_only_interpreted_dispatch_accepts_borrowed_api_state() {
        struct BorrowedApi<'env>(&'env str);
        impl schema::Schema for BorrowedApi<'_> {
            type Request = ();
            type Loaders = ();
        }

        impl schema::objects::Query for BorrowedApi<'_> {
            async fn resolve_greeting<'a>(
                &'a self,
                _cx: schema::objects::query::Greeting<'a, Self>,
            ) -> gqlift::Result<Cow<'a, str>> {
                Ok(Cow::Borrowed(self.0))
            }

            async fn resolve_note<'a>(
                &'a self,
                _cx: schema::objects::query::Note<'a, Self>,
            ) -> gqlift::Result<Option<Cow<'a, str>>> {
                Ok(None)
            }

            async fn resolve_score(
                &self,
                _cx: schema::objects::query::Score<'_, Self>,
            ) -> gqlift::Result<Option<f64>> {
                Ok(Some(42.0))
            }
        }
        let text = String::from("borrowed");
        let api = BorrowedApi(&text);
        let interpreter = gqlift::interpreter::Schema::new(&schema::dynamic::SCHEMA).unwrap();
        let plan = interpreter
            .prepare("{ last: score first: greeting kind: __typename }", None)
            .unwrap();
        let variables = serde_json::json!({});
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let mut storage = schema::dynamic::Storage::default();
        let context = ResolverContext::new(&(), &());
        let future = schema::dynamic::execute(&api, &context, &inputs, &mut storage);
        assert_send(&future);
        let response = futures::executor::block_on(future);
        let mut output = Vec::new();
        response.encode_into(&mut output).unwrap();
        assert_eq!(
            output,
            br#"{"data":{"last":42.0,"first":"borrowed","kind":"Query"}}"#
        );
    }
}
