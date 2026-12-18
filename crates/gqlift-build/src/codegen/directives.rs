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
mod tests;
