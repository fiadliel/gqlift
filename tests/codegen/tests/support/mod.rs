//! Shared resolver and generated operations for size tests and timing probes.

use std::{borrow::Cow, future::poll_fn, task::Poll};

#[allow(
    dead_code,
    reason = "Each test or probe uses a subset of the generated operation API."
)]
pub mod schema {
    gqlift::include_schema!("tuple-probe.rs");
}

pub struct Api {
    pub yield_once: bool,
}

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl schema::objects::query::Resolvers for Api {
    async fn resolve_value<'a>(
        &'a self,
        _cx: schema::objects::query::fields::Value<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        let mut pending = self.yield_once;
        poll_fn(|cx| {
            if std::mem::take(&mut pending) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        Ok(Cow::Borrowed("value"))
    }
}

impl schema::objects::mutation::Resolvers for Api {
    fn resolve_value<'a>(
        &'a self,
        cx: schema::objects::mutation::fields::Value<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Cow<'a, str>>> + Send + 'a {
        <Self as schema::objects::query::Resolvers>::resolve_value(
            self,
            schema::objects::query::fields::Value {
                parent: (),
                args: (),
                request: cx.request,
                loaders: cx.loaders,
                response: cx.response,
            },
        )
    }
}
