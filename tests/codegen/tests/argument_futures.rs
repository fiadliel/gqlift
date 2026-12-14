//! Wide argument-bearing queries keep borrowing and cancellation semantics.

use std::{
    borrow::Cow,
    future::{Future, poll_fn, ready},
    mem::size_of_val,
    pin::pin,
    sync::atomic::{AtomicUsize, Ordering},
    task::{Context, Poll},
};

mod schema {
    gqlift::include_schema!("argument-probe.rs");
}

#[derive(Default)]
struct Api {
    pending: bool,
    started: AtomicUsize,
    dropped: AtomicUsize,
}

struct Guard<'a>(&'a Api);
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.0.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
    type ModelPerson = String;
}

impl schema::objects::query::Resolvers for Api {
    fn resolve_person<'a>(
        &'a self,
        _cx: schema::objects::query::context::Person<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<String>> + Send + 'a {
        self.started.fetch_add(1, Ordering::Relaxed);
        ready(Ok("parent".to_owned()))
    }

    async fn resolve_value<'a>(
        &'a self,
        cx: schema::objects::query::context::Value<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        self.started.fetch_add(1, Ordering::Relaxed);
        let _guard = Guard(self);
        let mut pending = self.pending;
        poll_fn(|cx| {
            if std::mem::take(&mut pending) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        Ok(Cow::Borrowed(cx.args.text))
    }
}

impl schema::objects::person::Resolvers for Api {
    fn resolve_value<'a>(
        &'a self,
        cx: schema::objects::person::context::Value<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Cow<'a, str>>> + Send + 'a {
        assert!(cx.args.text.starts_with("value"));
        ready(Ok(Cow::Borrowed(cx.parent.as_str())))
    }

    async fn resolve_argument<'a>(
        &'a self,
        cx: schema::objects::person::context::Argument<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        self.started.fetch_add(1, Ordering::Relaxed);
        let _guard = Guard(self);
        let mut pending = self.pending;
        poll_fn(|cx| {
            if std::mem::take(&mut pending) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        if cx.args.text == "fail" {
            return Err(gqlift::ResolverError::from_code("argument_failure"));
        }
        Ok(Cow::Borrowed(cx.args.text))
    }
}

fn assert_send(_: &impl Send) {}

#[test]
fn wide_arguments_keep_distinct_values_borrowed_outputs_and_bounded_futures() {
    let execution_context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    assert_eq!(
        schema::objects::query::args::Value::new("direct").text,
        "direct"
    );
    let mut sizes = Vec::new();
    macro_rules! check {
        ($count:literal, $operation:ident) => {
            for pending in [false, true] {
                let api = Api { pending, ..Api::default() };
                let inputs = schema::operations::$operation::bind(schema::operations::$operation::Variables::default()).unwrap();
                let mut storage = schema::operations::$operation::Storage::default();
                let future = schema::operations::$operation::execute(
                    &api, &execution_context, &inputs, &mut storage,
                );
                assert_send(&future);
                assert_eq!(api.started.load(Ordering::Relaxed), 0);
                let bytes = size_of_val(&future);
                let response = futures::executor::block_on(future);
                sizes.push(($count, pending, bytes, size_of_val(&response)));
                assert!(response.errors().is_empty());
                let mut encoded = Vec::new();
                response.encode_into(&mut encoded).unwrap();
                let expected = (0..$count).map(|field| {
                    let value = if field == 0 { "value".to_owned() } else { format!("value{field}") };
                    (format!("field{field}"), serde_json::json!(value))
                }).collect::<serde_json::Map<_, _>>();
                assert_eq!(serde_json::from_slice::<serde_json::Value>(&encoded).unwrap(),
                    serde_json::json!({"data": expected}));
                assert_eq!(api.started.load(Ordering::Relaxed), $count);
                assert_eq!(api.dropped.load(Ordering::Relaxed), $count);
            }
        };
    }
    check!(1, fields1);
    check!(50, fields50);
    check!(100, fields100);
    for &(count, pending, future, response) in &sizes {
        let &(_, _, baseline_future, baseline_response) = sizes
            .iter()
            .find(|&&(count, mode, _, _)| count == 1 && mode == pending)
            .unwrap();
        // The suspending resolver retains its argument context and drop guard.
        // Before sharing helpers, this fixture measured 424/7,480-byte futures
        // at 1/50 fields: six times the completed-storage growth. Preserve that
        // bound instead of applying the argument-free resolver's smaller budget.
        assert!(
            future - baseline_future <= 6 * (response - baseline_response),
            "{count} fields: future={future}, response={response}"
        );
    }
}

#[test]
fn cancelling_a_wide_query_drops_every_started_argument_resolver() {
    let execution_context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    let api = Api {
        pending: true,
        ..Api::default()
    };
    let inputs =
        schema::operations::fields100::bind(schema::operations::fields100::Variables::default())
            .unwrap();
    let mut storage = schema::operations::fields100::Storage::default();
    {
        let mut future = pin!(schema::operations::fields100::execute(
            &api,
            &execution_context,
            &inputs,
            &mut storage,
        ));
        let mut cx = Context::from_waker(futures::task::noop_waker_ref());
        assert!(future.as_mut().poll(&mut cx).is_pending());
        assert_eq!(api.started.load(Ordering::Relaxed), 100);
        assert_eq!(api.dropped.load(Ordering::Relaxed), 0);
    }
    assert_eq!(api.dropped.load(Ordering::Relaxed), 100);
}

#[test]
fn wide_conditional_object_roots_keep_model_borrows_and_skip_excluded_work() {
    let execution_context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    assert_eq!(
        schema::objects::person::args::Value::new("value").text,
        "value"
    );
    for include in [true, false] {
        let api = Api::default();
        let inputs = schema::operations::objects::bind(
            schema::operations::objects::Variables::builder()
                .include(include)
                .build(),
        )
        .unwrap();
        let mut storage = schema::operations::objects::Storage::default();
        let future =
            schema::operations::objects::execute(&api, &execution_context, &inputs, &mut storage);
        assert_send(&future);
        let response = futures::executor::block_on(future);
        assert!(response.errors().is_empty());
        let mut bytes = Vec::new();
        response.encode_into(&mut bytes).unwrap();
        let expected = (0..if include { 40 } else { 0 })
            .flat_map(|index| {
                [
                    (
                        format!("object{index}"),
                        serde_json::json!({"value": "parent"}),
                    ),
                    (
                        format!("scalar{index}"),
                        serde_json::json!(format!("scalar{index}")),
                    ),
                ]
            })
            .collect::<serde_json::Map<_, _>>();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            serde_json::json!({"data": expected})
        );
        assert_eq!(
            api.started.load(Ordering::Relaxed),
            if include { 80 } else { 0 }
        );
    }
}

#[test]
fn wide_nested_arguments_borrow_parent_models_and_skip_excluded_work() {
    let execution_context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    for include in [true, false] {
        let api = Api::default();
        let inputs = schema::operations::parent_fields::bind(
            schema::operations::parent_fields::Variables::builder()
                .include(include)
                .build(),
        )
        .unwrap();
        let mut storage = schema::operations::parent_fields::Storage::default();
        let response = futures::executor::block_on(schema::operations::parent_fields::execute(
            &api,
            &execution_context,
            &inputs,
            &mut storage,
        ));
        assert!(response.errors().is_empty());
        let mut bytes = Vec::new();
        response.encode_into(&mut bytes).unwrap();
        let fields = (0..40)
            .map(|index| (format!("field{index}"), serde_json::json!("parent")))
            .collect::<serde_json::Map<_, _>>();
        let expected = if include {
            serde_json::json!({"person":fields})
        } else {
            serde_json::json!({})
        };
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            serde_json::json!({"data":expected})
        );
        assert_eq!(api.started.load(Ordering::Relaxed), usize::from(include));
    }
}

#[test]
fn shared_flat_tasks_keep_arguments_inclusion_and_error_paths_distinct() {
    let context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    assert_eq!(
        schema::objects::person::args::Argument::new("value0").text,
        "value0"
    );
    macro_rules! check {
        ($operation:ident, $shifted:expr) => {{
            use schema::operations::$operation;
            for pending in [false, true] {
                for (even, odd) in [(false, false), (true, false), (false, true), (true, true)] {
                    for fail in [false, true] {
                        let api = Api { pending, ..Api::default() };
                        let variables = serde_json::json!({
                            "even": even, "odd": odd, "text": if fail { "fail" } else { "value0" },
                        });
                        let inputs = if pending {
                            $operation::bind($operation::Variables::builder()
                                .even(even).odd(odd)
                                .text(Cow::Borrowed(if fail { "fail" } else { "value0" }))
                                .build()).unwrap()
                        } else {
                            $operation::decode(&variables).unwrap()
                        };
                        let mut storage = $operation::Storage::default();
                        let future = $operation::execute(&api, &context, &inputs, &mut storage);
                        assert_send(&future);
                        assert_eq!(api.started.load(Ordering::Relaxed), 0);
                        if even && odd && !fail {
                            println!("{}: pending={pending}, future={}", stringify!($operation), size_of_val(&future));
                        }
                        let response = futures::executor::block_on(future);
                        let mut bytes = Vec::new();
                        response.encode_into(&mut bytes).unwrap();
                        if fail && even {
                            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                            assert!(body["data"].is_null());
                            assert_eq!(body["errors"].as_array().unwrap().len(), 1);
                            assert_eq!(body["errors"][0]["path"], serde_json::json!(["person", "field0"]));
                            assert_eq!(body["errors"][0]["extensions"]["code"], "argument_failure");
                        } else {
                            let fields = (0..40).filter(|index| if index % 2 == 0 { even } else { odd })
                                .map(|index| format!("\"field{index}\":\"value{index}\""))
                                .collect::<Vec<_>>().join(",");
                            let mut expected = if $shifted {
                                br#"{"data":{"prefix":"prefix","person":{"#.to_vec()
                            } else {
                                br#"{"data":{"person":{"#.to_vec()
                            };
                            expected.extend_from_slice(fields.as_bytes());
                            expected.extend_from_slice(b"}}}");
                            assert_eq!(bytes, expected);
                        }
                        let children = 20 * (usize::from(even) + usize::from(odd));
                        assert_eq!(api.started.load(Ordering::Relaxed), 1 + usize::from($shifted) + children);
                        assert_eq!(api.dropped.load(Ordering::Relaxed), usize::from($shifted) + children);
                    }
                }
            }
        }};
    }
    check!(shared_nested, false);
    check!(shifted_shared_nested, true);
}

#[test]
fn shared_flat_tasks_cancel_each_started_resolver() {
    let context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    macro_rules! check {
        ($operation:ident, $shifted:expr) => {{
            use schema::operations::$operation;
            let api = Api { pending: true, ..Api::default() };
            let variables = serde_json::json!({"even": true, "odd": true});
            let inputs = $operation::decode(&variables).unwrap();
            let mut storage = $operation::Storage::default();
            {
                let mut future = pin!($operation::execute(&api, &context, &inputs, &mut storage));
                let mut cx = Context::from_waker(futures::task::noop_waker_ref());
                assert!(future.as_mut().poll(&mut cx).is_pending());
                assert_eq!(api.started.load(Ordering::Relaxed), 41 + usize::from($shifted));
                assert_eq!(api.dropped.load(Ordering::Relaxed), 0);
            }
            assert_eq!(api.dropped.load(Ordering::Relaxed), 40 + usize::from($shifted));
        }};
    }
    check!(shared_nested, false);
    check!(shifted_shared_nested, true);
}

#[derive(Default)]
struct ConstructionApi {
    constructed: AtomicUsize,
    polled: AtomicUsize,
}

mod construction {
    gqlift::include_schema!("parent-construction.rs");
}

impl construction::Schema for ConstructionApi {
    type Request = ();
    type Loaders = ();
    type ModelPerson = String;
}

impl construction::objects::query::Resolvers for ConstructionApi {
    fn resolve_person<'a>(
        &'a self,
        _: construction::objects::query::context::Person<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<String>> + Send + 'a {
        ready(Ok("parent".to_owned()))
    }
}

impl construction::objects::person::Resolvers for ConstructionApi {
    fn resolve_value<'a>(
        &'a self,
        cx: construction::objects::person::context::Value<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Cow<'a, str>>> + Send + 'a {
        // Count construction outside the async block so its first poll checks both siblings.
        self.constructed.fetch_add(1, Ordering::Relaxed);
        async move {
            assert_eq!(self.constructed.load(Ordering::Relaxed), 2);
            self.polled.fetch_add(1, Ordering::Relaxed);
            Ok(Cow::Borrowed(cx.parent.as_str()))
        }
    }
}

#[test]
fn single_parent_sibling_resolvers_are_constructed_before_they_are_polled() {
    use construction::operations::sibling_construction;
    let execution_context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    let api = ConstructionApi::default();
    let mut storage = sibling_construction::Storage::default();
    let future = sibling_construction::execute(&api, &execution_context, &mut storage);
    assert_eq!(api.constructed.load(Ordering::Relaxed), 0);
    let response = futures::executor::block_on(future);
    assert!(response.errors().is_empty());
    let mut bytes = Vec::new();
    response.encode_into(&mut bytes).unwrap();
    assert_eq!(
        bytes,
        br#"{"data":{"person":{"first":"parent","second":"parent"}}}"#
    );
    assert_eq!(api.constructed.load(Ordering::Relaxed), 2);
    assert_eq!(api.polled.load(Ordering::Relaxed), 2);
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "Exercise the generated resolver contracts."
)]
mod cardinality {
    use super::*;

    mod schema {
        gqlift::include_schema!("parent-cardinality.rs");
    }

    #[derive(Default)]
    struct Api {
        mode: AtomicUsize,
        visited: AtomicUsize,
    }

    impl schema::Schema for Api {
        type Request = ();
        type Loaders = ();
        type ModelPerson = String;
        type ModelOther = String;
    }

    impl schema::objects::query::Resolvers for Api {
        async fn resolve_person(
            &self,
            _: schema::objects::query::context::Person<'_, Self>,
        ) -> gqlift::Result<Option<String>> {
            match self.mode.load(Ordering::Relaxed) {
                2 => Ok(None),
                3 => Err(gqlift::ResolverError::new("missing person", "test")),
                _ => Ok(Some("person".into())),
            }
        }

        async fn resolve_node(
            &self,
            _: schema::objects::query::context::Node<'_, Self>,
        ) -> gqlift::Result<Option<schema::unions::Node<Self>>> {
            use schema::unions::Node;
            match self.mode.load(Ordering::Relaxed) {
                0 => Ok(Some(Node::Person("node-person".into()))),
                1 => Ok(Some(Node::Other("node-other".into()))),
                2 => Ok(None),
                _ => Err(gqlift::ResolverError::new("missing node", "test")),
            }
        }

        async fn resolve_people(
            &self,
            _: schema::objects::query::context::People<'_, Self>,
        ) -> gqlift::Result<Vec<String>> {
            Ok(vec!["first".into(), "second".into()])
        }
    }

    impl schema::objects::person::Resolvers for Api {
        async fn resolve_value<'a>(
            &'a self,
            cx: schema::objects::person::context::Value<'a, Self>,
        ) -> gqlift::Result<Cow<'a, str>> {
            self.visited.fetch_add(1, Ordering::Relaxed);
            Ok(Cow::Borrowed(cx.parent.as_str()))
        }
    }

    impl schema::objects::other::Resolvers for Api {
        async fn resolve_value<'a>(
            &'a self,
            cx: schema::objects::other::context::Value<'a, Self>,
        ) -> gqlift::Result<Cow<'a, str>> {
            self.visited.fetch_add(1, Ordering::Relaxed);
            Ok(Cow::Borrowed(cx.parent.as_str()))
        }
    }

    #[test]
    fn ordinary_and_flat_execution_preserve_parent_cardinality_when_storage_is_reused() {
        let execution_context: gqlift::ResolverContext = gqlift::ResolverContext::default();
        macro_rules! check {
            ($operation:ident, $width:expr) => {{
                use schema::operations::$operation;
                let api = Api::default();
                let mut storage = $operation::Storage::default();
                for mode in [0, 2, 1, 3, 0] {
                    api.mode.store(mode, Ordering::Relaxed);
                    api.visited.store(0, Ordering::Relaxed);
                    let response = futures::executor::block_on($operation::execute(
                        &api,
                        &execution_context,
                        &mut storage,
                    ));
                    assert_eq!(response.errors().len(), if mode == 3 { 2 } else { 0 });
                    let mut bytes = Vec::new();
                    response.encode_into(&mut bytes).unwrap();
                    let person = if mode >= 2 {
                        serde_json::Value::Null
                    } else {
                        let values = (0..$width).map(|index| {
                            let key = if $width == 1 { "value".into() } else { format!("field{index}") };
                            (key, serde_json::json!("person"))
                        }).collect::<serde_json::Map<_, _>>();
                        serde_json::Value::Object(values)
                    };
                    let node = match mode {
                        0 => serde_json::json!({"value": "node-person"}),
                        1 => serde_json::json!({"value": "node-other"}),
                        _ => serde_json::Value::Null,
                    };
                    let data = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap();
                    assert_eq!(data["data"], serde_json::json!({
                        "person": person,
                        "node": node,
                        "people": [{"value": "first"}, {"value": "second"}],
                    }));
                    assert_eq!(api.visited.load(Ordering::Relaxed), if mode >= 2 { 2 } else { $width + 3 });
                }
                storage.reset();
            }};
        }
        check!(ordinary, 1);
        check!(flat, 40);
    }
}
