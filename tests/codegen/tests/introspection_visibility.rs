//! Per-request object visibility on both introspection paths.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "The test uses in-memory resolvers."
)]

use std::{
    borrow::Cow,
    sync::atomic::{AtomicUsize, Ordering},
};

use futures::executor::block_on;
use gqlift::{CachePolicy, ResolverContext, ResolverError};
use serde_json::{Value, json};

#[path = "support/response.rs"]
mod response;

#[path = "support/visible_schema.rs"]
mod visible_schema;

mod schema {
    gqlift::include_schema!("introspection-visibility.rs");
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    #[default]
    Public,
    Staff,
    NoRoot,
    EmptyRoot,
    Error,
    Denied,
    DenyData,
}

#[derive(Default)]
struct Api {
    checked: AtomicUsize,
    resolved: AtomicUsize,
}
struct Report {
    id: String,
}

impl schema::Schema for Api {
    type Request = Access;
    type Loaders = ();

    fn allow_introspection(&self, access: &Access) -> bool {
        *access != Access::Denied
    }

    fn visible_in_introspection(
        &self,
        access: &Access,
        ty: &'static schema::TypeInfo,
    ) -> gqlift::Result<bool> {
        self.checked.fetch_add(1, Ordering::Relaxed);
        assert_eq!(ty.kind, schema::TypeKind::Object);
        assert_eq!(ty.is_query_root(), ty.name == "Reads");
        assert_eq!(ty.is_mutation_root(), ty.name == "Writes");
        assert_eq!(ty.is_subscription_root(), ty.name == "Events");
        if *access == Access::Error && ty.name == "Report" {
            return Err(ResolverError::new("Policy failed", "policy_failed"));
        }
        if (*access == Access::NoRoot && ty.is_query_root())
            || (*access == Access::EmptyRoot && ty.name == "Catalog")
        {
            return Ok(false);
        }
        Ok(*access == Access::Staff
            || !(ty.is_mutation_root()
                || ty.is_subscription_root()
                || ty.directives()?.internal.is_some()))
    }

    fn authorize_field(
        &self,
        access: &Access,
        field: &'static schema::FieldInfo,
        _: &gqlift::ResponsePolicy,
    ) -> gqlift::Result<()> {
        if *access == Access::DenyData && field.coordinate == "Catalog.reports" {
            return Err(ResolverError::new("Denied", "forbidden"));
        }
        Ok(())
    }
}

impl schema::Models for Api {
    type Report = Report;
    type Person = Report;
    type Actor = ();
    type Catalog = ();
    type AuditLog = ();
}

impl schema::objects::reads::Resolvers for Api {
    async fn resolve_catalog(
        &self,
        _: schema::objects::reads::context::Catalog<'_, Self>,
    ) -> gqlift::Result<()> {
        self.resolved.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}
impl schema::objects::catalog::Resolvers for Api {
    async fn resolve_log(
        &self,
        _: schema::objects::catalog::context::Log<'_, Self>,
    ) -> gqlift::Result<Option<()>> {
        Ok(None)
    }
    async fn resolve_count(
        &self,
        _: schema::objects::catalog::context::Count<'_, Self>,
    ) -> gqlift::Result<i32> {
        Ok(1)
    }
    async fn resolve_audit(
        &self,
        _: schema::objects::catalog::context::Audit<'_, Self>,
    ) -> gqlift::Result<Option<schema::interfaces::AuditView<Self>>> {
        Ok(None)
    }
    async fn resolve_container(
        &self,
        _: schema::objects::catalog::context::Container<'_, Self>,
    ) -> gqlift::Result<Option<schema::interfaces::Container<Self>>> {
        Ok(None)
    }
    async fn resolve_group(
        &self,
        _: schema::objects::catalog::context::Group<'_, Self>,
    ) -> gqlift::Result<Option<schema::interfaces::Group<Self>>> {
        Ok(None)
    }
    async fn resolve_search(
        &self,
        _: schema::objects::catalog::context::Search<'_, Self>,
    ) -> gqlift::Result<Option<schema::unions::Search<Self>>> {
        Ok(None)
    }
    async fn resolve_private_search(
        &self,
        _: schema::objects::catalog::context::PrivateSearch<'_, Self>,
    ) -> gqlift::Result<Option<schema::unions::PrivateSearch<Self>>> {
        Ok(None)
    }
    async fn resolve_reports(
        &self,
        _: schema::objects::catalog::context::Reports<'_, Self>,
    ) -> gqlift::Result<Vec<Report>> {
        Ok(vec![Report { id: "1".into() }])
    }
    async fn resolve_obsolete<'a>(
        &'a self,
        _: schema::objects::catalog::context::Obsolete<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        Ok(None)
    }
}
impl schema::objects::actor::Resolvers for Api {
    async fn resolve_name<'a>(
        &'a self,
        _: schema::objects::actor::context::Name<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        Ok(None)
    }
}
impl schema::objects::audit_log::Resolvers for Api {
    async fn resolve_entries(
        &self,
        _: schema::objects::audit_log::context::Entries<'_, Self>,
    ) -> gqlift::Result<Vec<schema::unions::PrivateSearch<Self>>> {
        Ok(Vec::new())
    }
}
impl schema::objects::person::Resolvers for Api {
    async fn resolve_item(
        &self,
        _: schema::objects::person::context::Item<'_, Self>,
    ) -> gqlift::Result<Option<Report>> {
        Ok(None)
    }
    async fn resolve_content(
        &self,
        _: schema::objects::person::context::Content<'_, Self>,
    ) -> gqlift::Result<Option<Report>> {
        Ok(None)
    }
    schema::objects::person::fields!(id);
}
impl schema::objects::report::Resolvers for Api {
    async fn resolve_actor(
        &self,
        _: schema::objects::report::context::Actor<'_, Self>,
    ) -> gqlift::Result<Option<()>> {
        Ok(None)
    }
    async fn resolve_severity(
        &self,
        _: schema::objects::report::context::Severity<'_, Self>,
    ) -> gqlift::Result<Option<schema::enums::AuditSeverity>> {
        Ok(None)
    }
    schema::objects::report::fields!(id);
}
impl schema::objects::writes::Resolvers for Api {
    async fn resolve_refresh(
        &self,
        _: schema::objects::writes::context::Refresh<'_, Self>,
    ) -> gqlift::Result<bool> {
        Ok(true)
    }
}
impl schema::objects::events::Resolvers for Api {
    async fn subscribe_update<'a>(
        &'a self,
        _: schema::objects::events::context::Update<'a, Self>,
        (): &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, i32>> {
        Ok(Box::pin(futures::stream::empty()))
    }
}

fn verify(body: &[u8], access: Access) {
    let result: Value = serde_json::from_slice(body).unwrap();
    if matches!(
        access,
        Access::NoRoot | Access::EmptyRoot | Access::Error | Access::Denied
    ) {
        assert!(result.get("data").is_none());
        assert_eq!(
            result["errors"][0]["extensions"]["code"],
            if access == Access::Error {
                "policy_failed"
            } else {
                "introspection_disabled"
            }
        );
        return;
    }
    assert!(result.get("errors").is_none(), "{result}");
    let data = &result["data"];
    let staff = access == Access::Staff;
    assert_eq!(data["catalog"]["count"], 1);
    assert_eq!(data["__schema"]["queryType"]["name"], "Reads");
    for (field, name) in [("mutationType", "Writes"), ("subscriptionType", "Events")] {
        assert_eq!(
            data["__schema"][field],
            if staff {
                json!({"name":name})
            } else {
                Value::Null
            }
        );
    }
    visible_schema::validate(
        include_str!("../introspection-visibility.graphql"),
        &data["__schema"],
    );
    verify_types(data, staff);
}

fn verify_types(data: &Value, staff: bool) {
    let types = data["__schema"]["types"].as_array().unwrap();
    let names: Vec<_> = types
        .iter()
        .map(|ty| ty["name"].as_str().unwrap())
        .collect();
    let person = types.iter().find(|ty| ty["name"] == "Person").unwrap();
    // Both lose item, so Person still satisfies ReportContainer even though
    // neither satisfies Container for public callers.
    assert!(
        person["interfaces"]
            .as_array()
            .unwrap()
            .contains(&json!({"name":"ReportContainer"}))
    );
    for name in ["Container", "Group"] {
        let interface = types.iter().find(|ty| ty["name"] == name).unwrap();
        assert_eq!(
            interface["possibleTypes"]
                .as_array()
                .unwrap()
                .contains(&json!({"name":"Person"})),
            staff
        );
        assert_eq!(
            person["interfaces"]
                .as_array()
                .unwrap()
                .contains(&json!({"name":name})),
            staff
        );
    }
    for name in [
        "Report",
        "Writes",
        "Events",
        "UpdatePersonInput",
        "WriteMode",
        "Actor",
        "AuditSeverity",
        "AuditView",
        "AuditLog",
        "PrivateSearch",
        "PrivateFilter",
    ] {
        assert_eq!(names.contains(&name), staff, "{name}");
    }
    for name in [
        "Search",
        "Node",
        "Person",
        "ReportContainer",
        "SharedInput",
        "SharedMode",
        "FormatOptions",
        "__Type",
    ] {
        assert!(names.contains(&name), "{name}");
    }
    assert!(!names.contains(&"Unused"));
    for (field, name) in [
        ("privateUnion", "PrivateSearch"),
        ("writeInput", "UpdatePersonInput"),
        ("actor", "Actor"),
    ] {
        assert_eq!(
            data[field],
            if staff {
                json!({"name":name})
            } else {
                Value::Null
            }
        );
    }
    assert_eq!(
        data["hidden"],
        if staff {
            json!({"name":"Report"})
        } else {
            Value::Null
        }
    );
    for field in ["fields", "all"] {
        let fields = data["catalogType"][field].as_array().unwrap();
        assert_eq!(fields.contains(&json!({"name":"reports"})), staff);
        assert_eq!(fields.contains(&json!({"name":"audit"})), staff);
        assert_eq!(fields.contains(&json!({"name":"log"})), staff);
        assert_eq!(fields.contains(&json!({"name":"privateSearch"})), staff);
        assert_eq!(fields.contains(&json!({"name":"obsolete"})), field == "all");
    }
    for field in ["nodes", "results"] {
        let types = data[field]["possibleTypes"].as_array().unwrap();
        assert!(types.contains(&json!({"name":"Person"})));
        assert_eq!(types.contains(&json!({"name":"Report"})), staff);
    }
}

const DOCUMENT: &str = include_str!("../introspection-visibility-operations.graphql");

#[test]
fn decisions_are_recomputed_before_resolvers_with_reused_storage() {
    use schema::operations::discover;
    let api = Api::default();
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter.prepare(DOCUMENT, Some("Discover")).unwrap();
    let variables = json!({});
    let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
    let mut storage = schema::dynamic::Storage::default();
    let args = discover::decode(&variables).unwrap();
    let mut compiled = discover::Storage::default();
    for access in [
        Access::Public,
        Access::Staff,
        Access::NoRoot,
        Access::EmptyRoot,
        Access::Denied,
        Access::Error,
        Access::Public,
    ] {
        let context = ResolverContext::borrowed(&access, &());
        for dynamic in [false, true] {
            let mut body = Vec::new();
            api.checked.store(0, Ordering::Relaxed);
            api.resolved.store(0, Ordering::Relaxed);
            let result = if dynamic {
                block_on(schema::dynamic::execute(
                    &api,
                    context,
                    &inputs,
                    &mut storage,
                ))
                .encode_into(&mut body)
                .unwrap()
            } else {
                block_on(discover::execute(&api, context, &args, &mut compiled))
                    .encode_into(&mut body)
                    .unwrap()
            };
            verify(&body, access);
            if matches!(access, Access::Public | Access::Staff) {
                assert_eq!(api.checked.load(Ordering::Relaxed), 8);
                assert_eq!(api.resolved.load(Ordering::Relaxed), 1);
                assert_eq!(result.cache_policy, CachePolicy::NoStore);
            } else {
                assert_eq!(api.resolved.load(Ordering::Relaxed), 0);
                if access == Access::Denied {
                    assert_eq!(api.checked.load(Ordering::Relaxed), 0);
                }
            }
        }
    }
}

#[test]
fn ordinary_queries_keep_typename_and_authorization_without_visibility_checks() {
    let api = Api::default();
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter.prepare(DOCUMENT, Some("Ordinary")).unwrap();
    for access in [Access::Public, Access::DenyData] {
        let context = ResolverContext::borrowed(&access, &());
        let mut compiled = Vec::new();
        block_on(
            schema::registered::Operation::by_name("Ordinary")
                .unwrap()
                .run_into(&api, context, &json!({}), &mut compiled),
        )
        .unwrap();
        let mut dynamic = Vec::new();
        block_on(schema::dynamic::run_into(
            &api,
            context,
            &plan,
            &json!({}),
            &mut dynamic,
        ))
        .unwrap();
        response::assert_equivalent(&compiled, &dynamic);
        let result: Value = serde_json::from_slice(&compiled).unwrap();
        if access == Access::Public {
            assert_eq!(
                result,
                json!({"data":{"__typename":"Reads","catalog":{"reports":[{"__typename":"Report","id":"1"}]}}})
            );
        } else {
            assert_eq!(result["errors"][0]["path"], json!(["catalog", "reports"]));
            assert_eq!(result["errors"][0]["extensions"]["code"], "forbidden");
        }
    }
    assert_eq!(api.checked.load(Ordering::Relaxed), 0);
}
