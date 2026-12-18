//! Assembly of schema metadata and dynamic dispatch contracts.

use super::{
    super::{self as codegen, TokenStream, format_ident, quote, types::abstract_type},
    ColumnCode, DispatchContext, DispatchParts, FieldTable, entrypoints, fields, parents,
    subscriptions,
};

pub(super) fn generate(cx: &DispatchContext<'_>, parts: &DispatchParts) -> TokenStream {
    let DispatchContext {
        schema,
        root,
        names,
        emit_introspection,
        subscription_root,
        ..
    } = *cx;
    let metadata = &parts.field_table.metadata;
    let operation_directives = cx.operation_directives;
    let root_id = names.iter().position(|&name| name == root).unwrap();
    let mutation = schema.schema_definition.mutation.as_ref().map(|root| {
        names
            .iter()
            .position(|&name| name == root.as_str())
            .unwrap()
    });
    let mutation = mutation.map_or(
        quote!(::std::option::Option::None),
        |id| quote!(::std::option::Option::Some(#id)),
    );
    let subscription = subscription_root.map_or(quote!(None), |(_, id)| quote!(Some(#id)));
    let sdl = schema.to_string();
    let input_objects = codegen::input_objects::definitions(schema).map(|definition| {
        let name = codegen::input_objects::descriptor_name(&definition.name);
        quote!(inputs::#name())
    });
    let enum_definitions = codegen::enums::definitions(schema).map(codegen::enums::descriptor);
    let abstract_imports = names
        .iter()
        .filter(|name| abstract_type(schema, name))
        .flat_map(|name| {
            [
                format_ident!("Columns_{name}"),
                format_ident!("Layout_{name}"),
            ]
        });
    let introspection_import = emit_introspection.then(|| quote!(__GQLIFT_INTROSPECTION,));
    let routes = routes(cx, parts);
    let storage = storage(&parts.parents, cx.introspection_visibility);
    let inputs = inputs(&parts.field_table, cx.operation_context);
    let dispatch = dispatch(cx, parts);
    let entrypoints = entrypoints::generate(cx);
    let stream = stream(&parts.subscriptions, cx.operation_context);
    let subscription_helpers = &parts.subscriptions.helpers;
    quote! {
        /// Runtime operations using validated plans.
        /// Use [`stream`](dynamic::stream) for subscription events.
        /// Call [`run`](dynamic::run) for an owned encoded response, or
        /// [`run_into`](dynamic::run_into) to reuse an output buffer.
        ///
        /// Prepare a plan against [`METADATA`](dynamic::METADATA), bind its variables with
        /// [`decode`](dynamic::decode), and call [`execute`](dynamic::execute) with reusable
        /// [`Storage`](dynamic::Storage). Keep the plan, variables, inputs, API, context,
        /// and storage alive through response encoding.
        pub mod dynamic {
            use super::{
                Schema, Models, AllResolvers, inputs, objects, enums, scalars, __gqlift_scalar_inputs,
                #introspection_import
                #(#abstract_imports,)*
            };

            /// Generated data used by the interpreter to validate runtime queries.
            pub static METADATA: ::gqlift::dynamic::Metadata = ::gqlift::dynamic::Metadata {
                sdl: #sdl, operation_directives: #operation_directives, introspection: #emit_introspection, objects: &[#(#names,)*], query: #root_id, mutation: #mutation, subscription: #subscription, enums: &[#(#enum_definitions,)*], scalars: __gqlift_scalar_inputs::DESCRIPTORS, input_objects: &[#(#input_objects,)*], fields: &[#(#metadata,)*],
            };
            #routes
            #storage
            #inputs
            #dispatch
            #entrypoints
            #(#subscription_helpers)*
            #stream
        }
    }
}

fn routes(cx: &DispatchContext<'_>, parts: &DispatchParts) -> TokenStream {
    // Box typed payloads so an unrelated large input cannot inflate every selection.
    let argument_variants = parts.field_table.arguments.values().map(|group| {
        let variant = &group.variant;
        let values = &group.values;
        quote!(#variant(::std::boxed::Box<#values<'a>>),)
    });
    let reborrow_arguments = cx.has_custom_arguments.then(|| {
        let argument_reborrows = parts.field_table.arguments.values().map(|group| {
            let variant = &group.variant;
            quote!(Self::#variant(values) => Arguments::#variant(::std::boxed::Box::new(values.__gqlift_reborrow())),)
        });
        quote! {
            impl Arguments<'_> {
                #[must_use]
                fn __gqlift_reborrow<'__reborrow>(&'__reborrow self) -> Arguments<'__reborrow> {
                    match self {
                        Self::None => Arguments::None,
                        #(#argument_reborrows)*
                        Self::Marker(_) => Arguments::Marker(::std::marker::PhantomData),
                    }
                }
            }
        }
    });
    let shape_helpers = parts
        .fields
        .shape_helpers
        .iter()
        .chain(&parts.resolvers.shape_helpers);
    let route_variants = &parts.resolvers.route_variants;
    let field_routes = &parts.resolvers.field_routes;
    let all_columns = |pick: fn(&ColumnCode) -> &[TokenStream]| {
        pick(&parts.fields.columns)
            .iter()
            .chain(pick(&parts.subscriptions.columns))
    };
    let columns = all_columns(|c| &c.variants);
    let scalar_columns = &parts.fields.scalar_columns;
    let scalar_is_clean =
        (!scalar_columns.is_empty()).then(|| quote!(#(#scalar_columns)|* => column.is_clean(),));
    let scalar_complete = (!scalar_columns.is_empty())
        .then(|| quote!(#(#scalar_columns)|* => column.complete(row, cx),));
    let scalar_write = (!scalar_columns.is_empty())
        .then(|| quote!(#(#scalar_columns)|* => column.write(row, output),));
    let is_clean = all_columns(|c| &c.is_clean);
    let complete = all_columns(|c| &c.complete);
    let write = all_columns(|c| &c.write);
    let destinations = &parts.parents.destinations;
    let parents = &parts.parents.parents;
    let parent_debug = &parts.parents.parent_debug;
    let parent_rows = &parts.parents.parent_rows;
    let parent_projections = &parts.parents.parent_projections;
    quote! {
        enum FieldRoute { #(#route_variants)* }
        fn field_route(field: usize) -> FieldRoute {
            match field { #(#field_routes)* _ => unreachable!("schema field") }
        }
        #(#shape_helpers)*
        enum Parents<'a, A: Schema> { Root, #(#parents)* Marker(::std::marker::PhantomData<fn() -> (&'a (), A)>), }
        impl<A: Schema> ::std::fmt::Debug for Parents<'_, A> {
            fn fmt(&self, formatter: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                // Select the label before borrowing the formatter so the wide
                // match does not need a mutable formatter reborrow in every arm.
                let name = match self { Self::Root => "Root", #(#parent_debug)* Self::Marker(_) => "Marker", };
                formatter.write_str(name)
            }
        }
        impl<'a, A: Schema> Parents<'a, A> {
            fn for_owner(self, owner: usize) -> (Self, usize) {
                // Concrete parents only need their row count and owner checked;
                // abstract stores project through one helper per parent type.
                let (count, actual_owner) = match self { #(#parent_rows)* _ => unreachable!("schema parent tag") };
                if owner != actual_owner { unreachable!("schema parent tag"); }
                (self, count)
            }
            #(#parent_projections)*
        }
        // Every payload is borrowed; manual implementations avoid A: Copy/Clone
        // bounds from derives and a schema-wide match just to copy references.
        impl<A: Schema> Copy for Parents<'_, A> {}
        impl<A: Schema> Clone for Parents<'_, A> {
            fn clone(&self) -> Self { *self }
        }
        enum Destination<'a, A: Schema> { Branch(&'a mut Branch<A>), #(#destinations)* Marker(::std::marker::PhantomData<fn() -> (&'a (), A)>), }
        enum Arguments<'a> { None, #(#argument_variants)* Marker(::std::marker::PhantomData<&'a ()>), }
        impl Arguments<'_> {
            #[inline]
            fn expect_none(&self) {
                let Self::None = self else { unreachable!("schema argument tag") };
            }
        }
        #reborrow_arguments
        enum Column<'a> { #(#columns)* Marker(::std::marker::PhantomData<&'a ()>), }
        impl<'a> ::gqlift::dynamic::Column<'a> for Column<'a> {
            fn is_clean(&self) -> bool {
                match self { #(#is_clean)* #scalar_is_clean Self::Marker(_) => unreachable!() }
            }
            fn complete(&mut self, row: usize, cx: &mut ::gqlift::wiring::output::Completion<'_>, mut object: impl FnMut(::gqlift::wiring::output::ObjectRow, &mut ::gqlift::wiring::output::Completion<'_>) -> ::gqlift::wiring::output::CompletionStatus) -> ::gqlift::wiring::output::CompletionStatus {
                match self { #(#complete)* #scalar_complete Self::Marker(_) => unreachable!() }
            }
            fn write(&self, row: usize, output: &mut ::gqlift::wiring::output::Buffer<'_>, mut object: impl FnMut(::gqlift::wiring::output::ObjectRow, &mut ::gqlift::wiring::output::Buffer<'_>) -> ::std::result::Result<(), ::gqlift::wiring::output::Aborted>) -> ::std::result::Result<(), ::gqlift::wiring::output::Aborted> {
                match self { #(#write)* #scalar_write Self::Marker(_) => unreachable!() }
            }
        }
    }
}

fn storage(parents: &parents::Generated, filter: bool) -> TokenStream {
    let visibility =
        filter.then(|| quote!(visibility: ::gqlift::wiring::introspection::Visibility,));
    let initial = filter.then(|| quote!(visibility: ::std::default::Default::default(),));
    let mask_type = filter.then(|| quote!(, &'a mut ::gqlift::wiring::introspection::Visibility));
    let mask = filter.then(|| quote!(, &mut self.visibility));
    let parents::Generated {
        model_columns,
        model_initializers,
        model_outputs,
        model_clear,
        model_destinations,
        ..
    } = parents;
    quote! {
        enum ModelColumn<A: Schema> {
            Empty,
            #(#model_columns)*
            // Keep A used even when the schema generates no model variants.
            Marker(::std::marker::PhantomData<fn() -> A>),
        }
        impl<A: Schema> ModelColumn<A> {
            fn new(output: ::std::option::Option<usize>) -> Self {
                match output {
                    #(#model_initializers)*
                    ::std::option::Option::None => Self::Empty,
                    _ => unreachable!("schema object type"),
                }
            }
            fn output(&self) -> ::std::option::Option<usize> {
                match self {
                    #(#model_outputs)*
                    Self::Empty => ::std::option::Option::None,
                    Self::Marker(_) => unreachable!("schema model column marker"),
                }
            }
            fn clear(&mut self) {
                match self {
                    #(#model_clear)*
                    Self::Empty => (),
                    Self::Marker(_) => unreachable!("schema model column marker"),
                }
            }
            fn destination(&mut self) -> ::std::option::Option<Destination<'_, A>> {
                match self {
                    #(#model_destinations)*
                    Self::Empty => ::std::option::Option::None,
                    Self::Marker(_) => unreachable!("schema model column marker"),
                }
            }
        }
        struct Branch<A: Schema> {
            column: ModelColumn<A>,
            children: ::std::vec::Vec<Self>,
        }
        impl<A: Schema> Branch<A> {
            fn new() -> Self {
                Self { column: ModelColumn::Empty, children: ::std::vec::Vec::new() }
            }
            fn clear(&mut self) {
                self.column.clear();
                for child in &mut self.children { child.clear(); }
            }
        }
        /// Reusable concrete model columns for flat plans and shared subtrees.
        pub struct Storage<A: Schema> {
            columns: ::std::vec::Vec<ModelColumn<A>>,
            branches: ::std::vec::Vec<Branch<A>>,
            response: ::gqlift::ResponsePolicy,
            #visibility
        }
        impl<A: Schema> ::std::default::Default for Storage<A> {
            fn default() -> Self { Self { columns: ::std::vec::Vec::new(), branches: ::std::vec::Vec::new(), #initial response: ::gqlift::ResponsePolicy::new() } }
        }
        impl<A: Schema> Storage<A> {
            /// Release retained models and policy constraints while preserving column capacity.
            pub fn reset(&mut self) {
                for column in &mut self.columns { column.clear(); }
                for branch in &mut self.branches { branch.clear(); }
                self.response = ::gqlift::ResponsePolicy::new();
            }
            // Direct execution resets on first poll. The subscription runner
            // starts empty and resets after each event, including cancellation.
            fn destinations<'a>(&'a mut self, plan: &::gqlift::dynamic::Plan, selected: &::gqlift::dynamic::Selected<'_>) -> (::std::vec::Vec<::std::option::Option<Destination<'a, A>>>, &'a ::gqlift::ResponsePolicy #mask_type) {
                self.branches.resize_with(selected.branch_count(), Branch::new);
                let mut branches = self.branches.iter_mut();
                // Stable plan slots retain capacity even when directives change
                // execution order or exclude a selection on the next request.
                self.columns.resize_with(plan.execution_selections().len(), || ModelColumn::Empty);
                let response = &self.response;
                let mut destinations: ::std::vec::Vec<::std::option::Option<Destination<'a, A>>> =
                    ::std::iter::repeat_with(|| ::std::option::Option::None)
                        .take(selected.execution_fields().len()).collect();
                for (index, column) in self.columns.iter_mut().enumerate() {
                    if let ::std::option::Option::Some(slot) = selected.execution_slot(index) {
                        if selected.branching(index) {
                            destinations[slot] = ::std::option::Option::Some(Destination::Branch(branches.next().expect("active branch slot")));
                        } else {
                            let output = plan.schema().fields[plan.execution_selections()[index].field].output;
                            if column.output() != output { *column = ModelColumn::new(output); }
                            destinations[slot] = column.destination();
                        }
                    }
                }
                (destinations, response #mask)
            }
        }
    }
}

fn field_pattern(fields: &[usize]) -> TokenStream {
    let patterns = fields.chunk_by(|a, b| *b == *a + 1).map(|group| {
        let first = group[0];
        let last = group[group.len() - 1];
        if first == last {
            quote!(#first)
        } else {
            quote!(#first..=#last)
        }
    });
    quote!(#(#patterns)|*)
}

fn inputs(table: &FieldTable, operation_directives: bool) -> TokenStream {
    let bindings = table.arguments.values().map(|group| {
        let pattern = field_pattern(&group.fields);
        let variant = &group.variant;
        let values = &group.values;
        quote!(#pattern => Arguments::#variant(::std::boxed::Box::new(#values::decode(values, scalar_cache)?)),)
    });
    let no_argument_binding = (!table.no_arguments.is_empty()).then(|| {
        let pattern = field_pattern(&table.no_arguments);
        quote!(#pattern => Arguments::None,)
    });
    let decoded_arguments = quote!(match selection.field { #(#bindings)* #no_argument_binding _ => unreachable!("schema field") });
    let (binding_method, decoded_arguments) = if table.arguments.is_empty() {
        (quote!(map), decoded_arguments)
    } else {
        (
            quote!(and_then),
            quote!(::std::result::Result::Ok(#decoded_arguments)),
        )
    };
    let operation_field =
        operation_directives.then(|| quote!(operation: super::directives::OperationData<'a>,));
    let operation_assignment = operation_directives.then(|| quote!(operation,));
    let operation_methods = operation_directives.then(|| quote! {
        impl<'a> Inputs<'a> {
            /// Selected operation with validated and coerced directive values.
            pub fn operation(&'a self) -> super::OperationContext<'a> { self.operation.context() }
        }
    });
    let operation_binding = operation_directives.then(|| quote! {
            let mut decode_directives = |directives: &'a [::gqlift::dynamic::OperationDirective]| directives.iter().map(|directive| {
                let values = directive.arguments.iter().map(|expression| expression.evaluate(&variables)).collect();
                let name = ::std::format!("@{}", directive.name);
                let value = super::directives::__gqlift_decode_operation(&directive.name, values, &mut scalar_cache).map_err(|error| error
                    .under(::gqlift::PathSegment::OwnedField(name))
                    .under(::gqlift::PathSegment::OwnedField(plan.operation_name().unwrap_or("<anonymous>").to_owned())))?;
                Ok(super::directives::ExecutableApplication { directive: value, source: None, is_extension: false, extension: None })
            }).collect::<Result<::std::vec::Vec<_>, ::gqlift::input::InputError>>();
            let mut operation = super::directives::OperationData::new(plan.operation_name(), plan.kind(), decode_directives(plan.operation_directives())?);
            operation.bindings.names = ::gqlift::wiring::directives::VariableNames::Dynamic(plan.variable_definitions());
            for (index, directives) in plan.variable_directives() {
                operation.bindings.variables.push((*index, decode_directives(directives)?));
            }
            for (index, directives) in selected.field_directives() {
                operation.bindings.fields.push((index, decode_directives(directives)?));
            }
    });
    quote! {
        /// Bound, request-owned typed arguments for one validated runtime plan.
        /// Private fields and `decode` enforce identity with this module's `METADATA`.
        pub struct Inputs<'a> {
            #operation_field
            plan: &'a ::gqlift::dynamic::Plan,
            selected: ::gqlift::dynamic::Selected<'a>,
            arguments: ::std::vec::Vec<::std::result::Result<Arguments<'a>, ::gqlift::input::InputError>>,
        }
        #operation_methods
        /// Bind runtime variables and arguments through the common coercion kernel.
        ///
        /// # Errors
        /// Returns variable coercion failures before resolver execution.
        ///
        /// # Panics
        /// Panics if generated argument dispatch is inconsistent with its schema metadata.
        pub fn decode<'a>(plan: &'a ::gqlift::dynamic::Plan, variables: &'a (impl ::gqlift::input::VariableValues + ?Sized)) -> ::std::result::Result<Inputs<'a>, ::gqlift::input::InputError> {
            if !::std::ptr::eq(plan.schema(), &raw const METADATA) {
                return ::std::result::Result::Err(::gqlift::input::InputError::new(::gqlift::input::InputErrorKind::SchemaMismatch));
            }
            let mut scalar_cache = __gqlift_scalar_inputs::Store::default();
            let variables = plan.decode_variables_cached(variables, &mut scalar_cache)?;
            let selected = plan.select_for_dispatch(&variables);
            #operation_binding
            let arguments = plan.execution_selections().iter().enumerate().map(|(index, selection)| {
                plan.arguments_cached(index, &variables, &mut scalar_cache).#binding_method(|values| {
                    let scalar_cache = &scalar_cache;
                    #decoded_arguments
                })
            }).collect();
            ::std::result::Result::Ok(Inputs { #operation_assignment plan, selected, arguments })
        }
    }
}

fn root_policy(fields: &fields::Generated) -> (Vec<TokenStream>, TokenStream) {
    let fields::Generated {
        resolver_groups,
        root_shapes,
        ..
    } = fields;
    let mut aborted = Vec::new();
    let mut required = Vec::new();
    for (id, (group, (value, nonnull))) in resolver_groups.iter().zip(root_shapes).enumerate() {
        let mut routes = Vec::new();
        if !group.async_resolvers.is_empty() {
            let variant = format_ident!("Async_{id}");
            routes.push(quote!(FieldRoute::#variant(_)));
        }
        if !group.guarded_resolvers.is_empty() {
            let variant = format_ident!("Guarded_{id}");
            routes.push(quote!(FieldRoute::#variant(_)));
        }
        if !group.ready_resolvers.is_empty() {
            let variant = format_ident!("Ready_{id}");
            routes.push(quote!(FieldRoute::#variant(_)));
        }
        aborted.push(quote!(#(#routes)|* => #value,));
        if *nonnull {
            required.extend(routes);
        }
    }
    let required = if required.is_empty() {
        quote!(false)
    } else {
        quote!(matches!(field_route(field), #(#required)|*))
    };
    (aborted, required)
}

fn dispatch(cx: &DispatchContext<'_>, parts: &DispatchParts) -> TokenStream {
    let DispatchContext {
        authorize_field,
        requested_lookahead,
        ..
    } = *cx;
    let guard_fields = &parts.field_table.guard_fields;
    let resolutions = &parts.resolvers.resolutions;
    let authorize = if authorize_field {
        quote!(::std::option::Option::Some((
            __gqlift_authorize::<A>,
            field_index
        )))
    } else {
        quote!(::std::option::Option::None)
    };
    let authorization = authorize_field.then(|| quote! {
        fn __gqlift_authorize<A: Schema>(adapter: Api<'_, A>, field_index: usize) -> ::gqlift::Result<()> {
            const FIELDS: &[&super::FieldInfo] = &[#(#guard_fields,)*];
            adapter.resolver.authorize_field(adapter.context.request, FIELDS[field_index], adapter.context.response)
        }
    });
    let has_lookahead = !requested_lookahead.is_empty();
    let lookahead_field =
        has_lookahead.then(|| quote!(lookahead: ::gqlift::lookahead::Lookahead<'a>,));
    let set_lookahead = has_lookahead
        .then(|| quote!(adapter.lookahead = ::gqlift::lookahead::Lookahead::new(selected, index);));
    let set_field = cx
        .operation_context
        .then(|| quote!(adapter.context.operation.occurrences = selected.occurrences(index);));
    let lookahead_context = (has_lookahead || cx.operation_context).then(|| quote! {
        fn selection_context<'a>(mut adapter: Self::Context<'a>, selected: &'a ::gqlift::dynamic::Selected<'a>, index: usize) -> Self::Context<'a> where Self: 'a {
            #set_lookahead
            #set_field
            adapter
        }
    });
    let (aborted, required) = root_policy(&parts.fields);
    quote! {
        struct Api<'a, A: Schema> { resolver: &'a A, context: super::__GqliftExecutionContext<'a, A>, budget: ::std::option::Option<&'a ::gqlift::execution::ExecutionBudget>, #lookahead_field }
        #authorization
        impl<A: Schema> Copy for Api<'_, A> {}
        impl<A: Schema> Clone for Api<'_, A> { fn clone(&self) -> Self { *self } }
        struct DynamicSchema<A: Schema>(::std::marker::PhantomData<fn() -> A>);
        impl<A: AllResolvers> ::gqlift::dynamic::Dispatch for DynamicSchema<A> {
            #lookahead_context
            fn on_error(adapter: Self::Context<'_>) -> ::gqlift::execution::ErrorBehavior { adapter.context.on_error }
            fn budget<'a>(adapter: Self::Context<'a>) -> ::std::option::Option<&'a ::gqlift::execution::ExecutionBudget> where Self: 'a { adapter.budget }
            fn aborted_root<'a>(field: usize, error: ::std::option::Option<::gqlift::ResolverError>) -> Self::Column<'a> where Self: 'a {
                match field_route(field) { #(#aborted)* }
            }
            fn root_required(field: usize) -> bool { #required }
            type Context<'a> = Api<'a, A> where Self: 'a;
            type Parents<'a> = Parents<'a, A> where Self: 'a;
            type Destination<'a> = Destination<'a, A> where Self: 'a;
            type Arguments<'a> = Arguments<'a> where Self: 'a;
            type Column<'a> = Column<'a> where Self: 'a;
            fn root<'a>() -> Self::Parents<'a> where Self: 'a { Parents::Root }
            fn has_rows<'a>(parents: &Self::Parents<'a>, owner: usize) -> bool where Self: 'a {
                parents.for_owner(owner).1 != 0
            }
            fn split_branch<'a>(destination: &mut ::std::option::Option<Self::Destination<'a>>, output: ::std::option::Option<usize>, count: usize) -> ::std::vec::Vec<::std::option::Option<Self::Destination<'a>>> where Self: 'a {
                let ::std::option::Option::Some(Destination::Branch(branch)) = destination.take() else { unreachable!("branch destination") };
                if branch.column.output() != output { branch.column = ModelColumn::new(output); }
                *destination = branch.column.destination();
                branch.children.resize_with(count, Branch::new);
                branch.children.iter_mut().map(|child| ::std::option::Option::Some(Destination::Branch(child))).collect()
            }
            fn resolve<'a>(adapter: Self::Context<'a>, field_index: usize, parents: Self::Parents<'a>, arguments: &'a ::std::result::Result<Self::Arguments<'a>, ::gqlift::input::InputError>, destination: ::std::option::Option<Self::Destination<'a>>) -> ::gqlift::dynamic::Resolve<'a, ::gqlift::dynamic::Publication<Self::Column<'a>, Self::Parents<'a>>> where Self: 'a {
                let (parents, count) = parents.for_owner(METADATA.fields[field_index].owner);
                let batch = ::gqlift::dynamic::RowBatch {
                    context: adapter,
                    root: matches!(parents, Parents::Root),
                    parents,
                    count,
                    arguments,
                    destination,
                    budget: adapter.budget,
                    authorize: #authorize,
                };
                match field_route(field_index) { #(#resolutions)* }
            }
        }
    }
}

fn stream(subscriptions: &subscriptions::Generated, operation_directives: bool) -> TokenStream {
    let subscription_dispatch = &subscriptions.dispatch;
    let subscription_dispatch = if subscription_dispatch.is_empty() {
        quote!(Err(::gqlift::subscription::Error::NotSubscription))
    } else {
        quote! {
            match plan.execution_selections()[plan.roots()[0]].field {
                #(#subscription_dispatch)*
                _ => Err(::gqlift::subscription::Error::NotSubscription),
            }
        }
    };
    let subscription_binding = quote! {
            if plan.kind() != ::gqlift::operation::Kind::Subscription { return Err(::gqlift::subscription::Error::NotSubscription); }
            let inputs = decode(plan, variables)?;
    };
    let default_stream = codegen::subscriptions::default_stream(&quote!(AllResolvers), true);
    let stream_body = if operation_directives {
        quote!(stream_with_context(api, plan, variables, options, move |_| resources(), send).await)
    } else {
        quote!(#subscription_binding #subscription_dispatch)
    };
    let contextual_stream = operation_directives.then(|| quote! {
        /// Bind a subscription and pass typed operation directives to each resource factory call.
        ///
        /// # Errors
        /// Returns input, policy, setup, source, resource, timeout, or encoding failures.
        pub async fn stream_with_context<A, F, Fut, S, SendFut>(api: &A, plan: &::gqlift::dynamic::Plan, variables: &(impl ::gqlift::input::VariableValues + ?Sized), options: ::gqlift::subscription::Options, mut resources: F, mut send: S) -> Result<(), ::gqlift::subscription::Error>
        where A: AllResolvers, <A as Schema>::Request: Send, <A as Schema>::Loaders: Send,
            F: for<'input> FnMut(super::OperationContext<'input>) -> Fut + Send,
            Fut: Future<Output = ::gqlift::Result<(<A as Schema>::Request, <A as Schema>::Loaders)>> + Send,
            S: FnMut(::gqlift::subscription::EncodedResponse) -> SendFut + Send,
            SendFut: Future<Output = ::std::ops::ControlFlow<()>> + Send {
            #subscription_binding
            let operation = inputs.operation();
            let mut resources = || resources(operation);
            #subscription_dispatch
        }    });
    quote! {
        #default_stream
        /// Bind a runtime subscription and dispatch its source with backpressure.
        ///
        /// # Errors
        /// Returns input, policy, setup, source, resource, timeout, or encoding failures.
        pub fn stream_with_options<A, F, Fut, S, SendFut>(api: &A, plan: &::gqlift::dynamic::Plan, variables: &(impl ::gqlift::input::VariableValues + ?Sized), options: ::gqlift::subscription::Options, mut resources: F, mut send: S) -> impl Future<Output = Result<(), ::gqlift::subscription::Error>> + Send
        where A: AllResolvers, <A as Schema>::Request: Send, <A as Schema>::Loaders: Send,
            F: FnMut() -> Fut + Send,
            Fut: Future<Output = ::gqlift::Result<(<A as Schema>::Request, <A as Schema>::Loaders)>> + Send,
            S: FnMut(::gqlift::subscription::EncodedResponse) -> SendFut + Send,
            SendFut: Future<Output = ::std::ops::ControlFlow<()>> + Send {
          async move {
            #stream_body
          }
        }
        #contextual_stream
    }
}
