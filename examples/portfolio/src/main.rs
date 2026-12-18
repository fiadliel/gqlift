//! Run registered queries and mutations against a small project portfolio.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "The in-memory services complete immediately behind async resolver and loader traits."
)]

use std::{error::Error, sync::Arc};

use gqlift::ResolverContext;
use gqlift_loader::{Loaded, Loader, loaders};
use portfolio_directory::{Directory, Person, Team};
use portfolio_projects::{Catalog, Project};
use serde_json::json;

mod people;
mod projects;
mod teams;

mod schema {
    gqlift::include_schema!();
}

struct Api {
    directory: Arc<Directory>,
    projects: Catalog,
}

struct Request {
    viewer: String,
    directory: Arc<Directory>,
    #[cfg(test)]
    batches: tests::Batches,
}

loaders! {
    #[derive(Default)]
    struct Loaders {
        people: Loader<people::People>,
        teams: Loader<teams::Teams>,
    }
}

impl schema::Schema for Api {
    type Request = Request;
    type Loaders = Loaders;
}

impl schema::Models for Api {
    type Person = Loaded<Person>;
    type Team = Loaded<Team>;
    type Project = Project;
}

impl Api {
    fn demo() -> Self {
        Self {
            directory: Arc::new(Directory::demo()),
            projects: Catalog::demo(),
        }
    }

    // In a server, take the viewer from the authenticated session.
    fn context(&self, viewer: &str) -> ResolverContext<Request, Loaders> {
        ResolverContext::new(
            Request {
                viewer: viewer.to_owned(),
                directory: Arc::clone(&self.directory),
                #[cfg(test)]
                batches: tests::Batches::default(),
            },
            Loaders::default(),
        )
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    futures::executor::block_on(demo())
}

async fn demo() -> Result<(), Box<dyn Error>> {
    use schema::operations::{portfolio, rename_project};

    let api = Api::demo();
    let before = portfolio::run(&api, &api.context("grace"), &json!({})).await?;
    println!("Portfolio\n{}", before.body_str()?);

    let variables = json!({"id": "compiler", "title": "Incremental compiler"});
    for viewer in ["grace", "ada"] {
        let response = rename_project::run(&api, &api.context(viewer), &variables).await?;
        println!("\nRename requested by {viewer}\n{}", response.body_str()?);
    }

    let after = portfolio::run(&api, &api.context("grace"), &json!({})).await?;
    println!("\nPortfolio after editing\n{}", after.body_str()?);
    Ok(())
}

#[cfg(test)]
mod tests;
