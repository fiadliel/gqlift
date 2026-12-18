//! Direct-member resolvers preserve shapes and make object ownership explicit.

use std::{borrow::Cow, sync::Arc};

use futures::executor::block_on;
use gqlift::ResolverContext;

#[deny(clippy::allow_attributes, clippy::allow_attributes_without_reason)]
mod generated {
    gqlift::include_schema!("field-helpers.rs");
}
use generated::{enums::Status, objects::person::Resolvers as _};

#[derive(Clone)]
struct CoercedText(String);
impl std::ops::Deref for CoercedText {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

#[derive(Clone)]
struct Person {
    id: String,
    name: Arc<str>,
    coerced_name: CoercedText,
    note: Option<String>,
    age: Option<u16>,
    active: bool,
    rating: f64,
    r#type: &'static str,
    labels: Option<Vec<Option<String>>>,
    matrix: Option<Vec<Option<Vec<Option<i32>>>>>,
    statuses: Vec<Status>,
    child: Option<Arc<Child>>,
    descendants: Vec<Arc<Child>>,
    badge: Badge,
}
struct Child {
    id: String,
}
#[derive(Clone, Copy)]
struct Badge {
    rank: u8,
}
struct Api(Person);

impl generated::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl generated::Models for Api {
    type Person = Person;
    type Child = Arc<Child>;
    type Badge = Badge;
}
impl generated::objects::query::Resolvers for Api {
    fn resolve_person<'a>(
        &'a self,
        _cx: generated::objects::query::context::Person<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Person>> + Send + 'a {
        std::future::ready(Ok(self.0.clone()))
    }
}
// Resolve a multi-segment path from a different module, without any `schema` alias.
mod resolvers {
    use super::Api;

    impl crate::generated::objects::person::Resolvers for Api {
        crate::generated::objects::person::fields!(in crate::generated;
            id, display_name = name, coerced_name,
            note, age, active, rating, r#type,
            labels, matrix, statuses,
            child = |person| person.child.clone(),
            children = |person| person.descendants.clone(),
            badge = |person| person.badge,
        );

        fn resolve_lookup<'a>(
            &'a self,
            cx: crate::generated::objects::person::context::Lookup<'a, Self>,
        ) -> impl Future<Output = gqlift::Result<Option<std::borrow::Cow<'a, str>>>> + Send + 'a
        {
            std::future::ready(Ok(Some(std::borrow::Cow::Borrowed(cx.args.prefix))))
        }
    }
    impl crate::generated::objects::child::Resolvers for Api {
        crate::generated::objects::child::fields!(in crate::generated; id);
    }
    impl crate::generated::objects::badge::Resolvers for Api {
        crate::generated::objects::badge::fields!(in crate::generated; rank);
    }
}

fn person() -> Person {
    Person {
        id: "1".into(),
        name: "Ada".into(),
        coerced_name: CoercedText("coerced".into()),
        note: Some("borrowed note".into()),
        age: Some(37),
        active: true,
        rating: 1.5,
        r#type: "person",
        labels: Some(vec![Some("borrowed label".into()), None]),
        matrix: Some(vec![Some(vec![Some(1), None]), None, Some(vec![])]),
        statuses: Status::ALL.to_vec(),
        child: Some(Arc::new(Child { id: "2".into() })),
        descendants: vec![Arc::new(Child { id: "3".into() })],
        badge: Badge { rank: 4 },
    }
}

macro_rules! resolve_field {
    ($api:expr, $parent:expr, $method:ident, $context:ident) => {
        block_on(
            ($api).$method(generated::objects::person::context::$context {
                parent: $parent,
                args: (),
                request: &(),
                loaders: &(),
                response: &gqlift::ResponsePolicy::STREAM,
            }),
        )
        .unwrap()
    };
}

struct NonOptionalPerson {
    note: String,
    age: i8,
    labels: Vec<String>,
    matrix: Vec<Vec<i16>>,
}

struct NonOptionalApi;

impl generated::Schema for NonOptionalApi {
    type Request = ();
    type Loaders = ();
}

impl generated::Models for NonOptionalApi {
    type Person = NonOptionalPerson;
    type Child = Arc<Child>;
    type Badge = Badge;
}

impl NonOptionalApi {
    generated::objects::person::fields!(in crate::generated; note, age, labels, matrix);
}

#[test]
fn plain_contexts_keep_field_identity_and_borrowed_inputs() {
    use std::any::TypeId;

    use generated::objects::person::context::{DisplayName, Id};

    assert_ne!(
        TypeId::of::<Id<'static, Api>>(),
        TypeId::of::<DisplayName<'static, Api>>()
    );
    let api = Api(person());
    let cx = Id::<Api> {
        parent: &api.0,
        args: (),
        request: &(),
        loaders: &(),
        response: &gqlift::ResponsePolicy::STREAM,
    };
    assert!(cx.directives().unwrap().is_empty());
    assert_eq!(block_on(api.resolve_id(cx)).unwrap(), "1");
}

#[test]
fn nullable_fields_accept_non_optional_members_at_each_list_level() {
    let parent = NonOptionalPerson {
        note: "borrowed".into(),
        age: 37,
        labels: vec!["label".into()],
        matrix: vec![vec![1, i16::MIN], vec![]],
    };
    let note = resolve_field!(&NonOptionalApi, &parent, resolve_note, Note).unwrap();
    std::assert_matches!(note, Cow::Borrowed(_));
    assert_eq!(note.as_ptr(), parent.note.as_ptr());
    assert_eq!(
        resolve_field!(&NonOptionalApi, &parent, resolve_age, Age),
        Some(37)
    );
    let labels = resolve_field!(&NonOptionalApi, &parent, resolve_labels, Labels).unwrap();
    let label = labels[0].as_ref().unwrap();
    std::assert_matches!(label, Cow::Borrowed(_));
    assert_eq!(label.as_ptr(), parent.labels[0].as_ptr());
    assert_eq!(
        resolve_field!(&NonOptionalApi, &parent, resolve_matrix, Matrix),
        Some(vec![Some(vec![Some(1), Some(-32768)]), Some(vec![])]),
    );
}

#[test]
fn helpers_borrow_members_without_copying_text_and_preserve_nulls() {
    let api = Api(person());
    for present in [false, true] {
        let mut parent = person();
        if !present {
            parent.note = None;
            parent.age = None;
        }
        let id = resolve_field!(&api, &parent, resolve_id, Id);
        std::assert_matches!(id, Cow::Borrowed(_));
        assert_eq!(id.as_ptr(), parent.id.as_ptr());
        let name = resolve_field!(&api, &parent, resolve_display_name, DisplayName);
        std::assert_matches!(name, Cow::Borrowed(_));
        assert_eq!(name.as_ptr(), parent.name.as_ptr());
        let coerced = resolve_field!(&api, &parent, resolve_coerced_name, CoercedName);
        std::assert_matches!(coerced, Cow::Borrowed(_));
        assert_eq!(coerced.as_ptr(), parent.coerced_name.as_ptr());
        let note = resolve_field!(&api, &parent, resolve_note, Note);
        assert_eq!(note.as_deref(), parent.note.as_deref());
        if let Some(note) = note {
            std::assert_matches!(note, Cow::Borrowed(_));
            assert_eq!(note.as_ptr(), parent.note.as_ref().unwrap().as_ptr());
        }
        let age = resolve_field!(&api, &parent, resolve_age, Age);
        assert_eq!(age, parent.age.map(i32::from));
    }
}

#[test]
fn helpers_coexist_with_custom_resolvers() {
    use generated::objects::person::{self, Resolvers as _};

    let api = Api(person());
    let lookup = block_on(api.resolve_lookup(person::context::Lookup {
        parent: &api.0,
        args: person::args::Lookup::new("custom resolver"),
        request: &(),
        loaders: &(),
        response: &gqlift::ResponsePolicy::STREAM,
    }))
    .unwrap();
    assert_eq!(lookup.as_deref(), Some("custom resolver"));
}

#[test]
fn helpers_execute_with_normalized_names_keywords_and_scalar_outputs() {
    let api = Api(person());
    let mut storage = generated::operations::fields::Storage::default();
    let context = ResolverContext::borrowed(&(), &());
    let response = block_on(generated::operations::fields::execute(
        &api,
        context,
        &mut storage,
    ));
    let mut bytes = Vec::new();
    response.encode_into(&mut bytes).unwrap();
    assert_eq!(bytes, br#"{"data":{"person":{"id":"1","displayName":"Ada","coercedName":"coerced","note":"borrowed note","age":37,"active":true,"rating":1.5,"type":"person","labels":["borrowed label",null],"matrix":[[1,null],null,[]],"statuses":["ACTIVE","ARCHIVED"],"child":{"id":"2"},"children":[{"id":"3"}],"badge":{"rank":4}}}}"#);
}

#[test]
fn helpers_borrow_list_text_share_child_handles_and_preserve_absent_members() {
    let api = Api(person());
    for present in [false, true] {
        let mut parent = person();
        if !present {
            parent.labels = None;
            parent.matrix = None;
            parent.child = None;
            parent.descendants.clear();
        }
        let labels = resolve_field!(&api, &parent, resolve_labels, Labels);
        assert_eq!(labels.is_some(), present);
        if let Some(labels) = labels {
            let label = labels[0].as_ref().unwrap();
            std::assert_matches!(label, Cow::Borrowed(_));
            assert_eq!(
                label.as_ptr(),
                parent.labels.as_ref().unwrap()[0]
                    .as_ref()
                    .unwrap()
                    .as_ptr()
            );
            assert!(labels[1].is_none());
        }
        assert_eq!(
            resolve_field!(&api, &parent, resolve_matrix, Matrix),
            parent.matrix
        );
        let child = resolve_field!(&api, &parent, resolve_child, Child);
        assert_eq!(child.is_some(), present);
        if let Some(child) = child {
            assert!(Arc::ptr_eq(&child, parent.child.as_ref().unwrap()));
        }
        let children = resolve_field!(&api, &parent, resolve_children, Children);
        assert_eq!(children.len(), parent.descendants.len());
        for (child, original) in children.iter().zip(&parent.descendants) {
            assert!(Arc::ptr_eq(child, original));
        }
        assert_eq!(
            resolve_field!(&api, &parent, resolve_badge, Badge).rank,
            parent.badge.rank
        );
    }
}
