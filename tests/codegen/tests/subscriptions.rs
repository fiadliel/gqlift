//! Registered sources reuse completion and encoding with fresh event resources.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "The fixture uses ready asynchronous resolvers."
)]

use std::{
    borrow::Cow,
    marker::PhantomData,
    mem::DropGuard,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures::{StreamExt, channel::oneshot, executor::block_on, poll, stream};
use gqlift::{ResolverContext, ResolverError, operation::Registered, subscription::SourceEvent};
use gqlift_loader::{Loader, Source, SourceRows};

mod schema {
    gqlift::include_schema!("subscriptions.rs");
}

#[path = "subscriptions/fixed_streams.rs"]
mod fixed_streams;

#[test]
fn mcp_tool_builder_rejects_subscriptions_before_registration() {
    let result = gqlift_mcp::Tool::<schema::operations::ticks::Op>::builder()
        .name("tick_stream")
        .build();
    assert!(matches!(
        result,
        Err(gqlift_mcp::Error::UnsupportedOperationKind { operation: "Ticks" })
    ));
}

struct Event {
    id: i32,
    label: String,
    _cleanup: Option<Cleanup>,
}
struct OtherEvent(String);

/// A fixture codec whose value cannot shorten its lifetime by coercion.
pub struct InvariantText;
#[derive(Clone, Debug, PartialEq)]
/// A custom scalar requiring the codec's explicit borrowing contract.
pub struct InvariantValue<'a> {
    value: Cow<'a, str>,
    _invariant: PhantomData<fn(&'a ()) -> &'a ()>,
}
impl gqlift::scalar::Scalar for InvariantText {
    type Value<'a> = InvariantValue<'a>;
    fn parse(value: gqlift::scalar::Value<'_>) -> Result<Self::Value<'_>, gqlift::scalar::Error> {
        match value {
            gqlift::scalar::Value::String(value) => Ok(InvariantValue {
                value,
                _invariant: PhantomData,
            }),
            value => Err(gqlift::scalar::Error::Type {
                expected: gqlift::scalar::Kind::String,
                actual: value.kind(),
            }),
        }
    }
    fn serialize(
        value: Self::Value<'_>,
    ) -> Result<gqlift::scalar::Value<'_>, gqlift::scalar::Error> {
        Ok(gqlift::scalar::Value::String(value.value))
    }
    fn borrow<'a, 'input: 'a>(value: &'a Self::Value<'input>) -> Self::Value<'a> {
        InvariantValue {
            value: Cow::Borrowed(&value.value),
            _invariant: PhantomData,
        }
    }
}
type Cleanup = DropGuard<Arc<AtomicUsize>, fn(Arc<AtomicUsize>)>;
fn cleanup(counter: Arc<AtomicUsize>) -> Cleanup {
    DropGuard::new(counter, |counter| {
        counter.fetch_add(1, Ordering::SeqCst);
    })
}
#[derive(Default)]
struct Request {
    value: Mutex<String>,
    fetches: AtomicUsize,
    gate: Mutex<Option<oneshot::Receiver<()>>>,
    read_gate: Mutex<Option<oneshot::Receiver<()>>>,
    cancelled: AtomicUsize,
    _cleanup: Option<Cleanup>,
}
struct Records;
impl Source for Records {
    type Error = gqlift::ResolverError;
    type Context = Request;
    type Key = i32;
    type Value = String;
    async fn fetch(&self, request: &Request, keys: &[i32]) -> SourceRows<i32, String, Self::Error> {
        request.fetches.fetch_add(1, Ordering::SeqCst);
        let gate = request.read_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            let _ = gate.await;
        }
        Ok(keys
            .iter()
            .map(|&key| (key, Ok(request.value.lock().unwrap().clone())))
            .collect())
    }
}
#[derive(Default)]
struct Api {
    deny_introspection: bool,
    setups: AtomicUsize,
    borrowed: String,
    terminal: bool,
    source_polls: AtomicUsize,
    source_drops: Arc<AtomicUsize>,
    model_drops: Arc<AtomicUsize>,
}
impl schema::Schema for Api {
    type Request = Request;
    type Loaders = Loader<Records>;

    fn allow_introspection(&self, _: &Request) -> bool {
        !self.deny_introspection
    }
}

impl schema::Models for Api {
    type Event = Event;
    type OtherEvent = OtherEvent;
}
impl schema::objects::query::Resolvers for Api {
    async fn resolve_latest(
        &self,
        _: schema::objects::query::context::Latest<'_, Self>,
    ) -> gqlift::Result<Event> {
        Ok(Event {
            id: 1,
            label: "latest".into(),
            _cleanup: Some(cleanup(Arc::clone(&self.model_drops))),
        })
    }

    async fn resolve_ping<'a>(
        &'a self,
        _: schema::objects::query::context::Ping<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok("pong".into())
    }
}
impl schema::objects::subscription::Resolvers for Api {
    async fn subscribe_nested<'a>(
        &'a self,
        _: schema::objects::subscription::context::Nested<'a, Self>,
        _: &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, Option<Vec<Option<Vec<Option<Event>>>>>>>
    {
        let event = Event {
            id: 1,
            label: "nested".into(),
            _cleanup: None,
        };
        let value = Some(vec![None, Some(vec![None, Some(event)])]);
        Ok(Box::pin(stream::iter([SourceEvent::Event(Ok(value))])))
    }
    async fn subscribe_node<'a>(
        &'a self,
        _: schema::objects::subscription::context::Node<'a, Self>,
        _: &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, schema::interfaces::HasChild<Self>>> {
        Ok(Box::pin(stream::iter([SourceEvent::Event(Ok(
            schema::interfaces::HasChild::Event(Event {
                id: 1,
                label: "interface".into(),
                _cleanup: None,
            }),
        ))])))
    }
    async fn subscribe_query<'a>(
        &'a self,
        _: schema::objects::subscription::context::Query<'a, Self>,
        _: &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, ()>> {
        Ok(Box::pin(stream::iter([SourceEvent::Event(Ok(()))])))
    }

    async fn subscribe_notices<'a>(
        &'a self,
        _: schema::objects::subscription::context::Notices<'a, Self>,
        _: &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, Vec<schema::unions::Notice<Self>>>> {
        Ok(Box::pin(
            stream::iter([SourceEvent::Event(Ok(vec![
                schema::unions::Notice::Event(Event {
                    id: 1,
                    label: "notice".into(),
                    _cleanup: Some(cleanup(Arc::clone(&self.model_drops))),
                }),
                schema::unions::Notice::OtherEvent(OtherEvent("other".into())),
            ]))])
            .inspect(|_| {
                self.source_polls.fetch_add(1, Ordering::SeqCst);
            }),
        ))
    }
    async fn subscribe_invariant<'a>(
        &'a self,
        _: schema::objects::subscription::context::Invariant<'a, Self>,
        _: &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, Option<Vec<Option<InvariantValue<'a>>>>>>
    {
        let value = InvariantValue {
            value: Cow::Borrowed(&self.borrowed),
            _invariant: PhantomData,
        };
        Ok(Box::pin(stream::iter([SourceEvent::Event(Ok(Some(
            vec![Some(value), None],
        )))])))
    }
    async fn subscribe_events<'a>(
        &'a self,
        cx: schema::objects::subscription::context::Events<'a, Self>,
        setup_loaders: &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, Event>> {
        self.setups.fetch_add(1, Ordering::SeqCst);
        if cx.args.id < 0 {
            return Err(ResolverError::new("Cannot subscribe", "setup_failed"));
        }
        let _initial = setup_loaders.load(cx.args.id).await?;
        let mut events = vec![
            SourceEvent::Event(Ok(Event {
                id: cx.args.id,
                label: "first".into(),
                _cleanup: Some(cleanup(Arc::clone(&self.model_drops))),
            })),
            SourceEvent::Event(Err(ResolverError::new(
                "Source item failed",
                "event_failed",
            ))),
        ];
        if self.terminal {
            events.push(SourceEvent::Failed(ResolverError::new(
                "Backend disconnected",
                "source_failed",
            )));
        }
        events.push(SourceEvent::Event(Ok(Event {
            id: cx.args.id,
            label: "last".into(),
            _cleanup: Some(cleanup(Arc::clone(&self.model_drops))),
        })));
        let cleanup = cleanup(Arc::clone(&self.source_drops));
        Ok(Box::pin(stream::unfold(
            (events.into_iter(), cleanup),
            move |(mut events, cleanup)| async move {
                self.source_polls.fetch_add(1, Ordering::SeqCst);
                events.next().map(|event| (event, (events, cleanup)))
            },
        )))
    }
    async fn subscribe_optional<'a>(
        &'a self,
        _: schema::objects::subscription::context::Optional<'a, Self>,
        _: &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, Option<Event>>> {
        Ok(Box::pin(
            stream::iter(
                [
                    Some(Event {
                        id: 0,
                        label: "optional".into(),
                        _cleanup: None,
                    }),
                    None,
                ]
                .map(Ok),
            )
            .map(SourceEvent::Event),
        ))
    }
    async fn subscribe_ticks<'a>(
        &'a self,
        _: schema::objects::subscription::context::Ticks<'a, Self>,
        _: &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, Cow<'a, str>>> {
        Ok(Box::pin(
            stream::iter([Ok(Cow::Borrowed(self.borrowed.as_str()))]).map(SourceEvent::Event),
        ))
    }
    async fn subscribe_matrix<'a>(
        &'a self,
        _: schema::objects::subscription::context::Matrix<'a, Self>,
        _: &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, Vec<Event>>> {
        Ok(Box::pin(
            stream::iter([Ok(vec![Event {
                id: 1,
                label: "list item".into(),
                _cleanup: None,
            }])])
            .map(SourceEvent::Event),
        ))
    }
}
impl schema::objects::event::Resolvers for Api {
    async fn resolve_child<'a>(
        &'a self,
        cx: schema::objects::event::context::Child<'a, Self>,
    ) -> gqlift::Result<Option<Event>> {
        Ok(Some(Event {
            id: cx.parent.id,
            label: format!("{} child", cx.parent.label),
            _cleanup: Some(cleanup(Arc::clone(&self.model_drops))),
        }))
    }

    async fn resolve_label<'a>(
        &'a self,
        cx: schema::objects::event::context::Label<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(if cx.args.prefix == Some("") {
            Cow::Borrowed(&cx.parent.label)
        } else {
            Cow::Owned(format!(
                "{}{}",
                cx.args.prefix.unwrap_or(""),
                cx.parent.label
            ))
        })
    }
    async fn resolve_fresh<'a>(
        &'a self,
        cx: schema::objects::event::context::Fresh<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        let loaded = cx.loaders.load(cx.parent.id).await?;
        Ok(Cow::Owned((*loaded).clone()))
    }
    async fn resolve_fail<'a>(
        &'a self,
        cx: schema::objects::event::context::Fail<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        let gate = cx.request.gate.lock().unwrap().take();
        if let Some(gate) = gate {
            let _guard = std::mem::DropGuard::new(cx.request, |request| {
                request.cancelled.fetch_add(1, Ordering::SeqCst);
            });
            let _ = gate.await;
        }
        Err(ResolverError::new("Child failed", "child_failed"))
    }
}
impl schema::objects::other_event::Resolvers for Api {
    async fn resolve_text<'a>(
        &'a self,
        cx: schema::objects::other_event::context::Text<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Borrowed(&cx.parent.0))
    }
}

async fn next_event<T>(source: &mut gqlift::subscription::Source<'_, T>) -> gqlift::Result<T> {
    match source.next().await.expect("an event is available") {
        SourceEvent::Event(event) => event,
        SourceEvent::Failed(error) => panic!("unexpected terminal source failure: {error}"),
    }
}

fn json<'a>(
    response: gqlift::Response<impl gqlift::execution::Completed<'a>>,
) -> serde_json::Value {
    let mut bytes = Vec::new();
    response.encode_into(&mut bytes).unwrap();
    drop(response);
    serde_json::from_slice(&bytes).unwrap()
}

#[path = "subscriptions/execution.rs"]
mod execution;

#[path = "subscriptions/runner.rs"]
mod runner;

#[path = "subscriptions/dynamic.rs"]
mod dynamic;

#[path = "subscriptions/timeouts.rs"]
mod timeouts;

#[path = "subscriptions/lifecycle_fuzz.rs"]
mod lifecycle_fuzz;

#[path = "support/response.rs"]
mod response;
