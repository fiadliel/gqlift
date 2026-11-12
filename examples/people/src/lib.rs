//! A small registered-operation application using the documented public API.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "The in-memory example keeps the async contract used by real backends."
)]

use std::{
    borrow::Cow,
    sync::{Arc, Mutex},
};

use gqlift::{ResolverContext, ResolverError, input::Input};
use gqlift_loader::{self as loading, Loaded, Loader, Source, SourceRows};
use snafu::Snafu;

/// Generated resolver traits and registered operations.
pub mod schema {
    gqlift::include_schema!();
}
mod directory;
/// Optional Axum adapter sharing the application and generic operation resolver.
#[cfg(feature = "server")]
pub mod server;
mod subscriptions;
pub use directory::PeoplePage;
use schema::{
    enums::PersonStatus,
    objects::{mutation, person, query},
    operations::{people, rename_person, set_person_status, update_person},
};
pub use subscriptions::{PersonChange, subscription_demo};

/// Per-request tenant identity.
pub struct Request {
    /// Authenticated tenant used to scope directory reads and writes.
    pub tenant: &'static str,
}

/// An ordinary application record, retained by request-local loaded handles.
#[derive(Clone, PartialEq, Eq)]
pub struct Person {
    tenant: &'static str,
    id: String,
    name: String,
    status: String,
    note: Option<String>,
}

/// Shared backend state held by the API and each request's fresh loader source.
#[derive(Clone)]
pub struct Directory(
    Arc<Mutex<Vec<Person>>>,
    Arc<Mutex<subscriptions::Subscribers>>,
);

#[derive(Debug, Snafu)]
enum CreatePersonError {
    #[snafu(display("person_id_required"))]
    IdRequired,
    #[snafu(display("person_name_required"))]
    NameRequired,
    #[snafu(display("person_exists: {id}"))]
    Exists { id: String },
}

impl From<CreatePersonError> for ResolverError {
    fn from(source: CreatePersonError) -> Self {
        let (code, message) = match &source {
            CreatePersonError::IdRequired => {
                ("person_id_required", "A person's ID cannot be empty.")
            }
            CreatePersonError::NameRequired => {
                ("person_name_required", "A person's name cannot be empty.")
            }
            CreatePersonError::Exists { .. } => {
                ("person_exists", "A person with this ID already exists.")
            }
        };
        Self::builder()
            .code(code)
            .message(message)
            .source(source)
            .build()
    }
}

impl Directory {
    fn create(&self, tenant: &'static str, id: &str, name: &str) -> gqlift::Result<()> {
        if id.is_empty() {
            return Err(CreatePersonError::IdRequired.into());
        }
        if name.trim().is_empty() {
            return Err(CreatePersonError::NameRequired.into());
        }
        let mut people = self.0.lock().unwrap();
        if people
            .iter()
            .any(|person| person.tenant == tenant && person.id == id)
        {
            return Err(CreatePersonError::Exists { id: id.into() }.into());
        }
        people.push(Person {
            tenant,
            id: id.into(),
            name: name.into(),
            status: "ACTIVE".into(),
            note: None,
        });
        drop(people);
        self.publish(tenant, id);
        Ok(())
    }
    /// Construct the in-memory example directory.
    #[must_use]
    pub fn demo() -> Self {
        Self(
            Arc::new(Mutex::new(
                [
                    ("demo", "1", "Ada"),
                    ("demo", "2", "Grace"),
                    ("other", "3", "Linus"),
                ]
                .into_iter()
                .map(|(tenant, id, name)| Person {
                    tenant,
                    id: id.into(),
                    name: name.into(),
                    status: "ACTIVE".into(),
                    note: Some("First programmer".into()),
                })
                .collect(),
            )),
            Arc::default(),
        )
    }

    fn rename(&self, tenant: &str, id: &str, name: &str) -> gqlift::Result<()> {
        let mut people = self.0.lock().unwrap();
        let person = people
            .iter_mut()
            .find(|person| person.tenant == tenant && person.id == id)
            .ok_or_else(|| {
                ResolverError::new("The requested record was not found.", "missing_record")
            })?;
        name.clone_into(&mut person.name);
        drop(people);
        self.publish(tenant, id);
        Ok(())
    }
    fn update(
        &self,
        tenant: &str,
        id: &str,
        name: Option<&str>,
        status: Option<&str>,
        note: Input<&str>,
    ) -> gqlift::Result<()> {
        let mut people = self.0.lock().unwrap();
        let person = people
            .iter_mut()
            .find(|person| person.tenant == tenant && person.id == id)
            .ok_or_else(|| {
                ResolverError::new("The requested record was not found.", "missing_record")
            })?;
        if let Some(name) = name {
            name.clone_into(&mut person.name);
        }
        if let Some(status) = status {
            status.clone_into(&mut person.status);
        }
        match note {
            Input::Missing => {}
            Input::Null => person.note = None,
            Input::Value(note) => person.note = Some(note.to_owned()),
        }
        drop(people);
        self.publish(tenant, id);
        Ok(())
    }
    fn set_status(&self, tenant: &str, id: &str, status: &str) -> gqlift::Result<()> {
        let mut people = self.0.lock().unwrap();
        let person = people
            .iter_mut()
            .find(|person| person.tenant == tenant && person.id == id)
            .ok_or_else(|| {
                ResolverError::new("The requested record was not found.", "missing_record")
            })?;
        status.clone_into(&mut person.status);
        drop(people);
        self.publish(tenant, id);
        Ok(())
    }
}

impl Source for Directory {
    type Error = gqlift::ResolverError;
    type Context = Request;
    type Key = String;
    type Value = Person;

    async fn fetch(
        &self,
        request: &Request,
        keys: &[String],
    ) -> SourceRows<String, Person, Self::Error> {
        let people = self.0.lock().unwrap();
        Ok(keys
            .iter()
            .filter_map(|id| {
                people
                    .iter()
                    .find(|person| person.tenant == request.tenant && person.id == *id)
                    .map(|person| (id.clone(), Ok(person.clone())))
            })
            .collect())
    }
}

/// Resolver implementation holding long-lived application services.
#[derive(Clone)]
pub struct Api {
    /// Shared directory cloned into ordinary requests' loader sources.
    pub directory: Directory,
}
impl schema::Schema for Api {
    type Request = Request;
    type Loaders = Loader<Directory>;
    type ModelPerson = Loaded<Person>;
    type ModelPeoplePage = PeoplePage;
    type ModelPersonChange = PersonChange;
}

impl schema::objects::Query for Api {
    async fn resolve_person<'a>(
        &'a self,
        cx: query::Person<'a, Self>,
    ) -> gqlift::Result<Loaded<Person>> {
        Ok(cx.loaders.load_ref(cx.args.id).await?)
    }
    async fn resolve_directory<'a>(
        &'a self,
        cx: query::Directory<'a, Self>,
    ) -> gqlift::Result<PeoplePage> {
        cx.loaders.source.page(
            cx.request.tenant,
            cx.args.first,
            cx.args.after,
            cx.args.search,
            cx.args.status,
        )
    }

    async fn resolve_people<'a>(
        &'a self,
        cx: query::People<'a, Self>,
    ) -> gqlift::Result<Vec<Loaded<Person>>> {
        Ok(loading::try_rows(
            cx.args
                .ids
                .iter()
                .map(|id| cx.loaders.load_ref(id.as_ref())),
        )
        .await?)
    }
}

impl schema::objects::Mutation for Api {
    async fn resolve_create_person<'a>(
        &'a self,
        cx: mutation::CreatePerson<'a, Self>,
    ) -> gqlift::Result<Loaded<Person>> {
        cx.loaders
            .source
            .create(cx.request.tenant, cx.args.id, cx.args.name)?;
        Ok(cx.loaders.reload_ref(cx.args.id).await?)
    }
    async fn resolve_update_person<'a>(
        &'a self,
        cx: mutation::UpdatePerson<'a, Self>,
    ) -> gqlift::Result<Loaded<Person>> {
        let input = cx.args.input;
        let name = input.name.as_ref().map(AsRef::as_ref).reject_null(|| {
            ResolverError::new("A person's name cannot be cleared.", "person_name_required")
        })?;
        let status = input.status.map(PersonStatus::as_str).reject_null(|| {
            ResolverError::new(
                "A person's status cannot be cleared.",
                "person_status_required",
            )
        })?;
        let note = input.note.as_ref().map(AsRef::as_ref);
        cx.loaders
            .source
            .update(cx.request.tenant, &input.id, name, status, note)?;
        Ok(cx.loaders.reload_ref(input.id.as_ref()).await?)
    }
    async fn resolve_rename_person<'a>(
        &'a self,
        cx: mutation::RenamePerson<'a, Self>,
    ) -> gqlift::Result<Loaded<Person>> {
        cx.loaders
            .source
            .rename(cx.request.tenant, cx.args.id, cx.args.name)?;
        Ok(cx.loaders.reload_ref(cx.args.id).await?)
    }
    async fn resolve_set_person_status<'a>(
        &'a self,
        cx: mutation::SetPersonStatus<'a, Self>,
    ) -> gqlift::Result<Loaded<Person>> {
        cx.loaders
            .source
            .set_status(cx.request.tenant, cx.args.id, cx.args.status.as_str())?;
        Ok(cx.loaders.reload_ref(cx.args.id).await?)
    }
}

impl schema::objects::Person for Api {
    person::fields!(id, note);

    async fn resolve_status<'a>(
        &'a self,
        cx: person::Status<'a, Self>,
    ) -> gqlift::Result<PersonStatus> {
        cx.parent
            .status
            .parse()
            .map_err(|cause: gqlift::input::EnumParseError| {
                ResolverError::builder()
                    .message("The person has an unsupported status.")
                    .code("status_unavailable")
                    .source(cause)
                    .build()
            })
    }

    async fn resolve_name<'a>(
        &'a self,
        cx: person::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(match cx.args.prefix {
            Some("") | None => Cow::Borrowed(&cx.parent.name),
            Some(prefix) => Cow::Owned(format!("{prefix}{}", cx.parent.name)),
        })
    }
}

#[derive(Clone, Copy)]
enum Operation {
    People,
    PeopleDirectory,
    RenamePerson,
    SetPersonStatus,
    UpdatePerson,
}

fn render(
    operation: Operation,
    variables: &serde_json::Value,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let request = Request { tenant: "demo" };
    let api = Api {
        directory: Directory::demo(),
    };
    let loaders = Loader::new(api.directory.clone());
    let context = ResolverContext { request, loaders };
    let response = futures::executor::block_on(async {
        match operation {
            Operation::People => people::run(&api, &context, variables).await,
            Operation::PeopleDirectory => {
                schema::operations::people_directory::run(&api, &context, variables).await
            }
            Operation::RenamePerson => rename_person::run(&api, &context, variables).await,
            Operation::UpdatePerson => update_person::run(&api, &context, variables).await,
            Operation::SetPersonStatus => set_person_status::run(&api, &context, variables).await,
        }
    })?;
    Ok(response.body)
}

/// Run the registered-only command-line example.
///
/// # Errors
/// Returns input, execution, or output errors.
pub fn run_cli() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let first = args.next();
    if first.as_deref() == Some("subscribe") {
        for output in futures::executor::block_on(subscription_demo())? {
            println!("{}", std::str::from_utf8(&output)?);
        }
        return Ok(());
    }
    let (operation, variables) = if first.as_deref() == Some("directory") {
        (Operation::PeopleDirectory, args.next())
    } else if first.as_deref() == Some("rename-person") {
        (Operation::RenamePerson, args.next())
    } else if first.as_deref() == Some("update-person") {
        (Operation::UpdatePerson, args.next())
    } else if first.as_deref() == Some("set-person-status") {
        (Operation::SetPersonStatus, args.next())
    } else {
        (Operation::People, first)
    };
    let variables = variables
        .map(|text| serde_json::from_str(&text))
        .transpose()?
        .unwrap_or_else(|| match operation {
            Operation::PeopleDirectory => serde_json::json!({}),
            _ => serde_json::json!({"ids": ["1", "2"]}),
        });
    let output = render(operation, &variables)?;
    println!("{}", std::str::from_utf8(&output)?);
    Ok(())
}
