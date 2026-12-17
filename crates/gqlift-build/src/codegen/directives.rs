//! Definition-shaped directive values and ordered annotations on schema elements.

mod operation;

use apollo_compiler::{
    ast::{Directive, DirectiveDefinition, DirectiveList, InputValueDefinition},
    parser::SourceSpan,
};

use super::{
    Error, Ident, Node, Schema, TokenStream, format_ident, inputs, names, quote, scalars,
    types::{builtin, named, nullable},
};

pub(super) fn on_executable(definition: &DirectiveDefinition) -> bool {
    !matches!(definition.name.as_str(), "skip" | "include")
        && definition.locations.iter().any(|location| {
            matches!(
                location.name(),
                "QUERY" | "MUTATION" | "SUBSCRIPTION" | "FIELD" | "VARIABLE_DEFINITION"
            )
        })
}

pub(super) fn has_custom_operation_arguments(schema: &Schema) -> bool {
    schema.directive_definitions.values().any(|directive| {
        on_executable(directive)
            && directive
                .arguments
                .iter()
                .any(|argument| inputs::has_custom(schema, &argument.ty))
    })
}

fn optional_text(value: Option<&str>) -> TokenStream {
    value.map_or_else(
        || quote!(::std::option::Option::None),
        |value| quote!(::std::option::Option::Some(#value)),
    )
}

fn source_filename(path: &std::path::Path, manifest_dir: Option<&std::path::Path>) -> String {
    let path = if path.is_absolute() {
        manifest_dir
            .and_then(|root| path.strip_prefix(root).ok())
            .or_else(|| path.file_name().map(std::path::Path::new))
            .unwrap_or_else(|| std::path::Path::new("<schema>"))
    } else {
        path
    };
    path.to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

fn source(
    schema: &Schema,
    locations: &mut gqlift_frontend::Locations<'_>,
    span: Option<SourceSpan>,
) -> TokenStream {
    let Some((file, position)) =
        span.and_then(|span| Some((schema.sources.get(&span.file_id())?, locations.get(span)?)))
    else {
        return quote!(::std::option::Option::None);
    };
    let column = position.column;
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR").map(std::path::PathBuf::from);
    let file = source_filename(file.path(), manifest_dir.as_deref());
    let line = position.line;
    quote!(::std::option::Option::Some(Source { file: #file, line: #line, column: #column }))
}

fn deprecation(schema: &Schema, directives: &DirectiveList) -> (bool, TokenStream) {
    let directive = directives.get("deprecated");
    let reason = directive
        .and_then(|directive| directive.argument_by_name("reason", schema).ok())
        .and_then(|value| value.as_str());
    (directive.is_some(), optional_text(reason))
}

fn argument_metadata(schema: &Schema, argument: &InputValueDefinition) -> TokenStream {
    let name = argument.name.as_str();
    let description = optional_text(argument.description.as_deref());
    let ty = argument.ty.to_string();
    let default = argument
        .default_value
        .as_ref()
        .map(|value| value.serialize().no_indent().to_string());
    let default = optional_text(default.as_deref());
    let (deprecated, reason) = deprecation(schema, &argument.directives);
    quote!(ArgumentDefinition {
        name: #name, description: #description, ty: #ty, default_value: #default,
        is_deprecated: #deprecated, deprecation_reason: #reason,
    })
}

/// Collect named schema elements. The schema itself is registered separately.
/// Apollo retains provenance and application order in its merged directive lists.
fn elements(schema: &Schema) -> Vec<(String, &DirectiveList)> {
    let mut elements = Vec::new();
    for (name, definition) in &schema.directive_definitions {
        elements.push((format!("@{name}"), &definition.directives));
        for argument in &definition.arguments {
            elements.push((format!("@{name}({}:)", argument.name), &argument.directives));
        }
    }
    for (name, definition) in &schema.types {
        // Introspection types are not schema elements with schema coordinates.
        if builtin(name) {
            continue;
        }
        elements.push((name.to_string(), definition.directives()));
        let fields = definition
            .as_object()
            .map(|object| &object.fields)
            .or_else(|| definition.as_interface().map(|interface| &interface.fields));
        if let Some(fields) = fields {
            for (field_name, field) in fields {
                elements.push((format!("{name}.{field_name}"), &field.directives));
                for argument in &field.arguments {
                    elements.push((
                        format!("{name}.{field_name}({}:)", argument.name),
                        &argument.directives,
                    ));
                }
            }
        }
        if let Some(object) = definition.as_input_object() {
            for (field, definition) in &object.fields {
                elements.push((format!("{name}.{field}"), &definition.directives));
            }
        }
        if let Some(enumeration) = definition.as_enum() {
            for (value, definition) in &enumeration.values {
                elements.push((format!("{name}.{value}"), &definition.directives));
            }
        }
    }
    elements
}

fn element_ident(index: usize) -> Ident {
    format_ident!("ELEMENT_{index}")
}

fn empty_element_ident() -> Ident {
    format_ident!("EMPTY_ELEMENT")
}

/// Register contexts and emit their metadata from the same records. Contexts
/// receive direct element references, independent of coordinate collection.
pub(super) struct Generator {
    schema_elements: Vec<(String, DirectiveList)>,
    indices: std::collections::BTreeMap<String, usize>,
}

impl Generator {
    pub(super) fn new(schema: &Schema) -> Self {
        let mut generator = Self {
            schema_elements: Vec::new(),
            indices: std::collections::BTreeMap::new(),
        };
        // Reserve entry zero for the schema, independently of named collection.
        generator.register(String::new(), &schema.schema_definition.directives);
        for (coordinate, directives) in elements(schema) {
            generator.register(coordinate, directives);
        }
        generator
    }

    pub(super) fn register(&mut self, coordinate: String, directives: &DirectiveList) -> Ident {
        let index = *self.indices.entry(coordinate.clone()).or_insert_with(|| {
            let index = self.schema_elements.len();
            self.schema_elements.push((coordinate, directives.clone()));
            index
        });
        let stored = &self.schema_elements[index].1;
        debug_assert_eq!(stored, directives, "inconsistent directive registration");
        if stored.is_empty() {
            empty_element_ident()
        } else {
            element_ident(index)
        }
    }

    pub(super) fn field(&mut self, owner: &str, name: &str, directives: &DirectiveList) -> Ident {
        self.register(format!("{owner}.{name}"), directives)
    }

    pub(super) fn generate(
        self,
        schema: &Schema,
        scalar_bindings: &[scalars::Binding<'_>],
        options: super::Options<'_>,
    ) -> Result<TokenStream, Error> {
        generate(schema, scalar_bindings, self.schema_elements, options)
    }
}

fn builtin_directive(definition: &Node<DirectiveDefinition>) -> Option<&'static str> {
    if !definition.is_built_in() {
        return None;
    }
    match definition.name.as_str() {
        "skip" => Some("SKIP"),
        "include" => Some("INCLUDE"),
        "deprecated" => Some("DEPRECATED"),
        "oneOf" => Some("ONE_OF"),
        "specifiedBy" => Some("SPECIFIED_BY"),
        _ => None,
    }
}

pub(super) fn decoder_ident(name: &str) -> Ident {
    format_ident!("__gqlift_decode_directive_{}", names::snake_case(name))
}

fn decoder(schema: &Schema, definition: &Node<DirectiveDefinition>) -> Result<TokenStream, Error> {
    let variant = names::type_ident(&definition.name);
    let function = decoder_ident(&definition.name);
    let decode_values = format_ident!(
        "__gqlift_decode_values_{}",
        names::snake_case(&definition.name)
    );
    let arguments = format_ident!("ARGUMENTS_{}", definition.name.as_str());
    let mut descriptors = Vec::new();
    let mut values = Vec::new();
    let mut positional = Vec::new();
    for argument in &definition.arguments {
        let name = argument.name.as_str();
        let field = names::input_field(name)?;
        let ty = inputs::descriptor(schema, &argument.ty, &quote!(super::))?;
        let default = inputs::default(argument.default_value.as_ref())?;
        descriptors.push(quote!(::gqlift::wiring::input::Argument { name: #name, ty: #ty, default: #default, value: ::gqlift::wiring::input::Expr::Missing }));
        let decode = inputs::decode_argument_as(
            schema,
            argument,
            &quote!(values.next().expect("generated directive argument")),
            &quote!(super::),
            &quote!(_),
        );
        positional.push(decode.clone());
        values.push(quote!(#field: #decode,));
    }
    // Positional `new(...)` relies on definition argument order; every current
    // built-in directive takes at most one argument.
    let construct = if builtin_directive(definition).is_some() {
        quote!(details::#variant::new(#(#positional,)*))
    } else {
        quote!(details::#variant {
            #(#values)* __gqlift_lifetime: ::std::marker::PhantomData,
        })
    };
    Ok(quote! {
        const #arguments: &[::gqlift::wiring::input::Argument] = &[#(#descriptors,)*];
        #[doc(hidden)] pub fn #function<'a>(expressions: &[::gqlift::wiring::input::Expr], variables: &[::gqlift::input::Input<::gqlift::input::Value<'a>>], scalar_cache: &mut super::__gqlift_scalar_inputs::Store<'a>)
            -> ::std::result::Result<details::#variant<'a>, ::gqlift::input::InputError>
        {
            let values = expressions.iter().map(|expression| ::gqlift::wiring::input::expression(*expression, variables)).collect();
            #decode_values(values, scalar_cache)
        }
        fn #decode_values<'a>(values: ::std::vec::Vec<::gqlift::input::Input<::gqlift::input::Value<'a>>>, scalar_cache: &mut super::__gqlift_scalar_inputs::Store<'a>)
            -> ::std::result::Result<details::#variant<'a>, ::gqlift::input::InputError>
        {
            let mut values = ::gqlift::wiring::input::bind_argument_values_cached(#arguments, values, scalar_cache)?.into_iter();
            ::std::result::Result::Ok(#construct)
        }
    })
}

fn application(
    schema: &Schema,
    locations: &mut gqlift_frontend::Locations<'_>,
    coordinate: &str,
    directive: &Node<Directive>,
) -> Result<TokenStream, Error> {
    let definition = &schema.directive_definitions[&directive.name];
    let function = decoder_ident(&directive.name);
    let variant = names::type_ident(&directive.name);
    let expressions = definition
        .arguments
        .iter()
        .map(|argument| {
            let provided = directive
                .arguments
                .iter()
                .find(|value| value.name == argument.name);
            inputs::default(provided.map(|argument| &argument.value))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let name = format!("@{}", directive.name);
    let extension = source(
        schema,
        locations,
        directive
            .extension_id()
            .and_then(apollo_compiler::ExtensionId::location),
    );
    let source = source(schema, locations, directive.location());
    let is_extension = directive.extension_id().is_some();
    Ok(quote! {
        Application {
            directive: Directive::#variant(at(#function(&[#(#expressions,)*], &[], scalar_cache), #coordinate, #name)?),
            source: #source, is_extension: #is_extension, extension: #extension,
        }
    })
}

fn interface_fields(schema: &Schema) -> std::collections::BTreeMap<String, Vec<String>> {
    use apollo_compiler::schema::ExtendedType;

    let mut fields = std::collections::BTreeMap::<String, Vec<String>>::new();
    for (owner, definition) in &schema.types {
        // Validated schemas explicitly list transitive interfaces as well.
        let interfaces = match definition {
            ExtendedType::Object(object) => &object.implements_interfaces,
            ExtendedType::Interface(interface) => &interface.implements_interfaces,
            _ => continue,
        };
        for name in interfaces {
            let interface = schema.types[name.as_str()]
                .as_interface()
                .expect("validated interface");
            for field in interface.fields.keys() {
                fields
                    .entry(format!("{owner}.{field}"))
                    .or_default()
                    .push(format!("{name}.{field}"));
            }
        }
    }
    fields
}

fn interface_index(schema: &Schema) -> Option<TokenStream> {
    let fields = interface_fields(schema);
    if fields.is_empty() {
        return None;
    }
    let entries = fields
        .iter()
        .map(|(field, interfaces)| quote!((#field, &[#(#interfaces,)*])));
    Some(quote!(.map(|metadata| metadata.with_interface_fields(&[#(#entries,)*]))))
}

#[allow(
    clippy::too_many_lines,
    reason = "Emit one coherent public directive metadata API."
)]
fn generate(
    schema: &Schema,
    scalar_bindings: &[scalars::Binding<'_>],
    schema_elements: Vec<(String, DirectiveList)>,
    options: super::Options<'_>,
) -> Result<TokenStream, Error> {
    let applied_names = schema_elements
        .iter()
        .flat_map(|(_, directives)| &directives.0)
        .map(|directive| directive.name.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let mut detail_names = std::collections::BTreeMap::new();
    let mut accessor_names = std::collections::BTreeMap::new();
    let mut builtin_details = Vec::new();
    let mut details = Vec::new();
    let mut variants = Vec::new();
    let mut accessors = Vec::new();
    let mut accessor_values = Vec::new();
    let mut definitions = Vec::new();
    let mut definition_arms = Vec::new();
    let mut decoders = Vec::new();
    for (index, definition) in schema.directive_definitions.values().enumerate() {
        let name = definition.name.as_str();
        let builtin_const = builtin_directive(definition);
        if let Some(const_name) = builtin_const {
            let const_ident = format_ident!("{const_name}");
            definitions.push(quote!(::gqlift::wiring::directives::builtins::#const_ident));
        } else {
            let description = optional_text(definition.description.as_deref());
            let repeatable = definition.repeatable;
            let locations = definition.locations.iter().map(|location| location.name());
            let arguments = definition
                .arguments
                .iter()
                .map(|argument| argument_metadata(schema, argument));
            let (deprecated, reason) = deprecation(schema, &definition.directives);
            definitions.push(quote!(Definition {
                name: #name, description: #description, repeatable: #repeatable, locations: &[#(#locations,)*],
                arguments: &[#(#arguments,)*], is_deprecated: #deprecated, deprecation_reason: #reason,
            }));
        }
        // Definitions need only GraphQL type spellings. Unapplied declarations
        // such as federation's @key need no application-owned scalar codec.
        // Existing input-object validation already checks nested scalar fields.
        let missing_codec = definition
            .arguments
            .iter()
            .map(|argument| named(&argument.ty))
            .find(|scalar| {
                scalars::custom(schema, scalar)
                    && !scalar_bindings
                        .iter()
                        .any(|registered| registered.name == *scalar)
            });
        // The schema crate must emit decoders even for operations registered
        // only in downstream shards, which inherit its scalar bindings.
        let needs_decoder = applied_names.contains(name)
            || (options.operation_directives && on_executable(definition));
        if let Some(scalar) = missing_codec {
            if needs_decoder {
                scalars::require(schema, scalar, scalar_bindings)?;
            }
            continue;
        }
        if needs_decoder {
            decoders.push(decoder(schema, definition)?);
        }
        let ty = names::type_ident(name);
        let accessor = names::input_field(name)?;
        names::register(
            &mut detail_names,
            "directives::details",
            ty.to_string(),
            name.to_owned(),
        )?;
        names::register(
            &mut accessor_names,
            "directives::Applications",
            accessor.to_string(),
            name.to_owned(),
        )?;
        if builtin_const.is_some() {
            builtin_details.push(ty.clone());
        } else {
            let mut fields_seen = std::collections::BTreeMap::new();
            let mut fields = Vec::new();
            for argument in &definition.arguments {
                let name = argument.name.as_str();
                let field = names::input_field(name)?;
                names::register(
                    &mut fields_seen,
                    &format!("directives::details::{ty}"),
                    field.to_string(),
                    name.to_owned(),
                )?;
                let own = inputs::owned(schema, &argument.ty, true, &quote!(super::super::));
                let own = if !nullable(&argument.ty) {
                    own
                } else if inputs::is_defaulted(argument) {
                    quote!(::std::option::Option<#own>)
                } else {
                    quote!(::gqlift::input::Input<#own>)
                };
                let docs = argument.description.as_deref().unwrap_or(name);
                fields.push(quote!(#[doc = #docs] pub #field: #own,));
            }
            let docs = definition.description.as_deref().map_or_else(
                || format!("Coerced arguments of `@{name}`."),
                |description| format!("Coerced arguments of `@{name}`.\n\n{description}"),
            );
            details.push(quote! {
                #[doc = #docs]
                #[derive(Clone, Debug)]
                pub struct #ty<'a> {
                    #(#fields)*
                    pub(super) __gqlift_lifetime: ::std::marker::PhantomData<&'a ()>,
                }
            });
        }
        let docs = format!("An application of `@{name}`.");
        variants.push(quote!(#[doc = #docs] #ty(details::#ty<'a>),));
        definition_arms.push(quote!(Self::#ty(_) => &DEFINITIONS[#index],));
        let select = quote!(|application: &'a Application| {
            if let Directive::#ty(value) = &application.directive {
                ::std::option::Option::Some(value)
            } else { ::std::option::Option::None }
        });
        accessors.push(if definition.repeatable {
            accessor_values.push(quote!(#accessor: Repeated::new(values, #select),));
            quote! {
                #[doc = #docs]
                pub #accessor: Repeated<'a, details::#ty<'static>>,
            }
        } else {
            accessor_values.push(quote!(#accessor: values.iter().find_map(#select),));
            quote! {
                #[doc = #docs]
                pub #accessor: ::std::option::Option<&'a details::#ty<'static>>,
            }
        });
    }
    let mut entries = Vec::new();
    let mut empty_coordinates = Vec::new();
    let mut element_statics = Vec::new();
    let mut initializers = Vec::new();
    let schema_element = if schema_elements[0].1.is_empty() {
        empty_element_ident()
    } else {
        element_ident(0)
    };
    let mut locations = gqlift_frontend::Locations::new(&schema.sources);
    for (index, (coordinate, directives)) in schema_elements.into_iter().enumerate() {
        if directives.is_empty() {
            empty_coordinates.push(coordinate);
            continue;
        }
        let element = element_ident(index);
        entries.push(quote!(&#element));
        let applications = directives
            .0
            .iter()
            .map(|directive| application(schema, &mut locations, &coordinate, directive))
            .collect::<Result<Vec<_>, _>>()?;
        let function = format_ident!("initialize_element_{index}");
        element_statics.push(quote!(#[doc(hidden)] pub static #element: Element = Element::new(#coordinate, ::std::option::Option::Some(#function));));
        initializers.push(quote! {
            fn #function()
                -> ::std::result::Result<::std::vec::Vec<Application>, ::gqlift::input::InputError>
            {
                let scalar_cache = &mut super::__gqlift_scalar_inputs::Store::default();
                ::std::result::Result::Ok(::std::vec![#(#applications,)*])
            }
        });
    }
    let builtin_reexports = (!builtin_details.is_empty())
        .then(|| quote!(pub use ::gqlift::wiring::directives::builtins::{#(#builtin_details,)*};));
    let operation_contracts = options
        .operation_context()
        .then(|| operation::generate(schema, options.operation_directives))
        .transpose()?;
    let interface_index = interface_index(schema);
    let operation_docs = options
        .operation_directives
        .then(|| quote!(#[doc = "Operation directives are bound separately for each execution."]));
    Ok(quote! {
        /// Typed directive definitions and ordered schema annotations.
        ///
        /// Call `metadata()` at startup to validate annotation values with the application's
        /// scalar codecs. Values and failures are cached for the life of the process.
        #operation_docs
        pub mod directives {
            /// Definition-shaped, coerced directive argument values for definitions with registered scalar codecs.
            pub mod details {
                #builtin_reexports
                #(#details)*
            }
            /// One typed directive value; its enclosing application retains its position and origin.
            #[derive(Clone, Debug)]
            pub enum Directive<'a> { #(#variants)* }
            impl Directive<'_> {
                /// The schema definition that determines this value's shape.
                #[must_use]
                pub fn definition(&self) -> &'static Definition { match self { #(#definition_arms)* } }
                /// The original GraphQL directive name, without `@`.
                #[must_use]
                pub fn name(&self) -> &'static str { self.definition().name }
            }
            pub use ::gqlift::wiring::directives::{Source, ArgumentDefinition, Definition};
            /// One application in the validated schema's declaration order.
            pub type Application = ::gqlift::wiring::directives::Application<Directive<'static>>;
            /// Every directive definition, including built-ins and unused definitions.
            pub const DEFINITIONS: &[Definition] = &[#(#definitions,)*];
            /// Borrowed applications of one repeatable directive, retaining occurrence order.
            pub type Repeated<'a, T> = ::gqlift::wiring::directives::Repeated<'a, Directive<'static>, T>;
            /// Borrowed applications on one schema element. No inheritance is applied.
            /// Directive names generate fields, so they cannot shadow methods or derived traits.
            #[derive(Clone, Copy, Debug)]
            pub struct Applications<'a> {
                __gqlift_values: &'a [Application],
                #(#accessors)*
            }
            impl<'a> ::std::iter::IntoIterator for Applications<'a> {
                type Item = &'a Application;
                type IntoIter = ::std::slice::Iter<'a, Application>;
                fn into_iter(self) -> Self::IntoIter { self.__gqlift_values.iter() }
            }
            impl<'a> ::std::iter::IntoIterator for &Applications<'a> {
                type Item = &'a Application;
                type IntoIter = ::std::slice::Iter<'a, Application>;
                fn into_iter(self) -> Self::IntoIter { self.iter() }
            }
            impl<'a> Applications<'a> {
                fn new(values: &'a [Application]) -> Self {
                    Self { __gqlift_values: values, #(#accessor_values)* }
                }
                /// All applications in declaration order, including different directive kinds.
                pub fn iter(&self) -> ::std::slice::Iter<'a, Application> { self.__gqlift_values.iter() }
                /// Number of applications on this element.
                #[must_use]
                pub fn len(&self) -> usize { self.__gqlift_values.len() }
                /// Whether this element has no annotations.
                #[must_use]
                pub fn is_empty(&self) -> bool { self.__gqlift_values.is_empty() }
            }
            /// Coerced annotations indexed by schema coordinate.
            pub type Metadata = ::gqlift::wiring::directives::Metadata<Applications<'static>>;
            #(#decoders)*
            #operation_contracts
            #(#initializers)*
            #[doc(hidden)]
            pub type Element = ::gqlift::wiring::directives::Element<Directive<'static>, Applications<'static>>;
            #(#element_statics)*
            #[doc(hidden)]
            pub static EMPTY_ELEMENT: Element = Element::new("", ::std::option::Option::None);
            const EMPTY_COORDINATES: &[&str] = &[#(#empty_coordinates,)*];
            const ELEMENTS: &[&Element] = &[#(#entries,)*];
            pub(super) fn field(element: &'static Element) -> ::gqlift::Result<&'static Applications<'static>> {
                metadata().map_err(|error| error.resolver_error())?;
                element.get(Applications::new).map_err(|error| error.resolver_error())
            }
            use ::gqlift::wiring::directives::at;
            fn initialize() -> ::std::result::Result<Metadata, ::gqlift::input::InputError> {
                let empty = EMPTY_ELEMENT.get(Applications::new)?;
                let elements = ELEMENTS.iter().map(|element| {
                    element.get(Applications::new).map(|view| (element.coordinate(), view))
                });
                Metadata::try_new(
                    #schema_element.get(Applications::new)?, empty, EMPTY_COORDINATES, elements,
                ) #interface_index
            }
            /// Materialize all schema annotations once, sharing the result across execution paths.
            ///
            /// # Errors
            /// Returns a cached coercion failure with the element coordinate, directive name,
            /// and argument path. Custom scalar causes are retained.
            pub fn metadata() -> ::std::result::Result<&'static Metadata, ::gqlift::input::InputError> {
                static METADATA: ::std::sync::LazyLock<::std::result::Result<Metadata, ::gqlift::input::InputError>> = ::std::sync::LazyLock::new(initialize);
                METADATA.as_ref().map_err(::std::clone::Clone::clone)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use crate::{Error, ScalarBindingReason};

    #[test]
    fn interface_coordinates_include_all_and_only_matching_fields() {
        let schema = super::Schema::parse_and_validate(
            "interface Node { id: ID! }
             interface Record implements Node { id: ID! title: String }
             type Person implements Record & Node { id: ID! title: String name: String }
             type Query { person: Person }",
            "schema.graphql",
        )
        .unwrap();
        let fields = super::interface_fields(&schema);
        assert_eq!(fields["Person.id"], ["Record.id", "Node.id"]);
        assert_eq!(fields["Record.id"], ["Node.id"]);
        assert_eq!(fields["Person.title"], ["Record.title"]);
        assert!(!fields.contains_key("Person.name"));
    }

    #[test]
    fn field_registration_supplies_entries_omitted_by_general_collection() {
        let schema = super::Schema::parse_and_validate(
            "directive @tag on FIELD_DEFINITION type Query { value: Int @tag } interface Node { id: ID! @tag plain: String }",
            "schema.graphql",
        ).unwrap();
        // Simulate a collector that omitted all object and interface fields.
        let mut generator = super::Generator {
            schema_elements: Vec::new(),
            indices: std::collections::BTreeMap::new(),
        };
        generator.register(String::new(), &schema.schema_definition.directives);
        let mut handles = Vec::new();
        for (owner, name) in [("Query", "value"), ("Node", "id"), ("Node", "plain")] {
            let field = schema.type_field(owner, name).unwrap();
            let handle = generator.field(owner, name, &field.directives);
            assert_eq!(handle, generator.field(owner, name, &field.directives));
            handles.push(handle);
        }
        assert_eq!(
            generator
                .schema_elements
                .iter()
                .map(|(coordinate, _)| coordinate.as_str())
                .collect::<Vec<_>>(),
            ["", "Query.value", "Node.id", "Node.plain"]
        );
        assert!(
            generator.schema_elements[1..3]
                .iter()
                .all(|(_, directives)| directives.get("tag").is_some())
        );
        assert!(generator.schema_elements[3].1.is_empty());
        let generated = syn::parse2::<syn::File>(
            generator
                .generate(&schema, &[], crate::generation::Options::builder().build())
                .unwrap(),
        )
        .unwrap();
        let syn::Item::Mod(module) = &generated.items[0] else {
            panic!("directive module")
        };
        let statics = module
            .content
            .as_ref()
            .unwrap()
            .1
            .iter()
            .filter_map(|item| {
                if let syn::Item::Static(item) = item {
                    Some(&item.ident)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        for handle in &handles {
            assert!(
                statics.contains(&handle),
                "missing registered element {handle}"
            );
        }
    }

    #[test]
    fn directive_names_and_argument_names_use_checked_rust_namespaces() {
        for definition in [
            "directive @fooBar on FIELD_DEFINITION directive @foo_bar on FIELD_DEFINITION",
            "directive @custom(fooBar: Int, foo_bar: Int) on FIELD_DEFINITION",
        ] {
            let error = crate::generate(
                &format!("{definition} type Query {{ value: Int }}"),
                "query Q { value }",
            )
            .unwrap_err();
            std::assert_matches!(
                error,
                Error::Codegen {
                    source: crate::CodegenError::NameCollision { .. }
                },
                "{error:?}"
            );
        }
        crate::generate("directive @type(type: Int!) on FIELD_DEFINITION type Query { value: Int @type(type: 1) }", "query Q { value }").unwrap();
    }

    #[test]
    fn applied_directive_arguments_require_registered_custom_scalar_codecs() {
        let error = crate::generate("scalar Secret directive @auth(value: Secret) on FIELD_DEFINITION type Query { value: Int @auth(value: \"secret\") }", "query Q { value }").unwrap_err();
        std::assert_matches!(
            error,
            Error::Config {
                source: crate::ConfigError::ScalarBinding {
                    scalar,
                    reason: ScalarBindingReason::Missing
                }
            } if scalar == "Secret"
        );
    }

    #[test]
    fn unapplied_directive_definitions_do_not_require_custom_scalar_codecs() {
        let code = crate::generate(
            "scalar FieldSet directive @key(fields: FieldSet!) repeatable on OBJECT | INTERFACE type Query { value: Int }",
            "query Q { value }",
        ).unwrap();
        assert!(code.contains("\"FieldSet!\""));
        assert!(!code.contains("pub struct Key"));
    }

    #[test]
    fn annotation_filenames_are_portable_without_changing_diagnostic_paths() {
        use std::path::Path;

        use super::source_filename;

        let current = std::env::current_dir().unwrap();
        let root = current.ancestors().last().unwrap();
        let build = root.join("build/app");
        let other = root.join("other/app");
        let external = root.join("external/api.graphql");
        assert_eq!(
            source_filename(&build.join("schema/api.graphql"), Some(&build)),
            "schema/api.graphql"
        );
        assert_eq!(
            source_filename(&other.join("schema/api.graphql"), Some(&other)),
            "schema/api.graphql"
        );
        assert_eq!(source_filename(&external, Some(&build)), "api.graphql");
        assert_eq!(source_filename(&external, None), "api.graphql");
        assert_eq!(
            source_filename(&Path::new("schema").join("api.graphql"), None),
            "schema/api.graphql"
        );
        #[cfg(windows)]
        assert_eq!(
            source_filename(
                Path::new(r"C:\build\app\schema\api.graphql"),
                Some(Path::new(r"C:\build\app"))
            ),
            "schema/api.graphql"
        );

        let schema = "directive @tag(name: String!) repeatable on OBJECT type Query @tag(name: \"base\") { value: Int } extend type Query @tag(name: \"extended\")";
        let generated = |root: &Path| {
            crate::generate_with_paths(
                schema,
                root.join("schema.graphql"),
                "query Q { value }",
                "operations.graphql",
            )
            .unwrap()
        };
        let first = generated(&root.join("build-machine-a/app"));
        assert_eq!(first, generated(&root.join("build-machine-b/app")));
        assert!(!first.contains("build-machine-a"));

        let diagnostic_path = root.join("build-machine-a/app/schema.graphql");
        let error = crate::generate_with_paths(
            "type Query { value: Missing }",
            &diagnostic_path,
            "",
            "operations.graphql",
        )
        .unwrap_err();
        assert!(
            std::error::Error::source(&error)
                .unwrap()
                .to_string()
                .contains(diagnostic_path.to_str().unwrap())
        );
    }

    #[test]
    fn schema_validation_rejects_invalid_directive_structures() {
        for schema in [
            "directive @auth on FIELD_DEFINITION type Query { value: Int @auth @auth }",
            "directive @auth(role: Role!) on FIELD_DEFINITION enum Role { ADMIN } type Query { value: Int @auth(role: \"ADMIN\") }",
            "directive @auth(role: Int!) on FIELD_DEFINITION type Query { value: Int @auth }",
            "directive @auth on OBJECT type Query @auth { value: Int } extend type Query @auth",
            "directive @a @b on DIRECTIVE_DEFINITION directive @b @a on DIRECTIVE_DEFINITION type Query { value: Int }",
            "directive @a(input: Policy) on INPUT_OBJECT input Policy @a { value: Int } type Query { value: Int }",
        ] {
            std::assert_matches!(
                crate::generate(schema, "query Q { value }"),
                Err(Error::Validation { .. }),
                "{schema}"
            );
        }
    }
    #[test]
    fn decoders_cover_schema_applications_and_operation_locations_only() {
        let code = crate::generation::Options::builder()
            .operation_directives(true)
            .build()
            .generate_text(
                "directive @used on FIELD_DEFINITION
                 directive @unused on FIELD_DEFINITION
                 directive @runtime on QUERY
                 type Query { value: Int @used }",
                "query Q { value }",
            )
            .unwrap();
        let file = syn::parse_file(&code).unwrap();
        let module = file
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident == "directives" => Some(module),
                _ => None,
            })
            .unwrap();
        let mut decoders = module
            .content
            .as_ref()
            .unwrap()
            .1
            .iter()
            .filter_map(|item| match item {
                syn::Item::Fn(function)
                    if function
                        .sig
                        .ident
                        .to_string()
                        .starts_with("__gqlift_decode_") =>
                {
                    Some(function.sig.ident.to_string())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        decoders.sort();
        assert_eq!(
            decoders,
            [
                "__gqlift_decode_directive_runtime",
                "__gqlift_decode_directive_used",
                "__gqlift_decode_operation",
                "__gqlift_decode_values_runtime",
                "__gqlift_decode_values_used"
            ]
        );
    }

    #[test]
    fn schema_only_custom_scalars_do_not_force_subscription_input_reborrowing() {
        let code = crate::generation::Options::builder()
            .scalars(&[("Label".into(), "crate::Label".into())])
            .runtime_dispatch(true)
            .operation_directives(true)
            .build()
            .generate_text(
                "scalar Label input Policy { label: Label! }
                 directive @policy(value: Policy!) on FIELD_DEFINITION
                 type Query { value: Int }
                 type Subscription { events(count: Int): String! @policy(value: {label: \"audit\"}) }",
                "subscription S($count: Int) { events(count: $count) }",
            )
            .unwrap();
        assert!(!code.contains("let reborrowed_inputs"));
        assert!(!code.contains("let reborrowed_arguments"));
        let file = syn::parse_file(&code).unwrap();
        let module = file
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident == "directives" => Some(module),
                _ => None,
            })
            .unwrap();
        let operation = module
            .content
            .as_ref()
            .unwrap()
            .1
            .iter()
            .find_map(|item| match item {
                syn::Item::Enum(item) if item.ident == "OperationDirective" => Some(item),
                _ => None,
            })
            .unwrap();
        assert!(
            !operation
                .variants
                .iter()
                .any(|variant| variant.ident == "Policy")
        );
    }

    #[test]
    fn directive_decoder_names_do_not_collide_with_operation_or_values_prefixes() {
        let schema = r"
            directive @operation on QUERY | FIELD_DEFINITION
            directive @foo on QUERY | FIELD_DEFINITION
            directive @values_foo on QUERY | FIELD_DEFINITION
            type Query { value: String! @operation @foo @values_foo }
        ";
        let generated = crate::generation::Options::builder()
            .operation_directives(true)
            .build()
            .generate_text(schema, "query Read @operation @foo @values_foo { value }")
            .unwrap();
        let file = syn::parse_file(&generated).unwrap();
        let module = file
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident == "directives" => Some(module),
                _ => None,
            })
            .unwrap();
        let mut names = std::collections::BTreeSet::new();
        for item in &module.content.as_ref().unwrap().1 {
            if let syn::Item::Fn(function) = item {
                let ident = function.sig.ident.to_string();
                assert!(
                    names.insert(ident.clone()),
                    "duplicate generated function {ident} in mod directives"
                );
            }
        }
        assert!(names.contains("__gqlift_decode_operation"));
        assert!(names.contains("__gqlift_decode_directive_operation"));
        assert!(names.contains("__gqlift_decode_values_foo"));
        assert!(names.contains("__gqlift_decode_directive_values_foo"));
    }
}
