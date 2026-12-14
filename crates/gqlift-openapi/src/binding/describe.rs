//! `OpenAPI` parameter and request-body schema emission for validated bindings.

use gqlift::{
    contract::{OperationType, TextEncoding},
    wiring::input::{Expr, Scalar, Type},
};
use gqlift_http_contract::Source;
use serde_json::{Map, Value as Json, json};

use super::{Endpoint, non_null};

impl<O: OperationType> Endpoint<O> {
    pub(crate) fn describe_request_headers(&self) -> Vec<Json> {
        let mut parameters: Vec<_> = self
            .request_headers
            .iter()
            .map(|(name, definition)| {
                let mut parameter = definition.clone();
                parameter["name"] = json!(name);
                parameter["in"] = json!("header");
                parameter
            })
            .collect();
        if self.conditional_get {
            parameters.push(crate::conditional::request_parameter());
        }
        parameters
    }

    // Schema references have already been relocated by Document.
    pub(crate) fn describe(
        &self,
        variables: &Json,
        components: &Map<String, Json>,
    ) -> (Vec<Json>, Json, bool) {
        let mut parameters = Vec::new();
        let mut root = None;
        let mut properties = Map::new();
        let mut required = Vec::new();
        for parameter in &self.parameters {
            let variable = parameter.variable;
            let schema = variables["properties"][variable.name].clone();
            let is_required = !matches!(variable.ty, Type::Nullable(_))
                && matches!(variable.default, Expr::Missing);
            if parameter.source == Source::BodyRoot {
                // A missing body can supply a default, but a present body must be an object.
                root = Some((present_schema(schema, variable.ty), is_required));
                continue;
            }
            if parameter.source == Source::Body {
                properties.insert(parameter.name.clone(), schema);
                if is_required {
                    required.push(parameter.name.clone());
                }
                continue;
            }
            let mut entry = json!({"name":parameter.name, "in":parameter.source.location(),
                "required":parameter.source == Source::Path || is_required});
            // Parameter-level annotations survive nullable unwrapping and custom
            // text representations, which deliberately replace the value schema.
            for key in ["description", "deprecated", "x-deprecation-reason"] {
                if let Some(value) = schema.get(key) {
                    entry[key] = value.clone();
                }
            }
            if parameter.source == Source::QueryJson {
                entry["content"] = json!({"application/json":{"schema":schema}});
            } else {
                entry["schema"] = if let Some(representation) = &parameter.representation {
                    let mut leaf = non_null(variable.ty);
                    if let Type::List(item) = leaf {
                        leaf = non_null(*item);
                    }
                    let text_schema = if let Type::Custom(custom) = leaf {
                        [custom.name.to_owned(), format!("{}.Input", custom.name)]
                            .into_iter()
                            .find(|name| components.get(name) == Some(&representation.schema))
                            .map_or_else(
                                || representation.schema.clone(),
                                |name| json!({"$ref":format!("#/components/schemas/{name}")}),
                            )
                    } else {
                        representation.schema.clone()
                    };
                    if matches!(non_null(variable.ty), Type::List(_)) {
                        json!({"type":"array", "items":text_schema, "minItems":1})
                    } else {
                        text_schema
                    }
                } else {
                    text_schema(schema, variable.ty)
                };
                if parameter.source == Source::Path
                    && (matches!(variable.ty, Type::Scalar(Scalar::String | Scalar::Id))
                        || parameter
                            .representation
                            .as_ref()
                            .is_some_and(|r| r.encoding == TextEncoding::String))
                    && !parameter.representation.as_ref().is_some_and(|r| {
                        r.schema["minLength"]
                            .as_u64()
                            .is_some_and(|minimum| minimum >= 1)
                    })
                {
                    if entry["schema"].is_boolean() {
                        entry["schema"] =
                            json!({"allOf":[entry["schema"].take(), {"minLength":1}]});
                    } else {
                        let minimum = entry["schema"]["minLength"].as_u64().unwrap_or(0).max(1);
                        entry["schema"]["minLength"] = json!(minimum);
                    }
                }
                entry["style"] = json!(
                    if matches!(parameter.source, Source::Path | Source::Header) {
                        "simple"
                    } else {
                        "form"
                    }
                );
                entry["explode"] = json!(parameter.source == Source::Query);
            }
            parameters.push(entry);
        }
        if let Some((schema, required)) = root {
            return (parameters, schema, required);
        }
        let body_required = !required.is_empty();
        (
            parameters,
            json!({"type":"object", "properties":properties, "required":required, "additionalProperties":false}),
            body_required,
        )
    }
}

fn present_schema(mut schema: Json, ty: Type) -> Json {
    if let Type::Nullable(_) = ty {
        let default = schema.as_object_mut().and_then(|s| s.remove("default"));
        if let Some(types) = schema.get_mut("type").and_then(Json::as_array_mut) {
            types.retain(|ty| ty != "null");
            if types.len() == 1 {
                schema["type"] = types[0].clone();
            }
        } else {
            let mut inner = schema["anyOf"][0].take();
            if let (Some(outer), Some(object)) = (schema.as_object_mut(), inner.as_object_mut()) {
                outer.remove("anyOf");
                object.append(outer);
            }
            schema = inner;
        }
        if let Some(default) = default.filter(|value| !value.is_null()) {
            schema["default"] = default;
        }
    }
    schema
}

fn text_schema(schema: Json, ty: Type) -> Json {
    let mut schema = present_schema(schema, ty);
    if let Type::List(item) = non_null(ty) {
        schema["items"] = text_schema(schema["items"].take(), *item);
        schema["minItems"] = json!(1);
        if schema
            .get("default")
            .is_some_and(|value| value.as_array().is_some_and(Vec::is_empty))
        {
            schema.as_object_mut().unwrap().remove("default");
        }
    }
    schema
}
