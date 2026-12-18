# Try People subscriptions

Start the [People HTTP server](http.md#start-the-server) and keep it running.
Run the client commands below from the repository root unless a step says
otherwise.

## Source and event lifecycle

Run the in-process registered subscription demo:

```sh
cargo run -p gqlift-example-people -- subscribe
```

It opens `PersonChanged`, renames Ada twice, and prints a GraphQL response after
each write. The source publishes record IDs scoped to the subscribing tenant;
the selected `person` resolves through fresh loaders for each event. These are
change notifications: queued events read the current record when processed,
rather than preserving a snapshot of every intermediate write.

The generated runner owns source polling, event execution, and response encoding:

```rust,ignore
let inputs = person_changed::decode(&variables)?;
let mut subscription = {
    let setup_loaders = Loader::new(api.directory.clone());
    person_changed::run(&api, &request, &inputs, &setup_loaders, || async {
        Ok((
            Request { tenant: request.tenant },
            Loader::new(api.directory.clone()),
        ))
    }).await?
};
while let Some(response) = subscription.next().await? {
    // response.body owns the complete JSON bytes; response.status records field errors.
}
```

The runner borrows inputs, the API, and subscription request state. Keep them
alive until you drop it. The event factory returns owned resources and fresh
loaders, and can refresh authorization asynchronously.

Event execution encodes before releasing those resources and reuses storage
capacity. Returned bytes remain independent of later events.

`next()` needs no stream extension trait. Cancellation has specific behavior:

- Dropping a `next` future releases attempt-local resources but retains a
  received event.
- The next call retries that event with fresh resources before polling again.
- Resolver and context-factory side effects can run more than once, so they
  must tolerate retries.
- A response or terminal failure releases the event. Dropping the runner
  unregisters the source, even before the first call.

Source resolvers use generated `subscribe_<field>` methods. Their context exposes
arguments and subscription-lived request state; a separate `setup_loaders`
parameter supports batched setup reads. The setup driver serves those loaders
until the resolver returns. The returned source's lifetime is independent of
setup loaders, so it cannot borrow them. The People resolver registers its listener
before awaiting a tenant-scoped record lookup, so writes during the lookup are
queued. Setup failure or cancellation unregisters the listener through its drop
guard. Setup loaders are dropped before the first event in the demo. Source polling uses ordinary
application services directly, without a persistent loader driver.

Events execute one at a time in source order; the runner does not prefetch. A slow
event delays later events on that subscription. Caller polling controls progress;
the application's source queue controls how many notifications can wait.

The [multiplexing harness](examples/multiplexed.rs) exercises connection ownership:

```sh
cargo run -p gqlift-example-people --example multiplexed
```

It uses channels for decoded socket messages and a bounded writer queue. Each
operation is a boxed `Send + 'static` future owning its variables JSON, request,
and bound inputs. The connection keeps these futures in `FuturesUnordered` and
keeps cancellation handles keyed by operation ID. Cancelling one ID drops its
runner while other operations continue. Generation tokens prevent completion of
an old cancelled operation from removing a newly reused ID. Per-operation sends
wait for output capacity before requesting another event. Connection shutdown
drops all operation futures. This is an in-process ownership harness; WebSocket
framing, protocol initialization, and network I/O remain separate integration work.

Sources return `gqlift::subscription::SourceEvent` items:

- `Event(Ok(value))` executes the event normally.
- `Event(Err(error))` encodes a GraphQL field error; later events may still run.
- `Failed(error)` reports a terminal source failure without encoding an event.
- Stream completion (`None`) ends the subscription normally.

Setup errors return `subscription::Error::Input` or `Source`. Runner `next`
returns `Error::Stream`, `Context`, or `Encoding` on terminal failure, releases
its source immediately, and returns `Ok(None)` on subsequent calls. Each example
listener has a bounded queue. An overflowing listener drains queued notifications
and then reports `subscription_lagged` as a terminal source failure. Applications
choose their own queue and overflow policy. The library starts no background task.

The low-level `subscribe` and `execute_event` entry points remain available for
applications managing resources and encoding themselves. `subscribe` takes setup
loaders after the bound inputs (when present). Its source requires
`futures::StreamExt` for `next`; low-level callers must stop on `Failed` and pass
only the result inside `Event` to `execute_event`.

The JSON POST endpoint rejects subscriptions at selection, before variable
coercion, with `subscription_requires_stream`. Invalid envelope parameter shapes
are rejected first. The separate SSE endpoint serves registered subscriptions and
arbitrary runtime subscription documents when an interpreter and
`.runtime_subscriptions(true)` are configured, as in this example.
Runtime selections can use aliases, fragments, and conditional descendants.
SSE uses `RouteOptions::limits` for single-result queries/mutations and each
subscription event and retry. Use `GraphqlSseRequest::with_limits` to override
those limits for one request.

## Subscriptions over HTTP

Start the server as above, then keep this request open in one terminal:

```sh
curl -N http://127.0.0.1:3000/graphql/stream \
  -H 'Content-Type: application/json' \
  -H 'Accept: text/event-stream' \
  --data '{"documentId":"sha256:cb8853adb992813a48158d446b819f1e1e9b484e4d8d4bbb836d56856135257d","variables":{"id":"1"}}'
```

Rename the person from a second terminal:

```sh
curl http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  --data '{"documentId":"sha256:22026ce012faf9f0e52209aa5f891dbc43a05fb8758865dfe2c79b01926c9229","variables":{"id":"1","name":"Augusta"}}'
```

The streaming terminal receives a `next` event containing a GraphQL JSON response.
Each event loads the latest record with fresh loader caches. Notifications identify
records; they do not retain historical snapshots. Closing curl unregisters the
listener. A slow listener drains its bounded queue, receives `subscription_lagged`,
and completes. The example sends comment heartbeats every 15 seconds and signals
active streams to complete on Ctrl-C.

For a JavaScript client, use `graphql-sse` with `singleConnection: false` and point
it at `/graphql/stream`. Send the registered subscription document from
`operations.graphql` with `operationName: "PersonChanged"` and variables. Ordinary
query documents and arbitrary subscription selections are accepted too; the
example explicitly enables runtime subscriptions on its resolver.
The curl examples use the IDs exported in `documents.json`.

This route uses GraphQL-over-SSE distinct-connections POST mode. For browser
clients with several subscriptions, use a streaming-capable HTTP/2 or HTTP/3
proxy and configure its buffering and idle timeouts.

The shared route options apply the 10-second timeout to subscription setup and
each event's execution. They don't limit idle waits or the total stream
lifetime. Reconnecting creates a fresh subscription without replay. See the
[transport reference](../../docs/reference/http.md#subscription-streams-sse).

## GraphQL over WebSockets

With the People server running, `/graphql/ws` accepts the
`graphql-transport-ws` protocol. Queries, mutations, and subscriptions share a
connection. With Node.js 22 or later, run the JavaScript client from the
repository root:

```sh
cd examples/people/websocket-client
npm install
npm test
```

The script opens a subscription, reads person `1`, renames them, checks the
subscription event, and disconnects. It prints all three results, followed by:

```text
graphql-ws query, mutation, and subscription passed on one socket.
```

Set `GQLIFT_WS_URL` to use another address. Like the HTTP example, this changes the
in-memory demo directory; restart the server to reset it.

The handler uses the trusted HTTP tenant extension or the fixed demo identity.
Connection parameters are not credentials in this demo. Production applications
must validate origins and authenticate their own HTTP handshake and
initialization parameters. Each event gets a fresh loader cache. Ctrl-C signals
connections to cancel work and close. See the
[WebSocket guide](../../docs/how-to/serve-websockets.md) for
integration and connection limits.

