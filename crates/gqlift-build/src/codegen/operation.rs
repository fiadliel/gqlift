//! Emit one prepared operation without making collection or layout decisions.

use super::{
    BTreeSet, Error, ExecutableDocument, Field, Ident, Options, Output, Schema, TokenStream,
    column, columns, contracts, execution, flat, format_ident, inputs, leaf, models, mutations,
    operations, output, plan, quote, resolver_bounds, response, scalars, subscriptions, subtrees,
    types::{builtin, rust_type},
};

struct Emitter<'a, 'document> {
    schema: &'a Schema,
    operation: &'a plan::Operation<'document>,
    bounds: TokenStream,
    input_parameter: TokenStream,
    reborrow_inputs: bool,
    uses_introspection: bool,
    options: Options<'a>,
}

struct Storage {
    declaration: TokenStream,
    names: Vec<Ident>,
}

struct Work {
    helpers: TokenStream,
    function: TokenStream,
}

pub(super) fn emit(
    schema: &Schema,
    document: &ExecutableDocument,
    operation: &plan::Operation<'_>,
    options: Options<'_>,
    shared_leaf_helpers: &mut leaf::Helpers,
    shared_response_helpers: &mut response::Helpers,
) -> Result<TokenStream, Error> {
    let definition = operation.definition;
    let condition_variables =
        gqlift_frontend::collect::condition_variables(document, &definition.selection_set);
    let reborrow_inputs = matches!(operation.roots, plan::Roots::Subscription { .. })
        && ((options.operation_directives
            && super::directives::has_custom_operation_arguments(schema))
            || operation
                .fields
                .iter()
                .flat_map(|field| &field.argument_definitions)
                .any(|argument| inputs::has_custom(schema, &argument.ty)));
    let (input_contracts, input_parameter) = inputs::operation(
        schema,
        definition,
        &operation.fields,
        &condition_variables,
        reborrow_inputs,
        options.operation_directives,
    )?;
    let emitter = Emitter {
        schema,
        operation,
        bounds: resolver_bounds(&operation.fields),
        input_parameter,
        reborrow_inputs,
        options,
        uses_introspection: gqlift_frontend::uses_introspection(document, definition),
    };
    let imports = emitter.imports();
    let storage = emitter.storage();
    // Intern leaf helpers before response helpers, in document operation order.
    let work = emitter.work(&storage, shared_leaf_helpers, shared_response_helpers);
    let data = emitter.data();
    let api = emitter.api();
    let contextual = emitter
        .event()
        .is_none()
        .then_some(options.operation_directives)
        .filter(|enabled| *enabled)
        .map(|_| super::contextual::runners(&emitter.bounds, emitter.has_inputs(), false));
    let operation_contract = emitter.contract(document)?;
    let name = definition.name.as_ref().expect("validated named operation");
    let identifier = super::registry::identifier(name.as_str());
    let endpoint_constructors = crate::endpoints::generate(name.as_str(), options.endpoints);
    let Storage {
        declaration: storage,
        ..
    } = storage;
    let Work { helpers, function } = work;
    let body = quote! {
        use super::super::Schema;
        /// Typed identifier for selecting this operation on a server resolver.
        pub const OPERATION: super::super::registered::Operation =
            super::super::registered::#identifier;
        #operation_contract
        #endpoint_constructors
        #imports
        #input_contracts
        #helpers
        #storage
        #data
        #function
        #api
        #contextual
    };
    emitter.module(&body, operation_contract.is_some())
}

impl Emitter<'_, '_> {
    fn roots(&self) -> &[usize] {
        self.operation.roots.indices()
    }

    fn serial(&self) -> bool {
        self.operation.roots.serial()
    }

    fn has_inputs(&self) -> bool {
        !self.input_parameter.is_empty()
    }

    fn event(&self) -> Option<&Field> {
        self.operation
            .roots
            .event()
            .map(|index| &self.operation.fields[index])
    }

    fn imports(&self) -> TokenStream {
        let schema = self.schema;
        let fields = &self.operation.fields;
        let enum_import = fields
            .iter()
            .any(|field| {
                !builtin(field.output().name())
                    && schema.types[field.output().name()].as_enum().is_some()
            })
            .then(|| {
                quote!(
                    use super::super::enums;
                )
            });
        let scalar_import = fields
            .iter()
            .any(|field| scalars::custom(schema, field.output().name()))
            .then(|| {
                quote!(
                    use super::super::scalars;
                )
            });
        let abstract_imports = fields
            .iter()
            .filter(|field| field.output().is_abstract())
            .flat_map(|field| {
                let name = field.output().name();
                let layout = format!("Layout_{name}");
                let columns = matches!(field.output(), Output::ObjectRows(_))
                    .then(|| format!("Columns_{name}"));
                std::iter::once(layout).chain(columns)
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|name| format_ident!("{name}"))
            .collect::<Vec<_>>();
        let abstract_imports = (!abstract_imports.is_empty())
            .then(|| quote!(use super::super::{#(#abstract_imports,)*};));
        quote!(#enum_import #scalar_import #abstract_imports)
    }

    fn storage(&self) -> Storage {
        let schema = self.schema;
        let fields = &self.operation.fields;
        let model_fields = fields
            .iter()
            .filter_map(|field| {
                field
                    .composite()
                    .map(|selection| (field, selection.output()))
            })
            .collect::<Vec<_>>();
        let storage_fields = model_fields
            .iter()
            .map(|(field, output)| {
                let col = models(field.index);
                let store = output.store_type(schema, field.ownership());
                quote!(#col: #store,)
            })
            .collect::<Vec<_>>();
        let storage_defaults = model_fields.iter().map(|(field, output)| {
            let col = models(field.index);
            let store = output.store_type(schema, field.ownership());
            quote!(#col: <#store>::default(),)
        });
        let storage_names = model_fields
            .iter()
            .map(|(field, _)| models(field.index))
            .collect::<Vec<_>>();
        let storage_resets = model_fields.iter().map(|(field, output)| {
            let store = models(field.index);
            if let output::Object::Single(_) = output {
                quote!(self.#store = ::std::option::Option::None;)
            } else {
                quote!(self.#store.clear();)
            }
        });
        let filter = self.uses_introspection && self.options.introspection_visibility;
        let visibility =
            filter.then(|| quote!(visibility: ::gqlift::wiring::introspection::Visibility,));
        let initial = filter.then(|| quote!(visibility: ::std::default::Default::default(),));
        let declaration = quote! {
            /// Reusable model columns for this registered operation.
            pub struct Storage<A: Schema> {
                #(#storage_fields)*
                #visibility
                response: ::gqlift::ResponsePolicy,
                _types: ::std::marker::PhantomData<fn() -> A>,
            }
            impl<A: Schema> ::std::default::Default for Storage<A> {
                fn default() -> Self { Self { #(#storage_defaults)* #initial response: ::gqlift::ResponsePolicy::new(), _types: ::std::marker::PhantomData } }
            }
            impl<A: Schema> Storage<A> {
                /// Drop retained models and policy constraints while preserving column capacity.
                pub fn reset(&mut self) { #(#storage_resets)* self.response = ::gqlift::ResponsePolicy::new(); }
            }
        };
        Storage {
            declaration,
            names: storage_names,
        }
    }

    fn data(&self) -> TokenStream {
        let schema = self.schema;
        let fields = &self.operation.fields;
        let conditional = self.operation.conditional;
        let columns = fields
            .iter()
            .map(|field| column(field.index))
            .collect::<Vec<_>>();
        let data_fields = fields.iter().map(|field| {
            let col = column(field.index);
            let ty = field.output().column_type(schema, &quote!('a));
            if self.serial() || conditional {
                quote!(#col: ::std::option::Option<#ty>,)
            } else {
                quote!(#col: #ty,)
            }
        });
        let complete = response::completion(self.roots(), fields, &quote!(0), &quote!(completion));
        let encode = response::encoding(self.roots(), fields, &quote!(0), &quote!(output));
        let selection_field =
            conditional.then(|| quote!(selection: &'a ::gqlift::wiring::selection::Bound,));
        let selection_init = conditional.then(|| quote!(selection,));
        let take_errors = if self.serial() {
            quote!(::gqlift::wiring::output::CompletionStatus::Complete)
        } else {
            let clean = response::clean(0..fields.len(), fields);
            quote! {
                let Self { #(#columns,)* #selection_init _types: _ } = self;
                #clean
                if clean && !cfg!(debug_assertions) {
                    return ::gqlift::wiring::output::CompletionStatus::Complete;
                }
                let mut scratch = ::std::vec::Vec::new();
                let mut completion = ::gqlift::wiring::output::Completion::builder().errors(if clean {
                    &mut scratch
                } else {
                    errors
                }).on_error(on_error).build();
                let status = #complete;
                if clean {
                    debug_assert!(
                        !status.propagates_null() && scratch.is_empty(),
                        "clean columns must produce no completion failures"
                    );
                    return ::gqlift::wiring::output::CompletionStatus::Complete;
                }
                status
            }
        };
        let views = (self.serial() && !conditional).then(|| {
            quote! {
                #(let #columns = #columns.as_ref().expect("completed mutation field");)*
            }
        });
        let on_error_parameter = if self.serial() {
            quote!(_on_error)
        } else {
            quote!(on_error)
        };
        quote! {
            /// Completed column views borrowing request owners.
            pub struct Data<'a> {
                #selection_field
                #(#data_fields)*
                _types: ::std::marker::PhantomData<&'a ()>,
            }
            impl<'a> ::gqlift::execution::Completed<'a> for Data<'a> {
                fn take_errors(&mut self, errors: &mut ::std::vec::Vec<::gqlift::FieldError>, #on_error_parameter: ::gqlift::execution::ErrorBehavior) -> ::gqlift::wiring::output::CompletionStatus {
                    #take_errors
                }
                fn encode_data(&self, output: &mut ::gqlift::wiring::output::Buffer<'_>) -> ::std::result::Result<(), ::gqlift::wiring::output::Aborted> {
                    let Self { #(#columns,)* #selection_init _types: _ } = self;
                    #views
                    #encode
                }
            }
        }
    }

    fn execution<'a>(
        &'a self,
        shared_leaf_helpers: &mut leaf::Helpers,
    ) -> (columns::Execution<'a>, TokenStream, Option<flat::Tasks<'a>>) {
        let schema = self.schema;
        let fields = &self.operation.fields;
        let bounds = &self.bounds;
        match self.operation.layout {
            plan::Layout::Flat => {
                let (helpers, tasks) = flat::Tasks::generate(
                    schema,
                    fields,
                    self.has_inputs(),
                    bounds,
                    shared_leaf_helpers,
                );
                let run = tasks.execution(self.roots());
                (run, helpers, Some(tasks))
            }
            plan::Layout::Nested => {
                let runs = self
                    .roots()
                    .iter()
                    .map(|&index| execution(schema, index, fields, shared_leaf_helpers))
                    .collect::<Vec<_>>();
                let (run, helpers) = if self.serial() {
                    (columns::Execution::join(&runs), TokenStream::new())
                } else {
                    subtrees::generate(schema, &runs, self.has_inputs(), bounds)
                };
                (run, helpers, None)
            }
        }
    }

    fn prepare_visibility(&self) -> Option<TokenStream> {
        self.options.introspection_visibility.then(|| quote! {
            if let ::std::result::Result::Err(error) = super::super::__gqlift_prepare_visibility(
                api, context.request, visibility, response,
            ) {
                return ::gqlift::wiring::context_rejected(error);
            }
            let context = context.with_introspection(visibility);
        })
    }

    fn work(
        &self,
        storage: &Storage,
        shared_leaf_helpers: &mut leaf::Helpers,
        shared_response_helpers: &mut response::Helpers,
    ) -> Work {
        let schema = self.schema;
        let fields = &self.operation.fields;
        let conditional = self.operation.conditional;
        let bounds = &self.bounds;
        let input_parameter = &self.input_parameter;
        let uses_introspection = self.uses_introspection;
        let event = self.event();
        let storage_names = &storage.names;
        let work_event_parameter = event.map(|field| {
            let output = subscriptions::event_type(schema, &field.output().ty());
            quote!(event: ::gqlift::Result<#output>,)
        });
        let columns = fields
            .iter()
            .map(|field| column(field.index))
            .collect::<Vec<_>>();
        let (run, subtree_helpers, tasks) = self.execution(shared_leaf_helpers);
        let calls = &run.call;
        let pattern = run.columns.pattern();
        let response_helpers = response::helpers(schema, fields, shared_response_helpers);
        let selection_init = conditional.then(|| quote!(selection,));
        let selection_binding = conditional.then(|| quote!(let selection = &inputs.selection;));
        let assembly = (!self.serial() && fields.len() > 32)
            .then(|| response::assembly(schema, fields, &run.columns));
        let work = if self.serial() {
            mutations::execution(
                schema,
                self.roots(),
                fields,
                &columns,
                tasks.as_ref(),
                shared_leaf_helpers,
            )
        } else if assembly.is_some() {
            let callback = if conditional {
                quote!(move |columns| __gqlift_assemble(columns, on_error, selection))
            } else {
                quote!(move |columns| __gqlift_assemble(columns, on_error))
            };
            quote!(::gqlift::wiring::output::map(#calls, #callback))
        } else {
            quote!(::gqlift::wiring::output::map(#calls, move |#pattern| {
                ::gqlift::wiring::complete(Data { #(#columns,)* #selection_init _types: ::std::marker::PhantomData }, on_error)
            }))
        };
        let filter = uses_introspection && self.options.introspection_visibility;
        let visibility = filter.then(|| quote!(visibility,));
        let prepare = self.prepare_visibility();
        let unfiltered = (self.options.introspection_visibility && !uses_introspection)
            .then(|| quote!(.with_introspection(&::gqlift::wiring::introspection::ALL_VISIBLE)));
        let work = if uses_introspection {
            quote!(async move {
                if !api.allow_introspection(context.request) {
                    return ::gqlift::wiring::introspection_disabled();
                }
                #prepare
                #work.await
            })
        } else {
            work
        };
        let operation_kind = if self.event().is_some() {
            quote!(::gqlift::operation::Kind::Subscription)
        } else if self.serial() {
            quote!(::gqlift::operation::Kind::Mutation)
        } else {
            quote!(::gqlift::operation::Kind::Query)
        };
        let operation = if self.has_inputs() {
            quote!(inputs.operation())
        } else {
            quote!(operation())
        };
        let attach_operation = self
            .options
            .operation_directives
            .then(|| quote!(.with_operation(#operation)));
        let function = quote! {
            fn __gqlift_work<'a, A: #bounds>(
                api: &'a A,
                context: ::gqlift::BorrowedResolverContext<'a, A::Request, A::Loaders>,
                budget: ::std::option::Option<&'a ::gqlift::execution::ExecutionBudget>,
                #input_parameter
                #work_event_parameter
                storage: &'a mut Storage<A>,
            ) -> impl ::std::future::Future<Output = ::gqlift::Response<'a, Data<'a>>> + ::std::marker::Send + 'a {
                #selection_binding
                storage.reset();
                let Storage { #(#storage_names,)* #visibility response, _types: _ } = storage;
                let response = &*response;
                let on_error = context.options.on_error;
                let context = context.with_response(response) #attach_operation #unfiltered;
                let work = #work;
                ::gqlift::wiring::output::map(work, move |result| ::gqlift::wiring::with_response_policy(result, response, #operation_kind))
            }
        };
        Work {
            helpers: quote!(#subtree_helpers #response_helpers #assembly),
            function,
        }
    }

    fn api(&self) -> TokenStream {
        let schema = self.schema;
        let event = self.event();
        let subscription = event.is_some();
        let bounds = &self.bounds;
        let input_parameter = &self.input_parameter;
        let execute = format_ident!(
            "{}",
            if subscription {
                "execute_event"
            } else {
                "execute"
            }
        );
        let event_parameter = event.map(|field| {
            let output = rust_type(
                schema,
                &field.output().ty(),
                quote!(A),
                &quote!(super::super::),
            );
            quote!(event: ::gqlift::Result<#output>,)
        });
        let event_argument = subscription.then(|| quote!(event,));
        let prepare_event = event
            .is_some_and(|field| subscriptions::shared_models(schema, &field.output().ty()))
            .then(|| quote!(let event = event.map(__gqlift_prepare_value::<A>);));
        let input_argument = self.has_inputs().then(|| quote!(inputs,));
        let work = quote!(__gqlift_work::<A>(api, context, budget, #input_argument #event_argument storage));
        // Serial mutations admit each root separately, before its side effects.
        let work = if self.serial() {
            work
        } else {
            quote!(::gqlift::execution::optional_query(budget, #work))
        };
        quote! {
            /// Execute with caller-owned model storage and explicit request context.
            pub fn #execute<'a, A: #bounds>(
                api: &'a A,
                context: impl ::gqlift::IntoResolverContext<'a, A::Request, A::Loaders>,
                #input_parameter
                #event_parameter
                storage: &'a mut Storage<A>,
            ) -> impl ::std::future::Future<Output = ::gqlift::Response<'a, Data<'a>>> + Send + 'a
            where A::Request: 'a, A::Loaders: 'a {
                #prepare_event
                let context = context.into_resolver_context();
                let budget = context.options.budget;
                ::gqlift::wiring::drive_operation(context, move || #work)
            }
        }
    }

    fn contract(&self, document: &ExecutableDocument) -> Result<Option<TokenStream>, Error> {
        let options = self.options;
        let schema = self.schema;
        let operation = self.operation.definition;
        let name = operation.name.as_ref().expect("validated named operation");
        let fields = &self.operation.fields;
        let bounds = &self.bounds;
        let Options {
            operation_contracts,
            endpoints,
            contract_operations,
            ..
        } = options;
        (operation_contracts
            || endpoints
                .iter()
                .any(|endpoint| endpoint.operation == name.as_str())
            || contract_operations
                .iter()
                .any(|selected| selected == name.as_str()))
        .then(|| -> Result<_, Error> {
            contracts::validate_names(schema, name.as_str(), fields)?;
            Ok(contracts::generate(
                schema,
                document,
                self.operation,
                self.has_inputs(),
                bounds,
                self.options.operation_directives,
                options.authorize_field
                    || fields
                        .iter()
                        .any(|field| field.authorization.descriptor().is_some())
                    || self.uses_introspection
                    || self.options.operation_directives,
            ))
        })
        .transpose()
    }

    fn module(&self, body: &TokenStream, contracts: bool) -> Result<TokenStream, Error> {
        let schema = self.schema;
        let fields = &self.operation.fields;
        let name = self
            .operation
            .definition
            .name
            .as_ref()
            .expect("validated named operation");
        let input_parameter = &self.input_parameter;
        let uses_introspection = self.uses_introspection;
        let bounds = &self.bounds;
        match &self.operation.roots {
            plan::Roots::Subscription { source } => {
                subscriptions::generate(subscriptions::Subscription {
                    schema,
                    name: name.as_str(),
                    root: &fields[*source],
                    input_parameter,
                    reborrow_inputs: self.reborrow_inputs,
                    body,
                    uses_introspection,
                    bounds,
                    contracts,
                    operation_directives: self.options.operation_directives,
                })
            }
            plan::Roots::SingleResponse { kind, .. } => {
                operations::generate(name.as_str(), *kind, self.has_inputs(), body, bounds)
            }
        }
    }
}
