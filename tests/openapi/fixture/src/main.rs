//! Deterministic HTTP fixture using library endpoint defaults.
#![allow(
    clippy::unused_async_trait_impl,
    reason = "Fixture resolvers are deterministic."
)]
use std::{borrow::Cow, sync::Arc};

use axum::{Extension, Router};
use gqlift::{ResolverContext, input::Input};
use gqlift_axum::{EndpointError, EndpointRequest, EndpointResponse, EndpointRouter};
use gqlift_openapi::{Binding, Document, Endpoint, EndpointMetadata, Method};
use serde_json::{Map, json};

mod schema {
    gqlift::include_schema!();
}
use schema::operations::{echo, failure, null, rename, scalars, search, standard_scalars};
mod scalar_samples;

type Score = gqlift::scalars::BoundedU32<0, 100>;
struct Api;
struct Person {
    id: String,
    name: String,
}
struct Team {
    id: String,
    title: String,
}
struct Echo {
    id: String,
    count: i32,
    ids: Vec<String>,
    role: schema::enums::Role,
    score: Score,
    matrix: Option<Vec<Option<Vec<i32>>>>,
    filter: Option<FilterResult>,
}
#[derive(Clone)]
struct FilterResult {
    limit: i32,
    ids: Vec<String>,
    choice: Option<String>,
    next: Option<Box<FilterResult>>,
}
struct ScalarResult {
    uuid: gqlift::scalars::uuid::Uuid,
    non_nil: gqlift::scalars::uuid::NonNilUuid,
    date: gqlift::scalars::jiff::Date,
    time: gqlift::scalars::jiff::LocalTime,
    datetime: gqlift::scalars::jiff::LocalDateTime,
    timestamp: gqlift::scalars::jiff::Timestamp,
    span: gqlift::scalars::jiff::Span,
    label: Cow<'static, str>,
}
impl schema::objects::scalar_result::Resolvers for Api {
    schema::objects::scalar_result::fields!(
        uuid, non_nil, date, time, datetime, timestamp, span, label
    );
}
impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl schema::Models for Api {
    type ScalarResult = ScalarResult;
    type Echo = Echo;
    type FilterResult = FilterResult;
    type Person = Person;
    type Team = Team;
}
impl schema::objects::echo::Resolvers for Api {
    schema::objects::echo::fields!(
        id,
        count,
        ids,
        role,
        score,
        matrix,
        filter = |echo| echo.filter.clone(),
    );
}
impl schema::objects::person::Resolvers for Api {
    schema::objects::person::fields!(id, name);
}
impl schema::objects::team::Resolvers for Api {
    schema::objects::team::fields!(id, title);
}
impl schema::objects::filter_result::Resolvers for Api {
    schema::objects::filter_result::fields!(limit, ids, choice);
    async fn resolve_next(
        &self,
        cx: schema::objects::filter_result::context::Next<'_, Self>,
    ) -> gqlift::Result<Option<FilterResult>> {
        Ok(cx.parent.next.as_deref().cloned())
    }
}
fn filter(value: &schema::inputs::values::Filter<'_>) -> FilterResult {
    use schema::inputs::values::Choice;
    FilterResult {
        limit: value.limit,
        ids: value.ids.iter().map(ToString::to_string).collect(),
        choice: match &value.choice {
            Input::Value(Choice::Id(v) | Choice::Name(v)) => Some(v.to_string()),
            _ => None,
        },
        next: match &value.next {
            Input::Value(v) => Some(Box::new(filter(v))),
            _ => None,
        },
    }
}
impl schema::objects::query::Resolvers for Api {
    async fn resolve_scalars(
        &self,
        cx: schema::objects::query::context::Scalars<'_, Self>,
    ) -> gqlift::Result<ScalarResult> {
        Ok(ScalarResult {
            uuid: *cx.args.uuid,
            non_nil: *cx.args.non_nil,
            date: *cx.args.date,
            time: *cx.args.time,
            datetime: *cx.args.datetime,
            timestamp: *cx.args.timestamp,
            span: *cx.args.span,
            label: Cow::Owned(cx.args.label.to_string()),
        })
    }
    async fn resolve_echo(
        &self,
        cx: schema::objects::query::context::Echo<'_, Self>,
    ) -> gqlift::Result<Echo> {
        Ok(Echo {
            id: cx.args.id.to_string(),
            count: cx.args.count,
            ids: cx.args.ids.iter().map(ToString::to_string).collect(),
            role: cx.args.role,
            score: *cx.args.score,
            matrix: match &cx.args.matrix {
                Input::Value(v) => Some(v.to_vec()),
                _ => None,
            },
            filter: match &cx.args.filter {
                Input::Value(v) => Some(filter(v)),
                _ => None,
            },
        })
    }
    async fn resolve_nodes(
        &self,
        _: schema::objects::query::context::Nodes<'_, Self>,
    ) -> gqlift::Result<Vec<schema::interfaces::Node<Self>>> {
        Ok(vec![
            schema::interfaces::Node::Person(Person {
                id: "1".into(),
                name: "Ada".into(),
            }),
            schema::interfaces::Node::Team(Team {
                id: "2".into(),
                title: "Core".into(),
            }),
        ])
    }
    async fn resolve_missing(
        &self,
        _: schema::objects::query::context::Missing<'_, Self>,
    ) -> gqlift::Result<Option<Cow<'_, str>>> {
        Ok(None)
    }
    async fn resolve_featured(
        &self,
        _: schema::objects::query::context::Featured<'_, Self>,
    ) -> gqlift::Result<Option<Person>> {
        Ok(Some(Person {
            id: "1".into(),
            name: "Ada".into(),
        }))
    }
    async fn resolve_missing_person(
        &self,
        _: schema::objects::query::context::MissingPerson<'_, Self>,
    ) -> gqlift::Result<Option<Person>> {
        Ok(None)
    }
    async fn resolve_fail(
        &self,
        _: schema::objects::query::context::Fail<'_, Self>,
    ) -> gqlift::Result<Option<Cow<'_, str>>> {
        Err(gqlift::ResolverError::new(
            "fixture failure",
            "fixture_failure",
        ))
    }
}
impl schema::objects::mutation::Resolvers for Api {
    async fn resolve_rename(
        &self,
        cx: schema::objects::mutation::context::Rename<'_, Self>,
    ) -> gqlift::Result<Person> {
        Ok(Person {
            id: cx.args.id.to_string(),
            name: cx.args.name.to_string(),
        })
    }
}
async fn execute<O>(
    Extension(endpoint): Extension<Arc<Endpoint<O>>>,
    request: EndpointRequest,
) -> Result<EndpointResponse, EndpointError>
where
    O: gqlift::contract::Execute<Api, Request = (), Loaders = ()>,
{
    let context = ResolverContext::empty();
    request.execute(&endpoint, &Api, &context).await
}
#[allow(
    clippy::too_many_lines,
    reason = "Keep fixture route and schema registrations in one declaration list."
)]
fn service() -> Result<Router, Box<dyn std::error::Error>> {
    let mut document = Document::new("OpenAPI conformance fixture", "1");
    document
        .description(
            "These HTTP endpoints use compiled GraphQL operations to test OpenAPI conformance.",
        )
        .server("/")
        .tag(
            "scalars",
            "Send custom and standard scalar values in JSON bodies, path parameters, and query parameters.",
        )
        .tag(
            "bindings",
            "Test input coercion, root field projection, and bindings for path, query, and body values.",
        )
        .tag(
            "responses",
            "Test union results, nullable projections, mutations, and errors that omit private details.",
        );
    let mut routes = EndpointRouter::builder().document(document).build()?;
    let metadata = |tag: &str, summary: &str, examples: Vec<(&str, serde_json::Value)>| {
        let mut request_examples = Map::new();
        for (name, example) in examples {
            request_examples.insert(name.into(), example);
        }
        EndpointMetadata {
            summary: Some(summary.into()),
            tags: vec![tag.into()],
            request_examples,
            ..EndpointMetadata::default()
        }
    };
    // Each declaration supplies its path and method once to both the HTTP
    // router and document. No independently maintained route/schema registry.
    macro_rules! route {
        ($path:literal, $method:ident, $id:literal, $op:ty, $bindings:expr, $metadata:expr $(, $projection:literal)?) => {{
            let endpoint = Endpoint::<$op>::new($path, $bindings)?;
            $(let endpoint = endpoint.project($projection)?;)?
            routes.route(endpoint, execute::<$op>)
                .method(Method::$method)
                .id($id)
                .metadata($metadata)
                .call()?;
        }};
    }
    route!(
        "/scalars",
        Post,
        "Scalars",
        scalars::Op,
        &[],
        metadata("scalars", "Return custom scalar inputs", vec![])
    );
    route!(
        "/scalar-text/{uuid}",
        Get,
        "ScalarText",
        scalars::Op,
        &[
            Binding::Path {
                variable: "uuid",
                name: "uuid"
            },
            Binding::Query {
                variable: "nonNil",
                name: "nonNil"
            },
            Binding::Query {
                variable: "date",
                name: "date"
            },
            Binding::Query {
                variable: "time",
                name: "time"
            },
            Binding::Query {
                variable: "datetime",
                name: "datetime"
            },
            Binding::Query {
                variable: "timestamp",
                name: "timestamp"
            },
            Binding::Query {
                variable: "span",
                name: "span"
            },
            Binding::Query {
                variable: "label",
                name: "label"
            },
        ],
        metadata(
            "scalars",
            "Return custom scalars from path and query parameters",
            vec![]
        )
    );
    route!(
        "/echo",
        Post,
        "Echo",
        echo::Op,
        &[],
        metadata(
            "bindings",
            "Return inputs after coercion",
            vec![(
                "minimal",
                json!({
                    "summary": "Send only the required ID",
                    "value": { "id": "7" }
                }),
            )],
        )
    );
    route!(
        "/project",
        Post,
        "Project",
        echo::Op,
        &[],
        metadata("bindings", "Return the selected root field", vec![]),
        "result"
    );
    route!(
        "/transport/{id}",
        Get,
        "Transport",
        echo::Op,
        &[
            Binding::Path {
                variable: "id",
                name: "id"
            },
            Binding::Query {
                variable: "count",
                name: "count"
            },
            Binding::Query {
                variable: "ids",
                name: "tag"
            },
            Binding::Query {
                variable: "role",
                name: "role"
            },
            Binding::Query {
                variable: "score",
                name: "score"
            },
            Binding::QueryJson {
                variable: "matrix",
                name: "matrix"
            },
            Binding::QueryJson {
                variable: "filter",
                name: "where"
            },
        ],
        metadata("bindings", "Return path and query parameter values", vec![])
    );
    route!(
        "/by-header/{id}",
        Post,
        "ByHeader",
        echo::Op,
        &[
            Binding::Header {
                variable: "role",
                name: "X-Role"
            },
            Binding::Header {
                variable: "score",
                name: "X-Score"
            },
            Binding::Query {
                variable: "count",
                name: "count"
            },
        ],
        metadata(
            "bindings",
            "Return header, path, query and body inputs",
            vec![]
        )
    );
    route!(
        "/mixed/{id}",
        Post,
        "Mixed",
        echo::Op,
        &[
            Binding::Path {
                variable: "id",
                name: "id"
            },
            Binding::Body {
                variable: "count",
                name: "amount"
            },
        ],
        metadata("bindings", "Return path and optional body values", vec![])
    );
    route!(
        "/search",
        Get,
        "Search",
        search::Op,
        &[Binding::Query {
            variable: "show",
            name: "show"
        }],
        metadata("responses", "Return person and team nodes", vec![])
    );
    route!(
        "/null",
        Get,
        "Null",
        null::Op,
        &[],
        metadata(
            "responses",
            "Return null from the selected root field",
            vec![]
        ),
        "missing"
    );
    route!(
        "/failure",
        Get,
        "Failure",
        failure::Op,
        &[],
        metadata(
            "responses",
            "Return a server error without private details",
            vec![]
        )
    );
    route!(
        "/rename",
        Post,
        "Rename",
        rename::Op,
        &[],
        metadata(
            "responses",
            "Rename a person",
            vec![(
                "rename",
                json!({
                    "summary": "Rename the person with ID 7",
                    "value": { "id": "7", "name": "Grace" }
                }),
            )],
        )
    );
    route!(
        "/standard-scalars",
        Post,
        "StandardScalars",
        standard_scalars::Op,
        &[],
        metadata(
            "scalars",
            "Return standard date and timestamp scalars",
            vec![(
                "leapDay",
                json!({
                    "summary": "Send February 29 and a UTC timestamp",
                    "value": {
                        "date": "2024-02-29",
                        "timestamp": "2024-02-29T10:30:01Z"
                    }
                }),
            )],
        )
    );
    Ok(routes.into_router()?)
}
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("--scalar-samples") {
        println!("{}", scalar_samples::samples());
        return Ok(());
    }
    let router = service()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    println!("http://{}", listener.local_addr()?);
    axum::serve(listener, router).await?;
    Ok(())
}
