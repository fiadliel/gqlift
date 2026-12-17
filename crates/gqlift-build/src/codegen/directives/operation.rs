//! Request-bound views and dispatch for directives on executable definitions and field selections.

use super::super::{Error, Schema, TokenStream, format_ident, inputs, names, quote};

#[allow(
    clippy::too_many_lines,
    reason = "Emit the operation directive view and its shared storage contract together."
)]
pub(super) fn generate(schema: &Schema, operation_directives: bool) -> Result<TokenStream, Error> {
    let mut accessors = Vec::new();
    let mut initializers = Vec::new();
    let mut decoders = Vec::new();
    let mut reborrows = Vec::new();
    let mut variants = Vec::new();
    let mut definitions = Vec::new();
    let operation_definitions = schema
        .directive_definitions
        .values()
        .enumerate()
        .filter(|(_, definition)| operation_directives && super::on_executable(definition))
        .collect::<Vec<_>>();
    for &(index, definition) in &operation_definitions {
        let ty = names::type_ident(&definition.name);
        let name = definition.name.as_str();
        variants.push(quote!(#[doc = #name] #ty(details::#ty<'a>),));
        definitions.push(quote!(Self::#ty(_) => &DEFINITIONS[#index],));
        let fields = definition
            .arguments
            .iter()
            .map(|argument| {
                let field = names::input_field(&argument.name)?;
                let value = inputs::reborrow_field(
                    schema,
                    argument,
                    &quote!(value.#field),
                    &quote!(super::),
                    false,
                );
                Ok(quote!(#field: #value,))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let value = if super::builtin_directive(definition).is_some() {
            quote!(value.clone())
        } else {
            quote!(details::#ty { #(#fields)* __gqlift_lifetime: ::std::marker::PhantomData })
        };
        reborrows.push(quote!(Self::#ty(value) => OperationDirective::#ty(#value),));
        let field = names::input_field(name)?;
        let decode = format_ident!("__gqlift_decode_values_{}", names::snake_case(name));
        decoders.push(quote!(#name => #decode(values, scalar_cache).map(OperationDirective::#ty),));
        let select = if operation_definitions.len() == 1 {
            quote!(|application: &'a ExecutableApplication<'a>| {
                let OperationDirective::#ty(value) = &application.directive;
                ::std::option::Option::Some(value)
            })
        } else {
            quote!(|application: &'a ExecutableApplication<'a>| {
                if let OperationDirective::#ty(value) = &application.directive { ::std::option::Option::Some(value) } else { ::std::option::Option::None }
            })
        };
        if definition.repeatable {
            accessors.push(quote!(#[doc = #name] pub #field: ::gqlift::wiring::directives::Repeated<'a, OperationDirective<'a>, details::#ty<'a>>,));
            initializers.push(
                quote!(#field: ::gqlift::wiring::directives::Repeated::new(values, #select),),
            );
        } else {
            accessors.push(
                quote!(#[doc = #name] pub #field: ::std::option::Option<&'a details::#ty<'a>>,),
            );
            initializers.push(quote!(#field: values.iter().find_map(#select),));
        }
    }
    // Keep an empty operation-directive family uninhabited while retaining its lifetime.
    if variants.is_empty() {
        variants.push(quote!(#[doc(hidden)] __GqliftEmpty(::std::convert::Infallible, ::std::marker::PhantomData<&'a ()>),));
        definitions.push(quote!(Self::__GqliftEmpty(never, _) => match *never {},));
        reborrows.push(quote!(Self::__GqliftEmpty(never, _) => match *never {},));
    }
    Ok(quote! {
        /// A coerced application of a directive allowed on an operation, variable definition, or field.
        #[derive(Clone, Debug)]
        pub enum OperationDirective<'a> { #(#variants)* }
        impl OperationDirective<'_> {
            /// Schema definition of this operation directive.
            #[must_use] pub fn definition(&self) -> &'static Definition { match self { #(#definitions)* } }
            /// GraphQL directive name, without `@`.
            #[must_use] pub fn name(&self) -> &'static str { self.definition().name }
        }
        /// One request-bound directive application on an executable node.
        pub type ExecutableApplication<'a> = ::gqlift::wiring::directives::Application<OperationDirective<'a>>;
        /// Typed operation directive values, preserving authored application order.
        #[derive(Clone, Copy, Debug)]
        pub struct OperationApplications<'a> {
            __gqlift_values: &'a [ExecutableApplication<'a>],
            #(#accessors)*
        }
        impl<'a> OperationApplications<'a> {
            fn new(values: &'a [ExecutableApplication<'a>]) -> Self { Self { __gqlift_values: values, #(#initializers)* } }
            /// Iterate applications in authored order, including different directive kinds.
            pub fn iter(&self) -> ::std::slice::Iter<'a, ExecutableApplication<'a>> { self.__gqlift_values.iter() }
            /// Number of applications on this node.
            #[must_use] pub fn len(&self) -> usize { self.__gqlift_values.len() }
            /// Whether this node has no custom directives.
            #[must_use] pub fn is_empty(&self) -> bool { self.__gqlift_values.is_empty() }
        }
        impl<'a> ::std::iter::IntoIterator for OperationApplications<'a> {
            type Item = &'a ExecutableApplication<'a>;
            type IntoIter = ::std::slice::Iter<'a, ExecutableApplication<'a>>;
            fn into_iter(self) -> Self::IntoIter { self.iter() }
        }
        /// A variable definition in the selected operation.
        #[derive(Clone, Copy, Debug)]
        pub struct VariableDefinition<'a> {
            name: &'a str,
            directives: OperationApplications<'a>,
        }
        impl<'a> VariableDefinition<'a> {
            /// GraphQL variable name without the dollar sign.
            #[must_use] pub fn name(self) -> &'a str { self.name }
            /// Typed annotations on this definition.
            #[must_use] pub fn directives(self) -> OperationApplications<'a> { self.directives }
        }
        /// One active field occurrence, before merging by response name.
        #[derive(Clone, Copy, Debug)]
        pub struct FieldSelection<'a>(&'a [ExecutableApplication<'a>]);
        impl<'a> FieldSelection<'a> {
            /// Custom directives in source order, excluding skip and include.
            #[must_use] pub fn directives(self) -> OperationApplications<'a> { OperationApplications::new(self.0) }
        }
        /// The selected operation and its already coerced directive arguments.
        #[derive(Clone, Copy, Debug)]
        pub struct OperationContext<'a> {
            data: &'a OperationData<'a>,
        }
        impl<'a> OperationContext<'a> {
            #[doc(hidden)]
            pub const fn new(data: &'a OperationData<'a>) -> Self { Self { data } }
            /// An anonymous query context for direct resolver tests.
            #[must_use] pub const fn empty() -> Self {
                Self::new(const { &OperationData::new(::std::option::Option::None, ::gqlift::operation::Kind::Query, ::std::vec::Vec::new()) })
            }
            #[doc(hidden)]
            pub fn __gqlift_reborrow<'short>(self) -> OperationData<'short> where 'a: 'short { self.data.__gqlift_reborrow() }
            /// All variable definitions in authored order, including unannotated ones.
            pub fn variables(self) -> impl ExactSizeIterator<Item = VariableDefinition<'a>> {
                self.data.bindings.variables().map(|(name, values)| VariableDefinition { name, directives: OperationApplications::new(values) })
            }
            /// Look up a variable by name without the dollar sign.
            #[must_use] pub fn variable(self, name: &str) -> Option<VariableDefinition<'a>> {
                self.variables().find(|var| var.name == name)
            }
            #[doc(hidden)]
            pub fn __selections(self, occurrences: ::gqlift::wiring::directives::Occurrences) -> impl ExactSizeIterator<Item = FieldSelection<'a>> {
                self.data.bindings.selections(occurrences).map(FieldSelection)
            }
            /// Selected operation name; anonymous runtime operations use `None`.
            #[must_use] pub fn name(self) -> ::std::option::Option<&'a str> { self.data.name }
            /// Query, mutation, or subscription.
            #[must_use] pub fn kind(self) -> ::gqlift::operation::Kind { self.data.kind }
            /// Coerced operation directives, without schema annotation inheritance.
            #[must_use] pub fn directives(self) -> OperationApplications<'a> { OperationApplications::new(&self.data.directives) }
        }
        #[doc(hidden)]
        #[derive(Debug)]
        pub struct OperationData<'a> {
            name: ::std::option::Option<&'a str>,
            kind: ::gqlift::operation::Kind,
            directives: ::std::vec::Vec<ExecutableApplication<'a>>,
            #[doc(hidden)]
            pub bindings: ::gqlift::wiring::directives::Bindings<'a, OperationDirective<'a>>,
        }
        impl<'a> OperationData<'a> {
            #[doc(hidden)]
            pub const fn new(name: ::std::option::Option<&'a str>, kind: ::gqlift::operation::Kind, directives: ::std::vec::Vec<ExecutableApplication<'a>>) -> Self { Self { name, kind, directives, bindings: ::gqlift::wiring::directives::Bindings::empty() } }
            #[doc(hidden)]
            pub fn context(&'a self) -> OperationContext<'a> { OperationContext::new(self) }
            #[doc(hidden)]
            pub fn __gqlift_reborrow<'short>(&'short self) -> OperationData<'short> {
                OperationData { name: self.name, kind: self.kind, directives: reborrow_operation(&self.directives), bindings: self.bindings.reborrow(reborrow_operation) }
            }
        }
        impl OperationDirective<'_> {
            #[doc(hidden)]
            pub fn __gqlift_reborrow<'a>(&'a self) -> OperationDirective<'a> { match self { #(#reborrows)* } }
        }
        #[doc(hidden)] pub fn __gqlift_decode_operation<'a>(name: &str, values: ::std::vec::Vec<::gqlift::input::Input<::gqlift::input::Value<'a>>>, scalar_cache: &mut super::__gqlift_scalar_inputs::Store<'a>) -> ::std::result::Result<OperationDirective<'a>, ::gqlift::input::InputError> {
            match name { #(#decoders)* _ => ::std::result::Result::Err(::gqlift::input::InputError::new(::gqlift::input::InputErrorKind::UnsupportedOperationDirective)) }
        }
        #[doc(hidden)]
        pub fn reborrow_operation<'a>(applications: &'a [ExecutableApplication<'_>]) -> ::std::vec::Vec<ExecutableApplication<'a>> {
            applications.iter().map(|application| ExecutableApplication {
                directive: application.directive.__gqlift_reborrow(),
                source: application.source, is_extension: false, extension: ::std::option::Option::None,
            }).collect()
        }
    })
}
