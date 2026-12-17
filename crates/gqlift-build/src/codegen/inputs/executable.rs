//! Bind executable directives before argument slots consume variable values.

use std::collections::HashMap;

use apollo_compiler::{
    Node,
    ast::{Directive, VariableDefinition},
    executable::Operation,
};
use gqlift_frontend::collect::Occurrence;

use super::{
    super::{Error, Field, Ident, Schema, TokenStream, format_ident, names, quote},
    descriptors::expression,
};

#[derive(Default)]
pub(super) struct Generated {
    pub applications: Vec<TokenStream>,
    pub binding: TokenStream,
    pub counts: Vec<Ident>,
}

pub(super) fn condition(
    occurrence: &Occurrence,
    variables: &[Node<VariableDefinition>],
) -> Option<TokenStream> {
    let tests = occurrence.guard.tests.iter().map(|test| {
        let index = variables
            .iter()
            .position(|variable| variable.name.as_str() == test.variable.as_str())
            .expect("validated condition variable");
        let expected = test.expected;
        quote!(::gqlift::wiring::selection::test(&variables[#index], #expected))
    });
    tests.reduce(|left, right| quote!(#left && #right))
}

fn applications<'a>(
    schema: &Schema,
    variables: &[Node<VariableDefinition>],
    operation_name: &str,
    directives: impl Iterator<Item = &'a Node<Directive>>,
) -> Result<Vec<TokenStream>, Error> {
    let mut operation_directives = Vec::new();
    for directive in directives {
        let contract = &schema.directive_definitions[&directive.name];
        let decoder = super::super::directives::decoder_ident(&directive.name);
        let variant = names::type_ident(&directive.name);
        let expressions = contract
            .arguments
            .iter()
            .map(|argument| {
                let provided = directive
                    .arguments
                    .iter()
                    .find(|value| value.name == argument.name);
                provided.map_or(
                    Ok(quote!(::gqlift::wiring::input::Expr::Missing)),
                    |argument| expression(&argument.value, variables),
                )
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let directive_name = format!("@{}", directive.name);
        operation_directives.push(quote!(super::super::directives::ExecutableApplication {
            directive: super::super::directives::OperationDirective::#variant(::gqlift::wiring::directives::at(super::super::directives::#decoder(&[#(#expressions,)*], variables, scalar_cache), #operation_name, #directive_name)?),
            source: None, is_extension: false, extension: None,
        }));
    }
    Ok(operation_directives)
}

pub(super) fn generate(
    schema: &Schema,
    definition: &Operation,
    fields: &[Field],
    operation_name: &str,
) -> Result<Generated, Error> {
    let variables = &definition.variables;
    let names = variables.iter().map(|variable| variable.name.as_str());
    let mut binding = quote! {
        operation.bindings.names = ::gqlift::wiring::directives::VariableNames::Registered(&[#(#names,)*]);
    };
    for (index, variable) in variables.iter().enumerate() {
        if !variable.directives.is_empty() {
            let values = applications(
                schema,
                variables,
                operation_name,
                variable.directives.iter(),
            )?;
            binding.extend(
                quote!(operation.bindings.variables.push((#index, ::std::vec![#(#values,)*]));),
            );
        }
    }

    let mut counts = Vec::new();
    for field in fields.iter().filter(|field| field.needs_occurrences()) {
        let index = field.index;
        let annotated = field.has_field_directives();
        let count = field.occurrence_count_slot();
        if let Some(slot) = &count {
            counts.push(slot.clone());
            binding.extend(quote!(let mut #slot = 0usize;));
        } else if !annotated {
            continue;
        }
        // A named fragment can be reached through different guards. Only its
        // first active visit contributes an occurrence to this response key.
        let mut visits = HashMap::new();
        for (position, occurrence) in field.occurrences.iter().enumerate() {
            if let Some(span) = occurrence.field.as_ref().and_then(Node::location) {
                visits
                    .entry(span)
                    .and_modify(|last| *last = Some(position))
                    .or_insert(None);
            }
        }
        let mut flags = HashMap::new();
        for (position, occurrence) in field.occurrences.iter().enumerate() {
            let mut active = condition(occurrence, variables);
            let mut body = TokenStream::new();
            if let Some(span) = occurrence
                .field
                .as_ref()
                .and_then(Node::location)
                .filter(|span| visits[span].is_some())
            {
                let flag = flags.entry(span).or_insert_with(|| {
                    let flag = format_ident!("__gqlift_seen_{}_{}", index, occurrence.position);
                    binding.extend(quote!(let mut #flag = false;));
                    flag
                });
                active =
                    Some(active.map_or_else(|| quote!(!#flag), |test| quote!(!#flag && #test)));
                if visits[&span] != Some(position) {
                    body.extend(quote!(#flag = true;));
                }
            }
            if let Some(slot) = &count {
                body.extend(quote!(#slot += 1;));
            }
            if annotated {
                let values =
                    applications(schema, variables, operation_name, occurrence.directives())?;
                body.extend(
                    quote!(operation.bindings.fields.push((#index, ::std::vec![#(#values,)*]));),
                );
            }
            if let Some(test) = active {
                binding.extend(quote!(if #test { #body }));
            } else {
                binding.extend(body);
            }
        }
    }
    Ok(Generated {
        applications: applications(
            schema,
            variables,
            operation_name,
            definition.directives.iter(),
        )?,
        binding,
        counts,
    })
}
