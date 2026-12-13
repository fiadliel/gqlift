use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
};

use gqlift::{contract, wiring::input};
use serde_json::{Map, Value, json};

use super::{Error, ObjectInput, Projection, ScalarSchemas};

mod output;

const DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";

/// Standalone schemas for variables and successful (optionally projected) data.
/// Input schemas match generated `decode_endpoint`: arrays are required for lists,
/// while scalar coercion (including integer IDs) follows the GraphQL codec rules.
pub struct OperationSchema {
    /// Wire variable object, with defaults and recursive input definitions.
    pub variables: Value,
    /// Successful output, without a GraphQL envelope.
    pub data: Value,
}

fn nullable(mut schema: Value) -> Value {
    // These keywords can exclude null independently of "type".
    let constrained = [
        "$ref",
        "$dynamicRef",
        "enum",
        "const",
        "allOf",
        "anyOf",
        "oneOf",
        "not",
        "if",
        "then",
        "else",
    ]
    .iter()
    .any(|key| schema.get(key).is_some());
    if !constrained {
        match schema.get_mut("type") {
            Some(ty @ Value::String(_)) if ty != "null" => {
                *ty = json!([ty, "null"]);
                return schema;
            }
            Some(Value::Array(types)) => {
                if !types.iter().any(|ty| ty == "null") {
                    types.push(json!("null"));
                }
                return schema;
            }
            _ => {}
        }
    }
    json!({"anyOf": [schema, {"type": "null"}]})
}

struct Generator<'a> {
    scalars: &'a ScalarSchemas,
    documentation: &'a contract::Documentation,
    definitions: RefCell<Map<String, Value>>,
}

impl OperationSchema {
    /// Describe a complete successful data object.
    ///
    /// # Errors
    /// Fails for invalid scalar schemas, incomplete manual contracts, or
    /// unrepresentable defaults.
    pub fn new(operation: &'static contract::Operation) -> Result<Self, Error> {
        Self::with_projection(operation, None)
    }

    /// Describe successful data using the same validated projection as the handler.
    ///
    /// # Errors
    /// Rejects a projection belonging to a different operation, invalid scalar
    /// schemas, incomplete manual contracts, or unrepresentable defaults.
    pub fn with_projection(
        operation: &'static contract::Operation,
        projection: Option<&Projection>,
    ) -> Result<Self, Error> {
        Self::with_components(operation, projection, false, None).map(|(schema, _)| schema)
    }

    /// Generate the success schema when a null projection is handled separately.
    ///
    /// # Errors
    /// Rejects non-nullable projections and unsupported scalar schemas.
    pub fn non_null_projection(projection: &Projection) -> Result<Self, Error> {
        Self::for_tool(projection.operation(), Some(projection), None, true)
    }

    /// Describe a tool's argument object and successful result.
    ///
    /// Pass an input root to expose the fields of the only input object variable.
    /// Construct the root from this operation’s variable descriptor.
    /// Set `on_null` if a null projection produces a tool error instead of a result.
    ///
    /// # Errors
    /// Rejects incompatible bindings, projections and invalid scalar schemas.
    pub fn for_tool(
        operation: &'static contract::Operation,
        projection: Option<&Projection>,
        input_root: Option<ObjectInput>,
        on_null: bool,
    ) -> Result<Self, Error> {
        if on_null
            && !projection.is_some_and(|p| matches!(p.descriptor().ty, contract::Type::Nullable(_)))
        {
            return Err(Error::OnNullRequiresNullableProjection);
        }
        Self::with_components(operation, projection, on_null, input_root).map(|(schema, _)| schema)
    }

    pub(crate) fn with_components(
        operation: &'static contract::Operation,
        projection: Option<&Projection>,
        strip_null: bool,
        input_root: Option<ObjectInput>,
    ) -> Result<(Self, BTreeSet<String>), Error> {
        if projection.is_some_and(|projection| !std::ptr::eq(operation, projection.operation())) {
            return Err(Error::message(
                contract::ProjectionError::WrongOperation.to_string(),
            ));
        }
        let scalars = ScalarSchemas::generated(operation.scalars)?;
        let mut generator = Generator {
            scalars: &scalars,
            documentation: &operation.documentation,
            definitions: RefCell::default(),
        };
        let mut variables = match input_root {
            Some(root) => generator.root_variables(operation, root)?,
            None => build_variables(operation, &mut generator)?,
        };
        let mut data = output::generate(
            &generator,
            operation.fields,
            projection.map(Projection::descriptor),
            strip_null,
        )?;
        let definitions = generator.definitions.into_inner();
        let shared = definitions.keys().cloned().collect();
        attach_definitions(
            &mut variables,
            &definitions,
            true,
            input_root.map(ObjectInput::object_name),
        )?;
        attach_definitions(&mut data, &definitions, false, None)?;
        Ok((Self { variables, data }, shared))
    }
}

fn build_variables(
    operation: &'static contract::Operation,
    generator: &mut Generator<'_>,
) -> Result<Value, Error> {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for variable in operation.variables {
        let mut schema = generator.input(variable.ty)?;
        if !matches!(variable.ty, input::Type::Nullable(_))
            && matches!(variable.default, input::Expr::Missing)
        {
            required.push(variable.name);
        }
        annotate_default(&mut schema, variable.default, variable.ty)?;
        if let Some(documentation) = operation
            .documentation
            .variables
            .iter()
            .find(|doc| doc.name == variable.name)
        {
            annotate_member(&mut schema, documentation);
        }
        properties.insert(variable.name.into(), schema);
    }
    Ok(json!({"$schema": DIALECT,
        "type": "object", "properties": properties, "required": required,
        "additionalProperties": false}))
}

pub(crate) struct BranchComponents {
    pub(crate) variables: Value,
    pub(crate) outputs: BTreeMap<u16, Value>,
    pub(crate) definitions: Map<String, Value>,
    pub(crate) shared: BTreeSet<String>,
}

impl OperationSchema {
    pub(crate) fn with_branch_components(
        operation: &'static contract::Operation,
        projection: &Projection,
        branches: &[crate::Branch],
    ) -> Result<BranchComponents, Error> {
        if !std::ptr::eq(operation, projection.operation()) {
            return Err(Error::message(
                contract::ProjectionError::WrongOperation.to_string(),
            ));
        }
        let field = projection.descriptor();
        let ty = match &field.ty {
            contract::Type::Nullable(inner) => inner,
            ty => ty,
        };
        let contract::Type::Abstract(variants) = ty else {
            return Err(Error::BranchRequiresProjection);
        };
        let scalars = ScalarSchemas::generated(operation.scalars)?;
        let mut generator = Generator {
            scalars: &scalars,
            documentation: &operation.documentation,
            definitions: RefCell::default(),
        };
        let mut variables = build_variables(operation, &mut generator)?;
        let mut groups: BTreeMap<u16, Vec<&'static contract::Variant>> = BTreeMap::new();
        for branch in branches {
            if branch.response.body == crate::ResponseBody::Json {
                let variant = variants
                    .iter()
                    .find(|variant| variant.name == branch.type_name)
                    .ok_or_else(|| Error::UnknownBranch {
                        type_name: branch.type_name.clone(),
                    })?;
                groups
                    .entry(branch.response.status)
                    .or_default()
                    .push(variant);
            }
        }
        let output::BranchOutputs {
            outputs,
            definitions: mut output_defs,
        } = output::generate_branches(&generator, field, &groups)?;
        let definitions = generator.definitions.into_inner();
        let shared: BTreeSet<String> = definitions.keys().cloned().collect();
        attach_definitions(&mut variables, &definitions, true, None)?;
        for (name, definition) in definitions {
            insert_definition(&mut output_defs, &name, definition)?;
        }
        Ok(BranchComponents {
            variables,
            outputs,
            definitions: output_defs,
            shared,
        })
    }
}

impl Generator<'_> {
    fn root_variables(
        &mut self,
        operation: &contract::Operation,
        root: ObjectInput,
    ) -> Result<Value, Error> {
        let [variable] = operation.variables else {
            return Err(Error::message(
                "Expected a single input object variable".into(),
            ));
        };
        if !root.matches_variable(variable) {
            return Err(Error::message(
                "Input root does not match the operation".into(),
            ));
        }
        self.input(variable.ty)?;
        let mut schema = self
            .definitions
            .borrow()
            .get(root.object_name())
            .cloned()
            .ok_or_else(|| {
                Error::message(format!(
                    "Missing input object definition: {}",
                    root.object_name()
                ))
            })?;
        schema["$schema"] = json!(DIALECT);
        // A one-of object otherwise declares its type only in the alternatives.
        schema["type"] = json!("object");
        if let Some(doc) = self
            .documentation
            .variables
            .iter()
            .find(|doc| doc.name == variable.name)
        {
            annotate_member(&mut schema, doc);
        }
        Ok(schema)
    }

    fn scalar(&self, name: &str, output: bool) -> Result<Value, Error> {
        Ok(match name {
            // Endpoint ID inputs and outputs both use JSON strings.
            "String" | "ID" => json!({"type": "string"}),
            "Boolean" => json!({"type": "boolean"}),
            "Int" => {
                json!({"type": "integer", "format": "int32", "minimum": i32::MIN, "maximum": i32::MAX})
            }
            "Float" => json!({"type": "number", "format": "double"}),
            name => {
                let (input, result) = self
                    .scalars
                    .0
                    .get(name)
                    .ok_or_else(|| Error::message(format!("Missing scalar schema: {name}")))?;
                let input = non_null_scalar(input);
                let result = non_null_scalar(result);
                let component = if input == result {
                    name.to_owned()
                } else {
                    format!("{name}.{}", if output { "Output" } else { "Input" })
                };
                self.reference(&component, if output { result } else { input })?
            }
        })
    }

    fn enumeration(&self, name: &str, values: &[&str]) -> Result<Value, Error> {
        let mut schema = json!({"type": "string", "enum": values});
        if let Some(documentation) = self.documentation.types.iter().find(|doc| doc.name == name) {
            if let Some(description) = documentation.description {
                schema["description"] = json!(description);
            }
            if documentation
                .members
                .iter()
                .any(|member| member.description.is_some() || member.deprecated)
            {
                schema["oneOf"] = json!(
                    values
                        .iter()
                        .map(|name| {
                            let mut member = json!({"const": name});
                            if let Some(documentation) =
                                documentation.members.iter().find(|doc| doc.name == *name)
                            {
                                annotate_member(&mut member, documentation);
                            }
                            member
                        })
                        .collect::<Vec<_>>()
                );
            }
        }
        self.reference(name, schema)
    }

    fn reference(&self, name: &str, schema: Value) -> Result<Value, Error> {
        insert_definition(&mut self.definitions.borrow_mut(), name, schema)?;
        Ok(json!({"$ref": format!("#/$defs/{name}")}))
    }

    fn input(&mut self, ty: input::Type) -> Result<Value, Error> {
        Ok(match ty {
            input::Type::Nullable(inner) => nullable(self.input(*inner)?),
            input::Type::List(inner) => {
                let item = self.input(*inner)?;
                json!({"type": "array", "items": item})
            }
            input::Type::Scalar(scalar) => self.scalar(
                match scalar {
                    input::Scalar::String => "String",
                    input::Scalar::Id => "ID",
                    input::Scalar::Int => "Int",
                    input::Scalar::Float => "Float",
                    input::Scalar::Boolean => "Boolean",
                },
                false,
            )?,
            input::Type::Custom(scalar) => self.scalar(scalar.name, false)?,
            input::Type::Enum(enumeration) => {
                self.enumeration(enumeration.name, enumeration.values)?
            }
            input::Type::Object(get) => {
                let object = get();
                if !self.definitions.borrow().contains_key(object.name) {
                    // Reserve before descending: recursive input objects are legal.
                    self.definitions
                        .borrow_mut()
                        .insert(object.name.into(), Value::Bool(true));
                    let documentation = self
                        .documentation
                        .types
                        .iter()
                        .find(|doc| doc.name == object.name);
                    let mut properties = Map::new();
                    let mut required = Vec::new();
                    for field in object.fields {
                        let ty = if object.one_of {
                            match field.ty {
                                input::Type::Nullable(inner) => *inner,
                                ty => ty,
                            }
                        } else {
                            field.ty
                        };
                        let mut schema = self.input(ty)?;
                        annotate_default(&mut schema, field.default, field.ty)?;
                        if let Some(documentation) = documentation
                            .and_then(|doc| doc.members.iter().find(|doc| doc.name == field.name))
                        {
                            annotate_member(&mut schema, documentation);
                        }
                        properties.insert(field.name.into(), schema);
                        if !object.one_of
                            && !matches!(field.ty, input::Type::Nullable(_))
                            && matches!(field.default, input::Expr::Missing)
                        {
                            required.push(field.name);
                        }
                    }
                    let mut schema = if object.one_of {
                        // Complete alternatives preserve the exactly-one constraint
                        // in generated client unions as well as JSON validators.
                        let alternatives: Vec<_> = properties
                            .into_iter()
                            .map(|(name, value)| {
                                json!({"type": "object", "properties": {name.clone(): value},
                                "required": [name], "additionalProperties": false})
                            })
                            .collect();
                        json!({"oneOf": alternatives})
                    } else {
                        json!({"type": "object", "properties": properties,
                            "required": required, "additionalProperties": false})
                    };
                    if let Some(description) = documentation.and_then(|doc| doc.description) {
                        schema["description"] = json!(description);
                    }
                    self.definitions
                        .borrow_mut()
                        .insert(object.name.into(), schema);
                }
                json!({"$ref": format!("#/$defs/{}", object.name)})
            }
        })
    }
}

// Keep unrestricted/custom schemas non-null without wrapping an already typed primitive.
fn non_null_scalar(schema: &Value) -> Value {
    let excludes_null = match schema.get("type") {
        Some(Value::String(ty)) => ty != "null",
        Some(Value::Array(types)) => {
            !types.is_empty()
                && types
                    .iter()
                    .all(|ty| ty.as_str().is_some_and(|ty| ty != "null"))
        }
        _ => false,
    };
    if excludes_null || schema == &Value::Bool(false) {
        schema.clone()
    } else {
        json!({"allOf":[schema, {"not":{"type":"null"}}]})
    }
}

fn insert_definition(
    definitions: &mut Map<String, Value>,
    name: &str,
    schema: Value,
) -> Result<(), Error> {
    if let Some(existing) = definitions.get(name) {
        if existing != &schema {
            return Err(Error::message(format!(
                "Conflicting schema component: {name}"
            )));
        }
    } else {
        definitions.insert(name.into(), schema);
    }
    Ok(())
}

fn attach_definitions(
    schema: &mut Value,
    shared: &Map<String, Value>,
    keep_empty: bool,
    root: Option<&str>,
) -> Result<(), Error> {
    let mut available = shared.clone();
    if let Some(Value::Object(definitions)) = schema
        .as_object_mut()
        .and_then(|schema| schema.remove("$defs"))
    {
        for (name, definition) in definitions {
            insert_definition(&mut available, &name, definition)?;
        }
    }
    let references = |schema: &Value| {
        let mut names = Vec::new();
        visit_schema(&mut schema.clone(), &mut |object| {
            if let Some(name) = object
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|s| s.strip_prefix("#/$defs/"))
            {
                names.push(name.to_owned());
            }
        });
        names
    };
    let mut pending = references(schema);
    // Keep the named root available to clients, including recursive references.
    pending.extend(root.map(str::to_owned));
    let mut reachable = Map::new();
    while let Some(name) = pending.pop() {
        if reachable.contains_key(&name) {
            continue;
        }
        let definition = available
            .get(&name)
            .ok_or_else(|| Error::message(format!("Missing schema component: {name}")))?;
        pending.extend(references(definition));
        reachable.insert(name, definition.clone());
    }
    if keep_empty || !reachable.is_empty() {
        if schema.is_boolean() {
            *schema = json!({"allOf":[schema.clone()]});
        }
        schema["$defs"] = json!(reachable);
    }
    Ok(())
}

fn annotate_reason(schema: &mut Value, reason: Option<&str>) {
    if let Some(reason) = reason.filter(|reason| !reason.trim().is_empty()) {
        schema["x-deprecation-reason"] = json!(reason);
    }
}

fn annotate_member(schema: &mut Value, documentation: &contract::MemberDocumentation) {
    if let Some(description) = documentation.description {
        schema["description"] = json!(description);
    }
    if documentation.deprecated {
        schema["deprecated"] = json!(true);
        annotate_reason(schema, documentation.deprecation_reason);
    }
}

fn annotate_default(
    schema: &mut Value,
    default: input::Expr,
    ty: input::Type,
) -> Result<(), Error> {
    if !matches!(default, input::Expr::Missing) {
        schema["default"] = literal(default, Some(ty))?;
    }
    Ok(())
}

fn literal(value: input::Expr, mut ty: Option<input::Type>) -> Result<Value, Error> {
    while let Some(input::Type::Nullable(inner)) = ty {
        ty = Some(*inner);
    }
    // GraphQL-authored defaults may use singleton shorthand. Describe their
    // normalized array shape, including nested lists and object members, without
    // looking inside opaque custom scalar values.
    if let Some(input::Type::List(inner)) = ty
        && !matches!(value, input::Expr::Null | input::Expr::Missing)
    {
        let items = match value {
            input::Expr::List(values) => values
                .iter()
                .map(|value| literal(*value, Some(*inner)))
                .collect::<Result<Vec<_>, _>>()?,
            value => vec![literal(value, Some(*inner))?],
        };
        return Ok(Value::Array(items));
    }
    // Document defaults as values that clients can send. Endpoint ID inputs
    // require strings, so document integer ID literals as strings.
    if let (input::Expr::Int(text), Some(input::Type::Scalar(input::Scalar::Id))) = (value, ty) {
        return Ok(json!(text));
    }
    if let (input::Expr::Int(text), Some(input::Type::Scalar(input::Scalar::Float))) = (value, ty) {
        let value: f64 = text
            .parse()
            .map_err(|error| Error::message(format!("Invalid Float default: {error}")))?;
        return serde_json::Number::from_f64(value)
            .map(Value::Number)
            .ok_or_else(|| Error::message("Float default must be finite".into()));
    }
    Ok(match value {
        input::Expr::Null => Value::Null,
        input::Expr::Text(text) | input::Expr::Enum(text) => json!(text),
        input::Expr::Int(text) => {
            let number: serde_json::Number = text
                .parse()
                .map_err(|error| Error::message(format!("Invalid JSON default: {error}")))?;
            if !(number.is_i64() || number.is_u64()) {
                return Err(Error::message(
                    "Integer default cannot be represented exactly in JSON metadata".into(),
                ));
            }
            Value::Number(number)
        }
        input::Expr::Float(value) => json!(value),
        input::Expr::Boolean(value) => json!(value),
        input::Expr::List(values) => Value::Array(
            values
                .iter()
                .map(|value| {
                    literal(
                        *value,
                        match ty {
                            Some(input::Type::List(inner)) => Some(*inner),
                            _ => None,
                        },
                    )
                })
                .collect::<Result<_, _>>()?,
        ),
        input::Expr::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, value)| {
                    Ok((
                        (*key).into(),
                        literal(
                            *value,
                            match ty {
                                Some(input::Type::Object(get)) => get()
                                    .fields
                                    .iter()
                                    .find(|field| field.name == *key)
                                    .map(|field| field.ty),
                                _ => None,
                            },
                        )?,
                    ))
                })
                .collect::<Result<_, Error>>()?,
        ),
        input::Expr::Missing | input::Expr::Variable(_) | input::Expr::LastVariable(_) => {
            return Err(Error::message("Non-literal contract default".into()));
        }
    })
}

// Visit JSON Schema 2020-12 schema positions, not arbitrary objects in defaults,
// examples, constants, or maps of property names. Shared by validation and export.
pub(crate) fn visit_schema(value: &mut Value, visit: &mut impl FnMut(&mut Map<String, Value>)) {
    let Value::Object(object) = value else { return };
    visit(object);
    for key in [
        "$defs",
        "definitions",
        "properties",
        "patternProperties",
        "dependentSchemas",
    ] {
        if let Some(Value::Object(children)) = object.get_mut(key) {
            for child in children.values_mut() {
                visit_schema(child, visit);
            }
        }
    }
    for key in ["allOf", "anyOf", "oneOf", "prefixItems"] {
        if let Some(Value::Array(children)) = object.get_mut(key) {
            for child in children {
                visit_schema(child, visit);
            }
        }
    }
    for key in [
        "items",
        "additionalProperties",
        "unevaluatedProperties",
        "propertyNames",
        "contains",
        "not",
        "if",
        "then",
        "else",
        "unevaluatedItems",
        "contentSchema",
    ] {
        if let Some(child) = object.get_mut(key) {
            visit_schema(child, visit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nullable_types_preserve_null_restricting_constraints() {
        assert_eq!(
            nullable(json!({"type":"integer", "minimum":1})),
            json!({"type":["integer","null"], "minimum":1})
        );
        assert_eq!(
            nullable(json!({"type":["string","null"]})),
            json!({"type":["string","null"]})
        );
        for schema in [
            json!({"type":"string", "enum":["a"]}),
            json!({"type":"string", "const":"a"}),
            json!({"$ref":"#/$defs/Example"}),
            json!({"type":"string", "not":{"type":"null"}}),
        ] {
            assert_eq!(
                nullable(schema.clone()),
                json!({"anyOf":[schema, {"type":"null"}]})
            );
        }
    }

    #[test]
    fn builtin_numeric_formats() {
        let scalars = ScalarSchemas::default();
        let generator = Generator {
            scalars: &scalars,
            documentation: &contract::Documentation::EMPTY,
            definitions: RefCell::default(),
        };
        assert_eq!(generator.scalar("Int", false).unwrap()["format"], "int32");
        assert_eq!(
            generator.scalar("Float", false).unwrap()["format"],
            "double"
        );
    }

    #[test]
    fn bounded_strings_share_input_and_output_components_with_length_bounds() {
        use gqlift::{contract::ScalarContract, scalars::BoundedString};

        let scalars = ScalarSchemas::generated(&[contract::Scalar {
            name: "Username",
            json_input: BoundedString::<3, 32>::json_input,
            json_output: BoundedString::<3, 32>::json_output,
            text: BoundedString::<3, 32>::text,
        }])
        .unwrap();
        let generator = Generator {
            scalars: &scalars,
            documentation: &contract::Documentation::EMPTY,
            definitions: RefCell::default(),
        };
        let reference = json!({"$ref":"#/$defs/Username"});
        assert_eq!(generator.scalar("Username", false).unwrap(), reference);
        assert_eq!(generator.scalar("Username", true).unwrap(), reference);
        assert_eq!(
            generator.definitions.into_inner(),
            json!({"Username":{"type":"string", "minLength":3, "maxLength":32}})
                .as_object()
                .unwrap()
                .clone()
        );
    }

    #[test]
    fn nested_list_schema_size_grows_linearly() {
        let scalars = ScalarSchemas::default();
        let mut generator = Generator {
            scalars: &scalars,
            documentation: &contract::Documentation::EMPTY,
            definitions: RefCell::default(),
        };
        // Nullable wrappers exercise both list nesting and null alternatives.
        let mut ty = input::Type::Scalar(input::Scalar::Id);
        let mut previous_size = 0;
        let mut growth = None;
        for depth in 0..=12 {
            let schema = generator.input(ty).unwrap();
            let text = schema.to_string();
            assert_eq!(text.matches("\"string\"").count(), 1);
            assert_eq!(text.matches("\"array\"").count(), depth);
            if depth > 0 {
                let delta = text.len() - previous_size;
                assert_eq!(*growth.get_or_insert(delta), delta);
            }
            previous_size = text.len();
            ty = input::Type::Nullable(Box::leak(Box::new(input::Type::List(Box::leak(
                Box::new(ty),
            )))));
        }
    }
}
