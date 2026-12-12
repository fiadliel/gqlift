//! Operation ownership for a multiplexed WebSocket adapter.
//!
//! Channels stand in for the socket's decoded read half and bounded write queue.
//! Each boxed operation future owns its JSON variables, request, and bound inputs.
//! The connection retains only operation IDs, generations, and cancellation handles.
//! A network adapter would handle WebSocket framing and protocol initialization.

use std::{collections::HashMap, sync::Arc};

use futures::{
    FutureExt, SinkExt, StreamExt,
    channel::mpsc,
    executor::block_on,
    future::{AbortHandle, Abortable, BoxFuture},
    poll, select,
    stream::FuturesUnordered,
};
use gqlift::ResolverContext;
use gqlift_example_people::{
    Api, Directory, Request,
    schema::operations::{person_changed, rename_person},
};
use gqlift_loader::Loader;

#[derive(Clone, Copy)]
enum Operation {
    PersonChanged,
    RenamePerson,
}
enum ClientMessage {
    Subscribe {
        id: String,
        operation: Operation,
        variables: serde_json::Value,
    },
    Complete {
        id: String,
    },
}
#[derive(Debug)]
enum ServerMessage {
    Next { id: String, body: Vec<u8> },
    Error { id: String, message: String },
    Complete { id: String },
}
struct Active {
    generation: u64,
    abort: AbortHandle,
}

async fn operation(
    api: Arc<Api>,
    id: &str,
    operation: Operation,
    variables: serde_json::Value,
    outgoing: &mut mpsc::Sender<ServerMessage>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let request = Request { tenant: "demo" };
    match operation {
        Operation::PersonChanged => {
            let inputs = person_changed::decode(&variables)?;
            let mut subscription = {
                let setup_loaders = Loader::new(api.directory.clone());
                person_changed::run(&*api, &request, &inputs, &setup_loaders, || async {
                    Ok((
                        Request {
                            tenant: request.tenant,
                        },
                        Loader::new(api.directory.clone()),
                    ))
                })
                .await?
            };
            while let Some(response) = subscription.next().await? {
                // Wait for output capacity before requesting another event.
                outgoing
                    .send(ServerMessage::Next {
                        id: id.to_owned(),
                        body: response.body,
                    })
                    .await?;
            }
        }
        Operation::RenamePerson => {
            let loaders = Loader::new(api.directory.clone());
            let mut body = Vec::new();
            rename_person::run_into(
                &*api,
                ResolverContext::borrowed(&request, &loaders),
                &variables,
                &mut body,
            )
            .await?;
            outgoing
                .send(ServerMessage::Next {
                    id: id.to_owned(),
                    body,
                })
                .await?;
        }
    }
    // Keep this the final await so task completion retires the ID before client reuse.
    outgoing
        .send(ServerMessage::Complete { id: id.to_owned() })
        .await?;
    Ok(())
}

async fn connection(
    api: Arc<Api>,
    mut incoming: mpsc::UnboundedReceiver<ClientMessage>,
    outgoing: mpsc::Sender<ServerMessage>,
) -> Result<(), &'static str> {
    let mut active = HashMap::<String, Active>::new();
    let mut tasks = FuturesUnordered::<BoxFuture<'static, (String, u64)>>::new();
    let mut generation = 0;
    loop {
        let message = if tasks.is_empty() {
            incoming.next().await
        } else {
            select! {
                message = incoming.next().fuse() => message,
                completed = tasks.next().fuse() => {
                    if let Some((id, generation)) = completed {
                        // An old cancelled operation must not remove a reused ID.
                        if active.get(&id).is_some_and(|entry| entry.generation == generation) {
                            active.remove(&id);
                        }
                    }
                    continue;
                }
            }
        };
        match message {
            None => return Ok(()), // Dropping the task set cancels every operation.
            Some(ClientMessage::Complete { id }) => {
                if let Some(entry) = active.remove(&id) {
                    entry.abort.abort();
                }
            }
            Some(ClientMessage::Subscribe {
                id,
                operation: selected,
                variables,
            }) => {
                if active.contains_key(&id) {
                    return Err("operation ID is already active");
                }
                generation += 1;
                let current = generation;
                let (abort, registration) = AbortHandle::new_pair();
                active.insert(
                    id.clone(),
                    Active {
                        generation: current,
                        abort,
                    },
                );
                let api = Arc::clone(&api);
                let mut outgoing = outgoing.clone();
                tasks.push(
                    async move {
                        let work = async {
                            if let Err(error) =
                                operation(api, &id, selected, variables, &mut outgoing).await
                            {
                                let _ = outgoing
                                    .send(ServerMessage::Error {
                                        id: id.clone(),
                                        message: error.to_string(),
                                    })
                                    .await;
                            }
                        };
                        let _ = Abortable::new(work, registration).await;
                        (id, current)
                    }
                    .boxed(),
                );
            }
        }
    }
}

fn subscribe(id: &str, person: &str) -> ClientMessage {
    ClientMessage::Subscribe {
        id: id.to_owned(),
        operation: Operation::PersonChanged,
        variables: serde_json::json!({"id": person}),
    }
}
fn rename(id: &str, person: &str, name: &str) -> ClientMessage {
    ClientMessage::Subscribe {
        id: id.to_owned(),
        operation: Operation::RenamePerson,
        variables: serde_json::json!({"id": person, "name": name}),
    }
}

fn main() {
    block_on(async {
        let api = Arc::new(Api {
            directory: Directory::demo(),
        });
        let (client, incoming) = mpsc::unbounded();
        let (outgoing, mut responses) = mpsc::channel(8);
        let mut server = Box::pin(connection(api, incoming, outgoing));
        client.unbounded_send(subscribe("ada", "1")).unwrap();
        client.unbounded_send(subscribe("grace", "2")).unwrap();
        assert!(poll!(server.as_mut()).is_pending());
        client
            .unbounded_send(rename("write", "1", "Augusta"))
            .unwrap();
        assert!(poll!(server.as_mut()).is_pending());
        while let Some(Some(response)) = responses.next().now_or_never() {
            match response {
                ServerMessage::Next { id, body } => {
                    println!("{id}: {}", String::from_utf8(body).unwrap());
                }
                ServerMessage::Complete { id } => println!("{id}: complete"),
                ServerMessage::Error { id, message } => panic!("{id}: {message}"),
            }
        }
        client
            .unbounded_send(ClientMessage::Complete { id: "ada".into() })
            .unwrap();
        client
            .unbounded_send(ClientMessage::Complete { id: "grace".into() })
            .unwrap();
        drop(client);
        server.await.unwrap();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_futures_own_inputs_and_cancel_independently_by_id() {
        block_on(async {
            let api = Arc::new(Api {
                directory: Directory::demo(),
            });
            let (client, incoming) = mpsc::unbounded();
            let (outgoing, mut responses) = mpsc::channel(8);
            let mut server = Box::pin(connection(api, incoming, outgoing));
            client.unbounded_send(subscribe("ada", "1")).unwrap();
            client.unbounded_send(subscribe("grace", "2")).unwrap();
            assert!(poll!(server.as_mut()).is_pending());
            // These later frames arrive after the source-owning futures are suspended.
            client
                .unbounded_send(ClientMessage::Complete { id: "ada".into() })
                .unwrap();
            assert!(poll!(server.as_mut()).is_pending());
            client
                .unbounded_send(rename("rename-ada", "1", "Augusta"))
                .unwrap();
            client
                .unbounded_send(rename("rename-grace", "2", "Grace Hopper"))
                .unwrap();
            assert!(poll!(server.as_mut()).is_pending());
            let mut grace = 0;
            let mut writes = 0;
            while let Some(Some(response)) = responses.next().now_or_never() {
                match response {
                    ServerMessage::Next { id, body } if id == "grace" => {
                        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
                        assert_eq!(
                            json["data"]["personChanged"]["person"]["name"],
                            "Grace Hopper"
                        );
                        grace += 1;
                    }
                    ServerMessage::Next { id, .. } => {
                        assert!(id.starts_with("rename-"));
                        writes += 1;
                    }
                    ServerMessage::Complete { .. } => {}
                    ServerMessage::Error { id, message } => panic!("{id}: {message}"),
                }
            }
            assert_eq!(grace, 1);
            assert_eq!(writes, 2);
            drop(client);
            server.await.unwrap();
            assert!(responses.next().await.is_none());
        });
    }

    #[test]
    fn cancelling_then_reusing_an_id_does_not_lose_the_new_cancellation_handle() {
        block_on(async {
            let api = Arc::new(Api {
                directory: Directory::demo(),
            });
            let (client, incoming) = mpsc::unbounded();
            let (outgoing, mut responses) = mpsc::channel(8);
            let mut server = Box::pin(connection(api, incoming, outgoing));
            client.unbounded_send(subscribe("same", "1")).unwrap();
            assert!(poll!(server.as_mut()).is_pending());
            client
                .unbounded_send(ClientMessage::Complete { id: "same".into() })
                .unwrap();
            client.unbounded_send(subscribe("same", "2")).unwrap();
            assert!(poll!(server.as_mut()).is_pending());
            client
                .unbounded_send(ClientMessage::Complete { id: "same".into() })
                .unwrap();
            assert!(poll!(server.as_mut()).is_pending());
            client
                .unbounded_send(rename("write", "2", "Changed"))
                .unwrap();
            assert!(poll!(server.as_mut()).is_pending());
            while let Some(Some(response)) = responses.next().now_or_never() {
                match response {
                    ServerMessage::Next { id, .. } | ServerMessage::Complete { id } => {
                        assert_eq!(id, "write")
                    }
                    ServerMessage::Error { id, message } => panic!("{id}: {message}"),
                }
            }
            drop(client);
            server.await.unwrap();
        });
    }
}
