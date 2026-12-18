//! Definition-shaped schema annotations shared by every execution path.
#![allow(
    clippy::unused_async_trait_impl,
    reason = "Exercise generated resolver contracts."
)]

use std::{
    borrow::Cow,
    marker::PhantomData,
    sync::atomic::{AtomicUsize, Ordering},
};

use futures::executor::block_on;
use gqlift::{ResolverContext, ResolverError, input::Input};
use serde_json::{Value, json};

mod schema {
    gqlift::include_schema!("schema-directives.rs");
}
mod invalid {
    gqlift::include_schema!("schema-directives-invalid.rs");
}

static PARSES: AtomicUsize = AtomicUsize::new(0);

/// A scalar with an invariant lifetime, so metadata cannot rely on covariance.
pub struct Label;
/// The scalar's typed value.
#[derive(Clone, Debug)]
pub struct LabelValue<'a> {
    value: Cow<'a, str>,
    invariant: PhantomData<fn(&'a ()) -> &'a ()>,
}
impl gqlift::scalar::Scalar for Label {
    type Value<'a> = LabelValue<'a>;
    fn parse(value: gqlift::scalar::Value<'_>) -> Result<Self::Value<'_>, gqlift::scalar::Error> {
        PARSES.fetch_add(1, Ordering::SeqCst);
        match value {
            gqlift::scalar::Value::String(value) => Ok(LabelValue {
                value,
                invariant: PhantomData,
            }),
            value => Err(gqlift::scalar::Error::Type {
                expected: gqlift::scalar::Kind::String,
                actual: value.kind(),
            }),
        }
    }
    fn serialize(
        value: Self::Value<'_>,
    ) -> Result<gqlift::scalar::Value<'_>, gqlift::scalar::Error> {
        Ok(gqlift::scalar::Value::String(value.value))
    }
    fn borrow<'a, 'input: 'a>(value: &'a Self::Value<'input>) -> Self::Value<'a> {
        LabelValue {
            value: Cow::Borrowed(&value.value),
            invariant: PhantomData,
        }
    }
}

use schema::enums::Role;

struct Api;
impl schema::Schema for Api {
    type Request = Role;
    type Loaders = ();
}

impl schema::Models for Api {
    type Person = ();
}
impl schema::objects::query::Resolvers for Api {
    async fn resolve_secret<'a>(
        &'a self,
        cx: schema::objects::query::context::Secret<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        let annotations = cx.directives()?;
        assert!(std::ptr::eq(annotations, cx.directives()?));
        assert!(std::ptr::eq(
            annotations,
            schema::directives::metadata()
                .unwrap()
                .get("Query.secret")
                .unwrap()
        ));
        let auth = annotations.auth.unwrap();
        if *cx.request != auth.role {
            return Err(ResolverError::from_code("forbidden"));
        }
        Ok("secret".into())
    }
    async fn resolve_public<'a>(
        &'a self,
        cx: schema::objects::query::context::Public<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        let annotations = cx.directives().unwrap();
        assert!(annotations.auth.is_none());
        assert!(annotations.marker.is_some());
        assert_eq!(annotations.r#type.unwrap().r#type, 9);
        Ok("public".into())
    }
    async fn resolve_echo<'a>(
        &'a self,
        cx: schema::objects::query::context::Echo<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        assert_eq!(cx.directives().unwrap().auth.unwrap().role, Role::User);
        let Input::Value(value) = cx.args.value else {
            panic!("supplied argument")
        };
        Ok(Cow::Borrowed(value))
    }
    async fn resolve_person(
        &self,
        cx: schema::objects::query::context::Person<'_, Self>,
    ) -> gqlift::Result<()> {
        assert!(cx.directives().unwrap().is_empty());
        Ok(())
    }
}
impl schema::objects::person::Resolvers for Api {
    async fn resolve_id<'a>(
        &'a self,
        cx: schema::objects::person::context::Id<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        // Interface annotations remain on the interface; no implicit inheritance.
        assert!(cx.directives().unwrap().auth.is_none());
        Ok("1".into())
    }
}
impl schema::objects::mutation::Resolvers for Api {
    async fn resolve_write<'a>(
        &'a self,
        cx: schema::objects::mutation::context::Write<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        assert_eq!(cx.directives().unwrap().auth.unwrap().role, Role::Admin);
        Ok("written".into())
    }
}
impl schema::objects::subscription::Resolvers for Api {
    async fn subscribe_events<'a>(
        &'a self,
        cx: schema::objects::subscription::context::Events<'a, Self>,
        _setup_loaders: &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, Cow<'a, str>>> {
        assert_eq!(cx.directives().unwrap().auth.unwrap().role, Role::Admin);
        Err(ResolverError::from_code("unused_source"))
    }
}

#[test]
fn typed_values_preserve_wrappers_defaults_presence_and_order() {
    use schema::{directives::Directive, inputs::values::Choice};
    let metadata = schema::directives::metadata().unwrap();
    let secret = metadata.get("Query.secret").unwrap();
    assert!(std::ptr::eq(secret, metadata.get("Query.secret").unwrap()));
    assert_eq!(secret.len(), 3);
    assert_eq!(
        secret
            .into_iter()
            .map(|value| value.directive.name())
            .collect::<Vec<_>>(),
        ["tag", "auth", "tag"]
    );
    std::assert_matches!(secret.iter().nth(1).unwrap().directive, Directive::Auth(_));
    assert_eq!(
        secret
            .tag
            .iter()
            .map(|tag| tag.name.as_ref())
            .collect::<Vec<_>>(),
        ["before", "after"]
    );
    let auth = secret.auth.unwrap();
    assert_eq!(auth.role, Role::Admin);
    assert_eq!(auth.alternatives, [Role::User]); // singleton-to-list coercion
    assert_eq!(auth.explanation, None); // explicit null overrides default
    let Input::Value(matrix) = &auth.matrix else {
        panic!("matrix")
    };
    assert_eq!(
        matrix,
        &[Some(vec![Some(1)]), Some(vec![Some(2), None]), None]
    );
    let Input::Value(policy) = &auth.policy else {
        panic!("policy")
    };
    assert!(policy.enabled);
    assert_eq!(policy.note, Input::Null);
    assert_eq!(policy.default_note.as_deref(), Some("nested-default"));
    assert_eq!(policy.positive.as_ref().unwrap().get(), 3);
    let Input::Value(child) = &policy.child else {
        panic!("child")
    };
    assert!(!child.enabled);
    assert_eq!(child.note, Input::Missing);
    let Input::Value(Choice::Id(id)) = &policy.choice else {
        panic!("choice")
    };
    assert_eq!(id, "7");
    let Input::Value(label) = &auth.label else {
        panic!("label")
    };
    assert_eq!(label.value, "audit");

    let defaulted = metadata.get("Query.echo").unwrap().auth.unwrap();
    assert_eq!(defaulted.role, Role::User);
    assert_eq!(defaulted.alternatives, []);
    std::assert_matches!(defaulted.policy, Input::Missing);
    assert_eq!(defaulted.explanation.as_deref(), Some("default"));
    assert!(metadata.get("Query.person").unwrap().is_empty());
    assert!(std::ptr::eq(
        metadata.get("Query.person").unwrap(),
        metadata.get("Person.id").unwrap()
    ));
    assert!(metadata.get("Query.person").unwrap().unapplied.is_none());
    assert!(metadata.get("Query.missing").is_none());
    assert!(metadata.get("__Type").is_none());
    assert!(metadata.get("String").is_some());
    assert!(std::ptr::eq(
        metadata,
        schema::directives::metadata().unwrap()
    ));
    assert_eq!(PARSES.load(Ordering::SeqCst), 1);
}

#[test]
fn all_schema_locations_and_extension_origins_are_accessible() {
    let metadata = schema::directives::metadata().unwrap();
    assert_eq!(metadata.schema().tag.iter().next().unwrap().name, "schema");
    for (coordinate, name) in [
        ("Label", "scalar"),
        ("Role", "enum"),
        ("Role.ADMIN", "value"),
        ("Policy", "input"),
        ("Policy.note", "input-field"),
        ("Node", "interface"),
        ("Result", "union"),
        ("Query.echo(value:)", "argument"),
        ("@legacy", "security"),
    ] {
        assert_eq!(
            metadata
                .get(coordinate)
                .unwrap()
                .tag
                .iter()
                .next()
                .unwrap()
                .name,
            name
        );
    }
    let query = metadata.get("Query").unwrap();
    assert_eq!(
        query
            .tag
            .iter()
            .map(|value| value.name.as_ref())
            .collect::<Vec<_>>(),
        ["base", "extension"]
    );
    let original = query.iter().next().unwrap();
    let extended = query.iter().nth(1).unwrap();
    assert!(!original.is_extension);
    assert!(extended.is_extension);
    assert!(extended.extension.is_some());
    assert!(extended.source.unwrap().line > original.source.unwrap().line);
    assert!(
        extended
            .source
            .unwrap()
            .file
            .ends_with("schema-directives.graphql")
    );
    assert_eq!(
        metadata.get("Node.id").unwrap().auth.unwrap().role,
        Role::Admin
    );
    assert!(metadata.get("Person.id").unwrap().auth.is_none());
    let marker = metadata
        .get("Query.public")
        .unwrap()
        .iter()
        .find(|application| application.directive.name() == "marker")
        .unwrap();
    assert_eq!(marker.source.unwrap().column, 35); // preceding é occupies one column
}

#[test]
fn definitions_retain_descriptions_defaults_and_deprecation() {
    let definitions = schema::directives::DEFINITIONS;
    let auth = definitions
        .iter()
        .find(|value| value.name == "auth")
        .unwrap();
    assert!(!auth.repeatable);
    assert!(auth.description.unwrap().contains("role requirement"));
    assert!(auth.locations.contains(&"FIELD_DEFINITION"));
    let role = &auth.arguments[0];
    assert_eq!(role.name, "role");
    assert_eq!(role.ty, "Role!");
    assert_eq!(role.default_value, Some("USER"));
    assert_eq!(role.description, Some("Required role."));
    let legacy = definitions
        .iter()
        .find(|value| value.name == "legacy")
        .unwrap();
    assert!(legacy.is_deprecated);
    assert_eq!(legacy.deprecation_reason, Some("Use auth"));
    assert!(legacy.arguments[0].is_deprecated);
    assert_eq!(
        legacy.arguments[0].deprecation_reason,
        Some("No longer supported")
    );
    let metadata = schema::directives::metadata().unwrap();
    let annotation = metadata.get("@legacy(note:)").unwrap().deprecated.unwrap();
    assert_eq!(annotation.reason, "No longer supported");
    assert!(
        metadata
            .get("@legacy")
            .unwrap()
            .iter()
            .last()
            .unwrap()
            .is_extension
    );
}

#[test]
#[allow(
    clippy::clone_on_copy,
    reason = "Verify Clone methods coexist with identically named directive fields."
)]
fn directive_fields_cannot_shadow_view_methods_or_traits() {
    let metadata = schema::directives::metadata().unwrap();
    let annotations = metadata.get("Query.public").unwrap();
    assert_eq!(annotations.clone.unwrap().value, 7);
    assert!(annotations.clone_from.is_some());
    assert!(annotations.fmt.is_some());
    assert!(annotations.len.is_some());
    assert!(annotations.is_empty.is_some());
    assert!(annotations.values.is_some());
    assert!(annotations.new.is_some());
    assert!(annotations.into_iter.is_some());
    let mut ordered = Vec::new();
    for application in annotations {
        ordered.push(application.directive.name());
    }
    let borrowed = annotations
        .into_iter()
        .map(|application| application.directive.name())
        .collect::<Vec<_>>();
    assert_eq!(ordered, borrowed);
    assert_eq!(
        ordered,
        annotations
            .iter()
            .map(|application| application.directive.name())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        annotations
            .iter
            .iter()
            .map(|value| value.name.as_ref())
            .collect::<Vec<_>>(),
        ["first", "second"]
    );
    assert_eq!(annotations.iter.len(), 2);
    assert!(!annotations.iter.is_empty());
    assert_eq!(annotations.iter.into_iter().count(), 2);
    assert_eq!(annotations.len(), annotations.iter().count());
    assert!(!annotations.is_empty());
    assert_eq!(annotations.clone().len(), annotations.len());
    let mut copied = *metadata.get("Query.person").unwrap();
    copied.clone_from(annotations);
    assert_eq!(copied.len(), annotations.len());
    assert_ne!(format!("{annotations:?}"), "");
}

#[test]
fn invalid_custom_scalar_annotations_return_cached_errors_with_paths() {
    let first = invalid::directives::metadata().unwrap_err();
    let second = invalid::directives::metadata().unwrap_err();
    assert_eq!(first.path(), ["Query.value", "@range", "value"]);
    assert_eq!(first.code(), second.code());
    assert!(std::error::Error::source(&first).is_some());
}

fn run(interpreted: bool, name: &str, role: Role) -> Value {
    let mut output = Vec::new();
    let context = ResolverContext::borrowed(&role, &());
    let variables = json!({});
    if interpreted {
        let validator = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
        let plan = validator
            .prepare(
                include_str!("../schema-directive-operations.graphql"),
                Some(name),
            )
            .unwrap();
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let mut storage = schema::dynamic::Storage::default();
        block_on(schema::dynamic::execute(
            &Api,
            context,
            &inputs,
            &mut storage,
        ))
        .encode_into(&mut output)
        .unwrap();
    } else {
        block_on(
            schema::registered::Operation::by_name(name)
                .unwrap()
                .run_into(&Api, context, &variables, &mut output),
        )
        .unwrap();
    }
    serde_json::from_slice(&output).unwrap()
}

#[test]
fn resolver_access_is_shared_by_registered_interpreted_and_subscription_contexts() {
    for interpreted in [false, true] {
        assert_eq!(
            run(interpreted, "Read", Role::Admin),
            json!({"data": {"secret":"secret", "public":"public", "echo":"hello", "person":{"id":"1"}}})
        );
        let denied = run(interpreted, "Read", Role::User);
        assert!(denied["data"].is_null());
        assert_eq!(denied["errors"][0]["extensions"]["code"], "forbidden");
        assert_eq!(
            run(interpreted, "Write", Role::Admin),
            json!({"data":{"write":"written"}})
        );
    }
    let role = Role::Admin;
    let cx = schema::objects::subscription::context::Events::<Api> {
        parent: (),
        args: (),
        request: &role,
        response: &gqlift::ResponsePolicy::STREAM,
    };
    assert!(
        block_on(schema::objects::subscription::Resolvers::subscribe_events(
            &Api,
            cx,
            &()
        ))
        .is_err()
    );
}

#[test]
fn builtin_directive_constants_match_apollo_compiler() {
    use gqlift::wiring::directives::builtins;

    let schema =
        apollo_compiler::Schema::parse_and_validate("type Query { ok: Boolean }", "schema.graphql")
            .unwrap();
    let expected = [
        builtins::SKIP,
        builtins::INCLUDE,
        builtins::DEPRECATED,
        builtins::ONE_OF,
        builtins::SPECIFIED_BY,
    ];
    let built_ins: Vec<_> = schema
        .directive_definitions
        .values()
        .filter(|definition| definition.is_built_in())
        .collect();
    assert_eq!(built_ins.len(), expected.len());
    for (apollo, constant) in built_ins.into_iter().zip(expected) {
        assert_eq!(constant.name, apollo.name.as_str());
        assert_eq!(constant.description, apollo.description.as_deref());
        assert_eq!(constant.repeatable, apollo.repeatable);
        let locations: Vec<_> = apollo
            .locations
            .iter()
            .map(|location| location.name())
            .collect();
        assert_eq!(constant.locations, locations.as_slice());
        assert_eq!(constant.is_deprecated, apollo.directives.has("deprecated"));
        assert_eq!(
            constant.deprecation_reason,
            apollo
                .directives
                .get("deprecated")
                .and_then(|d| d.argument_by_name("reason", &schema).ok())
                .and_then(|v| v.as_str())
        );
        assert_eq!(constant.arguments.len(), apollo.arguments.len());
        for (actual_arg, apollo_arg) in constant.arguments.iter().zip(&apollo.arguments) {
            assert_eq!(actual_arg.name, apollo_arg.name.as_str());
            assert_eq!(actual_arg.description, apollo_arg.description.as_deref());
            assert_eq!(actual_arg.ty, apollo_arg.ty.to_string());
            let default = apollo_arg
                .default_value
                .as_ref()
                .map(|value| value.serialize().no_indent().to_string());
            assert_eq!(actual_arg.default_value, default.as_deref());
            assert_eq!(
                actual_arg.is_deprecated,
                apollo_arg.directives.has("deprecated")
            );
            assert_eq!(
                actual_arg.deprecation_reason,
                apollo_arg
                    .directives
                    .get("deprecated")
                    .and_then(|d| d.argument_by_name("reason", &schema).ok())
                    .and_then(|v| v.as_str())
            );
        }
    }
}
