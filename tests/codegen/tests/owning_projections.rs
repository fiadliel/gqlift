//! Investigate owning model views using the existing execution contracts.
//!
//! The adapters here are test-only prototypes, not proposed public APIs. They
//! exercise `AsRef` for access, Arc for ownership, and Deref for existing fields!
//! helpers. Projections stay concrete until converted to Model, which erases
//! the owning adapter's type to admit multiple origins and allocates an Arc.
//! Calling `Projection::cloned` instead clones the viewed value directly.

use std::{
    borrow::Cow,
    ops::Deref,
    sync::{Arc, Mutex},
};

use futures::executor::block_on;
use gqlift::ResolverContext;

mod schema {
    gqlift::include_schema!("owning-projections.rs");
}

/// A concrete model handle whose owning adapter may have any source type.
struct Model<T: ?Sized>(Arc<dyn AsRef<T> + Send + Sync>);

impl<T: ?Sized + 'static> Model<T> {
    fn from_handle(owner: impl AsRef<T> + Send + Sync + 'static) -> Self {
        Self(Arc::new(owner))
    }

    fn project<U: ?Sized, F>(&self, select: F) -> Projection<Self, T, U, F>
    where
        F: for<'a> Fn(&'a T) -> &'a U,
    {
        Projection {
            owner: self.clone(),
            key: select,
            select: |value, select| select(value),
        }
    }
}

impl<T: ?Sized> Clone for Model<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: ?Sized> AsRef<T> for Model<T> {
    fn as_ref(&self) -> &T {
        self.0.as_ref().as_ref()
    }
}

impl<T: ?Sized> Deref for Model<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.as_ref()
    }
}

/// Ownership plus selection state; no borrowed pointer is stored.
struct Projection<O, T: ?Sized, U: ?Sized, K> {
    owner: O,
    key: K,
    select: for<'a> fn(&'a T, &K) -> &'a U,
}

impl<O: Clone, T: ?Sized, U: ?Sized, K: Clone> Clone for Projection<O, T, U, K> {
    fn clone(&self) -> Self {
        Self {
            owner: self.owner.clone(),
            key: self.key.clone(),
            select: self.select,
        }
    }
}

impl<O: AsRef<T>, T: ?Sized, U: ?Sized, K> Projection<O, T, U, K> {
    fn cloned(&self) -> U
    where
        U: Clone,
    {
        self.as_ref().clone()
    }

    fn project<V: ?Sized, F>(&self, select: F) -> Projection<Self, U, V, F>
    where
        Self: Clone,
        F: for<'a> Fn(&'a U) -> &'a V,
    {
        Projection {
            owner: self.clone(),
            key: select,
            select: |value, select| select(value),
        }
    }
}

impl<O: AsRef<T>, T: ?Sized, U: ?Sized, K> AsRef<U> for Projection<O, T, U, K> {
    fn as_ref(&self) -> &U {
        (self.select)(self.owner.as_ref(), &self.key)
    }
}

impl<O: AsRef<T>, T: ?Sized, U: ?Sized, K> Deref for Projection<O, T, U, K> {
    type Target = U;

    fn deref(&self) -> &U {
        self.as_ref()
    }
}

impl<O, T: ?Sized, U: ?Sized + 'static, K> From<Projection<O, T, U, K>> for Model<U>
where
    Projection<O, T, U, K>: AsRef<U> + Send + Sync + 'static,
{
    fn from(view: Projection<O, T, U, K>) -> Self {
        Self::from_handle(view)
    }
}

// Intentionally non-Clone: execution must retain these records, not copy them.
struct Person {
    name: String,
    address: Option<Address>,
    children: Option<Vec<Option<Person>>>,
    groups: Option<Vec<Option<Vec<Option<Person>>>>>,
    team: Arc<Team>,
}

struct Company {
    name: String,
    address: Address,
    location: Location,
    teams: Mutex<Vec<Arc<Team>>>,
    employee_count: Option<i64>,
}

enum Location {
    Office(Address),
    Remote(Arc<Team>),
}

struct Address {
    city: City,
}

struct City {
    name: String,
}

struct Team {
    name: String,
}

struct Api {
    person: Arc<Person>,
    company: Arc<Company>,
}

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
    type ModelPerson = Model<Person>;
    type ModelCompany = Model<Company>;
    type ModelAddress = Model<Address>;
    type ModelCity = Model<City>;
    type ModelTeam = Arc<Team>;
}

impl schema::objects::query::Resolvers for Api {
    fn resolve_person(
        &self,
        _cx: schema::objects::query::context::Person<'_, Self>,
    ) -> impl Future<Output = gqlift::Result<Model<Person>>> + Send {
        std::future::ready(Ok(Model::from_handle(Arc::clone(&self.person))))
    }

    fn resolve_company(
        &self,
        _cx: schema::objects::query::context::Company<'_, Self>,
    ) -> impl Future<Output = gqlift::Result<Model<Company>>> + Send {
        std::future::ready(Ok(Model::from_handle(Arc::clone(&self.company))))
    }
}

impl schema::objects::person::Resolvers for Api {
    schema::objects::person::fields!(
        name,
        address = |person| person.address.as_ref().map(|_| {
            person
                .project(|person| person.address.as_ref().unwrap())
                .into()
        }),
        children = |person| person.children.as_ref().map(|children| {
            children
                .iter()
                .enumerate()
                .map(|(index, child)| {
                    child.as_ref().map(|_| {
                        person
                            .project(move |person| {
                                person.children.as_ref().unwrap()[index].as_ref().unwrap()
                            })
                            .into()
                    })
                })
                .collect()
        }),
        groups = |person| person.groups.as_ref().map(|groups| {
            groups
                .iter()
                .enumerate()
                .map(|(group_index, group)| {
                    group.as_ref().map(|group| {
                        group
                            .iter()
                            .enumerate()
                            .map(|(index, child)| {
                                child.as_ref().map(|_| {
                                    person
                                        .project(move |person| {
                                            person.groups.as_ref().unwrap()[group_index]
                                                .as_ref()
                                                .unwrap()[index]
                                                .as_ref()
                                                .unwrap()
                                        })
                                        .into()
                                })
                            })
                            .collect()
                    })
                })
                .collect()
        }),
        team = |person| person.project(|p| &p.team).cloned(),
        uppercase_name = |person| person.name.to_uppercase().into(),
    );

    fn resolve_label<'a>(
        &'a self,
        cx: schema::objects::person::context::Label<'a, Self>,
    ) -> impl Future<Output = gqlift::Result<Cow<'a, str>>> + Send + 'a {
        let label = if cx.args.prefix.is_empty() {
            Cow::Borrowed(cx.parent.name.as_str())
        } else {
            Cow::Owned(format!("{}{}", cx.args.prefix, cx.parent.name))
        };
        std::future::ready(Ok(label))
    }
}

impl schema::objects::company::Resolvers for Api {
    schema::objects::company::fields!(
        name,
        address = |company| company.project(|company| &company.address).into(),
        teams = |company| company.teams.lock().unwrap().clone(),
        location = |company| match &company.location {
            Location::Office(_) => schema::unions::Location::Address(
                company
                    .project(|company| match &company.location {
                        Location::Office(address) => address,
                        Location::Remote(_) => unreachable!("immutable location variant"),
                    })
                    .into(),
            ),
            Location::Remote(team) => schema::unions::Location::Team(Arc::clone(team)),
        },
    );

    fn resolve_headcount(
        &self,
        cx: schema::objects::company::context::Headcount<'_, Self>,
    ) -> impl Future<Output = gqlift::Result<Option<i32>>> + Send {
        let count = cx
            .parent
            .employee_count
            .map(i32::try_from)
            .transpose()
            .map_err(|source| {
                gqlift::ResolverError::builder()
                    .message("Employee count exceeds GraphQL Int range.")
                    .code("count_overflow")
                    .source(source)
                    .build()
            });
        std::future::ready(count)
    }
}

impl schema::objects::address::Resolvers for Api {
    schema::objects::address::fields!(
        city = |address| address.project(|address| &address.city).into()
    );
}

impl schema::objects::city::Resolvers for Api {
    schema::objects::city::fields!(name);
}

impl schema::objects::team::Resolvers for Api {
    schema::objects::team::fields!(name);
}

fn address(city: &str) -> Address {
    Address {
        city: City { name: city.into() },
    }
}

fn api() -> Api {
    let team = Arc::new(Team {
        name: "Research".into(),
    });
    Api {
        person: Arc::new(Person {
            name: "Ada".into(),
            address: Some(address("Copenhagen")),
            children: Some(vec![
                Some(Person {
                    name: "Grace".into(),
                    address: Some(address("London")),
                    children: Some(vec![]),
                    groups: None,
                    team: Arc::clone(&team),
                }),
                None,
                Some(Person {
                    name: "Linus".into(),
                    address: None,
                    children: None,
                    groups: None,
                    team: Arc::clone(&team),
                }),
            ]),
            groups: Some(vec![
                Some(vec![
                    None,
                    Some(Person {
                        name: "Katherine".into(),
                        address: None,
                        children: None,
                        groups: None,
                        team: Arc::clone(&team),
                    }),
                ]),
                None,
                Some(vec![]),
            ]),
            team: Arc::clone(&team),
        }),
        company: Arc::new(Company {
            name: "Directory".into(),
            address: address("Oslo"),
            location: Location::Office(address("Berlin")),
            teams: Mutex::new(vec![team]),
            employee_count: Some(42),
        }),
    }
}

fn expected() -> serde_json::Value {
    serde_json::json!({
        "data": {
            "person": {
                "name": "Ada",
                "uppercaseName": "ADA",
                "label": "Dr. Ada",
                "team": {"name": "Research"},
                "groups": [[null, {"name": "Katherine"}], null, []],
                "address": {"city": {"name": "Copenhagen"}},
                "children": [
                    {
                        "name": "Grace",
                        "address": {"city": {"name": "London"}},
                        "children": [],
                    },
                    null,
                    {"name": "Linus", "address": null, "children": null},
                ],
            },
            "company": {
                "name": "Directory",
                "address": {"city": {"name": "Oslo"}},
                "location": {"__typename": "Address", "city": {"name": "Berlin"}},
                "teams": [{"name": "Research"}],
                "headcount": 42,
            },
        },
    })
}

#[test]
fn registered_and_interpreted_execution_share_concrete_views_across_origins() {
    let api = api();
    let context: ResolverContext = ResolverContext::default();
    let variables = serde_json::json!({});
    let registered = block_on(schema::operations::views::run(&api, &context, &variables)).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&registered.body).unwrap(),
        expected(),
    );

    let runtime_schema = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = runtime_schema
        .prepare(
            include_str!("../owning-projection-operations.graphql"),
            Some("Views"),
        )
        .unwrap();
    let interpreted = block_on(schema::dynamic::run(&api, &context, &plan, &variables)).unwrap();
    assert_eq!(interpreted.body, registered.body);
}

#[test]
fn handwritten_resolver_keeps_concrete_context_and_borrows_through_the_handle() {
    let api = api();
    let root = Model::from_handle(Arc::clone(&api.person));
    let label = block_on(schema::objects::person::Resolvers::resolve_label(
        &api,
        schema::objects::person::context::Label {
            parent: &root,
            args: schema::objects::person::args::Label::new(""),
            request: &(),
            loaders: &(),
            response: &gqlift::ResponsePolicy::STREAM,
        },
    ))
    .unwrap();
    std::assert_matches!(label, Cow::Borrowed(_));
    assert_eq!(label.as_ptr(), api.person.name.as_ptr());
}

#[test]
fn indexed_composed_views_retain_the_original_records_after_other_owners_drop() {
    let api = api();
    let weak = Arc::downgrade(&api.person);
    let root = Model::from_handle(Arc::clone(&api.person));
    let index = 0;
    let child =
        root.project(move |person| person.children.as_ref().unwrap()[index].as_ref().unwrap());
    let address = child.project(|person| person.address.as_ref().unwrap());
    let city = address.project(|address| &address.city);

    let original_child = api.person.children.as_ref().unwrap()[0].as_ref().unwrap();
    assert!(std::ptr::eq(child.as_ref(), original_child));
    assert!(std::ptr::eq(
        city.as_ref(),
        &raw const original_child.address.as_ref().unwrap().city,
    ));

    drop(api);
    drop(root);
    drop(child);
    drop(address);
    assert!(weak.upgrade().is_some());
    assert_eq!(city.as_ref().name, "London");
    drop(city);
    assert!(weak.upgrade().is_none());
}

#[test]
fn typed_as_ref_projection_needs_no_erased_wrapper_or_new_shared_allocation() {
    let api = api();
    let view = Projection {
        owner: Arc::clone(&api.person),
        key: 0,
        select: |person: &Person, index: &usize| {
            person.children.as_ref().unwrap()[*index].as_ref().unwrap()
        },
    };
    assert_eq!(Arc::strong_count(&api.person), 2);
    let child = api.person.children.as_ref().unwrap()[0].as_ref().unwrap();
    assert!(std::ptr::eq(view.as_ref(), child));
    drop(api);
    assert_eq!(view.as_ref().name, "Grace");
}

#[test]
fn cloned_returns_the_shared_member_and_releases_the_projected_parent() {
    let api = api();
    let weak = Arc::downgrade(&api.person);
    let root = Model::from_handle(Arc::clone(&api.person));
    let view = root.project(|person| &person.team);
    assert_eq!(Arc::strong_count(&root.0), 2);
    let copied_view = view.clone();
    assert_eq!(Arc::strong_count(&root.0), 3);
    assert!(std::ptr::eq(view.as_ref(), copied_view.as_ref()));

    let team: Arc<Team> = view.cloned();
    assert!(Arc::ptr_eq(&team, &api.person.team));
    drop(copied_view);
    drop(view);
    drop(root);
    drop(api);
    assert!(weak.upgrade().is_none());
    assert_eq!(team.name, "Research");
}

#[test]
fn unsized_views_use_an_owned_conversion_instead_of_cloned() {
    let api = api();
    let root = Model::from_handle(Arc::clone(&api.person));
    let name = root.project(|person| person.name.as_str());
    let owned: String = name.as_ref().to_owned();
    assert_eq!(name.as_ref().as_ptr(), api.person.name.as_ptr());
    drop(name);
    drop(root);
    drop(api);
    assert_eq!(owned, "Ada");
}

#[test]
fn locked_collections_return_a_snapshot_of_shared_handles() {
    let api = api();
    let root = Model::from_handle(Arc::clone(&api.company));
    let weak = Arc::downgrade(&api.company);
    let teams = block_on(schema::objects::company::Resolvers::resolve_teams(
        &api,
        schema::objects::company::context::Teams {
            parent: &root,
            args: (),
            request: &(),
            loaders: &(),
            response: &gqlift::ResponsePolicy::STREAM,
        },
    ))
    .unwrap();
    assert!(Arc::ptr_eq(&teams[0], &api.person.team));
    api.company.teams.lock().unwrap().clear();
    drop(root);
    drop(api);
    assert!(weak.upgrade().is_none());
    assert_eq!(teams[0].name, "Research");
}

#[test]
fn domain_variants_map_explicitly_to_graphql_union_variants() {
    let mut api = api();
    Arc::get_mut(&mut api.company).unwrap().location =
        Location::Remote(Arc::clone(&api.person.team));
    let context: ResolverContext = ResolverContext::default();
    let variables = serde_json::json!({});
    let response = block_on(schema::operations::views::run(&api, &context, &variables)).unwrap();
    let actual: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(
        actual["data"]["company"]["location"],
        serde_json::json!({
            "__typename": "Team", "name": "Research",
        })
    );
}

#[test]
fn fallible_conversion_uses_a_resolver_and_preserves_graphql_field_errors() {
    let mut api = api();
    Arc::get_mut(&mut api.company).unwrap().employee_count = Some(i64::MAX);
    let context: ResolverContext = ResolverContext::default();
    let variables = serde_json::json!({});
    let response = block_on(schema::operations::views::run(&api, &context, &variables)).unwrap();
    let actual: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(
        actual["data"]["company"]["headcount"],
        serde_json::Value::Null
    );
    assert_eq!(actual["data"]["company"]["name"], "Directory");
    assert_eq!(actual["errors"][0]["extensions"]["code"], "count_overflow");
    assert_eq!(
        actual["errors"][0]["path"],
        serde_json::json!(["company", "headcount"])
    );
}

#[test]
fn reusable_storage_retains_owners_until_reset_and_accepts_fresh_roots() {
    let mut storage = schema::operations::views::Storage::default();
    let context: ResolverContext = ResolverContext::default();
    let variables = serde_json::json!({});
    let inputs = schema::operations::views::decode(&variables).unwrap();
    for name in ["Ada", "New request"] {
        let mut api = api();
        Arc::get_mut(&mut api.person).unwrap().name = name.into();
        let weak = Arc::downgrade(&api.person);
        let response = block_on(schema::operations::views::execute(
            &api,
            &context,
            &inputs,
            &mut storage,
        ));
        let mut bytes = Vec::new();
        response.encode_into(&mut bytes).unwrap();
        let actual: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(actual["data"]["person"]["name"], name);
        drop(response);
        drop(api);
        assert!(weak.upgrade().is_some());
        storage.reset();
        assert!(weak.upgrade().is_none());
    }
}
