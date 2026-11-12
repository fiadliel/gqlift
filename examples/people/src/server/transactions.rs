//! Application-owned transactions around a complete fixed operation.
//!
//! This in-memory fixture stages a private copy and rejects commit if another
//! request changed the shared records. A database application would put its
//! transaction connection in context and use its database's commit/rollback.

use std::sync::{Arc, Mutex};

use axum::{Extension, extract::State};
use gqlift::{ResolverContext, ResolverError};
use gqlift_axum::{
    EndpointError, EndpointErrorKind, EndpointErrorPolicyExt, EndpointRequest, EndpointResponse,
    RouteOptions,
};
use gqlift_loader::Loader;
use gqlift_openapi::Endpoint;
use snafu::{Snafu, ensure};

use super::{Application, Tenant};
use crate::{Directory, Person, Request, schema::operations::rename_and_set_status};

struct Transaction {
    shared: Directory,
    original: Vec<Person>,
    staged: Directory,
}

#[derive(Debug, Snafu)]
#[snafu(display("directory_changed"))]
struct DirectoryChanged;

impl From<DirectoryChanged> for ResolverError {
    fn from(source: DirectoryChanged) -> Self {
        Self::builder()
            .code("directory_changed")
            .message("The directory changed during the transaction.")
            .source(source)
            .build()
    }
}

impl Transaction {
    fn begin(shared: &Directory) -> Self {
        let original = shared.0.lock().unwrap().clone();
        Self {
            shared: shared.clone(),
            staged: Directory(Arc::new(Mutex::new(original.clone())), Arc::default()),
            original,
        }
    }

    fn context(&self, tenant: &'static str) -> ResolverContext<Request, Loader<Directory>> {
        ResolverContext::new(Request { tenant }, Loader::new(self.staged.clone()))
    }

    fn commit(self) -> Result<(), DirectoryChanged> {
        let mut shared = self.shared.0.lock().unwrap();
        ensure!(*shared == self.original, DirectoryChangedSnafu);
        let staged = self.staged.0.lock().unwrap();
        let changed: Vec<_> = staged
            .iter()
            .filter(|person| !self.original.contains(person))
            .map(|person| (person.tenant, person.id.clone()))
            .collect();
        shared.clone_from(&staged);
        drop(staged);
        drop(shared);
        for (tenant, id) in changed {
            self.shared.publish(tenant, &id);
        }
        Ok(())
    }
}

pub(super) async fn rename_and_set_status(
    State(app): State<Application>,
    Extension(endpoint): Extension<Arc<Endpoint<rename_and_set_status::Op>>>,
    Extension(options): Extension<RouteOptions>,
    request: EndpointRequest,
) -> Result<EndpointResponse, EndpointError> {
    let transaction = Transaction::begin(&app.api.directory);
    let context = transaction.context(Tenant::from_parts(request.parts()).0);
    // execute() completes every selected field and encodes the success body.
    // On any failure (or cancellation), dropping the staged state rolls back.
    let response = request
        .execute(&endpoint, app.api.as_ref(), &context)
        .await?;
    // Release request loaders before finalizing their backend transaction.
    drop(context);
    transaction.commit().map_err(|source| {
        options
            .endpoint_errors
            .error(EndpointErrorKind::Application {
                source: source.into(),
            })
    })?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use std::{assert_matches, error::Error};

    use axum::{
        Router,
        body::Body,
        http::{Request as HttpRequest, StatusCode, header},
    };
    use futures::poll;
    use gqlift_axum::{EndpointHandler, EndpointRouter};
    use gqlift_openapi::Document;
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;

    const PATH: &str = "/people/1/rename-and-set-status";

    async fn post(router: &Router, status_id: &str) -> (StatusCode, axum::http::HeaderMap, Value) {
        let request = HttpRequest::post(PATH)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"name":"Augusta","statusId":status_id,"status":"ARCHIVED"}).to_string(),
            ))
            .unwrap();
        let (parts, body) = router.clone().oneshot(request).await.unwrap().into_parts();
        let body = body.collect().await.unwrap().to_bytes();
        (
            parts.status,
            parts.headers,
            serde_json::from_slice(&body).unwrap(),
        )
    }

    fn person(directory: &Directory, id: &str) -> Person {
        directory
            .0
            .lock()
            .unwrap()
            .iter()
            .find(|person| person.id == id)
            .unwrap()
            .clone()
    }

    #[tokio::test]
    async fn compound_transaction_commits_both_roots_and_refreshes_the_loader() {
        let app = Application::new().unwrap();
        let directory = app.api.directory.clone();
        let (status, headers, body) = post(&app.router().unwrap(), "1").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            body,
            json!({
                "renamed":{"id":"1","name":"Augusta","status":"ACTIVE"},
                "updated":{"id":"1","name":"Augusta","status":"ARCHIVED"},
            })
        );
        let committed = person(&directory, "1");
        assert_eq!(committed.name, "Augusta");
        assert_eq!(committed.status, "ARCHIVED");
    }

    #[tokio::test]
    async fn compound_transaction_rolls_back_a_later_failure_including_outside_a_projection() {
        for projected in [false, true] {
            let app = Application::new().unwrap();
            let directory = app.api.directory.clone();
            let mut endpoints = EndpointRouter::builder()
                .document(Document::new("Transactions", "1"))
                .options(app.options.clone())
                .build()
                .unwrap();
            let mut endpoint = rename_and_set_status::endpoints::transactional().unwrap();
            if projected {
                endpoint = endpoint.project("renamed").unwrap();
            }
            endpoints
                .route(endpoint, rename_and_set_status)
                .call()
                .unwrap();
            let router = endpoints.into_router().unwrap().with_state(app);
            // Person 3 belongs to another tenant. The first root succeeds;
            // the second root fails after the staged rename.
            let (status, headers, body) = post(&router, "3").await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(headers[header::CONTENT_TYPE], "application/problem+json");
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
            assert_eq!(
                body["type"],
                "https://example.com/problems/person-not-found"
            );
            assert_eq!(body["errors"][0]["path"], json!(["updated"]));
            assert_eq!(body["errors"][0]["code"], "missing_record");
            assert!(body.get("renamed").is_none());
            assert_eq!(person(&directory, "1").name, "Ada");
            assert_eq!(person(&directory, "3").status, "ACTIVE");
        }
    }

    #[tokio::test]
    async fn compound_failure_without_a_transaction_retains_the_earlier_write() {
        let app = Application::new().unwrap();
        let directory = app.api.directory.clone();
        let mut routes = EndpointRouter::builder()
            .document(Document::new("Without transactions", "1"))
            .options(app.options.clone())
            .build()
            .unwrap();
        let handler = EndpointHandler::new(
            |app: &Application| app.api.as_ref(),
            |app: &Application, parts: &axum::http::request::Parts| {
                Ok::<_, std::convert::Infallible>(app.context(parts))
            },
        );
        routes
            .route_with(
                rename_and_set_status::endpoints::transactional().unwrap(),
                &handler,
            )
            .call()
            .unwrap();
        let (status, _, body) = post(&routes.into_router().unwrap().with_state(app), "3").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["errors"][0]["path"], json!(["updated"]));
        assert_eq!(person(&directory, "1").name, "Augusta");
    }

    #[tokio::test]
    async fn compound_transaction_drop_after_encoding_discards_staged_writes() {
        let app = Application::new().unwrap();
        let transaction = Transaction::begin(&app.api.directory);
        let context = transaction.context("demo");
        let endpoint = rename_and_set_status::endpoints::transactional().unwrap();
        let body = json!({"name":"Uncommitted","statusId":"1","status":"ARCHIVED"});
        let output = endpoint
            .run(app.api.as_ref(), &context)
            .path(&[("id", "1")])
            .body(&body)
            .call()
            .await
            .unwrap();
        let encoded: Value = serde_json::from_slice(&output.body).unwrap();
        assert_eq!(encoded["updated"]["name"], "Uncommitted");
        assert_eq!(person(&app.api.directory, "1").name, "Ada");
        drop(context);
        drop(transaction);
        assert_eq!(person(&app.api.directory, "1").name, "Ada");
    }

    #[tokio::test]
    async fn compound_transaction_conflict_preserves_the_concurrent_write_and_typed_cause() {
        let app = Application::new().unwrap();
        let transaction = Transaction::begin(&app.api.directory);
        transaction.staged.rename("demo", "1", "Staged").unwrap();
        app.api.directory.rename("demo", "2", "Concurrent").unwrap();
        let result = transaction.commit();
        assert_matches!(&result, Err(DirectoryChanged));
        let error = app
            .options
            .endpoint_errors
            .error(EndpointErrorKind::Application {
                source: result.unwrap_err().into(),
            });
        assert_matches!(error.kind(), EndpointErrorKind::Application { source }
            if source.source().unwrap().is::<DirectoryChanged>());
        assert_eq!(error.status(), StatusCode::CONFLICT);
        assert_eq!(person(&app.api.directory, "1").name, "Ada");
        assert_eq!(person(&app.api.directory, "2").name, "Concurrent");
    }

    #[tokio::test]
    async fn compound_transaction_publishes_only_committed_changes() {
        use crate::schema::operations::person_changed;

        let app = Application::new().unwrap();
        let variables = json!({"id":"1"});
        let inputs = person_changed::decode(&variables).unwrap();
        let request = Request { tenant: "demo" };
        let setup_loaders = Loader::new(app.api.directory.clone());
        let mut subscription =
            person_changed::run(app.api.as_ref(), &request, &inputs, &setup_loaders, || {
                std::future::ready(Ok((
                    Request { tenant: "demo" },
                    Loader::new(app.api.directory.clone()),
                )))
            })
            .await
            .unwrap();
        // Poll once to register the source before changing records.
        let mut next = Box::pin(subscription.next());
        assert!(poll!(next.as_mut()).is_pending());
        let router = app.clone().router().unwrap();
        assert_eq!(post(&router, "3").await.0, StatusCode::NOT_FOUND);
        assert!(poll!(next.as_mut()).is_pending());
        assert_eq!(post(&router, "1").await.0, StatusCode::OK);
        let response = next.await.unwrap().unwrap();
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(body["data"]["personChanged"]["person"]["name"], "Augusta");
        assert_eq!(
            body["data"]["personChanged"]["person"]["status"],
            "ARCHIVED"
        );
        assert!(poll!(std::pin::pin!(subscription.next())).is_pending());
    }
}
