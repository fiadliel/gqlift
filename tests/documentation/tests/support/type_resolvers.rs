use schema::objects::{mutation, person, query, team};

impl query::Resolvers for Api {
    async fn resolve_people(
        &self,
        _: query::context::People<'_, Self>,
    ) -> gqlift::Result<Vec<Person>> {
        Ok(people())
    }

    // snippet: add-interface
    // snippet: add-union
    // snippet: make-field-nullable
    // snippet: accept-input-object
}

impl person::Resolvers for Api {
    person::fields!(id, name);
    // snippet: add-enum
}

impl team::Resolvers for Api {
    team::fields!(id, name);
}

impl mutation::Resolvers for Api {
    // snippet: add-mutation
}
