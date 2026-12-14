//! Static introspection graph and built-in resolver expressions.

pub(super) mod visibility;

use std::collections::BTreeMap;

use apollo_compiler::{
    ast::{DirectiveList, FieldDefinition, InputValueDefinition, Type},
    schema::ExtendedType,
};

use super::{
    Error, Ident, Schema, TokenStream, format_ident, quote,
    types::{builtin, members, named, nullable},
};

// A layout includes optional field presence and order. The original record
// indices and field order must survive constructor sharing unchanged.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Text,
    Boolean,
    Object,
    Objects,
    Enums,
}

impl Kind {
    fn parameter(self) -> TokenStream {
        match self {
            Self::Text => quote!(&'static str),
            Self::Boolean => quote!(bool),
            Self::Object => quote!(usize),
            Self::Objects => quote!(&'static [usize]),
            Self::Enums => quote!(&'static [&'static str]),
        }
    }

    fn wrap(self, value: &TokenStream) -> TokenStream {
        match self {
            Self::Text => quote!(Text(#value)),
            Self::Boolean => quote!(Boolean(#value)),
            Self::Object => quote!(Object(#value)),
            Self::Objects => quote!(Objects(#value)),
            Self::Enums => quote!(Enums(#value)),
        }
    }
}

type Layout = [(&'static str, Kind)];

#[derive(Default)]
struct Fields {
    layout: Vec<(&'static str, Kind)>,
    values: Vec<TokenStream>,
}

impl Fields {
    fn push(&mut self, name: &'static str, kind: Kind, value: TokenStream) {
        self.layout.push((name, kind));
        self.values.push(value);
    }

    fn text(&mut self, name: &'static str, value: Option<&str>) {
        if let Some(value) = value {
            self.push(name, Kind::Text, quote!(#value));
        }
    }

    fn object(&mut self, name: &'static str, index: usize) {
        self.push(name, Kind::Object, quote!(#index));
    }

    fn objects(&mut self, name: &'static str, indices: &[usize]) {
        self.push(name, Kind::Objects, quote!(&[#(#indices,)*]));
    }

    fn boolean(&mut self, name: &'static str, value: bool) {
        self.push(name, Kind::Boolean, quote!(#value));
    }

    fn emit(&self, constructors: &BTreeMap<&Layout, Ident>) -> TokenStream {
        let values = &self.values;
        if let Some(id) = constructors.get(self.layout.as_slice()) {
            return quote!(&#id(#(#values),*));
        }
        let fields = self.layout.iter().zip(values).map(|((name, kind), value)| {
            let value = kind.wrap(value);
            quote!((#name, #value))
        });
        quote!(&[#(#fields,)*])
    }
}

struct Record {
    typename: &'static str,
    fields: Fields,
}

struct Graph<'a> {
    schema: &'a Schema,
    records: Vec<Record>,
    types: BTreeMap<String, usize>,
    wrappers: BTreeMap<String, usize>,
}

fn constructor(id: &Ident, layout: &Layout) -> TokenStream {
    let len = layout.len();
    let mut params = Vec::new();
    let mut entries = Vec::new();
    for (index, (name, kind)) in layout.iter().enumerate() {
        let param = format_ident!("v{index}");
        let ty = kind.parameter();
        let value = kind.wrap(&quote!(#param));
        params.push(quote!(#param: #ty));
        entries.push(quote!((#name, #value)));
    }
    // Return the array by value. Borrow it in the static initializer so Rust
    // promotes the result to static storage without any runtime construction.
    quote! {
        const fn #id(#(#params),*) -> [(&'static str, Value); #len] {
            [#(#entries),*]
        }
    }
}

impl Graph<'_> {
    fn validate_required_fields(&self) -> Result<(), Error> {
        for record in &self.records {
            let definition = self.schema.types[record.typename].as_object().unwrap();
            for (name, field) in &definition.fields {
                if !nullable(&field.ty)
                    && !record
                        .fields
                        .layout
                        .iter()
                        .any(|(key, _)| *key == name.as_str())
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

    fn add(&mut self, typename: &'static str, fields: Fields) -> usize {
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
        let mut fields = Fields::default();
        fields.text("kind", Some(kind));
        fields.object("ofType", inner);
        let index = self.add("__Type", fields);
        self.wrappers.insert(key, index);
        index
    }

    fn deprecation(&self, fields: &mut Fields, directives: &DirectiveList) {
        let deprecated = directives.get("deprecated");
        fields.boolean("isDeprecated", deprecated.is_some());
        fields.text(
            "deprecationReason",
            deprecated
                .and_then(|directive| directive.argument_by_name("reason", self.schema).ok())
                .and_then(|value| value.as_str()),
        );
    }

    fn input(&mut self, definition: &InputValueDefinition) -> usize {
        let mut fields = Fields::default();
        fields.text("name", Some(definition.name.as_str()));
        fields.text("description", definition.description.as_deref());
        fields.object("type", self.ty(&definition.ty));
        let default = definition
            .default_value
            .as_ref()
            .map(|value| value.serialize().no_indent().to_string());
        fields.text("defaultValue", default.as_deref());
        self.deprecation(&mut fields, &definition.directives);
        self.add("__InputValue", fields)
    }

    fn field(&mut self, definition: &FieldDefinition) -> usize {
        let mut fields = Fields::default();
        fields.text("name", Some(definition.name.as_str()));
        fields.text("description", definition.description.as_deref());
        fields.object("type", self.ty(&definition.ty));
        let args = definition
            .arguments
            .iter()
            .map(|argument| self.input(argument))
            .collect::<Vec<_>>();
        fields.objects("args", &args);
        self.deprecation(&mut fields, &definition.directives);
        self.add("__Field", fields)
    }

    fn definition(&mut self, definition: &ExtendedType) {
        let mut fields = Fields::default();
        fields.text("name", Some(definition.name().as_str()));
        fields.text(
            "description",
            definition.description().map(apollo_compiler::Node::as_str),
        );
        let kind = match definition {
            ExtendedType::Scalar(scalar) => {
                fields.text(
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
                fields.objects("fields", &indices);
                let indices = interfaces
                    .iter()
                    .map(|name| self.types[name.as_str()])
                    .collect::<Vec<_>>();
                fields.objects("interfaces", &indices);
                kind
            }
            ExtendedType::Union(_) => "UNION",
            ExtendedType::Enum(value) => {
                let indices = value
                    .values
                    .values()
                    .map(|value| {
                        let mut fields = Fields::default();
                        fields.text("name", Some(value.value.as_str()));
                        fields.text("description", value.description.as_deref());
                        self.deprecation(&mut fields, &value.directives);
                        self.add("__EnumValue", fields)
                    })
                    .collect::<Vec<_>>();
                fields.objects("enumValues", &indices);
                "ENUM"
            }
            ExtendedType::InputObject(value) => {
                let indices = value
                    .fields
                    .values()
                    .map(|value| self.input(value))
                    .collect::<Vec<_>>();
                fields.objects("inputFields", &indices);
                fields.boolean("isOneOf", value.directives.get("oneOf").is_some());
                "INPUT_OBJECT"
            }
        };
        fields.text("kind", Some(kind));
        if let ExtendedType::Union(union) = definition {
            let indices = union
                .members
                .iter()
                .map(|name| self.types[name.as_str()])
                .collect::<Vec<_>>();
            fields.objects("possibleTypes", &indices);
        } else if matches!(definition, ExtendedType::Interface(_)) {
            let indices = members(self.schema, definition.name().as_str())
                .iter()
                .map(|name| self.types[name])
                .collect::<Vec<_>>();
            fields.objects("possibleTypes", &indices);
        }
        self.records[self.types[definition.name().as_str()]].fields = fields;
    }
}

pub(super) fn generate(schema: &Schema, filter: bool) -> Result<TokenStream, Error> {
    let mut graph = Graph {
        schema,
        records: Vec::new(),
        types: BTreeMap::new(),
        wrappers: BTreeMap::new(),
    };
    graph.add("__Schema", Fields::default());
    for name in schema.types.keys() {
        let index = graph.add("__Type", Fields::default());
        graph.types.insert(name.to_string(), index);
    }
    for definition in schema.types.values() {
        graph.definition(definition);
    }
    let mut fields = Fields::default();
    fields.text(
        "description",
        schema.schema_definition.description.as_deref(),
    );
    for (name, root) in [
        ("queryType", &schema.schema_definition.query),
        ("mutationType", &schema.schema_definition.mutation),
        ("subscriptionType", &schema.schema_definition.subscription),
    ] {
        if let Some(root) = root {
            fields.object(name, graph.types[root.as_str()]);
        }
    }
    let types = schema
        .types
        .keys()
        .map(|name| graph.types[name.as_str()])
        .collect::<Vec<_>>();
    fields.objects("types", &types);
    let directives = schema
        .directive_definitions
        .values()
        .map(|definition| {
            let mut fields = Fields::default();
            fields.text("name", Some(definition.name.as_str()));
            fields.text("description", definition.description.as_deref());
            fields.boolean("isRepeatable", definition.repeatable);
            let locations = definition.locations.iter().map(|location| location.name());
            fields.push("locations", Kind::Enums, quote!(&[#(#locations,)*]));
            let args = definition
                .arguments
                .iter()
                .map(|argument| graph.input(argument))
                .collect::<Vec<_>>();
            fields.objects("args", &args);
            graph.deprecation(&mut fields, &definition.directives);
            graph.add("__Directive", fields)
        })
        .collect::<Vec<_>>();
    fields.objects("directives", &directives);
    graph.records[0].fields = fields;
    graph.validate_required_fields()?;
    let graph_code = emit(&graph);
    let prepare = filter.then(|| visibility::prepare(&graph));
    Ok(quote!(#graph_code #prepare))
}

fn emit(graph: &Graph<'_>) -> TokenStream {
    // At low reuse the signature and body cost more than inline field names.
    const MIN_USES: usize = 5;
    let mut counts = BTreeMap::new();
    for record in &graph.records {
        *counts.entry(record.fields.layout.as_slice()).or_insert(0) += 1;
    }
    let constructors: BTreeMap<_, _> = counts
        .into_iter()
        .filter(|(_, count)| *count >= MIN_USES)
        .enumerate()
        .map(|(index, (layout, _))| (layout, format_ident!("fields_{index}")))
        .collect();
    let helpers = constructors
        .iter()
        .map(|(layout, id)| constructor(id, layout));
    let type_names = graph
        .types
        .iter()
        .map(|(name, index)| quote!((#name, #index)));
    let records = graph.records.iter().map(|record| {
        let typename = record.typename;
        let fields = record.fields.emit(&constructors);
        quote!(record(#typename, #fields))
    });
    quote! {
        static __GQLIFT_INTROSPECTION: ::gqlift::wiring::introspection::Schema = {
            use ::gqlift::wiring::introspection::{
                Schema, Record, Value, Value::{Text, Boolean, Object, Objects, Enums},
            };
            const fn record(typename: &'static str, fields: &'static [(&'static str, Value)]) -> Record {
                Record { typename, fields }
            }
            #(#helpers)*
            Schema {
                records: &[#(#records,)*],
                type_names: &[#(#type_names,)*],
            }
        };
    }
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

    pub(super) fn emit(
        &self,
        args: &TokenStream,
        schema: &TokenStream,
        visibility: Option<&TokenStream>,
    ) -> TokenStream {
        let filter = visibility.map(|mask| quote!(.filter(|object| #mask.allows(object))));
        match &self.0 {
            ResolverKind::Schema => quote!(#schema.root()),
            ResolverKind::Type => quote!(#schema.type_by_name(#args.name) #filter),
            ResolverKind::Field {
                name,
                access,
                required,
            } => {
                let value = match access {
                    Access::Text => quote!(parent.text(#name)),
                    Access::Boolean => quote!(parent.boolean(#name)),
                    Access::Enumeration => quote!(parent.enumeration(#name)),
                    Access::Object
                        if matches!(name.as_str(), "mutationType" | "subscriptionType") =>
                    {
                        quote!(parent.object(#name) #filter)
                    }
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
                        if let Some(mask) = visibility
                            && matches!(
                                name.as_str(),
                                "types" | "fields" | "interfaces" | "possibleTypes"
                            )
                        {
                            quote!(parent.visible_objects(#name, #include, #mask))
                        } else {
                            quote!(parent.objects(#name, #include))
                        }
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
    fn introspection_reuses_constructors_only_for_matching_layouts() {
        let schema = Schema::parse_and_validate("type Query { hello: String }", "schema").unwrap();
        let mut graph = Graph {
            schema: &schema,
            records: Vec::new(),
            types: BTreeMap::new(),
            wrappers: BTreeMap::new(),
        };
        for name in ["A", "B", "C", "D", "E", "F"] {
            let mut fields = Fields::default();
            fields.text("name", Some(name));
            fields.boolean("isDeprecated", false);
            graph.add("__EnumValue", fields);
        }
        let mut described = Fields::default();
        described.text("name", Some("G"));
        described.text("description", Some("extra"));
        described.boolean("isDeprecated", false);
        graph.add("__EnumValue", described);

        let code = emit(&graph).to_string().replace(char::is_whitespace, "");
        assert_eq!(code.matches("constfnfields_").count(), 1);
        assert_eq!(code.matches("&fields_0(").count(), 6);
        assert!(code.contains(r#"&fields_0("F",false)"#));
        assert!(code.contains(r#"("description",Text("extra"))"#));
    }

    #[test]
    fn introspection_graph_rejects_missing_required_fields() {
        let schema = Schema::parse_and_validate("type Query { hello: String }", "schema").unwrap();
        let graph = Graph {
            schema: &schema,
            records: vec![Record {
                typename: "__Field",
                fields: Fields::default(),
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
