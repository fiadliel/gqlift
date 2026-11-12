//! Cursor Connections are ordinary SDL objects backed by application models.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "The in-memory example keeps the resolver contract used by real backends."
)]

use std::borrow::Cow;

use gqlift::{ResolverContext, ResolverError};
use serde_json::Value;

mod schema {
    gqlift::include_schema!();
}

#[derive(Clone, Copy)]
struct Person {
    id: i32,
    name: &'static str,
}

impl Person {
    // A versioned identity token, not a row offset. Clients treat it as opaque.
    fn cursor(self) -> String {
        format!("person:v1:{}", self.id)
    }
}

fn decode_cursor(cursor: &str) -> gqlift::Result<i32> {
    cursor
        .strip_prefix("person:v1:")
        .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| ResolverError::new("Invalid person cursor.", "invalid_cursor"))
}

#[derive(Clone)]
struct PersonEdge {
    node: Person,
    cursor: String,
}

#[derive(Clone)]
struct PageInfo {
    has_next_page: bool,
    has_previous_page: bool,
    start_cursor: Option<String>,
    end_cursor: Option<String>,
}

struct PersonConnection {
    edges: Vec<PersonEdge>,
    page_info: PageInfo,
}

struct Api {
    // Kept in stable ID order. Filters would apply before cursor slicing.
    people: Vec<Person>,
}

impl Api {
    fn demo() -> Self {
        Self {
            people: vec![
                Person { id: 1, name: "Ada" },
                Person {
                    id: 2,
                    name: "Grace",
                },
                Person {
                    id: 3,
                    name: "Margaret",
                },
            ],
        }
    }
}

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
    type ModelPerson = Person;
    type ModelPersonEdge = PersonEdge;
    type ModelPersonConnection = PersonConnection;
    type ModelPageInfo = PageInfo;
}

impl schema::objects::Query for Api {
    async fn resolve_people<'a>(
        &'a self,
        cx: schema::objects::query::People<'a, Self>,
    ) -> gqlift::Result<PersonConnection> {
        // Zero is valid. The upper bound is this application's policy.
        if !(0..=100).contains(&cx.args.first) {
            return Err(ResolverError::new(
                "Page size must be between 0 and 100.",
                "page_size",
            ));
        }
        let limit = usize::try_from(cx.args.first).expect("Validated non-negative page size");
        // Decode once. A key bound still works if the referenced row is deleted.
        let after = cx.args.after.map(decode_cursor).transpose()?;
        // Fetch one extra row to detect continuation without counting the set.
        let mut rows = self
            .people
            .iter()
            .filter(|person| after.is_none_or(|id| person.id > id))
            .take(limit + 1)
            .copied()
            .collect::<Vec<_>>();
        let has_next_page = rows.len() > limit;
        rows.truncate(limit);
        let edges = rows
            .into_iter()
            .map(|node| PersonEdge {
                cursor: node.cursor(),
                node,
            })
            .collect::<Vec<_>>();
        let page_info = PageInfo {
            has_next_page,
            // Forward pagination may report false without a previous-page probe.
            has_previous_page: false,
            start_cursor: edges.first().map(|edge| edge.cursor.clone()),
            end_cursor: edges.last().map(|edge| edge.cursor.clone()),
        };
        Ok(PersonConnection { edges, page_info })
    }
}

// Ordinary member resolvers; no connection-specific code generation is needed.
impl schema::objects::PersonConnection for Api {
    schema::objects::person_connection::fields!(
        edges = |connection| connection.edges.clone(),
        page_info = |connection| connection.page_info.clone(),
    );
}

impl schema::objects::PersonEdge for Api {
    schema::objects::person_edge::fields!(node = |edge| edge.node, cursor);
}

impl schema::objects::PageInfo for Api {
    schema::objects::page_info::fields!(has_next_page, has_previous_page, start_cursor, end_cursor);
}

impl schema::objects::Person for Api {
    schema::objects::person::fields!(name);

    async fn resolve_id<'a>(
        &'a self,
        cx: schema::objects::person::Id<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Owned(cx.parent.id.to_string()))
    }
}

fn execute(api: &Api, variables: &Value) -> Result<Vec<u8>, gqlift::operation::Error> {
    let context: ResolverContext = ResolverContext::default();
    let response =
        futures::executor::block_on(schema::operations::people::run(api, &context, variables))?;
    Ok(response.body)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let variables: Value =
        serde_json::from_str(&std::env::args().nth(1).unwrap_or_else(|| "{}".into()))?;
    let output = execute(&Api::demo(), &variables)?;
    println!("{}", std::str::from_utf8(&output)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn query(api: &Api, variables: &Value) -> Value {
        serde_json::from_slice(&execute(api, variables).unwrap()).unwrap()
    }

    #[test]
    fn follows_returned_cursors_without_repeating_edges() {
        let api = Api::demo();
        let first = query(&api, &json!({}));
        assert_eq!(
            first["data"]["people"],
            json!({
                "edges": [
                    {"node":{"id":"1","name":"Ada"}, "cursor":"person:v1:1"},
                    {"node":{"id":"2","name":"Grace"}, "cursor":"person:v1:2"}
                ],
                "pageInfo": {"hasNextPage":true,"hasPreviousPage":false,
                    "startCursor":"person:v1:1","endCursor":"person:v1:2"}
            })
        );
        let second = query(
            &api,
            &json!({"after":first["data"]["people"]["pageInfo"]["endCursor"]}),
        );
        assert_eq!(
            second["data"]["people"],
            json!({
                "edges": [{"node":{"id":"3","name":"Margaret"},"cursor":"person:v1:3"}],
                "pageInfo": {"hasNextPage":false,"hasPreviousPage":false,
                    "startCursor":"person:v1:3","endCursor":"person:v1:3"}
            })
        );
        assert!(first.get("errors").is_none());
        assert!(second.get("errors").is_none());
    }

    #[test]
    fn zero_size_still_reports_whether_matching_rows_exist() {
        let response = query(&Api::demo(), &json!({"first":0}));
        assert_eq!(
            response["data"]["people"],
            json!({
                "edges":[], "pageInfo":{"hasNextPage":true,"hasPreviousPage":false,
                    "startCursor":null,"endCursor":null}
            })
        );
    }

    #[test]
    fn empty_sets_and_exhausted_cursors_have_no_boundary_cursors() {
        for (api, variables) in [
            (Api { people: vec![] }, json!({})),
            (Api::demo(), json!({"after":"person:v1:3"})),
            (Api::demo(), json!({"after":"person:v1:99"})),
            (Api::demo(), json!({"first":0,"after":"person:v1:3"})),
        ] {
            assert_eq!(
                query(&api, &variables)["data"]["people"],
                json!({
                    "edges":[], "pageInfo":{"hasNextPage":false,"hasPreviousPage":false,
                        "startCursor":null,"endCursor":null}
                })
            );
        }
    }

    #[test]
    fn exact_size_does_not_claim_an_extra_page() {
        let response = query(&Api::demo(), &json!({"first":3}));
        assert_eq!(
            response["data"]["people"]["edges"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert_eq!(response["data"]["people"]["pageInfo"]["hasNextPage"], false);
    }

    #[test]
    fn explicit_null_cursor_leaves_the_edge_set_unchanged() {
        let api = Api::demo();
        assert_eq!(query(&api, &json!({"after":null})), query(&api, &json!({})));
    }

    #[test]
    fn deleted_cursor_row_does_not_restart_pagination() {
        let mut api = Api::demo();
        let first = query(&api, &json!({}));
        let cursor = &first["data"]["people"]["pageInfo"]["endCursor"];
        api.people.retain(|person| person.id != 2);
        let next = query(&api, &json!({"after":cursor}));
        assert_eq!(
            next["data"]["people"],
            json!({
                "edges":[{"node":{"id":"3","name":"Margaret"},"cursor":"person:v1:3"}],
                "pageInfo":{"hasNextPage":false,"hasPreviousPage":false,
                    "startCursor":"person:v1:3","endCursor":"person:v1:3"}
            })
        );
        assert!(next.get("errors").is_none());
    }

    #[test]
    fn cursor_bounds_compare_numeric_keys_instead_of_strings() {
        let mut api = Api::demo();
        api.people.push(Person {
            id: 10,
            name: "Katherine",
        });
        let next = query(&api, &json!({"after":"person:v1:3"}));
        assert_eq!(
            next["data"]["people"]["edges"],
            json!([
                {"node":{"id":"10","name":"Katherine"},"cursor":"person:v1:10"}
            ])
        );
        let end = query(&api, &json!({"after":"person:v1:10"}));
        assert_eq!(end["data"]["people"]["edges"], json!([]));
        assert!(next.get("errors").is_none());
        assert!(end.get("errors").is_none());
    }

    #[test]
    fn malformed_cursors_are_field_errors() {
        for after in [
            "",
            "2",
            "other:v1:2",
            "person:v2:2",
            "person:v1:",
            "person:v1:missing",
            "person:v1:-1",
            "person:v1:+2",
            "person:v1:2 ",
            "person:v1:2147483648",
        ] {
            let response = query(&Api::demo(), &json!({"after":after}));
            assert_eq!(response["data"], Value::Null, "{after}");
            assert_eq!(response["errors"][0]["path"], json!(["people"]), "{after}");
            assert_eq!(
                response["errors"][0]["extensions"]["code"], "invalid_cursor",
                "{after}"
            );
        }
    }

    #[test]
    fn explicit_null_page_size_is_a_variable_coercion_error() {
        std::assert_matches!(
            execute(&Api::demo(), &json!({"first":null})),
            Err(gqlift::operation::Error::Input { .. })
        );
    }

    #[test]
    fn invalid_sizes_use_normal_graphql_field_errors() {
        for first in [-1, 101] {
            let response = query(&Api::demo(), &json!({"first":first}));
            assert_eq!(response["data"], Value::Null);
            assert_eq!(response["errors"][0]["path"], json!(["people"]));
            assert_eq!(response["errors"][0]["extensions"]["code"], "page_size");
        }
    }
}
