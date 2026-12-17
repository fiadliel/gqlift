//! Run the registered operation and logging helpers from the directive guide.

use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

mod schema {
    gqlift::include_schema!("directives.rs");
}

include!(concat!(env!("OUT_DIR"), "/directive-helpers.rs"));

struct Api(AtomicUsize);

impl schema::Schema for Api {
    type Request = Vec<&'static str>;
    type Loaders = ();
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "The example uses an in-memory resolver."
)]
impl schema::objects::query::Resolvers for Api {
    async fn resolve_order_count<'a>(
        &'a self,
        cx: schema::objects::query::context::OrderCount<'a, Self>,
    ) -> gqlift::Result<i32> {
        self.0.fetch_add(1, Ordering::Relaxed);
        assert_eq!(redacted_variables(cx.operation), ["customer"]);
        assert_eq!(trace_labels(&cx), *cx.request);
        let tags = cx.operation.directives().tag;
        assert_eq!(tags.len(), 1);
        assert_eq!(tags.iter().next().unwrap().value, "orders");
        Ok(3)
    }
}

#[tokio::test]
async fn registered_annotations_follow_active_occurrences() {
    for (variables, labels) in [
        (json!({"customer": "c-42"}), vec!["customer-orders"]),
        (
            json!({"customer": "c-42", "extra": true}),
            vec!["customer-orders", "summary"],
        ),
    ] {
        let api = Api(AtomicUsize::new(0));
        let context = gqlift::ResolverContext::new(labels, ());
        let response = schema::operations::customer_orders::run(&api, &context, &variables)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&response.body).unwrap(),
            json!({"data":{"orderCount":3}})
        );
        assert_eq!(api.0.load(Ordering::Relaxed), 1);
    }
}
