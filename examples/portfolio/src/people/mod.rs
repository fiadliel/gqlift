//! Resolve staff and follow their team memberships.

use gqlift_loader::{Source, SourceRows, try_rows};
use portfolio_directory::Person;

use crate::{
    Api, Request,
    schema::objects::{self, person, query},
};

#[derive(Default)]
pub(super) struct People;

impl Source for People {
    type Context = Request;
    type Key = String;
    type Value = Person;
    type Error = gqlift::ResolverError;

    async fn fetch(
        &self,
        request: &Request,
        ids: &[String],
    ) -> SourceRows<String, Person, Self::Error> {
        #[cfg(test)]
        request.batches.people.lock().unwrap().push(ids.to_vec());

        Ok(request
            .directory
            .people(ids)
            .map(|person| (person.id.to_owned(), Ok(person)))
            .collect())
    }
}

impl query::groups::People for Api {
    async fn resolve_people(
        &self,
        cx: query::People<'_, Self>,
    ) -> gqlift::Result<Vec<Self::ModelPerson>> {
        try_rows(
            cx.args
                .ids
                .iter()
                .map(|id| cx.loaders.people.load_ref(id.as_ref())),
        )
        .await
        .map_err(Into::into)
    }
}

impl objects::Person for Api {
    person::fields!(in crate::schema; id, name);

    async fn resolve_team(&self, cx: person::Team<'_, Self>) -> gqlift::Result<Self::ModelTeam> {
        Ok(cx.loaders.teams.load_ref(cx.parent.team_id).await?)
    }
}
