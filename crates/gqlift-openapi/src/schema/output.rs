//! Name user fragments and discriminator targets; keep other objects inline.
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use super::{Error, Generator, annotate_reason, contract, json, nullable};

#[derive(Clone)]
struct Edge {
    node: usize,
    path: String,
    tagged: bool,
}

#[derive(Clone)]
struct Shape {
    schema: Value,
    edges: Vec<Edge>,
}

struct Node {
    shape: Shape,
    native: &'static str,
    fragment: Option<&'static str>,
}

struct Graph<'a, 'b> {
    generator: &'a Generator<'b>,
    nodes: Vec<Node>,
    interned: BTreeMap<String, usize>,
}

pub(super) fn generate(
    generator: &Generator<'_>,
    fields: &'static [contract::Field],
    projection: Option<&'static contract::Field>,
    strip_null: bool,
) -> Result<Value, Error> {
    let mut graph = Graph {
        generator,
        nodes: Vec::new(),
        interned: BTreeMap::new(),
    };
    let root = if let Some(field) = projection {
        let mut shape = if strip_null && let contract::Type::Nullable(inner) = field.ty {
            graph.field_with_type(field, inner)?
        } else {
            graph.field(field)?
        };
        for edge in &mut shape.edges {
            edge.path = join(field.name, &edge.path);
        }
        shape
    } else {
        graph.object(fields)?
    };
    let mut definitions = Map::new();
    let mut data = graph.scope(&root, "Shape", &mut definitions)?;
    for node in &graph.nodes {
        if let Some(fragment) = node.fragment {
            let name = fragment.to_owned();
            let mut schema = graph.scope(
                &node.shape,
                &format!("Fragment.{name}.Shape"),
                &mut definitions,
            )?;
            schema["x-graphql-fragment"] = json!(fragment);
            schema["x-graphql-type"] = json!(node.native);
            insert(&mut definitions, name, schema)?;
        }
    }
    if !definitions.is_empty() {
        if data.is_boolean() {
            data = json!({"allOf":[data]});
        }
        data["$defs"] = json!(definitions);
    }
    Ok(data)
}

pub(super) struct BranchOutputs {
    pub(super) outputs: BTreeMap<u16, Value>,
    pub(super) definitions: Map<String, Value>,
}

pub(super) fn generate_branches(
    generator: &Generator<'_>,
    field: &'static contract::Field,
    groups: &BTreeMap<u16, Vec<&'static contract::Variant>>,
) -> Result<BranchOutputs, Error> {
    let mut graph = Graph {
        generator,
        nodes: Vec::new(),
        interned: BTreeMap::new(),
    };
    let mut shapes = BTreeMap::new();
    for (&status, variants) in groups {
        let mut shape = graph.variants_slice(variants)?;
        for edge in &mut shape.edges {
            edge.path = join(field.name, &edge.path);
        }
        shapes.insert(status, shape);
    }
    let mut definitions = Map::new();
    let mut outputs = BTreeMap::new();
    for (status, shape) in &shapes {
        let schema = graph.scope(shape, &format!("Status{status}.Shape"), &mut definitions)?;
        outputs.insert(*status, schema);
    }
    for node in &graph.nodes {
        if let Some(fragment) = node.fragment {
            let name = fragment.to_owned();
            let mut schema = graph.scope(
                &node.shape,
                &format!("Fragment.{name}.Shape"),
                &mut definitions,
            )?;
            schema["x-graphql-fragment"] = json!(fragment);
            schema["x-graphql-type"] = json!(node.native);
            insert(&mut definitions, name, schema)?;
        }
    }
    Ok(BranchOutputs {
        outputs,
        definitions,
    })
}

fn join(prefix: &str, suffix: &str) -> String {
    if suffix.is_empty() {
        prefix.into()
    } else {
        format!("{prefix}.{suffix}")
    }
}

fn insert(definitions: &mut Map<String, Value>, name: String, schema: Value) -> Result<(), Error> {
    if let Some(existing) = definitions.get(&name) {
        if existing != &schema {
            return Err(Error::message(format!(
                "Conflicting response component: {name}"
            )));
        }
    } else {
        definitions.insert(name, schema);
    }
    Ok(())
}

fn discriminator(variants: &[&contract::Variant]) -> Option<&'static str> {
    variants.first()?.fields.iter().find_map(|field| {
        if field.conditional || field.constant.is_none() {
            return None;
        }
        let mut constants = BTreeSet::new();
        variants
            .iter()
            .all(|variant| {
                variant
                    .fields
                    .iter()
                    .find(|candidate| candidate.name == field.name && !candidate.conditional)
                    .and_then(|candidate| candidate.constant)
                    .is_some_and(|constant| constants.insert(constant))
            })
            .then_some(field.name)
    })
}

impl Graph<'_, '_> {
    fn object(&mut self, fields: &'static [contract::Field]) -> Result<Shape, Error> {
        let mut properties = Map::new();
        let mut required = Vec::new();
        let mut edges = Vec::new();
        for field in fields {
            let shape = self.field(field)?;
            properties.insert(field.name.into(), shape.schema);
            edges.extend(shape.edges.into_iter().map(|mut edge| {
                edge.path = join(field.name, &edge.path);
                edge
            }));
            if !field.conditional {
                required.push(field.name);
            }
        }
        Ok(Shape {
            schema: json!({"type":"object", "properties":properties, "required":required}),
            edges,
        })
    }

    fn field(&mut self, field: &'static contract::Field) -> Result<Shape, Error> {
        self.field_with_type(field, &field.ty)
    }

    fn field_with_type(
        &mut self,
        field: &'static contract::Field,
        ty: &'static contract::Type,
    ) -> Result<Shape, Error> {
        let mut shape = self.ty(ty)?;
        if shape.schema.is_boolean() {
            shape.schema = json!({"allOf":[shape.schema]});
        }
        if let Some(constant) = field.constant {
            shape.schema["const"] = json!(constant);
        }
        if let Some(description) = field.description {
            shape.schema["description"] = json!(description);
        }
        if field.deprecated {
            shape.schema["deprecated"] = json!(true);
            annotate_reason(&mut shape.schema, field.deprecation_reason);
        }
        Ok(shape)
    }

    fn ty(&mut self, ty: &'static contract::Type) -> Result<Shape, Error> {
        let schema = match ty {
            contract::Type::Nullable(inner) => {
                let mut shape = self.ty(inner)?;
                shape.schema = nullable(shape.schema);
                return Ok(shape);
            }
            contract::Type::List(inner) => {
                let mut shape = self.ty(inner)?;
                shape.schema = json!({"type":"array", "items":shape.schema});
                return Ok(shape);
            }
            contract::Type::Scalar(name) => self.generator.scalar(name, true)?,
            contract::Type::Enum { name, values } => self.generator.enumeration(name, values)?,
            contract::Type::Object(object) => return self.variants_slice(&[object]),
            contract::Type::Abstract(variants) => return self.variants(variants),
        };
        Ok(Shape {
            schema,
            edges: Vec::new(),
        })
    }

    fn variants(&mut self, variants: &'static [contract::Variant]) -> Result<Shape, Error> {
        let refs: Vec<&'static contract::Variant> = variants.iter().collect();
        self.variants_slice(&refs)
    }

    fn variants_slice(&mut self, variants: &[&'static contract::Variant]) -> Result<Shape, Error> {
        let tag = (variants.len() > 1)
            .then(|| discriminator(variants))
            .flatten();
        let mut schemas = Vec::new();
        let mut edges = Vec::new();
        let mut mapping = Map::new();
        for &variant in variants {
            let mut shape = self.object(variant.fields)?;
            let docs = self.generator.documentation;
            let description = variant
                .fragment
                .and_then(|fragment| {
                    docs.fragments
                        .iter()
                        .find(|(name, _)| *name == fragment)
                        .map(|(_, text)| *text)
                })
                .or_else(|| {
                    docs.types
                        .iter()
                        .find(|doc| doc.name == variant.name)?
                        .description
                });
            if let Some(description) = description {
                shape.schema["description"] = json!(description);
            }
            // Include native/fragment identities and all field annotations in equality.
            let key = json!([variant.name, variant.fragment, shape.schema]).to_string();
            let index = if let Some(index) = self.interned.get(&key) {
                *index
            } else {
                let index = self.nodes.len();
                self.nodes.push(Node {
                    shape,
                    native: variant.name,
                    fragment: variant.fragment,
                });
                self.interned.insert(key, index);
                index
            };
            let reference = format!("#/$defs/{index}");
            schemas.push(json!({"$ref":reference}));
            if let Some(tag) = tag {
                let constant = variant
                    .fields
                    .iter()
                    .find(|field| field.name == tag)
                    .unwrap()
                    .constant
                    .unwrap();
                mapping.insert(constant.into(), json!(reference));
            }
            edges.push(Edge {
                node: index,
                path: if variants.len() > 1 {
                    format!("on-{}", variant.name)
                } else {
                    String::new()
                },
                tagged: tag.is_some(),
            });
        }
        let schema = match schemas.len() {
            0 => Value::Bool(false),
            1 => schemas.pop().unwrap(),
            _ if tag.is_some() => {
                json!({"oneOf":schemas, "discriminator":{"propertyName":tag.unwrap(), "mapping":mapping}})
            }
            _ => json!({"anyOf":schemas}),
        };
        Ok(Shape { schema, edges })
    }

    fn scope(
        &self,
        root: &Shape,
        prefix: &str,
        definitions: &mut Map<String, Value>,
    ) -> Result<Value, Error> {
        let mut paths = BTreeMap::new();
        let mut tagged = BTreeSet::new();
        let mut pending: Vec<_> = root
            .edges
            .iter()
            .rev()
            .map(|edge| (edge, join(prefix, &edge.path)))
            .collect();
        while let Some((edge, path)) = pending.pop() {
            let node = &self.nodes[edge.node];
            if node.fragment.is_some() {
                continue;
            }
            if edge.tagged {
                tagged.insert(edge.node);
            }
            if paths.contains_key(&edge.node) {
                continue;
            }
            paths.insert(edge.node, path.clone());
            pending.extend(
                node.shape
                    .edges
                    .iter()
                    .rev()
                    .map(|child| (child, join(&path, &child.path))),
            );
        }
        paths.retain(|index, _| tagged.contains(index));
        // Prefer concrete names when only one tagged selection uses that type
        // in this scope. Different selections retain their response path names.
        let mut natives = BTreeMap::<&str, usize>::new();
        for index in &tagged {
            *natives.entry(self.nodes[*index].native).or_default() += 1;
        }
        for index in &tagged {
            let native = self.nodes[*index].native;
            if natives[native] == 1 {
                let scope = prefix.strip_suffix("Shape").unwrap();
                paths.insert(*index, format!("{scope}Variant.{native}"));
            }
        }
        for (index, name) in &paths {
            insert(
                definitions,
                name.clone(),
                self.render(&self.nodes[*index].shape.schema, &paths),
            )?;
        }
        Ok(self.render(&root.schema, &paths))
    }

    fn render(&self, schema: &Value, names: &BTreeMap<usize, String>) -> Value {
        let mut schema = schema.clone();
        super::visit_schema(&mut schema, &mut |object| {
            if let Some(index) = object
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|s| s.strip_prefix("#/$defs/"))
                .and_then(|s| s.parse::<usize>().ok())
            {
                let node = &self.nodes[index];
                let name = node
                    .fragment
                    .map(str::to_owned)
                    .or_else(|| names.get(&index).cloned());
                if let Some(name) = name {
                    object.insert("$ref".into(), json!(format!("#/$defs/{name}")));
                } else {
                    object.remove("$ref");
                    let mut expanded = self
                        .render(&node.shape.schema, names)
                        .as_object()
                        .unwrap()
                        .clone();
                    expanded.extend(std::mem::take(object));
                    *object = expanded;
                }
            }
            if let Some(mapping) = object
                .get_mut("discriminator")
                .and_then(|d| d.get_mut("mapping"))
                .and_then(Value::as_object_mut)
            {
                for reference in mapping.values_mut() {
                    let Some(index) = reference
                        .as_str()
                        .and_then(|s| s.strip_prefix("#/$defs/"))
                        .and_then(|s| s.parse::<usize>().ok())
                    else {
                        continue;
                    };
                    let name = self.nodes[index]
                        .fragment
                        .map_or_else(|| names[&index].clone(), str::to_owned);
                    *reference = json!(format!("#/$defs/{name}"));
                }
            }
        });
        schema
    }
}
