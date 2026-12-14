//! Tenant-scoped directory browsing with stable ID cursors and batched records.

use gqlift::ResolverError;
use gqlift_loader::{Loaded, try_rows};

use crate::{
    Api, Directory, Person,
    schema::{self, enums::PersonStatus, objects::people_page},
};

/// A page retains matching IDs; child fields load their records through the request cache.
pub struct PeoplePage {
    ids: Vec<String>,
    end_cursor: Option<String>,
    has_next_page: bool,
}

impl Directory {
    pub(super) fn page(
        &self,
        tenant: &str,
        first: i32,
        after: Option<&str>,
        search: Option<&str>,
        status: Option<PersonStatus>,
    ) -> gqlift::Result<PeoplePage> {
        if !(1..=100).contains(&first) {
            return Err(ResolverError::new(
                "Page size must be between 1 and 100.",
                "directory_page_size",
            ));
        }
        let search = search.map(str::to_lowercase);
        let people = self.0.lock().unwrap();
        let mut ids: Vec<_> = people
            .iter()
            .filter(|person| {
                person.tenant == tenant
                    && after.is_none_or(|cursor| person.id.as_str() > cursor)
                    && status.is_none_or(|status| person.status == status.as_str())
                    && search
                        .as_ref()
                        .is_none_or(|search| person.name.to_lowercase().contains(search))
            })
            .map(|person| person.id.clone())
            .collect();
        ids.sort_unstable();
        let limit = usize::try_from(first).expect("The page size is positive.");
        let has_next_page = ids.len() > limit;
        ids.truncate(limit);
        Ok(PeoplePage {
            end_cursor: ids.last().cloned(),
            ids,
            has_next_page,
        })
    }
}

impl schema::objects::people_page::Resolvers for Api {
    people_page::fields!(end_cursor, has_next_page);

    async fn resolve_nodes<'a>(
        &'a self,
        cx: people_page::context::Nodes<'a, Self>,
    ) -> gqlift::Result<Vec<Loaded<Person>>> {
        Ok(try_rows(cx.parent.ids.iter().map(|id| cx.loaders.load_ref(id))).await?)
    }
}

#[cfg(test)]
mod tests {
    use gqlift::ResolverContext;
    use gqlift_loader::Loader;
    use serde_json::{Value, json};

    use super::*;
    use crate::Request;

    fn execute(api: &Api, tenant: &'static str, variables: &Value) -> Value {
        let context = ResolverContext {
            request: Request { tenant },
            loaders: Loader::new(api.directory.clone()),
        };
        let mut output = Vec::new();
        futures::executor::block_on(schema::operations::people_directory::run_into(
            api,
            &context,
            variables,
            &mut output,
        ))
        .unwrap();
        serde_json::from_slice(&output).unwrap()
    }

    #[test]
    fn directory_pages_preserve_id_order_and_tenant_scope() {
        let api = Api {
            directory: Directory::demo(),
        };
        api.directory.0.lock().unwrap().reverse();
        assert_eq!(
            execute(&api, "demo", &json!({"first":1})),
            json!({"data":{"directory":{
                "nodes":[{"id":"1","name":"Ada","status":"ACTIVE"}], "endCursor":"1", "hasNextPage":true
            }}})
        );
        assert_eq!(
            execute(&api, "demo", &json!({"first":1,"after":"1"})),
            json!({"data":{"directory":{
                "nodes":[{"id":"2","name":"Grace","status":"ACTIVE"}], "endCursor":"2", "hasNextPage":false
            }}})
        );
        assert_eq!(
            execute(&api, "demo", &json!({"after":"2"})),
            json!({"data":{"directory":{
                "nodes":[], "endCursor":null, "hasNextPage":false
            }}})
        );
        assert_eq!(
            execute(&api, "other", &json!({}))["data"]["directory"]["nodes"],
            json!([
                {"id":"3","name":"Linus","status":"ACTIVE"}
            ])
        );
        assert_eq!(
            execute(&api, "demo", &json!({}))["data"]["directory"]["nodes"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn directory_filters_apply_before_pagination_and_observe_mutations() {
        let api = Api {
            directory: Directory::demo(),
        };
        let mut extra = api.directory.0.lock().unwrap()[0].clone();
        extra.id = "4".into();
        extra.name = "Adam".into();
        api.directory.0.lock().unwrap().push(extra);
        api.directory.set_status("demo", "1", "ARCHIVED").unwrap();
        assert_eq!(
            execute(&api, "demo", &json!({"first":1,"status":"ACTIVE"})),
            json!({"data":{"directory":{
                "nodes":[{"id":"2","name":"Grace","status":"ACTIVE"}], "endCursor":"2", "hasNextPage":true
            }}})
        );
        assert_eq!(
            execute(&api, "demo", &json!({"search":"AD","status":"ARCHIVED"})),
            json!({"data":{"directory":{
                "nodes":[{"id":"1","name":"Ada","status":"ARCHIVED"}], "endCursor":"1", "hasNextPage":false
            }}})
        );
        assert_eq!(
            execute(&api, "demo", &json!({"search":"ad","after":"1"}))["data"]["directory"]["nodes"],
            json!([
                {"id":"4","name":"Adam","status":"ACTIVE"}
            ])
        );
        assert_eq!(
            execute(&api, "demo", &json!({"search":"LIN"}))["data"]["directory"]["nodes"],
            json!([])
        );
        assert_eq!(
            execute(&api, "demo", &json!({"search":null,"status":null})),
            execute(&api, "demo", &json!({}))
        );
    }

    #[test]
    fn directory_search_matches_unicode_case_variants() {
        let api = Api {
            directory: Directory::demo(),
        };
        api.directory.rename("demo", "1", "Élodie").unwrap();
        for search in ["élO", "ÉLO"] {
            assert_eq!(
                execute(&api, "demo", &json!({"search":search}))["data"]["directory"]["nodes"],
                json!([
                    {"id":"1","name":"Élodie","status":"ACTIVE"}
                ])
            );
        }
    }

    #[test]
    fn directory_page_limits_are_field_errors() {
        let api = Api {
            directory: Directory::demo(),
        };
        for first in [-1, 0, 101] {
            let response = execute(&api, "demo", &json!({"first":first}));
            assert_eq!(response["data"], Value::Null);
            assert_eq!(
                response["errors"][0]["extensions"]["code"],
                "directory_page_size"
            );
            assert_eq!(response["errors"][0]["path"], json!(["directory"]));
        }
        assert!(
            execute(&api, "demo", &json!({"first":100}))
                .get("errors")
                .is_none()
        );
    }
}
