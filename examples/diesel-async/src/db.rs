//! Typed PostgreSQL queries; each method releases its connection before returning.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use diesel::prelude::*;
use diesel_async::{
    AsyncConnection, AsyncPgConnection, RunQueryDsl, SimpleAsyncConnection,
    pooled_connection::{AsyncDieselConnectionManager, bb8::Pool},
};
use gqlift::ResolverError;
use gqlift_loader::{Source, SourceRows};

use crate::app::Request;

pub(crate) mod tables {
    diesel::table! {
        people (tenant_id, id) {
            tenant_id -> Int4,
            id -> Int4,
            name -> Text,
            email -> Text,
            team_id -> Int4,
        }
    }
    diesel::table! {
        teams (tenant_id, id) {
            tenant_id -> Int4,
            id -> Int4,
            name -> Text,
        }
    }
}
use tables::{people, teams};

#[derive(Queryable, Selectable)]
#[diesel(table_name = people)]
#[diesel(check_for_backend(diesel::pg::Pg))]
pub(crate) struct Person {
    pub tenant_id: i32,
    pub id: i32,
    pub name: String,
    pub email: String,
    pub team_id: i32,
}

#[derive(Queryable, Selectable)]
#[diesel(table_name = teams)]
#[diesel(check_for_backend(diesel::pg::Pg))]
pub(crate) struct Team {
    pub id: i32,
    pub name: String,
}

// Test-visible counters establish batching and conditional COUNT behavior.
#[derive(Default)]
pub(crate) struct QueryCounts {
    pub team_batches: AtomicUsize,
    pub counts: AtomicUsize,
}

#[derive(Clone)]
pub(crate) struct Database {
    pub pool: Pool<AsyncPgConnection>,
    pub queries: Arc<QueryCounts>,
}

pub(crate) fn database_error(
    error: impl std::error::Error + Send + Sync + 'static,
) -> ResolverError {
    ResolverError::builder()
        .message("Database request failed.")
        .code("database_unavailable")
        .source(error)
        .build()
}

impl Database {
    pub async fn connect(url: &str) -> gqlift::Result<Self> {
        let manager = AsyncDieselConnectionManager::<AsyncPgConnection>::new(url);
        let pool = Pool::builder()
            .max_size(4)
            .build(manager)
            .await
            .map_err(database_error)?;
        Ok(Self {
            pool,
            queries: Arc::default(),
        })
    }

    pub async fn setup(&self) -> gqlift::Result<()> {
        self.pool
            .get()
            .await
            .map_err(database_error)?
            .batch_execute(include_str!("../setup.sql"))
            .await
            .map_err(database_error)
    }

    pub async fn people(
        &self,
        tenant: i32,
        after: Option<i32>,
        limit: i64,
    ) -> gqlift::Result<Vec<Person>> {
        let mut connection = self.pool.get().await.map_err(database_error)?;
        let mut query = people::table
            .filter(people::tenant_id.eq(tenant))
            .into_boxed();
        if let Some(id) = after {
            query = query.filter(people::id.gt(id));
        }
        query
            .order(people::id.asc())
            .limit(limit)
            .select(Person::as_select())
            .load(&mut connection)
            .await
            .map_err(database_error)
    }

    pub async fn rename_person_and_team(
        &self,
        tenant: i32,
        id: i32,
        name: &str,
        team_name: &str,
    ) -> gqlift::Result<Person> {
        let mut connection = self.pool.get().await.map_err(database_error)?;
        // Commit both writes before releasing the connection to child resolvers.
        connection
            .transaction::<Person, diesel::result::Error, _>(async move |connection| {
                let person = diesel::update(
                    people::table
                        .filter(people::tenant_id.eq(tenant))
                        .filter(people::id.eq(id)),
                )
                .set(people::name.eq(name))
                .returning(Person::as_returning())
                .get_result(connection)
                .await?;
                diesel::update(
                    teams::table
                        .filter(teams::tenant_id.eq(tenant))
                        .filter(teams::id.eq(person.team_id)),
                )
                .set(teams::name.eq(team_name))
                .returning(Team::as_returning())
                .get_result::<Team>(connection)
                .await?;
                Ok(person)
            })
            .await
            .map_err(|error| {
                if matches!(error, diesel::result::Error::NotFound) {
                    ResolverError::builder()
                        .message("Person or team not found.")
                        .code("not_found")
                        .source(error)
                        .build()
                } else {
                    database_error(error)
                }
            })
    }

    pub async fn count(&self, tenant: i32) -> gqlift::Result<i64> {
        let mut connection = self.pool.get().await.map_err(database_error)?;
        self.queries.counts.fetch_add(1, Ordering::Relaxed);
        people::table
            .filter(people::tenant_id.eq(tenant))
            .count()
            .get_result(&mut connection)
            .await
            .map_err(database_error)
    }
}

impl Source for Database {
    type Context = Request;
    type Key = i32;
    type Value = Team;
    type Error = ResolverError;

    async fn fetch(&self, request: &Request, keys: &[i32]) -> SourceRows<i32, Team, ResolverError> {
        let mut connection = self.pool.get().await.map_err(database_error)?;
        self.queries.team_batches.fetch_add(1, Ordering::Relaxed);
        let rows = teams::table
            .filter(teams::tenant_id.eq(request.tenant_id))
            .filter(teams::id.eq_any(keys))
            .select(Team::as_select())
            .load(&mut connection)
            .await
            .map_err(database_error)?;
        Ok(rows.into_iter().map(|team| (team.id, Ok(team))).collect())
    }
}
