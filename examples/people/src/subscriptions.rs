//! In-process subscriptions with bounded event queues and event-local loaders.

use std::{
    mem::DropGuard,
    sync::{Arc, Mutex},
};

use futures::{StreamExt, channel::mpsc, stream};
use gqlift::{ResolverError, subscription::SourceEvent};
use gqlift_loader::{Loaded, Loader};

use crate::{
    Api, Directory, Person, Request,
    schema::{
        self,
        objects::{person_change, subscription},
        operations::person_changed,
    },
};

/// An event identifies the record; its selected fields load a fresh snapshot.
pub struct PersonChange {
    id: String,
}

#[derive(Default)]
pub(super) struct Subscribers {
    next: u64,
    entries: Vec<Subscriber>,
}
#[cfg(all(test, feature = "server"))]
impl Subscribers {
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}
struct Subscriber {
    key: u64,
    tenant: &'static str,
    id: String,
    sender: mpsc::Sender<gqlift::Result<PersonChange>>,
    failure: Arc<Mutex<Option<ResolverError>>>,
}
impl Directory {
    pub(super) fn publish(&self, tenant: &str, id: &str) {
        self.1.lock().unwrap().entries.retain_mut(|subscriber| {
            if subscriber.tenant != tenant || subscriber.id != id {
                return true;
            }
            // A slow consumer drains queued events, then sees a terminal lag error.
            match subscriber
                .sender
                .try_send(Ok(PersonChange { id: id.to_owned() }))
            {
                Ok(()) => true,
                Err(error) => {
                    if error.is_full() {
                        *subscriber.failure.lock().unwrap() = Some(ResolverError::new(
                            "The subscription consumer could not keep up with changes.",
                            "subscription_lagged",
                        ));
                    }
                    false
                }
            }
        });
    }
}

impl schema::objects::Subscription for Api {
    async fn subscribe_person_changed<'a>(
        &'a self,
        cx: subscription::PersonChanged<'a, Self>,
        setup_loaders: &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, PersonChange>> {
        let (sender, receiver) = mpsc::channel(16);
        let failure = Arc::new(Mutex::new(None));
        let key = {
            let mut subscribers = self.directory.1.lock().unwrap();
            let key = subscribers.next;
            subscribers.next += 1;
            subscribers.entries.push(Subscriber {
                key,
                tenant: cx.request.tenant,
                id: cx.args.id.to_owned(),
                sender,
                failure: Arc::clone(&failure),
            });
            key
        };
        // Own cleanup before the stream's first poll, including for unused sources.
        let cleanup = DropGuard::new((self.directory.1.clone(), key), |(subscribers, key)| {
            subscribers
                .lock()
                .unwrap()
                .entries
                .retain(|subscriber| subscriber.key != key);
        });
        // Register before awaiting the tenant-scoped read, so concurrent writes
        // are queued. The guard unregisters on a failed or cancelled setup read.
        let _person = setup_loaders.load_ref(cx.args.id).await?;
        Ok(Box::pin(stream::unfold(
            (receiver, cleanup, failure),
            |(mut receiver, cleanup, failure)| async move {
                let event = if let Some(event) = receiver.next().await {
                    SourceEvent::Event(event)
                } else {
                    let error = failure.lock().unwrap().take()?;
                    SourceEvent::Failed(error)
                };
                Some((event, (receiver, cleanup, failure)))
            },
        )))
    }
}
impl schema::objects::PersonChange for Api {
    async fn resolve_person<'a>(
        &'a self,
        cx: person_change::Person<'a, Self>,
    ) -> gqlift::Result<Loaded<Person>> {
        Ok(cx.loaders.load_ref(&cx.parent.id).await?)
    }
}

/// Subscribe, apply two writes, and encode each change using fresh event loaders.
///
/// # Errors
/// Returns source setup, input, mutation, or response-encoding failures.
pub async fn subscription_demo() -> Result<Vec<Vec<u8>>, Box<dyn std::error::Error>> {
    let api = Api {
        directory: Directory::demo(),
    };
    let request = Request { tenant: "demo" };
    let variables = serde_json::json!({"id": "1"});
    let inputs = person_changed::decode(&variables)?;
    let mut subscription = {
        let setup_loaders = Loader::new(api.directory.clone());
        person_changed::run(&api, &request, &inputs, &setup_loaders, || async {
            Ok((
                Request {
                    tenant: request.tenant,
                },
                Loader::new(api.directory.clone()),
            ))
        })
        .await?
    };
    let mut responses = Vec::new();
    for name in ["Augusta", "Ada Lovelace"] {
        api.directory.rename(request.tenant, "1", name)?;
        let response = subscription
            .next()
            .await?
            .ok_or("The change source ended before the write notification.")?;
        responses.push(response.body);
    }
    Ok(responses)
}

#[cfg(test)]
mod tests {
    use futures::{FutureExt, executor::block_on};

    use super::*;

    #[test]
    fn each_event_loads_the_updated_record() {
        let responses = block_on(subscription_demo()).unwrap();
        let names = responses
            .iter()
            .map(|bytes| {
                let json: serde_json::Value = serde_json::from_slice(bytes).unwrap();
                json["data"]["personChanged"]["person"]["name"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect::<Vec<_>>();
        assert_eq!(names, ["Augusta", "Ada Lovelace"]);
    }

    #[test]
    fn source_filters_identity_and_unregisters_on_drop() {
        block_on(async {
            let api = Api {
                directory: Directory::demo(),
            };
            let request = Request { tenant: "demo" };
            let variables = serde_json::json!({"id": "1"});
            let inputs = person_changed::decode(&variables).unwrap();
            let mut source = person_changed::subscribe(
                &api,
                &request,
                &inputs,
                &Loader::new(api.directory.clone()),
            )
            .await
            .unwrap();
            api.directory.rename("other", "3", "Other tenant").unwrap();
            api.directory.rename("demo", "2", "Other person").unwrap();
            assert!(source.next().now_or_never().is_none());
            assert_eq!(api.directory.1.lock().unwrap().entries.len(), 1);
            drop(source);
            assert!(api.directory.1.lock().unwrap().entries.is_empty());
        });
    }

    #[test]
    fn setup_rejects_a_record_from_another_tenant() {
        block_on(async {
            let api = Api {
                directory: Directory::demo(),
            };
            let request = Request { tenant: "demo" };
            let variables = serde_json::json!({"id": "3"});
            let inputs = person_changed::decode(&variables).unwrap();
            std::assert_matches!(
                person_changed::subscribe(
                    &api,
                    &request,
                    &inputs,
                    &Loader::new(api.directory.clone())
                )
                .await
                .err(),
                Some(gqlift::subscription::Error::Source { .. })
            );
            assert!(api.directory.1.lock().unwrap().entries.is_empty());
        });
    }

    #[test]
    fn an_unpolled_source_unregisters_on_drop() {
        block_on(async {
            let api = Api {
                directory: Directory::demo(),
            };
            let request = Request { tenant: "demo" };
            let variables = serde_json::json!({"id": "1"});
            let inputs = person_changed::decode(&variables).unwrap();
            let source = person_changed::subscribe(
                &api,
                &request,
                &inputs,
                &Loader::new(api.directory.clone()),
            )
            .await
            .unwrap();
            assert_eq!(api.directory.1.lock().unwrap().entries.len(), 1);
            drop(source);
            assert_eq!(api.directory.1.lock().unwrap().entries.len(), 0);
        });
    }

    #[test]
    fn a_slow_listener_drains_its_bounded_queue_then_reports_terminal_lag() {
        block_on(async {
            let api = Api {
                directory: Directory::demo(),
            };
            let request = Request { tenant: "demo" };
            let variables = serde_json::json!({"id": "1"});
            let inputs = person_changed::decode(&variables).unwrap();
            let mut source = person_changed::subscribe(
                &api,
                &request,
                &inputs,
                &Loader::new(api.directory.clone()),
            )
            .await
            .unwrap();
            for _ in 0..32 {
                api.directory.rename("demo", "1", "Changed").unwrap();
            }
            assert!(api.directory.1.lock().unwrap().entries.is_empty());
            let mut received = 0;
            while let Some(event) = source.next().await {
                match event {
                    SourceEvent::Event(_) => received += 1,
                    SourceEvent::Failed(error) => {
                        assert_eq!(error.code(), Some("subscription_lagged"));
                        drop(source);
                        assert!(received > 0 && received < 32);
                        return;
                    }
                }
            }
            panic!("the overflowing source must report terminal lag");
        });
    }
}
