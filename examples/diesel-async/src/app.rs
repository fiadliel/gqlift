//! Application models, prepared identity, and resolver implementations.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "Scalar adapters use the same resolver syntax as database-backed fields."
)]

use std::{borrow::Cow, sync::Arc};

use gqlift::{
    ResolverContext, ResolverError, operation::Registered, schema::Executable,
    wiring::IntoResolverContext,
};
use gqlift_loader::{Loaded, Loader};
use serde_json::Value;

use crate::db::{Database, Person, Team};

pub(crate) mod schema {
    gqlift::include_schema!();
}

pub(crate) struct Request {
    pub tenant_id: i32,
    pub scopes: Vec<String>,
}

pub(crate) struct Api {
    pub database: Database,
}
pub(crate) struct PersonConnection {
    edges: Vec<Arc<PersonEdge>>,
    page_info: Arc<PageInfo>,
    total_count: Option<i64>,
}
pub(crate) struct PersonEdge {
    node: Arc<Person>,
    cursor: String,
}
pub(crate) struct PageInfo {
    has_next_page: bool,
    has_previous_page: bool,
    start_cursor: Option<String>,
    end_cursor: Option<String>,
}

// Tenant identity is part of the cursor so accidental reuse across tenants fails.
fn cursor(tenant: i32, id: i32) -> String {
    format!("person:v1:{tenant}:{id}")
}
fn decode_cursor(token: &str, tenant: i32) -> gqlift::Result<i32> {
    let invalid = || ResolverError::new("Invalid person cursor.", "invalid_cursor");
    let (scope, id) = token
        .strip_prefix("person:v1:")
        .and_then(|s| s.split_once(':'))
        .ok_or_else(invalid)?;
    let parse = |value: &str| {
        value
            .parse::<i32>()
            .ok()
            .filter(|n| *n > 0)
            .filter(|_| value.bytes().all(|b| b.is_ascii_digit()))
    };
    if parse(scope) != Some(tenant) {
        return Err(invalid());
    }
    parse(id).ok_or_else(invalid)
}

impl schema::Schema for Api {
    type Request = Request;
    type Loaders = Loader<Database>;
    type ModelPerson = Arc<Person>;
    type ModelTeam = Loaded<Team>;
    type ModelPersonConnection = PersonConnection;
    type ModelPersonEdge = Arc<PersonEdge>;
    type ModelPageInfo = Arc<PageInfo>;

    fn authorize_field(
        &self,
        request: &Request,
        field: &'static schema::FieldInfo,
        _response: &gqlift::ResponsePolicy,
    ) -> gqlift::Result<()> {
        if let Some(scope) = field.directives()?.requires_scope
            && !request
                .scopes
                .iter()
                .any(|value| value == scope.name.as_ref())
        {
            return Err(ResolverError::new("Access denied.", "forbidden"));
        }
        Ok(())
    }
}

impl schema::objects::Query for Api {
    async fn resolve_people<'a>(
        &'a self,
        cx: schema::objects::query::People<'a, Self>,
    ) -> gqlift::Result<PersonConnection> {
        if !(0..=100).contains(&cx.args.first) {
            return Err(ResolverError::new(
                "Page size must be between 0 and 100.",
                "page_size",
            ));
        }
        let after = cx
            .args
            .after
            .map(|value| decode_cursor(value, cx.request.tenant_id))
            .transpose()?;
        let mut rows = self
            .database
            .people(cx.request.tenant_id, after, i64::from(cx.args.first) + 1)
            .await?;
        let limit = usize::try_from(cx.args.first).expect("validated page size");
        let has_next_page = rows.len() > limit;
        rows.truncate(limit);
        let edges = rows
            .into_iter()
            .map(|node| {
                Arc::new(PersonEdge {
                    cursor: cursor(node.tenant_id, node.id),
                    node: Arc::new(node),
                })
            })
            .collect::<Vec<_>>();
        // This query counts all tenant-visible people, independently of cursor bounds.
        let total_count = if cx.lookahead.has_field("totalCount") {
            Some(self.database.count(cx.request.tenant_id).await?)
        } else {
            None
        };
        let page_info = Arc::new(PageInfo {
            has_next_page,
            has_previous_page: false,
            start_cursor: edges.first().map(|e| e.cursor.clone()),
            end_cursor: edges.last().map(|e| e.cursor.clone()),
        });
        Ok(PersonConnection {
            edges,
            page_info,
            total_count,
        })
    }
}

impl schema::objects::Mutation for Api {
    async fn resolve_rename_person_and_team<'a>(
        &'a self,
        cx: schema::objects::mutation::RenamePersonAndTeam<'a, Self>,
    ) -> gqlift::Result<Option<Arc<Person>>> {
        let id = cx
            .args
            .id
            .parse::<i32>()
            .ok()
            .filter(|id| *id > 0)
            .filter(|_| cx.args.id.bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(|| ResolverError::new("Invalid person ID.", "invalid_id"))?;
        let person = self
            .database
            .rename_person_and_team(cx.request.tenant_id, id, cx.args.name, cx.args.team_name)
            .await?;
        // Only committed writes retire a cache entry. Existing Loaded<Team> handles
        // keep their previous generation; subsequent loads fetch the committed name.
        cx.loaders.invalidate(&person.team_id);
        Ok(Some(Arc::new(person)))
    }
}

impl schema::objects::PersonConnection for Api {
    schema::objects::person_connection::fields!(
        edges = |connection| connection.edges.clone(),
        page_info = |connection| connection.page_info.clone(),
    );
    async fn resolve_total_count(
        &self,
        cx: schema::objects::person_connection::TotalCount<'_, Self>,
    ) -> gqlift::Result<Option<i32>> {
        cx.parent
            .total_count
            .map(|n| {
                i32::try_from(n).map_err(|_| {
                    ResolverError::new("Count exceeds GraphQL Int range.", "count_overflow")
                })
            })
            .transpose()
    }
}
impl schema::objects::PersonEdge for Api {
    schema::objects::person_edge::fields!(node = |edge| edge.node.clone(), cursor);
}
impl schema::objects::PageInfo for Api {
    schema::objects::page_info::fields!(has_next_page, has_previous_page, start_cursor, end_cursor);
}
impl schema::objects::Person for Api {
    schema::objects::person::fields!(name);
    async fn resolve_email<'a>(
        &'a self,
        cx: schema::objects::person::Email<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        Ok(Some(Cow::Borrowed(&cx.parent.email)))
    }
    async fn resolve_id<'a>(
        &'a self,
        cx: schema::objects::person::Id<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(cx.parent.id.to_string().into())
    }
    async fn resolve_team<'a>(
        &'a self,
        cx: schema::objects::person::Team<'a, Self>,
    ) -> gqlift::Result<Loaded<Team>> {
        cx.loaders
            .load(cx.parent.team_id)
            .await
            .map_err(|error| ResolverError::from_load_error(error, |cause| (*cause).clone()))
    }
}
impl schema::objects::Team for Api {
    schema::objects::team::fields!(name);
    async fn resolve_id<'a>(
        &'a self,
        cx: schema::objects::team::Id<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(cx.parent.id.to_string().into())
    }
}

pub(crate) async fn execute(
    api: &Api,
    request: Request,
    operation_name: &str,
    variables: &Value,
    interpreted: bool,
) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
    // Create a new cache per operation: team IDs alone are only unique within a tenant.
    let loaders = Loader::new(api.database.clone());
    let context = ResolverContext::new(&request, &loaders);
    let mut output = Vec::new();
    let operation = schema::registered::Operation::by_name(operation_name)
        .ok_or("Unknown registered operation")?;
    if interpreted {
        let compiler = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA)?;
        let plan = compiler.prepare(operation.document(), Some(operation_name))?;
        <schema::Definition as Executable<Api>>::execute_dynamic(
            api,
            (&context).into_resolver_context(),
            &plan,
            variables,
            &mut output,
        )
        .await?;
    } else {
        operation
            .execute(api, &context, variables, &mut output)
            .await?;
    }
    Ok(output)
}

#[cfg(test)]
mod cursor_tests {
    use super::*;
    #[test]
    fn cursors_reject_other_tenants_versions_and_invalid_keys() {
        assert_eq!(decode_cursor(&cursor(1, 10), 1).unwrap(), 10);
        for token in [
            "person:v1:2:10",
            "person:v2:1:10",
            "person:v1:1:-1",
            "person:v1:1:0",
            "person:v1:1:2147483648",
            "garbage",
        ] {
            assert_eq!(
                decode_cursor(token, 1).unwrap_err().code(),
                Some("invalid_cursor")
            );
        }
    }
}
