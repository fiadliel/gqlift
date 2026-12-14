impl schema::objects::Query for Api {
    async fn resolve_people(
        &self,
        _: schema::objects::query::People<'_, Self>,
    ) -> gqlift::Result<Vec<Person>> {
        Ok(people())
    }

    // snippet: add-interface
    // snippet: add-union
    // snippet: make-field-nullable
    // snippet: accept-input-object
}

impl schema::objects::Person for Api {
    schema::objects::person::fields!(id, name);
    // snippet: add-enum
}

impl schema::objects::Team for Api {
    schema::objects::team::fields!(id, name);
}

impl schema::objects::Mutation for Api {
    // snippet: add-mutation
}
