//! End-to-end tests for `@semanticNonNull` resolvers, GraphQL completion, and `OpenAPI` contracts.
#![allow(
    clippy::unused_async_trait_impl,
    reason = "Test resolvers use the application API."
)]

use std::borrow::Cow;

use futures::{executor::block_on, stream};
use gqlift::{
    ResolverContext, ResolverError,
    contract::{ExecutionError, ScalarContract},
    scalar::{Error as ScalarError, Scalar, Value as ScalarValue},
    subscription::{Source, SourceEvent},
};
use gqlift_openapi::{
    Binding, Document, Endpoint, EndpointMetadata, Error, Method, OperationSchema, Response,
};
use serde_json::{Value, json};

#[allow(dead_code)]
mod schema {
    gqlift::include_schema!("semantic-non-null.rs");
}

/// Custom scalar codec for testing `@semanticNonNull` scalar projections and subscriptions.
pub struct Tag;

impl Scalar for Tag {
    type Value<'a> = Cow<'a, str>;

    fn parse(value: ScalarValue<'_>) -> Result<Self::Value<'_>, ScalarError> {
        match value {
            ScalarValue::String(text) => Ok(text),
            _ => Err(ScalarError::Custom {
                source: Box::new(ResolverError::from_code("invalid_tag")),
            }),
        }
    }

    fn serialize(value: Self::Value<'_>) -> Result<ScalarValue<'_>, ScalarError> {
        Ok(ScalarValue::String(value))
    }

    fn borrow<'a, 'input: 'a>(value: &'a Self::Value<'input>) -> Self::Value<'a> {
        Cow::Borrowed(value.as_ref())
    }
}

impl ScalarContract for Tag {
    fn json_input() -> Value {
        json!({"type": "string"})
    }

    fn json_output() -> Value {
        json!({"type": "string"})
    }
}

struct ItemModel {
    id: &'static str,
    label: &'static str,
    note: Option<&'static str>,
    tags: Vec<&'static str>,
    optional_tags: Option<Vec<&'static str>>,
    tag: Cow<'static, str>,
    fail_id: bool,
}

impl ItemModel {
    fn new(id: &'static str, label: &'static str, fail_id: bool) -> Self {
        Self {
            id,
            label,
            note: None,
            tags: vec!["a", "b"],
            optional_tags: Some(vec!["x"]),
            tag: Cow::Owned(format!("tag-{id}")),
            fail_id,
        }
    }
}

struct FoundModel {
    id: &'static str,
    label: &'static str,
}

struct MissingModel {
    reason: &'static str,
}

#[derive(Default)]
enum LookupMode {
    #[default]
    Found,
    Missing,
    Fail,
}

#[derive(Default)]
struct Api {
    fail_title: bool,
    fail_first_item_id: bool,
    nan_second_score: bool,
    lookup: LookupMode,
}

#[derive(Default)]
struct Request {
    deny: &'static [&'static str],
}

impl schema::Schema for Api {
    type Request = Request;
    type Loaders = ();

    fn authorize_field(
        &self,
        request: &Self::Request,
        field: &'static schema::FieldInfo,
        _: &gqlift::ResponsePolicy,
    ) -> gqlift::Result<()> {
        if request.deny.contains(&field.coordinate) {
            return Err(ResolverError::new("denied", "forbidden"));
        }
        Ok(())
    }
}

impl schema::Models for Api {
    type Item = ItemModel;
    type Found = FoundModel;
    type Missing = MissingModel;
}

impl schema::objects::query::Resolvers for Api {
    // Narrowed return type: `Cow<'a, str>` instead of `Option<Cow<'a, str>>`.
    async fn resolve_title<'a>(
        &'a self,
        _: schema::objects::query::context::Title<'a, Self>,
    ) -> Result<Cow<'a, str>, ResolverError> {
        if self.fail_title {
            return Err(ResolverError::new("title failed", "title_failed"));
        }
        Ok(Cow::Borrowed("Hello"))
    }

    async fn resolve_sibling<'a>(
        &'a self,
        _: schema::objects::query::context::Sibling<'a, Self>,
    ) -> Result<Cow<'a, str>, ResolverError> {
        Ok(Cow::Borrowed("ok"))
    }

    async fn resolve_item<'a>(
        &'a self,
        _: schema::objects::query::context::Item<'a, Self>,
    ) -> Result<ItemModel, ResolverError> {
        Ok(ItemModel::new("1", "Primary", self.fail_first_item_id))
    }

    // Narrowed return type: `Vec<ItemModel>` instead of `Option<Vec<Option<ItemModel>>>`.
    async fn resolve_items<'a>(
        &'a self,
        _: schema::objects::query::context::Items<'a, Self>,
    ) -> Result<Vec<ItemModel>, ResolverError> {
        Ok(vec![
            ItemModel::new("1", "First", self.fail_first_item_id),
            ItemModel {
                note: Some("kept"),
                ..ItemModel::new("2", "Second", false)
            },
        ])
    }

    // Narrowed return type: `Option<Vec<ItemModel>>` (levels: [1]).
    async fn resolve_nullable_list_non_null_items<'a>(
        &'a self,
        _: schema::objects::query::context::NullableListNonNullItems<'a, Self>,
    ) -> Result<Option<Vec<ItemModel>>, ResolverError> {
        Ok(Some(vec![ItemModel::new("10", "Ten", false)]))
    }

    // Narrowed return type: `Vec<Option<ItemModel>>` (levels: [0]).
    async fn resolve_non_null_list_nullable_items<'a>(
        &'a self,
        _: schema::objects::query::context::NonNullListNullableItems<'a, Self>,
    ) -> Result<Vec<Option<ItemModel>>, ResolverError> {
        Ok(vec![None, Some(ItemModel::new("20", "Twenty", false))])
    }

    async fn resolve_scores<'a>(
        &'a self,
        _: schema::objects::query::context::Scores<'a, Self>,
    ) -> Result<Vec<f64>, ResolverError> {
        Ok(vec![
            1.5,
            if self.nan_second_score { f64::NAN } else { 2.5 },
        ])
    }

    async fn resolve_named<'a>(
        &'a self,
        _: schema::objects::query::context::Named<'a, Self>,
    ) -> Result<schema::interfaces::Named<Self>, ResolverError> {
        Ok(schema::interfaces::Named::Item(ItemModel::new(
            "9",
            "NamedItem",
            self.fail_first_item_id,
        )))
    }

    async fn resolve_lookup<'a>(
        &'a self,
        _: schema::objects::query::context::Lookup<'a, Self>,
    ) -> Result<schema::unions::LookupResult<Self>, ResolverError> {
        match self.lookup {
            LookupMode::Fail => Err(ResolverError::new("lookup failed", "lookup_failed")),
            LookupMode::Missing => Ok(schema::unions::LookupResult::Missing(MissingModel {
                reason: "not found",
            })),
            LookupMode::Found => Ok(schema::unions::LookupResult::Found(FoundModel {
                id: "1",
                label: "Primary",
            })),
        }
    }

    async fn resolve_optional_item<'a>(
        &'a self,
        _: schema::objects::query::context::OptionalItem<'a, Self>,
    ) -> Result<Option<ItemModel>, ResolverError> {
        Ok(None)
    }
}

impl schema::objects::mutation::Resolvers for Api {
    async fn resolve_update_item<'a>(
        &'a self,
        cx: schema::objects::mutation::context::UpdateItem<'a, Self>,
    ) -> Result<ItemModel, ResolverError> {
        if cx.args.fail {
            return Err(ResolverError::new("update failed", "update_failed"));
        }
        Ok(ItemModel::new("42", "Updated", self.fail_first_item_id))
    }

    async fn resolve_second<'a>(
        &'a self,
        _: schema::objects::mutation::context::Second<'a, Self>,
    ) -> Result<Cow<'a, str>, ResolverError> {
        Ok(Cow::Borrowed("after"))
    }
}

impl schema::objects::subscription::Resolvers for Api {
    async fn subscribe_on_item<'a>(
        &'a self,
        _: schema::objects::subscription::context::OnItem<'a, Self>,
        (): &Self::Loaders,
    ) -> gqlift::Result<Source<'a, ItemModel>> {
        Ok(Box::pin(stream::iter([
            SourceEvent::Event(Ok(ItemModel::new("1", "Live", false))),
            SourceEvent::Event(Ok(ItemModel::new("2", "BrokenChild", true))),
            SourceEvent::Event(Err(ResolverError::new("stream item failed", "stream_fail"))),
        ])))
    }

    async fn subscribe_on_items<'a>(
        &'a self,
        _: schema::objects::subscription::context::OnItems<'a, Self>,
        (): &Self::Loaders,
    ) -> gqlift::Result<Source<'a, Vec<ItemModel>>> {
        Ok(Box::pin(stream::iter([
            SourceEvent::Event(Ok(vec![
                ItemModel::new("1", "First", false),
                ItemModel::new("2", "Second", true),
            ])),
            SourceEvent::Event(Err(ResolverError::new("list stream failed", "list_fail"))),
        ])))
    }

    async fn subscribe_on_tag<'a>(
        &'a self,
        _: schema::objects::subscription::context::OnTag<'a, Self>,
        (): &Self::Loaders,
    ) -> gqlift::Result<Source<'a, Cow<'a, str>>> {
        Ok(Box::pin(stream::iter([
            SourceEvent::Event(Ok(Cow::Borrowed("alpha"))),
            SourceEvent::Event(Err(ResolverError::new("tag stream failed", "tag_fail"))),
        ])))
    }
}

impl schema::objects::item::Resolvers for Api {
    async fn resolve_id<'a>(
        &'a self,
        cx: schema::objects::item::context::Id<'a, Self>,
    ) -> Result<Cow<'a, str>, ResolverError> {
        if cx.parent.fail_id {
            return Err(ResolverError::new("id failed", "id_failed"));
        }
        Ok(Cow::Borrowed(cx.parent.id))
    }

    // `fields!` projects non-Option leaf, list, and custom scalar fields to `@semanticNonNull`.
    schema::objects::item::fields!(label, note, tags, optional_tags, tag);
}

impl schema::objects::found::Resolvers for Api {
    schema::objects::found::fields!(id, label);
}

impl schema::objects::missing::Resolvers for Api {
    schema::objects::missing::fields!(reason);
}

fn run_overview(api: &Api) -> Value {
    block_on(async {
        let request = Request::default();
        let context = ResolverContext::borrowed(&request, &());
        let mut storage = schema::operations::overview::Storage::default();
        let response = schema::operations::overview::execute(api, context, &mut storage).await;
        let mut bytes = Vec::new();
        response.encode_into(&mut bytes).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    })
}

fn run_interpreted(api: &Api, query: &str, variables: &Value) -> Value {
    block_on(async {
        let validator = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
        let plan = validator.prepare(query, None).unwrap();
        let inputs = schema::dynamic::decode(&plan, variables).unwrap();
        let request = Request::default();
        let context = ResolverContext::borrowed(&request, &());
        let mut storage = schema::dynamic::Storage::default();
        let response = schema::dynamic::execute(api, context, &inputs, &mut storage).await;
        let mut bytes = Vec::new();
        response.encode_into(&mut bytes).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    })
}

const OVERVIEW_QUERY: &str = "{ title sibling item { id label note tags optionalTags tag } items { id label } nullableListNonNullItems { id } nonNullListNullableItems { id } scores named { __typename id label } }";

#[test]
fn graphql_execution_catches_errors_at_semantic_non_null_boundaries_without_bubbling() {
    let api = Api::default();
    let expected = json!({
        "data": {
            "title": "Hello",
            "sibling": "ok",
            "item": {
                "id": "1",
                "label": "Primary",
                "note": null,
                "tags": ["a", "b"],
                "optionalTags": ["x"],
                "tag": "tag-1"
            },
            "items": [
                { "id": "1", "label": "First" },
                { "id": "2", "label": "Second" }
            ],
            "nullableListNonNullItems": [{ "id": "10" }],
            "nonNullListNullableItems": [null, { "id": "20" }],
            "scores": [1.5, 2.5],
            "named": { "__typename": "Item", "id": "9", "label": "NamedItem" }
        }
    });
    assert_eq!(run_overview(&api), expected);
    assert_eq!(run_interpreted(&api, OVERVIEW_QUERY, &json!({})), expected);

    // Resolver failure on @semanticNonNull scalar + object + interface + non-null child of
    // @semanticNonNull list item + NaN float in @semanticNonNull(levels: [0, 1]) list:
    // every error stops at its @semanticNonNull boundary without bubbling to `data: null`.
    let failing = Api {
        fail_title: true,
        fail_first_item_id: true,
        nan_second_score: true,
        ..Api::default()
    };
    let registered = run_overview(&failing);
    let interpreted = run_interpreted(&failing, OVERVIEW_QUERY, &json!({}));
    for response in [registered, interpreted] {
        assert_eq!(
            response["data"],
            json!({
                "title": null,
                "sibling": "ok",
                "item": null,
                "items": [null, { "id": "2", "label": "Second" }],
                "nullableListNonNullItems": [{ "id": "10" }],
                "nonNullListNullableItems": [null, { "id": "20" }],
                "scores": [1.5, null],
                "named": null
            })
        );
        let paths: Vec<_> = response["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| error["path"].clone())
            .collect();
        assert_eq!(
            paths,
            vec![
                json!(["title"]),
                json!(["item", "id"]),
                json!(["items", 0, "id"]),
                json!(["scores", 1]),
                json!(["named", "id"]),
            ]
        );
    }
}

#[test]
fn mutation_root_semantic_non_null_does_not_bubble_or_abort_later_roots() {
    let query =
        "mutation UpdateItem($fail: Boolean!) { updateItem(fail: $fail) { id label } second }";
    let run_registered = |api: &Api, fail: bool| -> Value {
        block_on(async {
            let variables = json!({ "fail": fail });
            let inputs = schema::operations::update_item::decode(&variables).unwrap();
            let request = Request::default();
            let context = ResolverContext::borrowed(&request, &());
            let mut storage = schema::operations::update_item::Storage::default();
            let response =
                schema::operations::update_item::execute(api, context, &inputs, &mut storage).await;
            let mut bytes = Vec::new();
            response.encode_into(&mut bytes).unwrap();
            serde_json::from_slice(&bytes).unwrap()
        })
    };

    // Happy path.
    let ok_api = Api::default();
    let expected_ok = json!({
        "data": { "updateItem": { "id": "42", "label": "Updated" }, "second": "after" }
    });
    assert_eq!(run_registered(&ok_api, false), expected_ok);
    assert_eq!(
        run_interpreted(&ok_api, query, &json!({ "fail": false })),
        expected_ok
    );

    // Direct resolver error on @semanticNonNull mutation root: sets field to null, runs `second`.
    for response in [
        run_registered(&ok_api, true),
        run_interpreted(&ok_api, query, &json!({ "fail": true })),
    ] {
        assert_eq!(
            response["data"],
            json!({ "updateItem": null, "second": "after" })
        );
        assert_eq!(response["errors"][0]["path"], json!(["updateItem"]));
    }

    // Non-null child failure under @semanticNonNull mutation root: stops at `updateItem`, runs `second`.
    let child_fail = Api {
        fail_first_item_id: true,
        ..Api::default()
    };
    for response in [
        run_registered(&child_fail, false),
        run_interpreted(&child_fail, query, &json!({ "fail": false })),
    ] {
        assert_eq!(
            response["data"],
            json!({ "updateItem": null, "second": "after" })
        );
        assert_eq!(response["errors"][0]["path"], json!(["updateItem", "id"]));
    }
}

fn strip_locations(bytes: &[u8]) -> Value {
    let mut value: Value = serde_json::from_slice(bytes).unwrap();
    if let Some(errors) = value.get_mut("errors").and_then(Value::as_array_mut) {
        for error in errors {
            error.as_object_mut().unwrap().remove("locations");
        }
    }
    value
}

#[test]
fn subscriptions_support_semantic_non_null_objects_and_lists() {
    let api = Api::default();
    let request = Request::default();
    let validator = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let empty = json!({});

    // Object subscription (`onItem: Item @semanticNonNull`): registered and dynamic.
    let expected_item = vec![
        json!({ "data": { "onItem": { "id": "1", "label": "Live" } } }),
        json!({
            "data": { "onItem": null },
            "errors": [{ "message": "id failed", "path": ["onItem", "id"], "extensions": { "code": "id_failed" } }]
        }),
        json!({
            "data": { "onItem": null },
            "errors": [{ "message": "stream item failed", "path": ["onItem"], "extensions": { "code": "stream_fail" } }]
        }),
    ];
    let reg_item: Vec<Value> = block_on(async {
        let mut runner = schema::operations::on_item::run(&api, &request, &(), || {
            std::future::ready(Ok((Request::default(), ())))
        })
        .await
        .unwrap();
        let mut out = Vec::new();
        while let Some(event) = runner.next().await.unwrap() {
            out.push(serde_json::from_slice(&event.body).unwrap());
        }
        out
    });
    assert_eq!(reg_item, expected_item);

    let dyn_item: Vec<Value> = block_on(async {
        let plan = validator
            .prepare("subscription { onItem { id label } }", None)
            .unwrap();
        let inputs = schema::dynamic::decode(&plan, &empty).unwrap();
        let mut runner =
            schema::dynamic::subscription_on_item::run(&api, &request, &inputs, &(), || {
                std::future::ready(Ok((Request::default(), ())))
            })
            .await
            .unwrap();
        let mut out = Vec::new();
        while let Some(event) = runner.next().await.unwrap() {
            out.push(strip_locations(&event.body));
        }
        out
    });
    assert_eq!(dyn_item, expected_item);

    // List subscription (`onItems: [Item] @semanticNonNull(levels: [0, 1])`): registered and dynamic.
    let expected_items = vec![
        json!({
            "data": { "onItems": [{ "id": "1", "label": "First" }, null] },
            "errors": [{ "message": "id failed", "path": ["onItems", 1, "id"], "extensions": { "code": "id_failed" } }]
        }),
        json!({
            "data": { "onItems": null },
            "errors": [{ "message": "list stream failed", "path": ["onItems"], "extensions": { "code": "list_fail" } }]
        }),
    ];
    let reg_items: Vec<Value> = block_on(async {
        let mut runner = schema::operations::on_items::run(&api, &request, &(), || {
            std::future::ready(Ok((Request::default(), ())))
        })
        .await
        .unwrap();
        let mut out = Vec::new();
        while let Some(event) = runner.next().await.unwrap() {
            out.push(serde_json::from_slice(&event.body).unwrap());
        }
        out
    });
    assert_eq!(reg_items, expected_items);

    let dyn_items: Vec<Value> = block_on(async {
        let plan = validator
            .prepare("subscription { onItems { id label } }", None)
            .unwrap();
        let inputs = schema::dynamic::decode(&plan, &empty).unwrap();
        let mut runner =
            schema::dynamic::subscription_on_items::run(&api, &request, &inputs, &(), || {
                std::future::ready(Ok((Request::default(), ())))
            })
            .await
            .unwrap();
        let mut out = Vec::new();
        while let Some(event) = runner.next().await.unwrap() {
            out.push(strip_locations(&event.body));
        }
        out
    });
    assert_eq!(dyn_items, expected_items);
}

#[test]
fn subscriptions_support_semantic_non_null_custom_scalars() {
    let api = Api::default();
    let request = Request::default();
    let validator = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let empty = json!({});

    // Custom scalar subscription (`onTag: Tag @semanticNonNull`): exercises `borrow_scalar_at`.
    let expected_tags = vec![
        json!({ "data": { "onTag": "alpha" } }),
        json!({
            "data": { "onTag": null },
            "errors": [{ "message": "tag stream failed", "path": ["onTag"], "extensions": { "code": "tag_fail" } }]
        }),
    ];
    let reg_tags: Vec<Value> = block_on(async {
        let mut runner = schema::operations::on_tag::run(&api, &request, &(), || {
            std::future::ready(Ok((Request::default(), ())))
        })
        .await
        .unwrap();
        let mut out = Vec::new();
        while let Some(event) = runner.next().await.unwrap() {
            out.push(serde_json::from_slice(&event.body).unwrap());
        }
        out
    });
    assert_eq!(reg_tags, expected_tags);

    let dyn_tags: Vec<Value> = block_on(async {
        let plan = validator.prepare("subscription { onTag }", None).unwrap();
        let inputs = schema::dynamic::decode(&plan, &empty).unwrap();
        let mut runner =
            schema::dynamic::subscription_on_tag::run(&api, &request, &inputs, &(), || {
                std::future::ready(Ok((Request::default(), ())))
            })
            .await
            .unwrap();
        let mut out = Vec::new();
        while let Some(event) = runner.next().await.unwrap() {
            out.push(strip_locations(&event.body));
        }
        out
    });
    assert_eq!(dyn_tags, expected_tags);
}

#[test]
fn introspection_preserves_nullable_wire_types() {
    let api = Api::default();
    let body: Value = block_on(async {
        let request = Request::default();
        let context = ResolverContext::borrowed(&request, &());
        let variables = json!({});
        let inputs = schema::operations::wire_introspection::decode(&variables).unwrap();
        let mut storage = schema::operations::wire_introspection::Storage::default();
        let response =
            schema::operations::wire_introspection::execute(&api, context, &inputs, &mut storage)
                .await;
        let mut bytes = Vec::new();
        response.encode_into(&mut bytes).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    });
    let fields = body["data"]["__type"]["fields"].as_array().unwrap();
    let kind_of = |name: &str| {
        fields.iter().find(|field| field["name"] == name).unwrap()["type"]["kind"]
            .as_str()
            .unwrap()
    };
    assert_eq!(kind_of("title"), "SCALAR");
    assert_eq!(kind_of("sibling"), "NON_NULL");
    assert_eq!(kind_of("item"), "OBJECT");
    assert_eq!(kind_of("items"), "LIST");
    assert_eq!(kind_of("named"), "INTERFACE");
    assert_eq!(kind_of("lookup"), "UNION");
}

#[test]
fn openapi_schemas_and_on_null_treat_semantic_non_null_as_non_null() {
    // Response schemas strip nullability at @semanticNonNull levels only.
    let overview = OperationSchema::new(&schema::operations::overview::CONTRACT).unwrap();
    assert!(schema::operations::overview::CONTRACT.request_policy);
    let props = &overview.data["properties"];
    assert_eq!(props["title"]["type"], json!("string"));
    assert_eq!(props["item"]["type"], json!("object"));
    assert_eq!(
        props["item"]["properties"]["label"]["type"],
        json!("string")
    );
    assert_eq!(
        props["item"]["properties"]["note"]["type"],
        json!(["string", "null"])
    );
    assert_eq!(props["item"]["properties"]["tags"]["type"], json!("array"));
    assert_eq!(
        props["item"]["properties"]["tags"]["items"]["type"],
        json!("string")
    );
    assert_eq!(
        props["item"]["properties"]["optionalTags"]["type"],
        json!(["array", "null"])
    );
    assert_eq!(
        props["item"]["properties"]["optionalTags"]["items"]["type"],
        json!("string")
    );
    assert_eq!(
        props["item"]["properties"]["tag"]["$ref"],
        json!("#/$defs/Tag")
    );
    assert_eq!(props["items"]["type"], json!("array"));
    assert_eq!(props["items"]["items"]["type"], json!("object"));
    assert_eq!(
        props["nullableListNonNullItems"]["type"],
        json!(["array", "null"])
    );
    assert_eq!(
        props["nullableListNonNullItems"]["items"]["type"],
        json!("object")
    );
    assert_eq!(props["nonNullListNullableItems"]["type"], json!("array"));
    assert_eq!(
        props["nonNullListNullableItems"]["items"]["anyOf"][0]["type"],
        json!("object")
    );
    assert_eq!(
        props["nonNullListNullableItems"]["items"]["anyOf"][1],
        json!({"type": "null"})
    );
    assert_eq!(props["scores"]["type"], json!("array"));
    assert_eq!(props["scores"]["items"]["type"], json!("number"));
    // Interface field `named` is non-null discriminated `oneOf` (not wrapped in `anyOf: [..., null]`).
    assert!(props["named"].get("oneOf").is_some());
    assert!(props["named"].get("anyOf").is_none());

    // Projected @semanticNonNull root rejects `on_null`.
    let item_endpoint = Endpoint::<schema::operations::get_item::Op>::new("/item", &[])
        .unwrap()
        .project("item")
        .unwrap()
        .with_on_null(Response::empty(404))
        .unwrap();
    std::assert_matches!(
        item_endpoint.validate_http(),
        Err(Error::OnNullRequiresNullableProjection)
    );

    // Truly nullable root still allows `on_null`.
    let optional_endpoint =
        Endpoint::<schema::operations::optional_item::Op>::new("/optional", &[])
            .unwrap()
            .project("optionalItem")
            .unwrap()
            .with_on_null(Response::empty(404))
            .unwrap();
    optional_endpoint.validate_http().unwrap();
}

#[test]
fn openapi_branches_accept_semantic_non_null_unions_without_on_null() {
    // Semantically non-null union root supports `.branch(...)` directly without `on_null`.
    let lookup_endpoint = Endpoint::<schema::operations::lookup::Op>::new(
        "/items/{id}",
        &[Binding::Path {
            variable: "id",
            name: "id",
        }],
    )
    .unwrap()
    .with_method(Method::Get)
    .unwrap()
    .project("lookup")
    .unwrap()
    .branch("Found", Response::json(200))
    .unwrap()
    .branch("Missing", Response::json(404))
    .unwrap();
    lookup_endpoint.validate_http().unwrap();

    let mut document = Document::new("SemanticNonNull API", "1.0");
    document
        .route(
            Method::Get,
            "LookupItem",
            &lookup_endpoint,
            EndpointMetadata::default(),
        )
        .unwrap();
    let openapi = document.into_json().unwrap();
    let responses = &openapi["paths"]["/items/{id}"]["get"]["responses"];
    assert!(responses.get("200").is_some());
    assert!(responses.get("404").is_some());

    // Runtime branch selection on semantically non-null union + error rejection.
    block_on(async {
        let request = Request::default();
        let context = ResolverContext::borrowed(&request, &());
        let found_output = lookup_endpoint
            .run(&Api::default(), context)
            .path(&[("id", "1")])
            .call()
            .await
            .unwrap();
        assert!(!found_output.is_null);
        assert_eq!(found_output.typename, Some("Found"));
        let found_response = lookup_endpoint.respond(found_output).call().unwrap();
        assert_eq!(found_response.status(), 200);
        assert_eq!(
            serde_json::from_slice::<Value>(found_response.body()).unwrap(),
            json!({ "__typename": "Found", "id": "1", "label": "Primary" })
        );

        let missing_output = lookup_endpoint
            .run(
                &Api {
                    lookup: LookupMode::Missing,
                    ..Api::default()
                },
                context,
            )
            .path(&[("id", "2")])
            .call()
            .await
            .unwrap();
        assert!(!missing_output.is_null);
        assert_eq!(missing_output.typename, Some("Missing"));
        let missing_response = lookup_endpoint.respond(missing_output).call().unwrap();
        assert_eq!(missing_response.status(), 404);

        // When a @semanticNonNull resolver fails, OpenAPI rejects execution with ExecutionError::Fields.
        let failed = lookup_endpoint
            .run(
                &Api {
                    lookup: LookupMode::Fail,
                    ..Api::default()
                },
                context,
            )
            .path(&[("id", "3")])
            .call()
            .await
            .unwrap_err();
        std::assert_matches!(failed, ExecutionError::Fields { errors } if errors.len() == 1);
    });
}

#[test]
fn guard_denial_on_semantic_non_null_turns_field_null_without_bubbling() {
    let api = Api::default();
    let request = Request {
        deny: &["Query.title", "Item.label"],
    };

    // Registered execution: denied @semanticNonNull fields become null without bubbling.
    let registered: Value = block_on(async {
        let context = ResolverContext::borrowed(&request, &());
        let mut storage = schema::operations::overview::Storage::default();
        let response = schema::operations::overview::execute(&api, context, &mut storage).await;
        let mut bytes = Vec::new();
        response.encode_into(&mut bytes).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    });

    // Interpreted execution: identical non-bubbling denial behavior.
    let interpreted: Value = block_on(async {
        let validator = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
        let plan = validator.prepare(OVERVIEW_QUERY, None).unwrap();
        let variables = json!({});
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let context = ResolverContext::borrowed(&request, &());
        let mut storage = schema::dynamic::Storage::default();
        let response = schema::dynamic::execute(&api, context, &inputs, &mut storage).await;
        let mut bytes = Vec::new();
        response.encode_into(&mut bytes).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    });

    for response in [registered, interpreted] {
        assert_eq!(response["data"]["title"], json!(null));
        assert_eq!(response["data"]["sibling"], json!("ok"));
        assert_eq!(response["data"]["item"]["id"], json!("1"));
        assert_eq!(response["data"]["item"]["label"], json!(null));
        assert_eq!(response["data"]["items"][0]["label"], json!(null));
        assert_eq!(response["data"]["named"]["label"], json!(null));
        let codes: Vec<_> = response["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| error["extensions"]["code"].as_str().unwrap())
            .collect();
        assert!(codes.iter().all(|&code| code == "forbidden"));
        assert!(codes.len() >= 4);
    }

    // OpenAPI endpoint: guard denial on a @semanticNonNull root rejects execution with ExecutionError::Fields.
    let lookup_endpoint = Endpoint::<schema::operations::lookup::Op>::new(
        "/items/{id}",
        &[Binding::Path {
            variable: "id",
            name: "id",
        }],
    )
    .unwrap()
    .project("lookup")
    .unwrap();
    let deny_lookup = Request {
        deny: &["Query.lookup"],
    };
    block_on(async {
        let context = ResolverContext::borrowed(&deny_lookup, &());
        let failed = lookup_endpoint
            .run(&api, context)
            .path(&[("id", "1")])
            .call()
            .await
            .unwrap_err();
        std::assert_matches!(failed, ExecutionError::Fields { errors } if errors.len() == 1);
    });
}
