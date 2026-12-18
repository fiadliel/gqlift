//! Fixed-operation contracts and direct projection from completed columns.
#![allow(
    clippy::unused_async_trait_impl,
    reason = "Test resolvers use the application API."
)]

use futures::executor::block_on;
use gqlift::{
    ResolverContext,
    contract::{Projection, ProjectionError},
};
use gqlift_openapi::OperationSchema;
use serde_json::json;

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;
use std::{
    borrow::Cow,
    sync::atomic::{AtomicUsize, Ordering},
};

mod schema {
    gqlift::include_schema!("contracts.rs");
}

struct Person {
    id: String,
    name: String,
    note: Option<String>,
}
struct PersonExists {
    existing_id: String,
}
struct ValidationError {
    field: String,
    reason: String,
}
fn person() -> Person {
    Person {
        id: "1".into(),
        name: "Ada".into(),
        note: None,
    }
}
struct Api;
impl schema::Schema for Api {
    type Request = AtomicUsize;
    type Loaders = ();
}

impl schema::Models for Api {
    type Person = Person;
    type PersonExists = PersonExists;
    type ValidationError = ValidationError;
}
impl schema::objects::person::Resolvers for Api {
    schema::objects::person::fields!(id, name, note);
}
impl schema::objects::person_exists::Resolvers for Api {
    schema::objects::person_exists::fields!(existing_id);
}
impl schema::objects::validation_error::Resolvers for Api {
    schema::objects::validation_error::fields!(field, reason);
}
impl schema::objects::query::Resolvers for Api {
    async fn resolve_echo_ids<'a>(
        &'a self,
        cx: schema::objects::query::context::EchoIds<'a, Self>,
    ) -> gqlift::Result<Vec<Cow<'a, str>>> {
        cx.response.vary("Accept-Language")?;
        cx.request.fetch_add(1, Ordering::Relaxed);
        cx.response
            .constrain_cache(gqlift::CachePolicy::public(std::time::Duration::from_secs(
                30,
            )));
        Ok(cx.args.ids.to_vec())
    }

    async fn resolve_people(
        &self,
        _cx: schema::objects::query::context::People<'_, Self>,
    ) -> gqlift::Result<Vec<Person>> {
        Ok(vec![person()])
    }
    async fn resolve_node(
        &self,
        _cx: schema::objects::query::context::Node<'_, Self>,
    ) -> gqlift::Result<schema::interfaces::Node<Self>> {
        Ok(schema::interfaces::Node::Person(person()))
    }
    async fn resolve_count(
        &self,
        _cx: schema::objects::query::context::Count<'_, Self>,
    ) -> gqlift::Result<i32> {
        Ok(7)
    }
    async fn resolve_missing(
        &self,
        cx: schema::objects::query::context::Missing<'_, Self>,
    ) -> gqlift::Result<Option<Cow<'_, str>>> {
        cx.response.vary("X-Missing")?;
        Ok(None)
    }
    async fn resolve_fail(
        &self,
        _cx: schema::objects::query::context::Fail<'_, Self>,
    ) -> gqlift::Result<Option<Cow<'_, str>>> {
        Err(gqlift::ResolverError::builder()
            .message("failure")
            .code("test_failure")
            .source(std::io::Error::other("private backend failure"))
            .build())
    }
    async fn resolve_score(
        &self,
        _cx: schema::objects::query::context::Score<'_, Self>,
    ) -> gqlift::Result<gqlift::scalars::BoundedU32<1, 10>> {
        Ok(gqlift::scalars::BoundedU32::new(7).unwrap())
    }
}
impl schema::objects::mutation::Resolvers for Api {
    async fn resolve_update(
        &self,
        cx: schema::objects::mutation::context::Update<'_, Self>,
    ) -> gqlift::Result<Person> {
        cx.request.fetch_add(1, Ordering::Relaxed);
        Ok(person())
    }
    async fn resolve_audit(
        &self,
        cx: schema::objects::mutation::context::Audit<'_, Self>,
    ) -> gqlift::Result<i32> {
        cx.request.fetch_add(1, Ordering::Relaxed);
        Ok(1)
    }
    async fn resolve_create_person(
        &self,
        cx: schema::objects::mutation::context::CreatePerson<'_, Self>,
    ) -> gqlift::Result<schema::unions::CreatePersonResult<Self>> {
        cx.request.fetch_add(1, Ordering::Relaxed);
        Ok(match cx.args.name {
            "exists" => schema::unions::CreatePersonResult::PersonExists(PersonExists {
                existing_id: "1".into(),
            }),
            "" => schema::unions::CreatePersonResult::ValidationError(ValidationError {
                field: "name".into(),
                reason: "must not be empty".into(),
            }),
            name => schema::unions::CreatePersonResult::Person(Person {
                id: "2".into(),
                name: name.to_owned(),
                note: None,
            }),
        })
    }
}

#[path = "support/openapi.rs"]
mod openapi;

#[path = "support/scalar_parameters.rs"]
mod scalar_parameters;
pub use scalar_parameters::Codec;

#[path = "support/http_bindings.rs"]
mod http_bindings;

#[path = "support/endpoint_inputs.rs"]
mod endpoint_inputs;

#[path = "support/endpoint_status.rs"]
mod endpoint_status;

#[path = "contracts/budgets.rs"]
mod budgets;
#[path = "contracts/components.rs"]
mod components;
#[path = "contracts/coordinates.rs"]
mod coordinates;
#[path = "contracts/locations.rs"]
mod locations;
#[path = "contracts/mcp.rs"]
mod mcp;
#[path = "contracts/metadata.rs"]
mod metadata;
#[path = "contracts/projection.rs"]
mod projection;
#[path = "contracts/registration.rs"]
mod registration;
#[path = "contracts/schemas.rs"]
mod schemas;
