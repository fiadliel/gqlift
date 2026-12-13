use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::Document;
use crate::Error;

impl Document {
    /// Export the document after checking local schema and response references.
    ///
    /// You can reference components before registering them. All local schema
    /// and response references must resolve when you call this method. Validate
    /// external references and other `OpenAPI` or JSON Schema requirements
    /// separately.
    ///
    /// # Errors
    /// Returns an error if a local schema or response reference points to a
    /// missing component or a missing value within a component.
    pub fn into_json(mut self) -> Result<Value, Error> {
        let mut references = BTreeSet::new();
        if let Some(schemas) = self.value["components"]["schemas"].as_object_mut() {
            for schema in schemas.values_mut() {
                schema_references(schema, &mut references);
            }
        }
        if let Some(responses) = self.value["components"]
            .get_mut("responses")
            .and_then(Value::as_object_mut)
        {
            for response in responses.values_mut() {
                route_references(response, &mut references);
            }
        }
        if let Some(paths) = self.value["paths"].as_object_mut() {
            for path in paths.values_mut().filter_map(Value::as_object_mut) {
                for operation in path.values_mut() {
                    route_references(operation, &mut references);
                }
            }
        }
        for reference in references {
            let pointer = reference_pointer(&reference);
            if pointer
                .as_deref()
                .and_then(|pointer| self.value.pointer(pointer))
                .is_none()
            {
                let kind = if reference.starts_with("#/components/responses/") {
                    "response"
                } else {
                    "schema"
                };
                return Err(Error::message(format!(
                    "Unresolved {kind} component reference: {reference}"
                )));
            }
        }
        Ok(self.value)
    }
}

// URI-fragment decoding precedes JSON Pointer decoding (handled by Value::pointer).
fn reference_pointer(reference: &str) -> Option<String> {
    let mut bytes = reference.strip_prefix('#')?.bytes();
    let mut pointer = Vec::new();
    while let Some(byte) = bytes.next() {
        let byte = if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            u8::try_from(high * 16 + low).ok()?
        } else {
            byte
        };
        pointer.push(byte);
    }
    String::from_utf8(pointer).ok()
}

// Inspect schema positions, not literal examples/defaults or maps of property names.
fn schema_references(schema: &mut Value, references: &mut BTreeSet<String>) {
    crate::schema::visit_schema(schema, &mut |object| {
        if let Some(Value::String(reference)) = object.get("$ref") {
            component_reference(reference, references);
        }
        if let Some(mapping) = object
            .get("discriminator")
            .and_then(|value| value.get("mapping"))
            .and_then(Value::as_object)
        {
            for reference in mapping.values().filter_map(Value::as_str) {
                component_reference(reference, references);
            }
        }
    });
}

fn component_reference(reference: &str, references: &mut BTreeSet<String>) {
    if reference.starts_with("#/components/schemas/") {
        references.insert(reference.into());
    }
}

fn route_references(value: &mut Value, references: &mut BTreeSet<String>) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    if let Some(Value::String(reference)) = object.get("$ref")
        && reference.starts_with("#/components/responses/")
    {
        references.insert(reference.clone());
    }
    for (key, value) in object {
        match key.as_str() {
            "schema" | "itemSchema" => schema_references(value, references),
            "parameters" => {
                if let Some(parameters) = value.as_array_mut() {
                    for parameter in parameters {
                        route_references(parameter, references);
                    }
                }
            }
            "requestBody" => route_references(value, references),
            "responses" | "headers" | "content" => {
                if let Some(entries) = value.as_object_mut() {
                    for entry in entries.values_mut() {
                        route_references(entry, references);
                    }
                }
            }
            _ => {}
        }
    }
}

pub(super) fn rewrite(value: &mut Value, prefix: &str) {
    crate::schema::visit_schema(value, &mut |object| {
        if let Some(Value::String(reference)) = object.get_mut("$ref")
            && let Some(name) = reference.strip_prefix("#/$defs/")
        {
            *reference = format!("{prefix}{name}");
        }
    });
}

pub(super) fn output_component(name: &str, endpoint_id: &str, shared: &BTreeSet<String>) -> String {
    // Check shared names first: only generated fragment-scope names may reach the split below.
    if shared.contains(name) {
        return name.into();
    }
    // Fragment names are GraphQL identifiers (no dots). Internal fragment-scope
    // prefixes distinguish their generated discriminator targets from endpoint scopes.
    if let Some(name) = name.strip_prefix("Fragment.") {
        let (fragment, generated) = name.split_once('.').expect("generated fragment scope");
        format!("{fragment}.Fragment.{generated}")
    } else if !name.contains('.') {
        name.into()
    } else {
        format!("{endpoint_id}.{name}")
    }
}

pub(super) fn rewrite_output(value: &mut Value, endpoint_id: &str, shared: &BTreeSet<String>) {
    crate::schema::visit_schema(value, &mut |object| {
        let relocate = |reference: &mut Value| {
            if let Some(name) = reference.as_str().and_then(|s| s.strip_prefix("#/$defs/")) {
                *reference = json!(format!(
                    "#/components/schemas/{}",
                    output_component(name, endpoint_id, shared)
                ));
            }
        };
        if let Some(reference) = object.get_mut("$ref") {
            relocate(reference);
        }
        if let Some(mapping) = object
            .get_mut("discriminator")
            .and_then(|d| d.get_mut("mapping"))
            .and_then(Value::as_object_mut)
        {
            for reference in mapping.values_mut() {
                relocate(reference);
            }
        }
    });
}
