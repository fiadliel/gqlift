//! Exercise the published authentication handler and field guard together.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "The fixture uses in-memory resolvers."
)]

use std::borrow::Cow;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
    middleware::{self, Next},
    response::Response,
};
use gqlift_server::Resolver;
use tower::ServiceExt;

mod schema {
    gqlift::include_schema!("access.rs");
}

include!(concat!(env!("OUT_DIR"), "/viewer.rs"));
include!(concat!(env!("OUT_DIR"), "/auth-imports.rs"));
include!(concat!(env!("OUT_DIR"), "/required-handler.rs"));
include!(concat!(env!("OUT_DIR"), "/auth-app.rs"));

struct Api;

include!(concat!(env!("OUT_DIR"), "/access-guard.rs"));

impl schema::objects::query::Resolvers for Api {
    async fn resolve_display_name<'a>(
        &'a self,
        cx: schema::objects::query::context::DisplayName<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Borrowed(&cx.request.id))
    }

    async fn resolve_email<'a>(
        &'a self,
        _: schema::objects::query::context::Email<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        Ok(Some("ada@example.test".into()))
    }

    async fn resolve_phone<'a>(
        &'a self,
        _: schema::objects::query::context::Phone<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        Ok(Some("555-0100".into()))
    }
}

// Stand in for a credential verifier. Only the fixture chooses the identity.
async fn query(viewer: Option<Viewer>) -> Response {
    let auth = middleware::from_fn(move |mut request: Request<Body>, next: Next| {
        let viewer = viewer.clone();
        async move {
            let viewer = viewer.ok_or(StatusCode::UNAUTHORIZED)?;
            request.extensions_mut().insert(viewer);
            Ok::<_, StatusCode>(next.run(request).await)
        }
    });
    let request = Request::post("/graphql")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"query":"{ displayName email phone }"}"#))
        .unwrap();
    app().unwrap().layer(auth).oneshot(request).await.unwrap()
}

#[tokio::test]
async fn authentication_precedes_field_checks() {
    assert_eq!(query(None).await.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn scope_and_authentication_context_protect_separate_fields() {
    for (scope, acr, field, code, key, required) in [
        (
            "people:email",
            None,
            "phone",
            "insufficient_user_authentication",
            "requiredAcr",
            "mfa",
        ),
        (
            "people:email:other",
            Some("mfa"),
            "email",
            "insufficient_scope",
            "scope",
            "people:email",
        ),
    ] {
        let response = query(Some(Viewer {
            id: "Ada".into(),
            scopes: [scope.to_owned()].into(),
            acr: acr.map(str::to_owned),
        }))
        .await;
        assert!(response.status().is_success());
        assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["data"]["displayName"], "Ada");
        assert!(json["data"][field].is_null());
        let allowed = if field == "phone" { "email" } else { "phone" };
        assert!(json["data"][allowed].is_string());
        assert_eq!(json["errors"].as_array().unwrap().len(), 1);
        let error = &json["errors"][0];
        assert_eq!(error["path"], serde_json::json!([field]));
        assert_eq!(error["extensions"]["code"], code);
        assert_eq!(error["extensions"][key], required);
    }
}

mod public_fields {
    use super::{Api, Cow, Resolver, Viewer};

    pub(super) mod schema {
        gqlift::include_schema!("public.rs");
    }

    include!(concat!(env!("OUT_DIR"), "/auth-imports.rs"));
    include!(concat!(env!("OUT_DIR"), "/optional-handler.rs"));
    include!(concat!(env!("OUT_DIR"), "/auth-app.rs"));
    include!(concat!(env!("OUT_DIR"), "/public-guard.rs"));

    impl schema::objects::query::Resolvers for Api {
        async fn resolve_greeting<'a>(
            &'a self,
            _: schema::objects::query::context::Greeting<'a, Self>,
        ) -> gqlift::Result<Cow<'a, str>> {
            Ok("Hello".into())
        }

        async fn resolve_viewer_id<'a>(
            &'a self,
            cx: schema::objects::query::context::ViewerId<'a, Self>,
        ) -> gqlift::Result<Cow<'a, str>> {
            let viewer = cx.request.as_ref().expect("the guard must run first");
            Ok(viewer.id.as_str().into())
        }
    }

    #[tokio::test]
    async fn anonymous_queries_can_read_type_names_but_not_the_schema() {
        use super::{Body, Request, ServiceExt, StatusCode, header};

        let router = app().unwrap();
        for (query, expected) in [
            ("{ __typename greeting }", StatusCode::OK),
            ("{ __schema { queryType { name } } }", StatusCode::FORBIDDEN),
            (
                r#"{ __type(name: "Query") { name } }"#,
                StatusCode::FORBIDDEN,
            ),
        ] {
            let request = Request::post("/graphql")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "query": query }).to_string(),
                ))
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), expected);
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if expected == StatusCode::OK {
                assert_eq!(
                    json,
                    serde_json::json!({"data":{"__typename":"Query","greeting":"Hello"}})
                );
            } else {
                assert_eq!(
                    json["errors"][0]["extensions"]["code"],
                    "introspection_disabled"
                );
            }
        }
    }

    #[tokio::test]
    async fn anonymous_access_requires_an_explicit_public_directive() {
        use super::{Body, Next, Request, Response, ServiceExt, StatusCode, header, middleware};
        let auth = middleware::from_fn(|mut request: Request<Body>, next: Next| async move {
            if let Some(token) = request.headers().get(header::AUTHORIZATION) {
                if token != "Bearer fixture" {
                    return Err(StatusCode::UNAUTHORIZED);
                }
                request.extensions_mut().insert(Viewer {
                    id: "42".into(),
                    scopes: std::collections::HashSet::new(),
                    acr: None,
                });
            }
            Ok::<Response, StatusCode>(next.run(request).await)
        });
        let router = app().unwrap().layer(auth);
        for token in [None, Some("Bearer fixture"), Some("Bearer invalid")] {
            let mut request =
                Request::post("/graphql").header(header::CONTENT_TYPE, "application/json");
            if let Some(value) = token {
                request = request.header(header::AUTHORIZATION, value);
            }
            let invalid = token == Some("Bearer invalid");
            let body = if invalid {
                r#"{"query":"{ greeting }"}"#
            } else {
                r#"{"query":"{ greeting viewerId }"}"#
            };
            let response = router
                .clone()
                .oneshot(request.body(Body::from(body)).unwrap())
                .await
                .unwrap();
            if invalid {
                assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
                continue;
            }
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(json["data"]["greeting"], "Hello");
            if token.is_some() {
                assert_eq!(json["data"]["viewerId"], "42");
                assert!(json.get("errors").is_none());
            } else {
                assert!(json["data"]["viewerId"].is_null());
                assert_eq!(json["errors"][0]["path"], serde_json::json!(["viewerId"]));
                assert_eq!(json["errors"][0]["extensions"]["code"], "unauthenticated");
            }
        }
    }
}

mod introspection {
    use super::{
        Body, Cow, Request, Resolver, ServiceExt, StatusCode, Viewer, header, public_fields::schema,
    };

    struct Api;

    include!(concat!(env!("OUT_DIR"), "/auth-imports.rs"));
    include!(concat!(env!("OUT_DIR"), "/optional-handler.rs"));
    include!(concat!(env!("OUT_DIR"), "/auth-app.rs"));
    include!(concat!(env!("OUT_DIR"), "/introspection-guard.rs"));

    impl schema::objects::query::Resolvers for Api {
        async fn resolve_greeting<'a>(
            &'a self,
            _: schema::objects::query::context::Greeting<'a, Self>,
        ) -> gqlift::Result<Cow<'a, str>> {
            Ok("Hello".into())
        }

        async fn resolve_viewer_id<'a>(
            &'a self,
            cx: schema::objects::query::context::ViewerId<'a, Self>,
        ) -> gqlift::Result<Cow<'a, str>> {
            let viewer = cx.request.as_ref().expect("the guard must run first");
            Ok(viewer.id.as_str().into())
        }
    }

    #[tokio::test]
    async fn only_viewers_with_schema_access_can_run_the_probe() {
        let router = app().unwrap();
        let probe = include_str!(concat!(env!("OUT_DIR"), "/introspection-probe.graphql"));
        for (scope, expected) in [
            (None, StatusCode::FORBIDDEN),
            (Some("schema:read"), StatusCode::OK),
            (Some("people:read"), StatusCode::FORBIDDEN),
        ] {
            let mut request = Request::post("/graphql")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::json!({"query":probe}).to_string()))
                .unwrap();
            if let Some(scope) = scope {
                request.extensions_mut().insert(Viewer {
                    id: "42".into(),
                    scopes: [scope.to_owned()].into(),
                    acr: None,
                });
            }
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), expected);
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if expected == StatusCode::OK {
                assert_eq!(
                    json,
                    serde_json::json!({"data":{
                        "greeting":"Hello",
                        "__schema":{"queryType":{"name":"Query"}},
                        "__type":{"name":"Query"}
                    }})
                );
            } else {
                assert!(json.get("data").is_none());
                assert_eq!(
                    json["errors"][0]["extensions"]["code"],
                    "introspection_disabled"
                );
            }
        }
    }
}

mod visibility {
    use serde_json::json;

    use super::Viewer;

    mod schema {
        gqlift::include_schema!("visibility.rs");
    }

    struct Api;
    struct AuditEntry;
    include!(concat!(env!("OUT_DIR"), "/visibility-hook.rs"));

    #[tokio::test]
    async fn staff_can_discover_internal_objects() {
        use schema::operations::browse;

        let mut storage = browse::Storage::default();
        let variables = json!({});
        let inputs = browse::decode(&variables).unwrap();
        for staff in [true, false] {
            let mut scopes = std::collections::HashSet::from(["schema:read".to_owned()]);
            if staff {
                scopes.insert("schema:internal".to_owned());
            }
            let viewer = Some(Viewer {
                id: "42".into(),
                scopes,
                acr: None,
            });
            let context = gqlift::ResolverContext::borrowed(&viewer, &());
            let response = browse::execute(&Api, context, &inputs, &mut storage).await;
            let mut bytes = Vec::new();
            response.encode_into(&mut bytes).unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let data = &body["data"];
            assert!(body.get("errors").is_none(), "{body}");
            if staff {
                assert_eq!(data["entry"]["name"], "AuditEntry");
                assert_eq!(data["refreshInput"]["name"], "RefreshInput");
                assert_eq!(data["__schema"]["mutationType"]["name"], "Mutation");
                assert_eq!(
                    data["root"]["fields"],
                    json!([{"name":"greeting"},{"name":"audit"}])
                );
            } else {
                assert_eq!(data["entry"], json!(null));
                assert_eq!(data["refreshInput"], json!(null));
                assert_eq!(data["__schema"]["mutationType"], json!(null));
                assert_eq!(data["root"]["fields"], json!([{"name":"greeting"}]));
            }
        }
    }
}

mod async_guard {
    use gqlift_loader::{Loader, Source, SourceRows};
    use serde_json::json;

    use super::{Cow, Viewer};

    mod schema {
        gqlift::include_schema!("async-guard.rs");
    }

    struct Api;
    struct Permissions {
        unavailable: bool,
    }

    impl Source for Permissions {
        type Context = Viewer;
        type Error = std::io::Error;
        type Key = String;
        type Value = bool;
        async fn fetch(
            &self,
            viewer: &Viewer,
            keys: &[String],
        ) -> SourceRows<String, bool, Self::Error> {
            if self.unavailable {
                return Err(std::io::Error::other("private backend diagnostic"));
            }
            Ok(keys
                .iter()
                .map(|key| (key.clone(), Ok(viewer.scopes.contains(key))))
                .collect())
        }
    }

    include!(concat!(env!("OUT_DIR"), "/async-guard-impl.rs"));

    impl schema::objects::query::Resolvers for Api {
        async fn resolve_title<'a>(
            &'a self,
            _: schema::objects::query::context::Title<'a, Self>,
        ) -> gqlift::Result<Cow<'a, str>> {
            Ok("Compiler".into())
        }
        async fn resolve_budget(
            &self,
            _: schema::objects::query::context::Budget<'_, Self>,
        ) -> gqlift::Result<i32> {
            Ok(500)
        }
        async fn resolve_forecast(
            &self,
            _: schema::objects::query::context::Forecast<'_, Self>,
        ) -> gqlift::Result<i32> {
            panic!("the viewer cannot read the forecast")
        }
    }

    async fn costs(permissions: Permissions) -> serde_json::Value {
        let viewer = Viewer {
            id: "ada".into(),
            scopes: ["budget:read".into()].into(),
            acr: None,
        };
        let context = gqlift::ResolverContext::new(viewer, Loader::new(permissions));
        let result = schema::operations::costs::run(&Api, &context, &json!({}))
            .await
            .unwrap();
        serde_json::from_slice(&result.body).unwrap()
    }

    #[tokio::test]
    async fn permission_service_failure_keeps_diagnostics_private() {
        let body = costs(Permissions { unavailable: true }).await;
        assert_eq!(
            body["data"],
            json!({"title":"Compiler","budget":null,"forecast":null})
        );
        let errors = body["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 2);
        for error in errors {
            assert_eq!(error["extensions"]["code"], "authorization_unavailable");
            assert_eq!(error["message"], "Could not check permissions.");
        }
        assert!(!body.to_string().contains("private backend diagnostic"));
    }

    #[tokio::test]
    async fn permission_lookup_preserves_authorized_fields() {
        let body = costs(Permissions { unavailable: false }).await;
        assert_eq!(
            body["data"],
            json!({"title":"Compiler","budget":500,"forecast":null})
        );
        assert_eq!(body["errors"][0]["extensions"]["code"], "forbidden");
        assert_eq!(body["errors"][0]["path"], json!(["forecast"]));
    }
}
