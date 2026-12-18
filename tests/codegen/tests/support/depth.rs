//! Shared resolver behavior and expected bytes for static and interpreted depth tests.

use std::{
    future::{Future, poll_fn, ready},
    sync::atomic::{AtomicUsize, Ordering},
    task::Poll,
};

use super::schema;

#[derive(Default)]
pub(super) struct Api {
    pub(super) pending: bool,
    pub(super) failed: Option<u32>,
    pub(super) started: AtomicUsize,
    pub(super) dropped: AtomicUsize,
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
}

impl schema::Models for Api {
    type Node = u32;
}
impl schema::objects::query::Resolvers for Api {
    fn resolve_link<'a>(
        &'a self,
        _: schema::objects::query::context::Link<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<schema::interfaces::Link<Self>>> + Send + 'a {
        ready(Ok(schema::interfaces::Link::Node(0)))
    }
    fn resolve_roots<'a>(
        &'a self,
        _: schema::objects::query::context::Roots<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Vec<u32>>> + Send + 'a {
        ready(Ok(vec![0, 10]))
    }
    fn resolve_root<'a>(
        &'a self,
        _: schema::objects::query::context::Root<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<u32>> + Send + 'a {
        ready(Ok(0))
    }
}

impl schema::objects::mutation::Resolvers for Api {
    fn resolve_root<'a>(
        &'a self,
        _: schema::objects::mutation::context::Root<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<u32>> + Send + 'a {
        ready(Ok(0))
    }
}
impl schema::objects::node::Resolvers for Api {
    fn resolve_value<'a>(
        &'a self,
        cx: schema::objects::node::context::Value<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<i32>> + Send + 'a {
        ready(if self.failed == Some(*cx.parent) {
            Err(gqlift::ResolverError::from_code("deep_failure"))
        } else {
            Ok(i32::try_from(*cx.parent).unwrap())
        })
    }
    async fn resolve_next<'a>(
        &'a self,
        cx: schema::objects::node::context::Next<'a, Self>,
    ) -> gqlift::Result<u32> {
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
        Ok(*cx.parent + 1)
    }
}

pub(super) fn expected(depth: usize) -> String {
    let mut value = format!("{{\"value\":{}}}", depth - 1);
    for index in (0..depth - 1).rev() {
        value = format!("{{\"value\":{index},\"next\":{value}}}");
    }
    format!("{{\"data\":{{\"root\":{value}}}}}")
}
