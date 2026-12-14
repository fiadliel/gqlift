//! Translate GraphQL inputs and service outcomes at the application boundary.

use gqlift::ResolverError;
use portfolio_projects::RenameError;

use crate::{
    Api,
    schema::objects::{mutation, project, query},
};

impl query::groups::Projects for Api {
    async fn resolve_projects(
        &self,
        _: query::context::Projects<'_, Self>,
    ) -> gqlift::Result<Vec<Self::ModelProject>> {
        Ok(self.projects.list())
    }
}

impl mutation::groups::Projects for Api {
    async fn resolve_rename_project(
        &self,
        cx: mutation::context::RenameProject<'_, Self>,
    ) -> gqlift::Result<Self::ModelProject> {
        self.projects
            .rename(&cx.request.viewer, cx.args.id, cx.args.title)
            .map_err(|error| match error {
                RenameError::Missing => ResolverError::new("Project not found", "NOT_FOUND"),
                RenameError::Forbidden => {
                    ResolverError::new("Only the project lead can rename it", "FORBIDDEN")
                }
                RenameError::EmptyTitle => {
                    ResolverError::new("Enter a project title", "BAD_USER_INPUT")
                }
            })
    }
}

impl project::Resolvers for Api {
    project::fields!(id, title);

    async fn resolve_lead(
        &self,
        cx: project::context::Lead<'_, Self>,
    ) -> gqlift::Result<Self::ModelPerson> {
        Ok(cx.loaders.people.load_ref(cx.parent.lead_id).await?)
    }
}
