//! Real PostgreSQL checks, isolated in a unique schema per test.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use diesel::{ExpressionMethods, QueryDsl};
use diesel_async::{
    AsyncConnection, AsyncPgConnection, SimpleAsyncConnection,
    pooled_connection::{AsyncDieselConnectionManager, ManagerConfig, bb8::Pool},
};
use serde_json::{Value, json};

use crate::{
    app::{self, Api, Request},
    db::{Database, tables},
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
#[derive(diesel::QueryableByName)]
struct BackendPid {
    #[diesel(sql_type = diesel::sql_types::Integer)]
    pid: i32,
}
#[derive(diesel::QueryableByName)]
struct TransactionState {
    #[diesel(sql_type = diesel::sql_types::Bool)]
    active: bool,
}
struct Fixture {
    api: Api,
    admin: AsyncPgConnection,
    namespace: String,
}
impl Fixture {
    async fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let url = std::env::var("GQLIFT_DIESEL_TEST_DATABASE_URL")
            .expect("Set GQLIFT_DIESEL_TEST_DATABASE_URL for PostgreSQL tests");
        let namespace = format!(
            "gqlift_test_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let mut admin = AsyncPgConnection::establish(&url).await.unwrap();
        admin
            .batch_execute(&format!("CREATE SCHEMA {namespace}"))
            .await
            .unwrap();
        let search_path = namespace.clone();
        let mut config = ManagerConfig::<AsyncPgConnection>::default();
        config.custom_setup = Box::new(move |url| {
            let url = url.to_owned();
            let search_path = search_path.clone();
            Box::pin(async move {
                let mut connection = AsyncPgConnection::establish(&url).await?;
                connection
                    .batch_execute(&format!(
                        "SET search_path TO {search_path}; SET application_name TO '{search_path}'"
                    ))
                    .await
                    .map_err(|e| diesel::ConnectionError::BadConnection(e.to_string()))?;
                Ok(connection)
            })
        });
        let manager =
            AsyncDieselConnectionManager::<AsyncPgConnection>::new_with_config(url, config);
        let pool = Pool::builder()
            .max_size(1)
            .connection_timeout(Duration::from_secs(3))
            .build(manager)
            .await
            .unwrap();
        let api = Api {
            database: Database {
                pool,
                queries: Arc::default(),
            },
        };
        api.database.setup().await.unwrap();
        Self {
            api,
            admin,
            namespace,
        }
    }
    async fn install_write_gate(&self) -> TestResult {
        let mut connection = self.api.database.pool.get().await?;
        connection.batch_execute("CREATE FUNCTION wait_before_team_write() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN PERFORM pg_advisory_xact_lock(hashtext(TG_TABLE_SCHEMA)::bigint); RETURN NEW; END $$;
            CREATE TRIGGER wait_before_team_write BEFORE UPDATE ON teams FOR EACH ROW EXECUTE FUNCTION wait_before_team_write();").await?;
        Ok(())
    }
    async fn hold_write_gate(&mut self) -> TestResult {
        self.admin
            .batch_execute(&format!(
                "SELECT pg_advisory_lock(hashtext('{}')::bigint)",
                self.namespace
            ))
            .await?;
        Ok(())
    }
    async fn release_write_gate(&mut self) -> TestResult {
        self.admin
            .batch_execute(&format!(
                "SELECT pg_advisory_unlock(hashtext('{}')::bigint)",
                self.namespace
            ))
            .await?;
        Ok(())
    }
    async fn waiting_backend(&mut self) -> TestResult<i32> {
        use diesel::OptionalExtension;
        use diesel_async::RunQueryDsl;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let waiting = diesel::sql_query("SELECT pid FROM pg_stat_activity WHERE application_name = $1 AND wait_event_type = 'Lock' AND wait_event = 'advisory'")
                    .bind::<diesel::sql_types::Text, _>(&self.namespace)
                    .get_result::<BackendPid>(&mut self.admin).await.optional()?;
                if let Some(backend) = waiting { return Ok(backend.pid); }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await?
    }
    async fn wait_transaction_closed(&mut self, pid: i32) -> TestResult {
        use diesel_async::RunQueryDsl;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let state = diesel::sql_query("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE pid = $1 AND xact_start IS NOT NULL) AS active")
                    .bind::<diesel::sql_types::Integer, _>(pid)
                    .get_result::<TransactionState>(&mut self.admin).await?;
                if !state.active { return Ok(()); }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await?
    }
    async fn close(mut self) {
        drop(self.api);
        self.admin
            .batch_execute(&format!("DROP SCHEMA {} CASCADE", self.namespace))
            .await
            .unwrap();
    }
    async fn query(&self, tenant: i32, email: bool, variables: &Value, dynamic: bool) -> Value {
        let request = Request {
            tenant_id: tenant,
            scopes: if email {
                vec!["people:email".into()]
            } else {
                vec![]
            },
        };
        self.run("People", request, variables, dynamic).await
    }
    async fn run(
        &self,
        operation: &str,
        request: Request,
        variables: &Value,
        dynamic: bool,
    ) -> Value {
        let body = tokio::time::timeout(
            Duration::from_secs(5),
            app::execute(&self.api, request, operation, variables, dynamic),
        )
        .await
        .expect("Execution must release connections and drive loaders")
        .unwrap();
        serde_json::from_slice(&body).unwrap()
    }
}

#[tokio::test]
#[ignore = "requires GQLIFT_DIESEL_TEST_DATABASE_URL"]
async fn registered_and_interpreted_pages_batch_teams_and_count_only_when_selected() -> TestResult {
    let fixture = Fixture::new().await;
    // Idempotent setup must not duplicate rows.
    fixture.api.database.setup().await?;
    let mut previous = None;
    for dynamic in [false, true] {
        let counts = &fixture.api.database.queries;
        let batches = counts.team_batches.load(Ordering::Relaxed);
        let count_queries = counts.counts.load(Ordering::Relaxed);
        let page = fixture.query(1, false, &json!({"first":4}), dynamic).await;
        assert!(page.get("errors").is_none(), "{page}");
        assert_eq!(counts.team_batches.load(Ordering::Relaxed) - batches, 1);
        assert_eq!(counts.counts.load(Ordering::Relaxed), count_queries);
        let edges = page["data"]["people"]["edges"].as_array().unwrap();
        assert_eq!(
            edges
                .iter()
                .map(|e| e["node"]["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["1", "2", "3", "10"]
        );
        assert_eq!(edges[0]["node"]["team"]["name"], "Research");
        assert_eq!(edges[1]["node"]["team"]["name"], "Research");
        assert_eq!(edges[3]["node"]["team"]["name"], "Flight");
        if let Some(expected) = &previous {
            assert_eq!(&page, expected);
        }
        previous = Some(page);
        let counted = fixture
            .query(
                1,
                false,
                &json!({"first":1,"withCount":true,"after":"person:v1:1:2"}),
                dynamic,
            )
            .await;
        assert_eq!(counted["data"]["people"]["totalCount"], 4);
        assert_eq!(counts.counts.load(Ordering::Relaxed) - count_queries, 1);
    }
    fixture.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires GQLIFT_DIESEL_TEST_DATABASE_URL"]
async fn request_context_scopes_both_database_reads_and_field_authorization() -> TestResult {
    let fixture = Fixture::new().await;
    for dynamic in [false, true] {
        let denied = fixture
            .query(1, false, &json!({"first":1,"withEmail":true}), dynamic)
            .await;
        assert_eq!(denied["errors"][0]["extensions"]["code"], "forbidden");
        assert_eq!(
            denied["errors"][0]["path"],
            json!(["people", "edges", 0, "node", "email"])
        );
        assert_eq!(
            denied["data"]["people"]["edges"][0]["node"]["email"],
            Value::Null
        );
        let allowed = fixture
            .query(1, true, &json!({"first":1,"withEmail":true}), dynamic)
            .await;
        assert!(allowed.get("errors").is_none());
        assert_eq!(
            allowed["data"]["people"]["edges"][0]["node"]["email"],
            "ada@example.test"
        );
        let other = fixture
            .query(
                2,
                true,
                &json!({"withEmail":true,"withCount":true}),
                dynamic,
            )
            .await;
        let edges = other["data"]["people"]["edges"].as_array().unwrap();
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0]["node"]["name"], "Other person");
        assert_eq!(edges[0]["node"]["team"]["name"], "Other team");
        assert_eq!(other["data"]["people"]["totalCount"], 1);
        let wrong_cursor = fixture
            .query(2, false, &json!({"after":"person:v1:1:2"}), dynamic)
            .await;
        assert_eq!(
            wrong_cursor["errors"][0]["extensions"]["code"],
            "invalid_cursor"
        );
    }
    fixture.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires GQLIFT_DIESEL_TEST_DATABASE_URL"]
async fn deleted_cursor_keys_zero_pages_and_invalid_inputs() -> TestResult {
    let fixture = Fixture::new().await;
    let first = fixture.query(1, false, &json!({}), false).await;
    let cursor = &first["data"]["people"]["pageInfo"]["endCursor"];
    {
        use diesel_async::RunQueryDsl;
        let mut connection = fixture.api.database.pool.get().await?;
        diesel::delete(
            tables::people::table
                .filter(tables::people::tenant_id.eq(1))
                .filter(tables::people::id.eq(2)),
        )
        .execute(&mut connection)
        .await?;
    }
    for dynamic in [false, true] {
        let next = fixture
            .query(1, false, &json!({"after":cursor}), dynamic)
            .await;
        let edges = next["data"]["people"]["edges"].as_array().unwrap();
        assert_eq!(
            edges
                .iter()
                .map(|e| e["node"]["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["3", "10"]
        );
        assert_eq!(next["data"]["people"]["pageInfo"]["hasNextPage"], false);
        let last = fixture
            .query(1, false, &json!({"after":"person:v1:1:10"}), dynamic)
            .await;
        assert_eq!(last["data"]["people"]["edges"], json!([]));
        assert_eq!(
            last["data"]["people"]["pageInfo"]["startCursor"],
            Value::Null
        );
        assert_eq!(last["data"]["people"]["pageInfo"]["endCursor"], Value::Null);
        let zero = fixture.query(1, false, &json!({"first":0}), dynamic).await;
        assert_eq!(zero["data"]["people"]["edges"], json!([]));
        assert_eq!(zero["data"]["people"]["pageInfo"]["hasNextPage"], true);
        for vars in [
            json!({"first":-1}),
            json!({"first":101}),
            json!({"after":"bad"}),
        ] {
            let bad = fixture.query(1, false, &vars, dynamic).await;
            assert_eq!(bad["data"], Value::Null);
            assert!(bad["errors"].is_array());
        }
    }
    fixture.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires GQLIFT_DIESEL_TEST_DATABASE_URL"]
async fn serial_mutations_refresh_teams_and_preserve_earlier_response_models() -> TestResult {
    let fixture = Fixture::new().await;
    let variables = json!({"id":"1","firstName":"First person","firstTeam":"First team",
        "secondName":"Second person","secondTeam":"Second team"});
    for dynamic in [false, true] {
        let batches = fixture
            .api
            .database
            .queries
            .team_batches
            .load(Ordering::Relaxed);
        let response = fixture
            .run(
                "RenameTwice",
                Request {
                    tenant_id: 1,
                    scopes: vec!["people:write".into()],
                },
                &variables,
                dynamic,
            )
            .await;
        assert!(response.get("errors").is_none(), "{response}");
        assert_eq!(
            response["data"],
            json!({
                "first":{"id":"1","name":"First person","team":{"id":"1","name":"First team"}},
                "second":{"id":"1","name":"Second person","team":{"id":"1","name":"Second team"}}
            })
        );
        assert_eq!(
            fixture
                .api
                .database
                .queries
                .team_batches
                .load(Ordering::Relaxed)
                - batches,
            2
        );
        // A new operation sees the committed final state, including shared relationships.
        let persisted = fixture.query(1, false, &json!({}), dynamic).await;
        assert_eq!(
            persisted["data"]["people"]["edges"][0]["node"]["name"],
            "Second person"
        );
        assert_eq!(
            persisted["data"]["people"]["edges"][1]["node"]["team"]["name"],
            "Second team"
        );
        let other = fixture.query(2, false, &json!({}), dynamic).await;
        assert_eq!(
            other["data"]["people"]["edges"][0]["node"]["name"],
            "Other person"
        );
        assert_eq!(
            other["data"]["people"]["edges"][0]["node"]["team"]["name"],
            "Other team"
        );
    }
    fixture.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires GQLIFT_DIESEL_TEST_DATABASE_URL"]
async fn second_write_failure_rolls_back_the_person_and_keeps_prior_root_committed() -> TestResult {
    let fixture = Fixture::new().await;
    {
        let mut connection = fixture.api.database.pool.get().await?;
        // Inject a database failure after the person UPDATE has succeeded.
        connection.batch_execute("CREATE FUNCTION reject_team_rename() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN IF NEW.name = 'Reject this team' THEN RAISE EXCEPTION 'injected team failure'; END IF;
            RETURN NEW; END $$;
            CREATE TRIGGER reject_team_rename BEFORE UPDATE ON teams FOR EACH ROW EXECUTE FUNCTION reject_team_rename();").await?;
    }
    for dynamic in [false, true] {
        let variables = json!({"id":"1","firstName":"Committed person","firstTeam":"Committed team",
            "secondName":"Rolled back person","secondTeam":"Reject this team"});
        let response = fixture
            .run(
                "RenameTwice",
                Request {
                    tenant_id: 1,
                    scopes: vec!["people:write".into()],
                },
                &variables,
                dynamic,
            )
            .await;
        assert_eq!(response["data"]["first"]["name"], "Committed person");
        assert_eq!(response["data"]["first"]["team"]["name"], "Committed team");
        assert_eq!(response["data"]["second"], Value::Null);
        assert_eq!(response["errors"][0]["path"], json!(["second"]));
        assert_eq!(
            response["errors"][0]["extensions"]["code"],
            "database_unavailable"
        );
        assert_eq!(response["errors"].as_array().unwrap().len(), 1);
        let persisted = fixture.query(1, false, &json!({"first":1}), dynamic).await;
        assert_eq!(
            persisted["data"]["people"]["edges"][0]["node"]["name"],
            "Committed person"
        );
        assert_eq!(
            persisted["data"]["people"]["edges"][0]["node"]["team"]["name"],
            "Committed team"
        );
    }
    fixture.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires GQLIFT_DIESEL_TEST_DATABASE_URL"]
async fn mutations_require_scope_and_never_update_a_different_tenants_rows() -> TestResult {
    let fixture = Fixture::new().await;
    for dynamic in [false, true] {
        let variables = json!({"id":"1","name":"Changed","teamName":"Changed team"});
        let denied = fixture
            .run(
                "RenamePersonAndTeam",
                Request {
                    tenant_id: 1,
                    scopes: vec![],
                },
                &variables,
                dynamic,
            )
            .await;
        assert_eq!(denied["errors"][0]["extensions"]["code"], "forbidden");
        let unchanged = fixture.query(1, false, &json!({"first":1}), dynamic).await;
        assert_eq!(
            unchanged["data"]["people"]["edges"][0]["node"]["name"],
            "Ada"
        );
        assert_eq!(
            unchanged["data"]["people"]["edges"][0]["node"]["team"]["name"],
            "Research"
        );
        let missing = fixture
            .run(
                "RenamePersonAndTeam",
                Request {
                    tenant_id: 2,
                    scopes: vec!["people:write".into()],
                },
                &json!({"id":"10","name":"Changed","teamName":"Changed team"}),
                dynamic,
            )
            .await;
        assert_eq!(missing["errors"][0]["extensions"]["code"], "not_found");
        let invalid = fixture
            .run(
                "RenamePersonAndTeam",
                Request {
                    tenant_id: 1,
                    scopes: vec!["people:write".into()],
                },
                &json!({"id":"garbage","name":"Changed","teamName":"Changed team"}),
                dynamic,
            )
            .await;
        assert_eq!(invalid["errors"][0]["extensions"]["code"], "invalid_id");
        let other = fixture
            .query(1, false, &json!({"after":"person:v1:1:3"}), dynamic)
            .await;
        assert_eq!(
            other["data"]["people"]["edges"][0]["node"]["name"],
            "Katherine"
        );
    }
    fixture.close().await;
    Ok(())
}

#[tokio::test]
#[ignore = "requires GQLIFT_DIESEL_TEST_DATABASE_URL"]
async fn cancelling_between_writes_rolls_back_and_recovers_the_single_connection_pool() -> TestResult
{
    let mut fixture = Fixture::new().await;
    fixture.install_write_gate().await?;
    for dynamic in [false, true] {
        fixture.hold_write_gate().await?;
        let api = Api {
            database: fixture.api.database.clone(),
        };
        let operation = tokio::spawn(async move {
            app::execute(
                &api,
                Request {
                    tenant_id: 1,
                    scopes: vec!["people:write".into()],
                },
                "RenamePersonAndTeam",
                &json!({"id":"1","name":"Cancelled person","teamName":"Cancelled team"}),
                dynamic,
            )
            .await
        });
        // The first write has succeeded; the second is waiting in its trigger.
        let pid = fixture.waiting_backend().await?;
        operation.abort();
        assert!(operation.await.unwrap_err().is_cancelled());
        fixture.release_write_gate().await?;
        fixture.wait_transaction_closed(pid).await?;
        let page = fixture.query(1, false, &json!({"first":1}), dynamic).await;
        assert!(page.get("errors").is_none(), "{page}");
        assert_eq!(page["data"]["people"]["edges"][0]["node"]["name"], "Ada");
        assert_eq!(
            page["data"]["people"]["edges"][0]["node"]["team"]["name"],
            "Research"
        );
        // A fresh write also succeeds through the same one-slot pool.
        let recovered = fixture
            .run(
                "RenamePersonAndTeam",
                Request {
                    tenant_id: 1,
                    scopes: vec!["people:write".into()],
                },
                &json!({"id":"1","name":"Ada","teamName":"Research"}),
                dynamic,
            )
            .await;
        assert!(recovered.get("errors").is_none(), "{recovered}");
        assert_eq!(recovered["data"]["renamePersonAndTeam"]["name"], "Ada");
    }
    fixture.close().await;
    Ok(())
}

#[cfg(feature = "server")]
mod http_tests {
    use axum::{
        Router,
        body::Body,
        http::{Request as HttpRequest, StatusCode, header},
    };
    use gqlift::operation::Registered as _;

    use super::*;
    use crate::{
        auth::test_support::{self, Tokens},
        server,
    };

    async fn invoke<S>(mut service: S, request: HttpRequest<Body>) -> Result<S::Response, S::Error>
    where
        S: axum::ServiceExt<HttpRequest<Body>>,
    {
        std::future::poll_fn(|cx| service.poll_ready(cx)).await?;
        service.call(request).await
    }

    async fn application(fixture: &Fixture, timeout: Duration) -> (Router, Tokens) {
        let (validator, tokens) = test_support::fixture().await;
        let router = server::router(
            Arc::new(Api {
                database: fixture.api.database.clone(),
            }),
            validator,
            timeout,
        )
        .unwrap();
        (router, tokens)
    }
    fn post(token: Option<&str>, body: &Value) -> HttpRequest<Body> {
        let mut builder = HttpRequest::post("/graphql")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/graphql-response+json")
            // These client-supplied claims must never grant access.
            .header("x-tenant-id", "999")
            .header("x-scopes", "people:write");
        if let Some(token) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        builder
            .body(Body::from(serde_json::to_vec(body).unwrap()))
            .unwrap()
    }
    async fn send(router: &Router, token: &str, body: &Value) -> (StatusCode, Value) {
        let response = tokio::time::timeout(
            Duration::from_secs(5),
            invoke(router.clone(), post(Some(token), body)),
        )
        .await
        .expect("HTTP operation must finish")
        .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    #[ignore = "requires GQLIFT_DIESEL_TEST_DATABASE_URL"]
    async fn concurrent_http_requests_have_isolated_identity_and_loaders() -> TestResult {
        let fixture = Fixture::new().await;
        let (router, tokens) = application(&fixture, Duration::from_secs(4)).await;
        for token in
            std::iter::once(None).chain(tokens.invalid.iter().map(|token| Some(token.as_str())))
        {
            let response = invoke(
                router.clone(),
                post(token, &json!({"documentId":crate::app::schema::operations::people::OPERATION.document_id()})),
            )
            .await?;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert!(
                response.headers()[header::WWW_AUTHENTICATE]
                    .to_str()?
                    .starts_with("Bearer")
            );
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
        for body in [
            json!({"documentId":crate::app::schema::operations::people::OPERATION.document_id(),"variables":{"first":1,"withEmail":true}}),
            json!({"query":"query HttpPeople { people(first:1) { edges { node { id name email team { name } } } } }"}),
        ] {
            let (reader, editor, other) = tokio::join!(
                send(&router, &tokens.reader, &body),
                send(&router, &tokens.editor, &body),
                send(&router, &tokens.other, &body)
            );
            assert_eq!(reader.0.as_u16(), 294);
            assert_eq!(reader.1["errors"][0]["extensions"]["code"], "forbidden");
            assert_eq!(
                reader.1["data"]["people"]["edges"][0]["node"]["name"],
                "Ada"
            );
            assert_eq!(
                reader.1["data"]["people"]["edges"][0]["node"]["email"],
                Value::Null
            );
            assert_eq!(editor.0, StatusCode::OK);
            assert_eq!(
                editor.1["data"]["people"]["edges"][0]["node"]["email"],
                "ada@example.test"
            );
            assert_eq!(other.0, StatusCode::OK);
            assert_eq!(
                other.1["data"]["people"]["edges"][0]["node"]["name"],
                "Other person"
            );
            assert_eq!(
                other.1["data"]["people"]["edges"][0]["node"]["team"]["name"],
                "Other team"
            );
        }
        let mutation = json!({"documentId":crate::app::schema::operations::rename_person_and_team::OPERATION.document_id(), "variables":{"id":"1","name":"HTTP person","teamName":"HTTP team"}});
        let denied = send(&router, &tokens.reader, &mutation).await;
        assert_eq!(denied.0.as_u16(), 294);
        assert_eq!(denied.1["errors"][0]["extensions"]["code"], "forbidden");
        let allowed = send(&router, &tokens.editor, &mutation).await;
        assert_eq!(allowed.0, StatusCode::OK);
        assert_eq!(
            allowed.1["data"]["renamePersonAndTeam"]["team"]["name"],
            "HTTP team"
        );
        let fresh = send(
            &router,
            &tokens.reader,
            &json!({"documentId":crate::app::schema::operations::people::OPERATION.document_id()}),
        )
        .await;
        assert_eq!(fresh.0, StatusCode::OK);
        assert_eq!(
            fresh.1["data"]["people"]["edges"][0]["node"]["name"],
            "HTTP person"
        );
        assert_eq!(
            fresh.1["data"]["people"]["edges"][1]["node"]["team"]["name"],
            "HTTP team"
        );
        drop(router);
        fixture.close().await;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires GQLIFT_DIESEL_TEST_DATABASE_URL"]
    async fn http_deadline_cancels_the_transaction_and_the_pool_recovers() -> TestResult {
        let mut fixture = Fixture::new().await;
        fixture.install_write_gate().await?;
        for body in [
            json!({"documentId":crate::app::schema::operations::rename_person_and_team::OPERATION.document_id(), "variables":{"id":"1","name":"Timed out person","teamName":"Timed out team"}}),
            json!({"query":"mutation { renamePersonAndTeam(id:\"1\", name:\"Timed out person\", teamName:\"Timed out team\") { id name team { id name } } }"}),
        ] {
            fixture.hold_write_gate().await?;
            let (router, tokens) = application(&fixture, Duration::from_secs(1)).await;
            let response = tokio::spawn(invoke(router.clone(), post(Some(&tokens.editor), &body)));
            let pid = fixture.waiting_backend().await?;
            let response = tokio::time::timeout(Duration::from_secs(3), response).await???;
            assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
            let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await?;
            let error: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(
                error["errors"][0]["extensions"]["code"],
                "execution_timeout"
            );
            fixture.release_write_gate().await?;
            fixture.wait_transaction_closed(pid).await?;
            let recovered = send(
                &router,
                &tokens.reader,
                &json!({"documentId":crate::app::schema::operations::people::OPERATION.document_id(),"variables":{"first":1}}),
            )
            .await;
            assert_eq!(recovered.0, StatusCode::OK);
            assert_eq!(
                recovered.1["data"]["people"]["edges"][0]["node"]["name"],
                "Ada"
            );
            assert_eq!(
                recovered.1["data"]["people"]["edges"][0]["node"]["team"]["name"],
                "Research"
            );
            drop(router);
        }
        fixture.close().await;
        Ok(())
    }
}
