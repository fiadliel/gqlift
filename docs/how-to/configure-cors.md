# Allow a web app to call your API with CORS

If your web app and API use different ports, the browser treats them as
different origins. Configure cross-origin resource sharing (CORS) on your
Axum router so the browser can read the API's responses.

Start with the `people-api` project from the
[Axum quickstart](../tutorials/http-quickstart.md). This guide allows a web
app at `http://localhost:5173` to send JSON queries to
`http://127.0.0.1:3000/graphql`. You can check the setup with `curl` before
starting your web app.

## 1. Allow your web app's origin

In `people-api/Cargo.toml`, add this line under `[dependencies]`.

<!-- snippet: cors-dependency -->
```toml
tower-http = { version = "0.6", features = ["cors"] }
```

In `src/main.rs`, add this function above `main`.

<!-- snippet: cors-layer -->
```rust
fn cors() -> tower_http::cors::CorsLayer {
    use axum::http::{HeaderValue, Method, header::CONTENT_TYPE};
    use tower_http::cors::CorsLayer;

    CorsLayer::new()
        .allow_origin([HeaderValue::from_static("http://localhost:5173")])
        .allow_methods([Method::POST])
        .allow_headers([CONTENT_TYPE])
}
```

Use the origin of the page that sends the request. Include the scheme, host,
and port, with no path or trailing slash. For example, `http://127.0.0.1:5173`
and `http://localhost:5173` are different origins.

In `main`, replace `let router = app()?;` with this line.

<!-- snippet: cors-router -->
```rust
let router = app()?.layer(cors());
```

If you use authentication middleware, add the CORS layer last so it runs
first. It can then answer the browser's `OPTIONS` request before authentication
and add CORS headers to error responses.

## 2. Check the browser's preflight request

From `people-api`, start the server and leave it running.

```sh
cargo run
```

Before sending a cross-origin JSON request, the browser asks whether it can
use `POST` and set `Content-Type`. This check is called a preflight. In a
second terminal, send the same check.

<!-- snippet: cors-preflight -->
```sh
curl -i -X OPTIONS http://127.0.0.1:3000/graphql \
  -H 'Origin: http://localhost:5173' \
  -H 'Access-Control-Request-Method: POST' \
  -H 'Access-Control-Request-Headers: content-type'
```

Look for these headers in the response. Header names are case-insensitive.

```http
access-control-allow-origin: http://localhost:5173
access-control-allow-methods: POST
access-control-allow-headers: content-type
```

Repeat the check with `Origin: http://localhost:5174`. The response can still
have status `200`, but it should omit `Access-Control-Allow-Origin`. The
browser then blocks the JSON request. `curl` shows the headers without
enforcing the browser's decision.

## 3. Check the GraphQL response

In the second terminal, send a query from the allowed origin.

<!-- snippet: cors-query -->
```sh
curl -i http://127.0.0.1:3000/graphql \
  -H 'Origin: http://localhost:5173' \
  -H 'Content-Type: application/json' \
  --data '{"query":"{ people { name } }"}'
```

Check that `Access-Control-Allow-Origin` matches `http://localhost:5173` and
the response body contains both names.

```json
{"data":{"people":[{"name":"Ada"},{"name":"Grace"}]}}
```

Press **Ctrl+C** in the server terminal to stop it.

## Adapt the policy to your client

CORS controls which responses browser scripts can read. Keep checking
permissions on the server. If you use cookies, protect requests that change
data against [cross-site request forgery (CSRF)](https://cheatsheetseries.owasp.org/cheatsheets/Cross-Site_Request_Forgery_Prevention_Cheat_Sheet.html).

| If your client uses | What to change |
| --- | --- |
| Bearer tokens | Import `AUTHORIZATION` from `axum::http::header` and use `.allow_headers([CONTENT_TYPE, AUTHORIZATION])`. |
| Cookies | Keep the explicit origin list, add `.allow_credentials(true)`, and set `credentials: "include"` in the browser's `fetch` options. |
| REST | Allow the HTTP methods your client uses. To read `ETag` and `Location` in JavaScript, import `ETAG` and `LOCATION` from `axum::http::header` and add `.expose_headers([ETAG, LOCATION])`. |
| GraphQL over SSE | Apply the layer to the [SSE route](serve-subscriptions.md#3-mount-the-sse-handler) for JSON requests sent with `fetch`. |
| WebSockets | [Check the origin before upgrading](serve-websockets.md#3-connect-authentication-and-request-resources). CORS doesn't check WebSocket handshakes. |
| MCP | Allow the [protocol headers](../reference/mcp.md#required-headers-and-_meta) your client sends. Also configure [MCP origin and host checks](../reference/mcp.md#origin-and-host-protection). By default, the MCP handler rejects requests with an `Origin` header. |

For more options, see the [`CorsLayer` reference](https://docs.rs/tower-http/0.6/tower_http/cors/struct.CorsLayer.html).
