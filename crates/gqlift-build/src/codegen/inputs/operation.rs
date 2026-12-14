//! Per-operation `Variables`, `Inputs`, conditional selection, and lookahead binding.

use std::collections::{BTreeMap, BTreeSet};

use apollo_compiler::{Node, ast::VariableDefinition};

use super::{
    super::{
        Error, Field, Ident, Schema, TokenStream, format_ident, names, native as native_api, quote,
        unsupported,
    },
    borrows, default, descriptor,
    descriptors::{argument_expression, expression, variable_uses},
    field_name, has_custom, native, native_value, slot, values,
};

struct VariableTokens {
    contract: TokenStream,
    native_parameter: Ident,
    lifetime: Option<TokenStream>,
    values: Vec<TokenStream>,
    definitions: Vec<TokenStream>,
}

struct ArgumentSlots {
    stored_fields: Vec<TokenStream>,
    initializers: Vec<TokenStream>,
    names: Vec<Ident>,
}

fn emit_variables(
    schema: &Schema,
    variables: &[Node<VariableDefinition>],
    condition_variables: &BTreeSet<String>,
    vars: &Ident,
) -> Result<VariableTokens, Error> {
    let mut var_fields = Vec::new();
    let mut variable_names = BTreeMap::new();
    let mut setter_names = native_api::Names::default();
    let mut has_required = false;
    let mut var_values = Vec::new();
    let mut var_definitions = Vec::new();
    for variable in variables {
        if !variable.directives.is_empty() {
            return Err(unsupported("variable_directives"));
        }
        let name = variable.name.as_str();
        // A nullable declaration with a default is legal at Boolean! directive
        // arguments, but an explicit null must still fail request binding.
        let ty = if condition_variables.contains(name) {
            quote!(::gqlift::wiring::input::Type::Scalar(
                ::gqlift::wiring::input::Scalar::Boolean
            ))
        } else {
            descriptor(schema, &variable.ty, &quote!(super::super::))?
        };
        let def = default(variable.default_value.as_ref())?;
        let ident = field_name(name)?;
        names::register(
            &mut variable_names,
            "Variables",
            ident.to_string(),
            format!("variable ${name}"),
        )?;
        let rust = native(schema, &variable.ty, true, &quote!(super::super::));
        let docs = format!("Native variable `${name}` before defaults and validation.");
        let required = native_api::required(&variable.ty, variable.default_value.is_some());
        native_api::register_setters(
            &mut setter_names,
            "Variables::builder",
            &ident,
            required,
            &format!("variable ${name}"),
        )?;
        has_required |= required;
        var_fields.push(native_api::field(&ident, &rust, required, &docs));
        var_values.push(native_value(
            schema,
            &variable.ty,
            name,
            &quote!(variables.#ident),
            required,
            &quote!(super::super::),
        ));
        var_definitions.push(
            quote!(::gqlift::wiring::input::Variable { name: #name, ty: #ty, default: #def }),
        );
    }
    let native_parameter = if variables.is_empty() {
        format_ident!("_variables")
    } else {
        format_ident!("variables")
    };
    let lifetime = variables
        .iter()
        .any(|variable| borrows(schema, &variable.ty))
        .then(|| quote!(<'a>));
    let contract = native_api::contract(
        vars,
        lifetime.as_ref(),
        &var_fields,
        has_required,
        !variables
            .iter()
            .any(|variable| has_custom(schema, &variable.ty)),
        "Native variables. The builder requires non-null variables without operation defaults. Omitted optional fields receive defaults during binding.",
    );
    Ok(VariableTokens {
        contract,
        native_parameter,
        lifetime,
        values: var_values,
        definitions: var_definitions,
    })
}

fn emit_lookahead(fields: &[Field], conditional: bool) -> TokenStream {
    let nodes = fields.iter().map(|field| {
        let owner = &field.owner;
        let name = &field.name;
        let key = &field.key;
        let children = field.children();
        quote!(::gqlift::lookahead::Node {
            info: ::gqlift::lookahead::Info { owner: #owner, name: #name, key: #key },
            children: &[#(#children,)*],
        })
    });
    let children = if conditional {
        quote!(self.selection.fields(index + 1))
    } else {
        quote!(__GQLIFT_LOOKAHEAD[index].children)
    };
    quote! {
        const __GQLIFT_LOOKAHEAD: &[::gqlift::lookahead::Node] = &[#(#nodes,)*];
        impl ::gqlift::lookahead::Source for Inputs<'_> {
            fn children(&self, index: usize) -> &[usize] { #children }
            fn info(&self, index: usize) -> ::gqlift::lookahead::Info<'_> {
                __GQLIFT_LOOKAHEAD[index].info
            }
        }
    }
}

fn emit_selection(fields: &[Field], variables: &[Node<VariableDefinition>]) -> TokenStream {
    let parents = fields
        .iter()
        .map(|field| field.parent.as_ref().map_or(0, |parent| parent.index() + 1));
    let ranks = fields
        .iter()
        .map(|field| {
            let occurrences = field.occurrences.iter().map(|occurrence| {
                let position = occurrence.position;
                let tests = occurrence.guard.tests.iter().map(|test| {
                    let index = variables
                        .iter()
                        .position(|variable| variable.name.as_str() == test.variable.as_str())
                        .expect("validated condition variable");
                    let expected = test.expected;
                    quote!(::gqlift::wiring::selection::test(&variables[#index], #expected))
                });
                let condition = tests.reduce(|left, right| quote!(#left && #right));
                condition.map_or_else(
                    || quote!(#position),
                    |condition| quote!(if #condition { #position } else { usize::MAX }),
                )
            });
            occurrences
                .reduce(|left, right| quote!(::std::cmp::min(#left, #right)))
                .unwrap_or_else(|| quote!(usize::MAX))
        })
        .collect::<Vec<_>>();
    let names = (0..fields.len())
        .map(|index| format_ident!("selection_rank_{index}"))
        .collect::<Vec<_>>();
    let assignments = names
        .iter()
        .zip(&ranks)
        .map(|(name, rank)| quote!(let #name = #rank;));
    quote!(#(#assignments)* let selection = ::gqlift::wiring::selection::Bound::new(&[#(#parents,)*], ::std::vec![#(#names,)*]);)
}

fn emit_argument_slots(
    fields: &[Field],
    variables: &[Node<VariableDefinition>],
) -> Result<ArgumentSlots, Error> {
    // Directives and selection conditions read variables before any field binds.
    // Count only field expressions, then consume uses in emitted binding order.
    let mut remaining = variable_uses(fields);
    let mut stored_fields = Vec::new();
    let mut initializers = Vec::new();
    let mut names = Vec::new();
    for field in fields
        .iter()
        .filter(|field| !field.argument_definitions.is_empty())
    {
        let slot = slot(field.index);
        let values = values(&field.owner, &field.name, &quote!(super::super::));
        stored_fields
            .push(quote!(#slot: ::std::result::Result<#values<'a>, ::gqlift::input::InputError>,));
        names.push(slot.clone());
        let mut expressions = Vec::new();
        for definition in &field.argument_definitions {
            let value = field
                .argument_values
                .iter()
                .find(|argument| argument.name == definition.name)
                .map_or(
                    Ok(quote!(::gqlift::wiring::input::Expr::Missing)),
                    |argument| argument_expression(&argument.value, variables, &mut remaining),
                )?;
            expressions.push(value);
        }
        initializers.push(quote! {
            let #slot = #values::bind(&[#(#expressions,)*], variables, scalar_cache);
        });
    }
    assert!(
        remaining.values().all(|&count| count == 0),
        "not all counted field variable references were emitted"
    );
    Ok(ArgumentSlots {
        stored_fields,
        initializers,
        names,
    })
}

#[allow(
    clippy::too_many_lines,
    reason = "Keep the prepared input contract and its binding entry points together."
)]
pub(in super::super) fn operation(
    schema: &Schema,
    definition: &apollo_compiler::executable::Operation,
    fields: &[Field],
    condition_variables: &BTreeSet<String>,
    reborrow_inputs: bool,
    operation_directives_enabled: bool,
) -> Result<(TokenStream, TokenStream), Error> {
    let variables = &definition.variables;
    let operation_name = definition
        .name
        .as_ref()
        .expect("registered operation name")
        .as_str();
    let operation_kind = match definition.operation_type {
        apollo_compiler::ast::OperationType::Query => quote!(::gqlift::operation::Kind::Query),
        apollo_compiler::ast::OperationType::Mutation => {
            quote!(::gqlift::operation::Kind::Mutation)
        }
        apollo_compiler::ast::OperationType::Subscription => {
            quote!(::gqlift::operation::Kind::Subscription)
        }
    };
    let mut operation_directives = Vec::new();
    for directive in &definition.directives {
        let contract = &schema.directive_definitions[&directive.name];
        let decoder = format_ident!("__gqlift_decode_directive_{}", names::snake_case(&directive.name));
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
    let conditional = fields.iter().any(|field| field.conditional);
    let lookahead = fields.iter().any(|field| {
        field
            .resolution
            .application()
            .is_some_and(|application| application.lookahead)
    });
    if !conditional
        && !lookahead
        && variables.is_empty()
        && definition.directives.is_empty()
        && fields
            .iter()
            .all(|field| field.argument_definitions.is_empty())
    {
        return Ok((
            if operation_directives_enabled {
                quote! {
                    /// Prepared identity and directives for this argument-free operation.
                    pub fn operation<'a>() -> super::super::OperationContext<'a> {
                        super::super::OperationContext::new(const { &super::super::directives::OperationData::new(Some(#operation_name), #operation_kind, Vec::new()) })
                    }
                }
            } else {
                TokenStream::new()
            },
            TokenStream::new(),
        ));
    }
    let vars = format_ident!("Variables");
    let inputs = format_ident!("Inputs");
    let bind = format_ident!("bind");
    let decode = format_ident!("decode");
    let prepare = format_ident!("prepare");
    let descriptors = format_ident!("VARIABLES");
    let VariableTokens {
        contract,
        native_parameter,
        lifetime,
        values: var_values,
        definitions: var_definitions,
    } = emit_variables(schema, variables, condition_variables, &vars)?;
    let lookahead_source = lookahead.then(|| emit_lookahead(fields, conditional));
    let selection_field =
        conditional.then(|| quote!(pub(super) selection: ::gqlift::wiring::selection::Bound,));
    let selection_init = conditional.then(|| quote!(selection,));
    let select = conditional.then(|| emit_selection(fields, variables));
    let ArgumentSlots {
        stored_fields,
        initializers,
        names,
    } = emit_argument_slots(fields, variables)?;
    let operation_field = operation_directives_enabled
        .then(|| quote!(operation: super::super::directives::OperationData<'a>,));
    let operation_assignment = operation_directives_enabled.then(|| quote!(operation,));
    let operation_binding = operation_directives_enabled.then(|| quote! {
        let operation_directives = ::std::vec![#(#operation_directives,)*];
        let operation = super::super::directives::OperationData::new(Some(#operation_name), #operation_kind, operation_directives);
    });
    let operation_methods = operation_directives_enabled.then(|| quote! {
        impl<'a> #inputs<'a> {
            /// Selected operation with validated and coerced directive values.
            pub fn operation(&'a self) -> super::super::OperationContext<'a> { self.operation.context() }
        }
    });
    let reborrow_impl = reborrow_inputs.then(|| {
        let operation_reborrow = operation_directives_enabled.then(|| quote!(operation: self.operation.__gqlift_reborrow(),));
        let selection_reborrow = conditional.then(|| quote!(selection: self.selection.clone(),));
        let slot_reborrows = names.iter().map(|slot| {
            quote!(#slot: self.#slot.as_ref().map(|values| values.__gqlift_reborrow()).map_err(::std::clone::Clone::clone),)
        });
        quote! {
            impl #inputs<'_> {
                #[must_use]
                fn __gqlift_reborrow<'__reborrow>(&'__reborrow self) -> #inputs<'__reborrow> {
                    #inputs {
                        #operation_reborrow
                        #selection_reborrow
                        #(#slot_reborrows)*
                        _lifetime: ::std::marker::PhantomData,
                    }
                }
            }
        }
    });
    Ok((
        quote! {
            #contract
            /// Request-owned, immutable argument buffers. Keep alive through response encoding.
            #[derive(Debug)]
            pub struct #inputs<'a> { #operation_field #selection_field #(#stored_fields)* _lifetime: ::std::marker::PhantomData<&'a ()> }
            #operation_methods
            #reborrow_impl
            #lookahead_source
            const #descriptors: &[::gqlift::wiring::input::Variable] = &[#(#var_definitions,)*];
            fn #prepare<'a>(variables: &mut [::gqlift::input::Input<::gqlift::input::Value<'a>>], scalar_cache: &mut super::super::__gqlift_scalar_inputs::Store<'a>) -> ::std::result::Result<#inputs<'a>, ::gqlift::input::InputError> {
                #operation_binding
                #select
                #(#initializers)*
                Ok(#inputs { #operation_assignment #selection_init #(#names,)* _lifetime: ::std::marker::PhantomData })
            }
            /// Coerce typed native variables, then retain this request's field arguments.
            ///
            /// # Errors
            /// Returns an input error for invalid variables. Field argument errors
            /// remain in the inputs and are reported during response completion.
            pub fn #bind<'a>(#native_parameter: #vars #lifetime) -> ::std::result::Result<#inputs<'a>, ::gqlift::input::InputError> {
                let mut scalar_cache = super::super::__gqlift_scalar_inputs::Store::default();
                let mut variables = ::gqlift::wiring::input::bind_variables_cached(#descriptors, ::std::vec![#(#var_values,)*], &mut scalar_cache)?;
                #prepare(&mut variables, &mut scalar_cache)
            }
            /// Coerce JSON variables without runtime schema or operation compilation.
            /// Keep the JSON object and inputs alive through response encoding.
            ///
            /// # Errors
            /// Returns an input error for invalid variables. Field argument errors
            /// remain in the inputs and are reported during response completion.
            pub fn #decode<'a>(variables: &'a (impl ::gqlift::input::VariableValues + ?Sized)) -> ::std::result::Result<#inputs<'a>, ::gqlift::input::InputError> {
                let mut scalar_cache = super::super::__gqlift_scalar_inputs::Store::default();
                let mut variables = ::gqlift::wiring::input::decode_variables_cached(#descriptors, variables, &mut scalar_cache)?;
                #prepare(&mut variables, &mut scalar_cache)
            }
        },
        quote!(inputs: &'a #inputs<'a>,),
    ))
}
