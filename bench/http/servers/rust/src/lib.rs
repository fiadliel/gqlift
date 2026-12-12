//! A small registered-operation application using the documented public API.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "The in-memory example keeps the async contract used by real backends."
)]

use std::{
    borrow::Cow,
    collections::HashSet,
    sync::{Arc, Mutex},
};

use gqlift::{ResolverContext, ResolverError, input::Input};
use gqlift_loader::{self as loading, Loaded, Loader, Source, SourceRows};

/// Generated resolver traits and registered operations.
pub mod schema {
    gqlift::include_schema!();
}
/// Optional async-graphql adapter for HTTP benchmark comparisons.
#[cfg(feature = "async-graphql-server")]
pub mod async_graphql_server;
/// Fixed REST endpoint compared with an ordinary Axum handler.
#[cfg(feature = "server")]
pub mod rest;
/// Optional Axum adapter sharing the application and generic operation resolver.
#[cfg(feature = "server")]
pub mod server;
/// Users/posts benchmark matching the reference implementation's workload.
#[cfg(feature = "server")]
pub mod users_posts;

use schema::{
    enums::PersonStatus,
    objects::{mutation, person, query},
    operations::{people, rename_person, set_person_status, update_person},
};

/// Per-request tenant identity.
pub struct Request {
    /// Authenticated tenant used to scope directory reads and writes.
    pub tenant: &'static str,
}

/// An ordinary application record, retained by request-local loaded handles.
#[derive(Clone)]
pub struct Person {
    tenant: &'static str,
    id: String,
    name: String,
    status: String,
    note: Option<String>,
}

/// Shared backend state held by the API and each request's fresh loader source.
#[derive(Clone)]
pub struct Directory(Arc<Mutex<Vec<Person>>>, Option<Arc<Mutex<BatchStats>>>);

#[derive(Default)]
struct BatchStats {
    sizes: Vec<usize>,
    keys: HashSet<String>,
}

impl BatchStats {
    #[cfg(feature = "server")]
    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "calls": self.sizes.len(), "keys": self.sizes.iter().sum::<usize>(),
            "unique_keys": self.keys.len(), "batch_sizes": self.sizes,
        })
    }
}
impl Directory {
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
            None,
        )
    }

    #[cfg(feature = "server")]
    fn with_stats(&self, stats: Option<Arc<Mutex<BatchStats>>>) -> Self {
        Self(Arc::clone(&self.0), stats)
    }

    #[cfg(feature = "server")]
    fn benchmark(rows: usize) -> Self {
        let directory = Self::demo();
        for id in 4..rows + 2 {
            directory.0.lock().unwrap().push(Person {
                tenant: "demo",
                id: id.to_string(),
                name: format!("Person {id}"),
                status: "ACTIVE".into(),
                note: None,
            });
        }
        directory
    }

    #[cfg(feature = "server")]
    fn for_server() -> Result<Self, Box<dyn std::error::Error>> {
        let rows = std::env::var("GQLIFT_PEOPLE_ROWS")
            .unwrap_or_else(|_| "2".into())
            .parse::<usize>()?;
        if rows < 2 {
            return Err("GQLIFT_PEOPLE_ROWS must be at least 2".into());
        }
        Ok(Self::benchmark(rows))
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
        if let Some(stats) = &self.1 {
            let mut stats = stats.lock().unwrap();
            stats.sizes.push(keys.len());
            stats.keys.extend(keys.iter().cloned());
        }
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
    /// Shared directory used for writes and cloned into request-local loader sources.
    pub directory: Directory,
}
impl schema::Schema for Api {
    type Request = Request;
    type Loaders = Loader<Directory>;
    type ModelPerson = Loaded<Person>;
}

impl schema::objects::Query for Api {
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
        self.directory
            .update(cx.request.tenant, &input.id, name, status, note)?;
        Ok(cx.loaders.reload_ref(input.id.as_ref()).await?)
    }
    async fn resolve_rename_person<'a>(
        &'a self,
        cx: mutation::RenamePerson<'a, Self>,
    ) -> gqlift::Result<Loaded<Person>> {
        self.directory
            .rename(cx.request.tenant, cx.args.id, cx.args.name)?;
        Ok(cx.loaders.reload_ref(cx.args.id).await?)
    }
    async fn resolve_set_person_status<'a>(
        &'a self,
        cx: mutation::SetPersonStatus<'a, Self>,
    ) -> gqlift::Result<Loaded<Person>> {
        self.directory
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
    let context = ResolverContext::borrowed(&request, &loaders);
    let mut output = Vec::new();
    futures::executor::block_on(async {
        match operation {
            Operation::People => people::run_into(&api, context, variables, &mut output).await,
            Operation::RenamePerson => {
                rename_person::run_into(&api, context, variables, &mut output).await
            }
            Operation::UpdatePerson => {
                update_person::run_into(&api, context, variables, &mut output).await
            }
            Operation::SetPersonStatus => {
                set_person_status::run_into(&api, context, variables, &mut output).await
            }
        }
    })?;
    Ok(output)
}

/// Run the registered-only command-line example.
///
/// # Errors
/// Returns input, execution, or output errors.
pub fn run_cli() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let first = args.next();
    let (operation, variables) = if first.as_deref() == Some("rename-person") {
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
        .unwrap_or_else(|| serde_json::json!({"ids": ["1", "2"]}));
    let output = render(operation, &variables)?;
    println!("{}", std::str::from_utf8(&output)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send<T: Send>(_: &T) {}

    #[test]
    fn public_operation_api_applies_defaults_and_encodes_in_selection_order() {
        let bytes = render(Operation::People, &serde_json::json!({"ids": ["1", "2"]})).unwrap();
        assert_eq!(bytes, br#"{"data":{"people":[{"id":"1","name":"Hello, Ada","status":"ACTIVE"},{"id":"2","name":"Hello, Grace","status":"ACTIVE"}]}}"#);
        assert!(render(Operation::People, &serde_json::json!({"ids": null})).is_err());
    }

    #[test]
    fn registered_only_include_adds_the_optional_note_in_request_order() {
        let bytes = render(
            Operation::People,
            &serde_json::json!({"ids":["1"],"prefix":"","withNote":true}),
        )
        .unwrap();
        assert_eq!(bytes, br#"{"data":{"people":[{"id":"1","name":"Ada","status":"ACTIVE","note":"First programmer"}]}}"#);
    }

    #[test]
    fn request_context_filters_backend_rows_and_reports_missing_records() {
        let bytes = render(Operation::People, &serde_json::json!({"ids": ["3"]})).unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(body["data"].is_null());
        assert_eq!(body["errors"][0]["extensions"]["code"], "missing_record");
        assert_eq!(body["errors"][0]["path"], serde_json::json!(["people"]));
    }

    #[test]
    fn registered_only_mutations_update_the_directory_without_changing_old_responses() {
        let request = Request { tenant: "demo" };
        let api = Api {
            directory: Directory::demo(),
        };
        let loaders = Loader::new(api.directory.clone());
        let context = ResolverContext::borrowed(&request, &loaders);
        let before_variables = serde_json::json!({"ids":["1"],"prefix":""});
        let before_inputs = people::decode(&before_variables).unwrap();
        let mut before_storage = people::Storage::default();
        let before = futures::executor::block_on(people::execute(
            &api,
            context,
            &before_inputs,
            &mut before_storage,
        ));
        let variables = serde_json::json!({"id":"1","name":"Augusta"});
        let inputs = rename_person::decode(&variables).unwrap();
        let mut storage = rename_person::Storage::default();
        let after = futures::executor::block_on(rename_person::execute(
            &api,
            context,
            &inputs,
            &mut storage,
        ));
        let mut bytes = Vec::new();
        after.encode_into(&mut bytes).unwrap();
        assert_eq!(
            bytes,
            br#"{"data":{"renamePerson":{"id":"1","name":"Augusta","status":"ACTIVE"}}}"#
        );
        bytes.clear();
        before.encode_into(&mut bytes).unwrap();
        assert_eq!(
            bytes,
            br#"{"data":{"people":[{"id":"1","name":"Ada","status":"ACTIVE"}]}}"#
        );
        assert!(
            render(
                Operation::RenamePerson,
                &serde_json::json!({"id":"3","name":"Other"})
            )
            .unwrap()
            .starts_with(br#"{"data":null,"errors":["#)
        );
    }

    #[test]
    fn status_mutation_encodes_the_updated_benchmark_record() {
        let bytes = render(
            Operation::SetPersonStatus,
            &serde_json::json!({"id":"1","status":"ARCHIVED"}),
        )
        .unwrap();
        assert_eq!(
            bytes,
            br#"{"data":{"setPersonStatus":{"id":"1","name":"Ada","status":"ARCHIVED"}}}"#
        );
    }

    #[test]
    fn input_object_patch_preserves_omitted_values_and_clears_nullable_values() {
        // Native/wire binding parity and invalid input matrices belong to tests/codegen.
        let bytes = render(
            Operation::UpdatePerson,
            &serde_json::json!({"input":{"id":"1","status":"ARCHIVED","note":null}}),
        )
        .unwrap();
        assert_eq!(
            bytes,
            br#"{"data":{"updatePerson":{"id":"1","name":"Ada","status":"ARCHIVED","note":null}}}"#
        );
        let bytes = render(
            Operation::UpdatePerson,
            &serde_json::json!({"input":{"id":"1","name":"Augusta"}}),
        )
        .unwrap();
        assert_eq!(bytes, br#"{"data":{"updatePerson":{"id":"1","name":"Augusta","status":"ACTIVE","note":"First programmer"}}}"#);
        for (field, code) in [
            ("name", "person_name_required"),
            ("status", "person_status_required"),
        ] {
            let bytes = render(
                Operation::UpdatePerson,
                &serde_json::json!({"input":{"id":"1",(field):null}}),
            )
            .unwrap();
            assert!(std::str::from_utf8(&bytes).unwrap().contains(code));
        }
    }

    #[test]
    fn invalid_backend_status_is_a_field_error_with_a_retained_parse_cause() {
        let request = Request { tenant: "demo" };
        let api = Api {
            directory: Directory::demo(),
        };
        let loaders = Loader::new(api.directory.clone());
        api.directory.set_status("demo", "1", "UNKNOWN").unwrap();
        let variables = serde_json::json!({"ids":["1"]});
        let inputs = people::decode(&variables).unwrap();
        let mut storage = people::Storage::default();
        let context = ResolverContext::borrowed(&request, &loaders);
        let response =
            futures::executor::block_on(people::execute(&api, context, &inputs, &mut storage));
        assert_eq!(
            response.errors()[0].error.code(),
            Some("status_unavailable")
        );
        let cause = std::error::Error::source(&response.errors()[0].error)
            .unwrap()
            .downcast_ref::<gqlift::input::EnumParseError>()
            .unwrap();
        assert_eq!(cause.enum_name, "PersonStatus");
        assert_eq!(cause.value, "UNKNOWN");
        assert_eq!(
            response.errors()[0].message(),
            "The person has an unsupported status."
        );
    }

    #[test]
    fn native_and_json_inputs_use_the_same_reusable_operation_storage() {
        let request = Request { tenant: "demo" };
        let api = Api {
            directory: Directory::demo(),
        };
        let loaders = Loader::new(api.directory.clone());
        let mut storage = people::Storage::default();
        let context = ResolverContext::borrowed(&request, &loaders);
        let variables = serde_json::json!({"ids": ["2"], "prefix": "Hi, "});
        let mut outputs = Vec::new();
        for native in [false, true] {
            let inputs = if native {
                people::bind(
                    people::Variables::builder()
                        .ids(vec![Cow::Borrowed("2")])
                        .prefix("Hi, ")
                        .build(),
                )
                .unwrap()
            } else {
                people::decode(&variables).unwrap()
            };
            let future = people::execute(&api, context, &inputs, &mut storage);
            assert_send(&future);
            let response = futures::executor::block_on(future);
            let mut bytes = Vec::new();
            response.encode_into(&mut bytes).unwrap();
            outputs.push(bytes);
        }
        assert_eq!(outputs[0], outputs[1]);
        assert_eq!(
            outputs[0],
            br#"{"data":{"people":[{"id":"2","name":"Hi, Grace","status":"ACTIVE"}]}}"#
        );
    }
}
