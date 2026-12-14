//! Serve both root team lookups and nested person-to-team relationships.

use gqlift_loader::{Source, SourceRows};
use portfolio_directory::Team;

use crate::{
    Api, Request,
    schema::objects::{query, team},
};

#[derive(Default)]
pub(super) struct Teams;

impl Source for Teams {
    type Context = Request;
    type Key = String;
    type Value = Team;
    type Error = gqlift::ResolverError;

    async fn fetch(
        &self,
        request: &Request,
        ids: &[String],
    ) -> SourceRows<String, Team, Self::Error> {
        #[cfg(test)]
        request.batches.teams.lock().unwrap().push(ids.to_vec());

        Ok(request
            .directory
            .teams(ids)
            .map(|team| (team.id.to_owned(), Ok(team)))
            .collect())
    }
}

impl query::groups::Teams for Api {
    async fn resolve_team(
        &self,
        cx: query::context::Team<'_, Self>,
    ) -> gqlift::Result<Self::ModelTeam> {
        Ok(cx.loaders.teams.load_ref(cx.args.id).await?)
    }
}

impl team::Resolvers for Api {
    team::fields!(id, name);
}
