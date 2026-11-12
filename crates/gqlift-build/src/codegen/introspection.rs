//! Static introspection graph and built-in resolver expressions.

use std::collections::BTreeMap;

use apollo_compiler::{
    ast::{DirectiveList, FieldDefinition, InputValueDefinition, Type},
    schema::ExtendedType,
};

use super::{
    Error, Schema, TokenStream, quote,
    types::{builtin, members, named, nullable},
};

struct Record {
    typename: &'static str,
    fields: Vec<(&'static str, TokenStream)>,
}

struct Graph<'a> {
    schema: &'a Schema,
    records: Vec<Record>,
    types: BTreeMap<String, usize>,
    wrappers: BTreeMap<String, usize>,
}

fn text(fields: &mut Vec<(&'static str, TokenStream)>, name: &'static str, value: Option<&str>) {
    if let Some(value) = value {
        fields.push((
            name,
            quote!(::gqlift::wiring::introspection::Value::Text(#value)),
        ));
    }
}

fn object(fields: &mut Vec<(&'static str, TokenStream)>, name: &'static str, index: usize) {
    fields.push((
        name,
        quote!(::gqlift::wiring::introspection::Value::Object(#index)),
    ));
}

fn objects(fields: &mut Vec<(&'static str, TokenStream)>, name: &'static str, indices: &[usize]) {
    fields.push((
        name,
        quote!(::gqlift::wiring::introspection::Value::Objects(&[#(#indices,)*])),
    ));
}

fn boolean(fields: &mut Vec<(&'static str, TokenStream)>, name: &'static str, value: bool) {
    fields.push((
        name,
        quote!(::gqlift::wiring::introspection::Value::Boolean(#value)),
    ));
}

impl Graph<'_> {
    fn validate_required_fields(&self) -> Result<(), Error> {
        for record in &self.records {
            let definition = self.schema.types[record.typename].as_object().unwrap();
            for (name, field) in &definition.fields {
                if !nullable(&field.ty)
                    && !record.fields.iter().any(|(key, _)| *key == name.as_str())
                {
                    return Err(crate::CodegenError::MissingIntrospectionField {
                        object: record.typename.to_owned(),
                        field: name.to_string(),
                    }
                    .into());
                }
            }
        }
        Ok(())
    }

    fn add(&mut self, typename: &'static str, fields: Vec<(&'static str, TokenStream)>) -> usize {
        let index = self.records.len();
        self.records.push(Record { typename, fields });
        index
    }

    fn ty(&mut self, ty: &Type) -> usize {
        if let Type::Named(name) = ty {
            return self.types[name.as_str()];
        }
        let key = ty.to_string();
        if let Some(&index) = self.wrappers.get(&key) {
            return index;
        }
        let (kind, inner) = match ty {
            Type::Named(_) => unreachable!(),
            Type::NonNullNamed(name) => ("NON_NULL", self.types[name.as_str()]),
            Type::List(inner) => ("LIST", self.ty(inner)),
            Type::NonNullList(inner) => ("NON_NULL", self.ty(&Type::List(inner.clone()))),
        };
        let mut fields = Vec::new();
        text(&mut fields, "kind", Some(kind));
        object(&mut fields, "ofType", inner);
        let index = self.add("__Type", fields);
        self.wrappers.insert(key, index);
        index
    }

    fn deprecation(
        &self,
        fields: &mut Vec<(&'static str, TokenStream)>,
        directives: &DirectiveList,
    ) {
        let deprecated = directives.get("deprecated");
        boolean(fields, "isDeprecated", deprecated.is_some());
        text(
            fields,
            "deprecationReason",
            deprecated
                .and_then(|directive| directive.argument_by_name("reason", self.schema).ok())
                .and_then(|value| value.as_str()),
        );
    }

    fn input(&mut self, definition: &InputValueDefinition) -> usize {
        let mut fields = Vec::new();
        text(&mut fields, "name", Some(definition.name.as_str()));
        text(
            &mut fields,
            "description",
            definition.description.as_deref(),
        );
        object(&mut fields, "type", self.ty(&definition.ty));
        let default = definition
            .default_value
            .as_ref()
            .map(|value| value.serialize().no_indent().to_string());
        text(&mut fields, "defaultValue", default.as_deref());
        self.deprecation(&mut fields, &definition.directives);
        self.add("__InputValue", fields)
    }

    fn field(&mut self, definition: &FieldDefinition) -> usize {
        let mut fields = Vec::new();
        text(&mut fields, "name", Some(definition.name.as_str()));
        text(
            &mut fields,
            "description",
            definition.description.as_deref(),
        );
        object(&mut fields, "type", self.ty(&definition.ty));
        let args = definition
            .arguments
            .iter()
            .map(|argument| self.input(argument))
            .collect::<Vec<_>>();
        objects(&mut fields, "args", &args);
        self.deprecation(&mut fields, &definition.directives);
        self.add("__Field", fields)
    }

    fn definition(&mut self, definition: &ExtendedType) {
        let mut fields = Vec::new();
        text(&mut fields, "name", Some(definition.name().as_str()));
        text(
            &mut fields,
            "description",
            definition.description().map(apollo_compiler::Node::as_str),
        );
        let kind = match definition {
            ExtendedType::Scalar(scalar) => {
                text(
                    &mut fields,
                    "specifiedByURL",
                    scalar
                        .directives
                        .get("specifiedBy")
                        .and_then(|directive| directive.specified_argument_by_name("url"))
                        .and_then(|value| value.as_str()),
                );
                "SCALAR"
            }
            ExtendedType::Object(_) | ExtendedType::Interface(_) => {
                let (definitions, interfaces, kind) = match definition {
                    ExtendedType::Object(value) => {
                        (&value.fields, &value.implements_interfaces, "OBJECT")
                    }
                    ExtendedType::Interface(value) => {
                        (&value.fields, &value.implements_interfaces, "INTERFACE")
                    }
                    _ => unreachable!(),
                };
                let indices = definitions
                    .values()
                    .map(|field| self.field(field))
                    .collect::<Vec<_>>();
                objects(&mut fields, "fields", &indices);
                let indices = interfaces
                    .iter()
                    .map(|name| self.types[name.as_str()])
                    .collect::<Vec<_>>();
                objects(&mut fields, "interfaces", &indices);
                kind
            }
            ExtendedType::Union(_) => "UNION",
            ExtendedType::Enum(value) => {
                let indices = value
                    .values
                    .values()
                    .map(|value| {
                        let mut fields = Vec::new();
                        text(&mut fields, "name", Some(value.value.as_str()));
                        text(&mut fields, "description", value.description.as_deref());
                        self.deprecation(&mut fields, &value.directives);
                        self.add("__EnumValue", fields)
                    })
                    .collect::<Vec<_>>();
                objects(&mut fields, "enumValues", &indices);
                "ENUM"
            }
            ExtendedType::InputObject(value) => {
                let indices = value
                    .fields
                    .values()
                    .map(|value| self.input(value))
                    .collect::<Vec<_>>();
                objects(&mut fields, "inputFields", &indices);
                boolean(
                    &mut fields,
                    "isOneOf",
                    value.directives.get("oneOf").is_some(),
                );
                "INPUT_OBJECT"
            }
        };
        text(&mut fields, "kind", Some(kind));
        if let ExtendedType::Union(union) = definition {
            let indices = union
                .members
                .iter()
                .map(|name| self.types[name.as_str()])
                .collect::<Vec<_>>();
            objects(&mut fields, "possibleTypes", &indices);
        } else if matches!(definition, ExtendedType::Interface(_)) {
            let indices = members(self.schema, definition.name().as_str())
                .iter()
                .map(|name| self.types[name])
                .collect::<Vec<_>>();
            objects(&mut fields, "possibleTypes", &indices);
        }
        self.records[self.types[definition.name().as_str()]].fields = fields;
    }
}

pub(super) fn generate(schema: &Schema) -> Result<TokenStream, Error> {
    let mut graph = Graph {
        schema,
        records: Vec::new(),
        types: BTreeMap::new(),
        wrappers: BTreeMap::new(),
    };
    graph.add("__Schema", Vec::new());
    for name in schema.types.keys() {
        let index = graph.add("__Type", Vec::new());
        graph.types.insert(name.to_string(), index);
    }
    for definition in schema.types.values() {
        graph.definition(definition);
    }
    let mut fields = Vec::new();
    text(
        &mut fields,
        "description",
        schema.schema_definition.description.as_deref(),
    );
    for (name, root) in [
        ("queryType", &schema.schema_definition.query),
        ("mutationType", &schema.schema_definition.mutation),
        ("subscriptionType", &schema.schema_definition.subscription),
    ] {
        if let Some(root) = root {
            object(&mut fields, name, graph.types[root.as_str()]);
        }
    }
    let types = schema
        .types
        .keys()
        .map(|name| graph.types[name.as_str()])
        .collect::<Vec<_>>();
    objects(&mut fields, "types", &types);
    let directives = schema
        .directive_definitions
        .values()
        .map(|definition| {
            let mut fields = Vec::new();
            text(&mut fields, "name", Some(definition.name.as_str()));
            text(
                &mut fields,
                "description",
                definition.description.as_deref(),
            );
            boolean(&mut fields, "isRepeatable", definition.repeatable);
            let locations = definition.locations.iter().map(|location| location.name());
            fields.push((
                "locations",
                quote!(::gqlift::wiring::introspection::Value::Enums(&[#(#locations,)*])),
            ));
            let args = definition
                .arguments
                .iter()
                .map(|argument| graph.input(argument))
                .collect::<Vec<_>>();
            objects(&mut fields, "args", &args);
            graph.deprecation(&mut fields, &definition.directives);
            graph.add("__Directive", fields)
        })
        .collect::<Vec<_>>();
    objects(&mut fields, "directives", &directives);
    graph.records[0].fields = fields;
    graph.validate_required_fields()?;
    let type_names = graph
        .types
        .iter()
        .map(|(name, index)| quote!((#name, #index)));
    let records = graph.records.iter().map(|record| {
        let typename = record.typename;
        let fields = record
            .fields
            .iter()
            .map(|(name, value)| quote!((#name, #value)));
        quote!(::gqlift::wiring::introspection::Record { typename: #typename, fields: &[#(#fields,)*] })
    });
    Ok(quote! {
        static __GQLIFT_INTROSPECTION: ::gqlift::wiring::introspection::Schema = ::gqlift::wiring::introspection::Schema {
            records: &[#(#records,)*],
            type_names: &[#(#type_names,)*],
        };
    })
}

/// A classified built-in resolver, independent of emission paths and bindings.
pub(super) struct Resolver(ResolverKind);

enum ResolverKind {
    Schema,
    Type,
    Field {
        name: String,
        access: Access,
        required: bool,
    },
}

enum Access {
    Text,
    Boolean,
    Enumeration,
    Object,
    Enumerations,
    Objects(IncludeDeprecated),
}

enum IncludeDeprecated {
    All,
    Required,
    Optional,
}

impl Resolver {
    pub(super) fn classify(
        owner: &str,
        name: &str,
        ty: &Type,
        arguments: &[apollo_compiler::Node<InputValueDefinition>],
    ) -> Option<Self> {
        let kind = match name {
            "__schema" => ResolverKind::Schema,
            "__type" => ResolverKind::Type,
            _ if !builtin(owner) => return None,
            _ => {
                let access = match ty {
                    Type::List(_) | Type::NonNullList(_) if named(ty) == "__DirectiveLocation" => {
                        Access::Enumerations
                    }
                    Type::List(_) | Type::NonNullList(_) => {
                        let include = match arguments
                            .iter()
                            .find(|arg| arg.name == "includeDeprecated")
                        {
                            Some(argument) if nullable(&argument.ty) => IncludeDeprecated::Optional,
                            Some(_) => IncludeDeprecated::Required,
                            None => IncludeDeprecated::All,
                        };
                        Access::Objects(include)
                    }
                    _ => match named(ty) {
                        "String" => Access::Text,
                        "Boolean" => Access::Boolean,
                        "__TypeKind" | "__DirectiveLocation" => Access::Enumeration,
                        _ => Access::Object,
                    },
                };
                ResolverKind::Field {
                    name: name.to_owned(),
                    access,
                    required: !nullable(ty),
                }
            }
        };
        Some(Self(kind))
    }

    pub(super) fn emit(&self, args: &TokenStream, schema: &TokenStream) -> TokenStream {
        match &self.0 {
            ResolverKind::Schema => quote!(#schema.root()),
            ResolverKind::Type => quote!(#schema.type_by_name(#args.name)),
            ResolverKind::Field {
                name,
                access,
                required,
            } => {
                let value = match access {
                    Access::Text => quote!(parent.text(#name)),
                    Access::Boolean => quote!(parent.boolean(#name)),
                    Access::Enumeration => quote!(parent.enumeration(#name)),
                    Access::Object => quote!(parent.object(#name)),
                    Access::Enumerations => quote!(parent.enumerations(#name)),
                    Access::Objects(include) => {
                        let include = match include {
                            IncludeDeprecated::All => quote!(true),
                            IncludeDeprecated::Required => quote!(#args.include_deprecated),
                            IncludeDeprecated::Optional => {
                                quote!(#args.include_deprecated.unwrap_or(false))
                            }
                        };
                        quote!(parent.objects(#name, #include))
                    }
                };
                if *required {
                    quote!(#value.expect("generated introspection field"))
                } else {
                    value
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn introspection_graph_rejects_missing_required_fields() {
        let schema = Schema::parse_and_validate("type Query { hello: String }", "schema").unwrap();
        let graph = Graph {
            schema: &schema,
            records: vec![Record {
                typename: "__Field",
                fields: Vec::new(),
            }],
            types: BTreeMap::new(),
            wrappers: BTreeMap::new(),
        };
        let error = graph.validate_required_fields().unwrap_err();
        std::assert_matches!(
            error,
            Error::Codegen {
                source: crate::CodegenError::MissingIntrospectionField { object, field }
            } if object == "__Field" && field == "name"
        );
    }
}
