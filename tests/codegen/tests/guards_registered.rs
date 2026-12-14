//! Compiled-only guards retain selected checks after descriptor pruning.

use std::{
    future::{Future, ready},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures::executor::block_on;
use gqlift::{
    ResolverContext,
    execution::{ExecutionBudget, ExecutionLimits},
};
use serde_json::{Value, json};

mod schema {
    gqlift::include_schema!("guards-registered-only.rs");
}

#[derive(Default)]
struct Api {
    checked: Mutex<Vec<&'static str>>,
    constructed: AtomicUsize,
}
impl schema::Schema for Api {
    type Request = bool;
    type Loaders = ();
    fn authorize_field(
        &self,
        allowed: &bool,
        field: &'static schema::FieldInfo,
        _response: &gqlift::ResponsePolicy,
    ) -> gqlift::Result<()> {
        self.checked.lock().unwrap().push(field.coordinate);
        assert!(field.directives()?.auth.is_some());
        if *allowed {
            Ok(())
        } else {
            Err(gqlift::ResolverError::new("Access denied", "forbidden"))
        }
    }
}
impl schema::objects::query::Resolvers for Api {
    fn resolve_secret<'a>(
        &'a self,
        _: schema::objects::query::context::Secret<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<i32>>> + Send + 'a {
        self.constructed.fetch_add(1, Ordering::Relaxed);
        ready(Ok(Some(42)))
    }
    fn resolve_unused<'a>(
        &'a self,
        _: schema::objects::query::context::Unused<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<i32>>> + Send + 'a {
        self.constructed.fetch_add(1, Ordering::Relaxed);
        ready(Err(gqlift::ResolverError::new(
            "Unselected resolver",
            "unexpected",
        )))
    }
}

#[test]
fn compiled_only_guards_precede_construction_and_follow_budget_admission() {
    for allowed in [false, true] {
        for budgeted in [false, true] {
            let api = Api::default();
            let context = ResolverContext::borrowed(&allowed, &());
            let budget = ExecutionBudget::new(ExecutionLimits::default());
            let mut output = Vec::new();
            if budgeted {
                block_on(schema::operations::secret::run_into(
                    &api,
                    context.with_budget(&budget),
                    &json!({}),
                    &mut output,
                ))
                .unwrap();
            } else {
                block_on(schema::operations::secret::run_into(
                    &api,
                    context,
                    &json!({}),
                    &mut output,
                ))
                .unwrap();
            }
            let response: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(api.checked.lock().unwrap().as_slice(), ["Query.secret"]);
            assert_eq!(
                api.constructed.load(Ordering::Relaxed),
                usize::from(allowed)
            );
            if allowed {
                assert_eq!(response, json!({"data":{"alias":42}}));
            } else {
                assert_eq!(response["data"], json!({"alias":null}));
                assert_eq!(response["errors"][0]["path"], json!(["alias"]));
                assert_eq!(response["errors"][0]["extensions"]["code"], "forbidden");
            }
        }
    }
    let api = Api::default();
    let context = ResolverContext::borrowed(&true, &());
    let budget = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(0).build());
    let mut output = Vec::new();
    block_on(schema::operations::secret::run_into(
        &api,
        context.with_budget(&budget),
        &json!({}),
        &mut output,
    ))
    .unwrap();
    assert!(api.checked.lock().unwrap().is_empty());
    assert_eq!(api.constructed.load(Ordering::Relaxed), 0);
    let response: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(
        response["errors"][0]["extensions"]["code"],
        "execution_limit"
    );
}
