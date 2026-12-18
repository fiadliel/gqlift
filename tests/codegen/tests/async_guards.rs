//! Loader-aware field guards share the resolver driver.
#![allow(clippy::unused_async_trait_impl, reason = "In-memory test resolvers.")]

use std::{future::ready, ops::ControlFlow, sync::Mutex};

use futures::{FutureExt, executor::block_on, stream};
use gqlift::{
    ResolverContext, ResolverError,
    execution::{ExecutionBudget, ExecutionLimits},
    interpreter::Interpreter,
    operation::Registered,
};
use gqlift_loader::{Loader, Source, SourceRows};
use serde_json::{Value, json};

#[derive(Default)]
struct Request {
    block_sync: bool,
    pending: bool,
    block: Option<i32>,
    batches: Mutex<Vec<Vec<i32>>>,
}

#[derive(Default)]
struct Permissions;
impl Source for Permissions {
    type Context = Request;
    type Key = i32;
    type Value = bool;
    type Error = ResolverError;
    async fn fetch(&self, request: &Request, keys: &[i32]) -> SourceRows<i32, bool, ResolverError> {
        request.batches.lock().unwrap().push(keys.to_vec());
        if request.pending {
            return std::future::pending().await;
        }
        Ok(keys
            .iter()
            .map(|&key| (key, Ok(request.block != Some(key))))
            .collect())
    }
}

#[derive(Default)]
struct Api {
    checked: Mutex<Vec<i32>>,
    constructed: Mutex<Vec<i32>>,
}

macro_rules! fixtures {
    ($file:literal, $($guard:item)*) => {
        pub(super) mod schema {
            gqlift::include_schema!($file);
        }
        impl schema::Schema for super::Api {
            type Request = Request;
            type Loaders = Loader<Permissions>;

            $($guard)*

            async fn authorize_field_async(
                &self,
                cx: schema::AuthorizationContext<'_, Self>,
            ) -> gqlift::Result<()> {
                let key = cx.field.directives()?.permission.as_ref().unwrap().key;
                self.checked.lock().unwrap().push(key);
                cx.response.constrain_cache(gqlift::CachePolicy::PrivateOnly);
                if !*cx.loaders.load(key).await? {
                    return Err(ResolverError::from_code("forbidden"));
                }
                Ok(())
            }
        }

        impl schema::Models for super::Api {
            type Row = ();
            type Person = ();
        }
        include!("support/async_guard_resolvers.rs");
    };
}

mod combined {
    use super::*;
    fixtures!(
        "async-guards.rs",
        fn authorize_field(
            &self,
            request: &Request,
            field: &'static schema::FieldInfo,
            _: &gqlift::ResponsePolicy,
        ) -> gqlift::Result<()> {
            if request.block_sync && field.name == "first" {
                return Err(ResolverError::from_code("sync"));
            }
            Ok(())
        }
    );
}

mod asynchronous {
    use super::*;
    fixtures!("async-only.rs",);
}

#[test]
fn contracts_only_flag_operations_that_can_reach_a_guard() {
    use asynchronous::schema::operations;
    assert!(!operations::public_only::CONTRACT.request_policy);
    assert!(operations::read::CONTRACT.request_policy);
}

#[test]
fn cancelling_a_pending_permission_check_does_not_start_the_resolver() {
    use combined::schema;
    for dynamic in [false, true] {
        let api = Api::default();
        let request = Request {
            pending: true,
            ..Request::default()
        };
        let loaders = Loader::new(Permissions);
        let context = ResolverContext::borrowed(&request, &loaders);
        let variables = json!({});
        let mut output = Vec::new();
        let operation = schema::registered::Operation::by_name("Edit").unwrap();
        let completed = if dynamic {
            let interpreter = Interpreter::new(&schema::dynamic::METADATA).unwrap();
            let plan = interpreter
                .prepare(operation.document(), Some("Edit"))
                .unwrap();
            schema::dynamic::run_into(&api, &context, &plan, &variables, &mut output).now_or_never()
        } else {
            operation
                .run_into(&api, &context, &variables, &mut output)
                .now_or_never()
        };
        assert!(completed.is_none());
        assert_eq!(*request.batches.lock().unwrap(), [vec![4]]);
        assert!(api.constructed.lock().unwrap().is_empty());
    }
}

fn budget() -> ExecutionBudget {
    ExecutionBudget::new(ExecutionLimits::default())
}

#[test]
fn permissions_batch_and_denial_precedes_construction() {
    for run in [combined::run, asynchronous::run] {
        for dynamic in [false, true] {
            let api = Api::default();
            let request = Request {
                block: Some(2),
                ..Request::default()
            };
            let result = run(&api, &request, &budget(), "Read", dynamic);
            assert_eq!(result["data"], json!({"public":0,"first":1,"second":null}));
            assert_eq!(result["errors"][0]["path"], json!(["second"]));
            assert_eq!(result["errors"][0]["extensions"]["code"], "forbidden");
            assert_eq!(*api.constructed.lock().unwrap(), [1]);
            assert_eq!(api.checked.lock().unwrap().len(), 2);
            let mut batches = request.batches.lock().unwrap();
            assert_eq!(batches.len(), 1);
            batches[0].sort_unstable();
            assert_eq!(batches[0], [1, 2]);
        }
    }
}

#[test]
fn sync_denials_skipped_fields_and_exhausted_budgets_skip_async_work() {
    for dynamic in [false, true] {
        let api = Api::default();
        let request = Request {
            block_sync: true,
            ..Request::default()
        };
        let result = combined::run(&api, &request, &budget(), "Skip", dynamic);
        assert_eq!(result["data"], json!({"public":0,"missing":null}));
        let exhausted =
            ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(0).build());
        combined::run(&api, &request, &exhausted, "Edit", dynamic);
        assert!(exhausted.stats().stopped);
        assert!(api.checked.lock().unwrap().is_empty());
        let result = combined::run(&api, &request, &budget(), "Read", dynamic);
        assert_eq!(result["errors"][0]["extensions"]["code"], "sync");
        assert_eq!(*api.checked.lock().unwrap(), [2]);
    }
}

#[test]
fn interface_selections_check_the_concrete_permission() {
    for run in [combined::run, asynchronous::run] {
        for dynamic in [false, true] {
            for blocked in [6, 7] {
                let api = Api::default();
                let request = Request {
                    block: Some(blocked),
                    ..Request::default()
                };
                let result = run(&api, &request, &budget(), "ReadNode", dynamic);
                assert_eq!(*api.checked.lock().unwrap(), [7]);
                if blocked == 7 {
                    assert_eq!(result["data"], json!({"node":{"id":null}}));
                    assert_eq!(result["errors"][0]["path"], json!(["node", "id"]));
                    assert_eq!(result["errors"][0]["extensions"]["code"], "forbidden");
                    assert!(api.constructed.lock().unwrap().is_empty());
                } else {
                    assert_eq!(result, json!({"data":{"node":{"id":42}}}));
                    assert_eq!(*api.constructed.lock().unwrap(), [7]);
                }
            }
        }
    }
}

#[test]
fn denied_rows_keep_paths_and_charge_all_rows() {
    for dynamic in [false, true] {
        for (name, width) in [("Rows", 1), ("Wide", 33)] {
            let api = Api::default();
            let request = Request {
                block: Some(3),
                ..Request::default()
            };
            let budget = budget();
            let result = combined::run(&api, &request, &budget, name, dynamic);
            let errors = result["errors"].as_array().unwrap();
            assert_eq!(errors.len(), 2 * width);
            for row in 0..2 {
                let key = if width == 1 { "value" } else { "v0" };
                assert!(
                    errors
                        .iter()
                        .any(|error| error["path"] == json!(["rows", row, key]))
                );
            }
            assert_eq!(budget.stats().resolver_calls, 1 + 2 * width);
            assert_eq!(*request.batches.lock().unwrap(), [vec![3]]);
            // The narrow compiled operation uses nested row futures. Flat and
            // dynamic selections share one decision across the two parents.
            let checks = if dynamic || width > 1 { width } else { 2 };
            assert_eq!(api.checked.lock().unwrap().len(), checks);
        }
        let api = Api::default();
        let request = Request {
            block: Some(4),
            ..Request::default()
        };
        let result = combined::run(&api, &request, &budget(), "Edit", dynamic);
        assert_eq!(result["errors"][0]["path"], json!(["edit"]));
        assert!(api.constructed.lock().unwrap().is_empty());
    }
}

#[test]
fn subscriptions_drive_setup_and_fresh_event_loaders() {
    use combined::schema;
    for dynamic in [false, true] {
        for deny_setup in [false, true] {
            let api = Api::default();
            let mut setup = true;
            let resources = || {
                let deny = !setup || deny_setup;
                setup = false;
                ready(Ok((
                    Request {
                        block: deny.then_some(5),
                        ..Request::default()
                    },
                    Loader::new(Permissions),
                )))
            };
            let mut events = Vec::new();
            let send = |encoded: gqlift::subscription::EncodedResponse| {
                events.push(serde_json::from_slice::<Value>(&encoded.body).unwrap());
                ready(ControlFlow::Continue(()))
            };
            let result = if dynamic {
                let interpreter = Interpreter::new(&schema::dynamic::METADATA).unwrap();
                let plan = interpreter
                    .prepare("subscription { events }", None)
                    .unwrap();
                block_on(schema::dynamic::stream(
                    &api,
                    &plan,
                    &json!({}),
                    resources,
                    send,
                ))
            } else {
                block_on(schema::operations::events::stream(
                    &api,
                    &json!({}),
                    resources,
                    send,
                ))
            };
            if deny_setup {
                assert!(matches!(
                    result,
                    Err(gqlift::subscription::Error::Request { .. })
                ));
                assert!(api.constructed.lock().unwrap().is_empty());
                assert_eq!(events, Vec::<Value>::new());
            } else {
                result.unwrap();
                assert_eq!(events[0]["errors"][0]["path"], json!(["events"]));
                assert_eq!(*api.checked.lock().unwrap(), [5, 5]);
            }
        }
    }
}
