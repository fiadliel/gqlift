//! Emit endpoint constructors after validating the declarations.

use proc_macro2::TokenStream;
use quote::quote;
use serde_json::Value;

use super::{Endpoint, Method, Response, ResponseBody, Source, StreamFormat};

fn response_expression(response: &Response) -> TokenStream {
    let status = response.status;
    let constructor = match response.body {
        ResponseBody::Json => quote!(::gqlift_openapi::Response::json(#status)),
        ResponseBody::Empty => quote!(::gqlift_openapi::Response::empty(#status)),
        ResponseBody::Stream(StreamFormat::ServerSentEvents) => quote!(
            ::gqlift_openapi::Response::stream(::gqlift_openapi::StreamFormat::ServerSentEvents)
        ),
        ResponseBody::Stream(_) => unreachable!("unsupported stream format"),
    };
    let description = &response.description;
    let location = response
        .location
        .as_ref()
        .map(|template| quote!(.location(#template)));
    let headers = response.headers.iter().map(|(name, definition)| {
        let definition = json_expression(definition);
        quote!(.header(#name, #definition))
    });
    let examples = response.examples.iter().map(|(name, example)| {
        let example = json_expression(example);
        quote!(.example(#name, #example))
    });
    quote!(#constructor.description(#description) #location #(#headers)* #(#examples)*)
}

fn constructor(endpoint: &Endpoint) -> TokenStream {
    // Names were validated before generation.
    let name = syn::parse_str::<syn::Ident>(&endpoint.name).expect("validated endpoint name");
    let path = &endpoint.path;
    let responses = endpoint.responses.iter().map(response_expression);
    let on_null = endpoint.on_null.as_ref().map(|response| {
        let response = response_expression(response);
        quote!(.with_on_null(#response)?)
    });
    let vary = &endpoint.vary;
    let conditional_get = endpoint
        .conditional_get
        .then(|| quote!(let endpoint = endpoint.with_conditional_get();));
    let request_headers = if endpoint.request_headers.is_empty() {
        quote!(::gqlift::wiring::serde_json::Map::new())
    } else {
        let entries = endpoint.request_headers.iter().map(|(name, definition)| {
            let definition = json_expression(definition);
            quote!((#name.into(), #definition))
        });
        quote!(::gqlift::wiring::serde_json::Map::from_iter([#(#entries),*]))
    };
    let method = match endpoint.method {
        Method::Get => quote!(Get),
        Method::Post => quote!(Post),
        Method::Put => quote!(Put),
        Method::Patch => quote!(Patch),
        Method::Delete => quote!(Delete),
    };
    let projection = endpoint
        .projection
        .as_ref()
        .map(|key| quote!(.project(#key)?));
    let bindings = endpoint.bindings.iter().map(|binding| {
        let variable = &binding.variable;
        let name = &binding.name;
        let source = match binding.source {
            Source::Path => quote!(Path),
            Source::Header => quote!(Header),
            Source::Query => quote!(Query),
            Source::QueryJson => quote!(QueryJson),
            Source::Body => quote!(Body),
            Source::BodyRoot => {
                return quote!(::gqlift_openapi::Binding::BodyRoot { variable: #variable });
            }
        };
        quote!(::gqlift_openapi::Binding::#source { variable: #variable, name: #name })
    });
    quote! {
        /// Construct the declared endpoint, validating HTTP and scalar representations.
        /// # Errors
        /// Returns incompatible HTTP bindings or scalar representations.
        pub fn #name() -> ::std::result::Result<::gqlift_openapi::Endpoint<super::Op>, ::gqlift_openapi::Error> {
            let endpoint = ::gqlift_openapi::Endpoint::new(#path, &[#(#bindings),*])?
                #projection.with_method(::gqlift_openapi::Method::#method)?
                .with_responses(vec![#(#responses),*])?
                #on_null
                .with_request_headers(#request_headers)?
                .with_vary(&[#(#vary),*])?;
            #conditional_get
            endpoint.validate_http()?;
            Ok(endpoint)
        }
    }
}

pub(crate) fn generate(operation: &str, endpoints: &[Endpoint]) -> TokenStream {
    let constructors: Vec<_> = endpoints
        .iter()
        .filter(|endpoint| endpoint.operation == operation)
        .map(constructor)
        .collect();
    if constructors.is_empty() {
        return TokenStream::new();
    }
    quote! {
        /// HTTP endpoint constructors declared in the build configuration.
        pub mod endpoints { #(#constructors)* }
    }
}

// Build JSON directly, keeping wide objects and arrays out of recursive macro expansion.
fn json_expression(value: &Value) -> TokenStream {
    let value_type = quote!(::gqlift::wiring::serde_json::Value);
    match value {
        Value::Null => quote!(#value_type::Null),
        Value::Bool(value) => quote!(#value_type::from(#value)),
        Value::String(value) => quote!(#value_type::from(#value)),
        Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                quote!(#value_type::from(#value))
            } else if let Some(value) = value.as_u64() {
                quote!(#value_type::from(#value))
            } else {
                let value = value
                    .as_f64()
                    .expect("JSON numbers have a finite numeric representation");
                quote!(#value_type::from(#value))
            }
        }
        Value::Array(values) => {
            let values = values.iter().map(json_expression);
            quote!(#value_type::Array(::std::vec![#(#values),*]))
        }
        Value::Object(values) => {
            let entries = values.iter().map(|(key, value)| {
                let value = json_expression(value);
                quote!((#key.into(), #value))
            });
            quote!(#value_type::Object(::gqlift::wiring::serde_json::Map::from_iter([#(#entries),*])))
        }
    }
}
