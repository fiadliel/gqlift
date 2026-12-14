//! Field metadata, resolver invocations, and shape publication.

use super::{
    super::{
        self as codegen, BTreeMap, FieldResolver, TokenStream, format_ident, inputs, quote,
        types::{OutputType, abstract_type, members},
    },
    ColumnCode, DispatchContext, FieldTable, Invocation, ResolverGroup,
};

// Include the object ID: introspection objects share a Rust model type but
// still route completion to different GraphQL object selections.
type Shapes = BTreeMap<(String, Option<usize>), usize>;

// Deduplicate `Column` variants by response topology so concrete object types
// (e.g. Item0..Item59) share one variant per wrapper shape (Object, Nullable, List).
#[derive(Default)]
struct ColumnRegistry {
    has_scalar: bool,
    composites: BTreeMap<(String, bool), proc_macro2::Ident>,
}

impl ColumnRegistry {
    fn scalar(&mut self, out: &mut Generated) -> proc_macro2::Ident {
        let variant = format_ident!("Scalar");
        if !self.has_scalar {
            self.has_scalar = true;
            out.columns
                .variants
                .push(quote!(#variant(::gqlift::wiring::output::ScalarColumn<'a>),));
            out.scalar_columns.push(quote!(Self::#variant(column)));
        }
        variant
    }

    fn composite(
        &mut self,
        response_shape: &TokenStream,
        is_abstract: bool,
        out: &mut Generated,
    ) -> proc_macro2::Ident {
        let key = (response_shape.to_string(), is_abstract);
        if let Some(variant) = self.composites.get(&key) {
            return variant.clone();
        }
        let id = self.composites.len();
        let variant = if is_abstract {
            format_ident!("Abstract_{id}")
        } else {
            format_ident!("Object_{id}")
        };
        if is_abstract {
            out.columns
                .variants
                .push(quote!(#variant(::gqlift::wiring::output::Column<'a, #response_shape>),));
            out.columns
                .is_clean
                .push(quote!(Self::#variant(column) => column.is_clean(),));
            out.columns.complete.push(quote!(
                Self::#variant(column) => column.complete(row, cx, |row, cx| object(*row, cx)),
            ));
            out.columns.write.push(quote!(
                Self::#variant(column) => column.write(row, output, |row, output| object(*row, output)),
            ));
        } else {
            out.columns.variants.push(
                quote!(#variant(usize, ::gqlift::wiring::output::Column<'a, #response_shape>),),
            );
            out.columns
                .is_clean
                .push(quote!(Self::#variant(_, column) => column.is_clean(),));
            out.columns.complete.push(quote!(
                Self::#variant(object_id, column) => {
                    let object_id = *object_id;
                    column.complete(row, cx, |row, cx| {
                        object(::gqlift::wiring::output::ObjectRow { object: object_id, index: row.0 }, cx)
                    })
                }
            ));
            out.columns.write.push(quote!(
                Self::#variant(object_id, column) => {
                    let object_id = *object_id;
                    column.write(row, output, |row, output| {
                        object(::gqlift::wiring::output::ObjectRow { object: object_id, index: row.0 }, output)
                    })
                }
            ));
        }
        self.composites.insert(key, variant.clone());
        variant
    }
}

/// Generated field columns, publication helpers, and grouped resolver invocations.
#[derive(Default)]
pub(super) struct Generated {
    pub resolver_groups: Vec<ResolverGroup>,
    pub shape_helpers: Vec<TokenStream>,
    pub columns: ColumnCode,
    pub root_shapes: Vec<(TokenStream, bool)>,
    pub scalar_columns: Vec<TokenStream>,
}

struct Field<'a> {
    owner_id: usize,
    owner: &'a str,
    name: &'a str,
    definition: &'a apollo_compiler::ast::FieldDefinition,
    ty: OutputType,
    shape: TokenStream,
    shape_id: usize,
    object: Option<usize>,
}

pub(super) fn generate(cx: &DispatchContext<'_>, table: &mut FieldTable) -> Generated {
    let mut out = Generated::default();
    let mut shapes = Shapes::new();
    let mut column_registry = ColumnRegistry::default();
    for (owner_id, owner) in cx.names.iter().enumerate() {
        if abstract_type(cx.schema, owner) || codegen::types::subscription_root(cx.schema, owner) {
            continue;
        }
        let mut select_parent = super::parents::select_parent(cx, owner_id, owner);
        if codegen::types::builtin(owner) {
            // Introspection objects share a Rust model, but each owner needs
            // its own parent tag check. Emit that check once per owner.
            let helper = format_ident!("introspection_parent_{owner_id}");
            out.shape_helpers.push(quote! {
                #[inline]
                fn #helper<'a, A: Schema>(parents: Parents<'a, A>, row: usize)
                    -> &'a ::gqlift::wiring::introspection::Object
                {
                    #select_parent
                    parent
                }
            });
            select_parent = quote!(let parent = #helper(parents, row););
        }
        let definitions = codegen::object_fields(cx.schema, owner, cx.emit_introspection)
            .into_iter()
            .chain(::std::iter::once((
                "__typename",
                cx.schema.type_field(owner, "__typename").unwrap().clone(),
            )));
        for (name, definition) in definitions {
            let ty = OutputType::from_field(cx.schema, &definition);
            let shape = codegen::types::shape(cx.schema, &ty);
            let object = cx.names.iter().position(|&name| name == ty.named());
            let next_shape = shapes.len();
            let shape_id = *shapes
                .entry((shape.to_string(), object))
                .or_insert(next_shape);
            let field = Field {
                owner_id,
                owner,
                name,
                definition: &definition,
                ty,
                shape,
                shape_id,
                object,
            };
            let new_shape = shape_id == next_shape;
            let column_variant = if new_shape {
                let variant = field.column_variant(cx, &mut column_registry, &mut out);
                field.register_shape(cx, &variant, &mut out);
                Some(variant)
            } else {
                None
            };
            field.invoke(cx, table, &select_parent, &mut out);
            if let Some(variant) = column_variant {
                field.publication(cx, &variant, &mut out);
            }
        }
    }
    out
}

impl Field<'_> {
    fn column_variant(
        &self,
        cx: &DispatchContext<'_>,
        registry: &mut ColumnRegistry,
        out: &mut Generated,
    ) -> proc_macro2::Ident {
        if self.object.is_some() {
            let response_shape = codegen::types::response_shape(cx.schema, &self.ty);
            let is_abstract = abstract_type(cx.schema, self.ty.named());
            registry.composite(&response_shape, is_abstract, out)
        } else {
            registry.scalar(out)
        }
    }

    fn register_shape(
        &self,
        cx: &DispatchContext<'_>,
        column_variant: &proc_macro2::Ident,
        out: &mut Generated,
    ) {
        let shape = &self.shape;
        out.resolver_groups.push(ResolverGroup {
            ty: shape.clone(),
            check: codegen::invocation::list_check(&self.ty),
            async_resolvers: Vec::new(),
            guarded_resolvers: Vec::new(),
            ready_resolvers: Vec::new(),
        });
        let required = self.ty.propagates_error();
        let aborted = if let Some(type_id) = self.object {
            let empty_column = quote!(::gqlift::wiring::output::Column::aborted(error, true));
            if abstract_type(cx.schema, self.ty.named()) {
                quote!(Column::#column_variant(#empty_column))
            } else {
                quote!(Column::#column_variant(#type_id, #empty_column))
            }
        } else {
            quote!(Column::#column_variant(::gqlift::wiring::output::ScalarColumn::aborted::<#shape>(error, true)))
        };
        out.root_shapes.push((aborted, required));
    }
    fn register_field(
        &self,
        cx: &DispatchContext<'_>,
        table: &mut FieldTable,
    ) -> (usize, TokenStream, TokenStream) {
        let owner_id = self.owner_id;
        let owner = self.owner;
        let name = self.name;
        let definition = self.definition;
        let DispatchContext {
            schema,
            names,
            authorize_field,
            guards,
            ..
        } = *cx;
        let object_meta = self.object.map_or(
            quote!(::std::option::Option::None),
            |id| quote!(::std::option::Option::Some(#id)),
        );
        let argument_values = (!definition.arguments.is_empty()).then(|| {
            inputs::values(
                owner,
                cx.argument_buffers.get(owner, name),
                &TokenStream::new(),
            )
        });
        let args_meta = argument_values
            .as_ref()
            .map_or_else(|| quote!(&[]), |values| quote!(#values::ARGUMENTS));
        let concrete_ids = members(schema, self.ty.named())
            .iter()
            .map(|name| {
                names
                    .iter()
                    .position(|&candidate| candidate == name)
                    .unwrap()
            })
            .collect::<Vec<_>>();
        let metadata = quote!(::gqlift::dynamic::Field { owner: #owner_id, name: #name, arguments: #args_meta, output: #object_meta, objects: &[#(#concrete_ids,)*] });
        let guard_field = authorize_field.then(|| {
            let field = guards
                .field(owner, name)
                .expect("guard descriptor for every dispatch field");
            let field = &field.ident;
            quote!(&super::#field)
        });
        let entry = table.push(metadata, argument_values.as_ref(), guard_field);
        let (bind, invocation_args) = if let Some(variant) = entry.argument_variant {
            let view = inputs::view_method(owner, name);
            let bind = quote! {
                let Arguments::#variant(values) = arguments else { unreachable!("schema argument tag") };
            };
            (bind, quote!(values.#view()))
        } else {
            (quote!(arguments.expect_none();), quote!(()))
        };
        (entry.index, bind, invocation_args)
    }

    fn invoke(
        &self,
        cx: &DispatchContext<'_>,
        table: &mut FieldTable,
        select_parent: &TokenStream,
        out: &mut Generated,
    ) {
        let resolver = FieldResolver::lower(
            self.owner,
            self.name,
            self.definition,
            cx.instrumented_resolvers,
            cx.requested_lookahead,
        );
        let (index, bind, invocation_args) = self.register_field(cx, table);
        let owner = &self.owner;
        let name = self.name;
        let group = &mut out.resolver_groups[self.shape_id];
        let async_guard = cx
            .guards
            .field(owner, name)
            .filter(|field| field.asynchronous)
            .map(|field| field.ident.clone());
        let parent_argument = if cx.operation_roots.contains(*owner) {
            codegen::invocation::Parent::Root
        } else {
            codegen::invocation::Parent::Binding
        };
        let (resolvers, body) = match resolver {
            FieldResolver::Typename => (
                &mut group.ready_resolvers,
                quote!(::std::result::Result::<_, ::gqlift::ResolverError>::Ok(::std::borrow::Cow::Borrowed(#owner))),
            ),
            FieldResolver::Introspection(resolver) => {
                let visibility = cx
                    .introspection_visibility
                    .then(|| quote!(adapter.context.introspection));
                let value = resolver.emit(
                    &invocation_args,
                    &quote!(__GQLIFT_INTROSPECTION),
                    visibility.as_ref(),
                );
                (
                    &mut group.ready_resolvers,
                    quote!(::std::result::Result::Ok(#value)),
                )
            }
            FieldResolver::Application(application) => {
                let invoke = codegen::invocation::Target {
                    operation_directives: cx.operation_directives,
                    api: quote!(adapter.resolver),
                    context: quote!(adapter.context),
                    schema: TokenStream::new(),
                    lookahead: application.lookahead.then(|| quote!(adapter.lookahead)),
                }
                .application(
                    owner,
                    name,
                    cx.groups.get(owner, name),
                    parent_argument,
                    &invocation_args,
                    application.instrumented,
                );
                (
                    if async_guard.is_some() {
                        &mut group.guarded_resolvers
                    } else {
                        &mut group.async_resolvers
                    },
                    quote!(::std::boxed::Box::pin(#invoke)),
                )
            }
        };
        resolvers.push(Invocation {
            async_guard,
            field: index,
            body: quote!(|adapter, parents, row, arguments| {
                #select_parent
                #bind
                #body
            }),
        });
    }

    fn publication(
        &self,
        cx: &DispatchContext<'_>,
        column_variant: &proc_macro2::Ident,
        out: &mut Generated,
    ) {
        let shape = &self.shape;
        let object = self.object;
        let DispatchContext { schema, names, .. } = *cx;
        let Generated { shape_helpers, .. } = out;
        let publish_shape = format_ident!("publish_shape_{}", self.shape_id);
        let publication = if let Some(type_id) = object {
            let target = format_ident!("Type_{type_id}");
            let is_abstract = abstract_type(schema, names[type_id]);
            let wrapped_column = if is_abstract {
                quote!(Column::#column_variant(column))
            } else {
                quote!(Column::#column_variant(#type_id, column))
            };
            quote! {
                let ::std::option::Option::Some(Destination::#target(models)) = destination else { unreachable!("schema destination tag") };
                let column = ::gqlift::wiring::output::publish_rows::<#shape>(results, &mut *models).into_response();
                let parents: Parents<'a, A> = Parents::#target(models);
                ::gqlift::dynamic::Publication { column: #wrapped_column, parents: ::std::option::Option::Some(parents) }
            }
        } else {
            quote! {
                assert!(destination.is_none());
                let column = ::gqlift::wiring::output::publish_rows::<#shape>(results, &mut ()).into_scalar_response();
                ::gqlift::dynamic::Publication { column: Column::#column_variant(column), parents: ::std::option::Option::None }
            }
        };
        shape_helpers.push(quote! {
            fn #publish_shape<'a, A: Schema>(
                results: ::gqlift::wiring::output::Rows<<#shape as ::gqlift::wiring::output::Shape<'a>>::Input>,
                destination: ::std::option::Option<Destination<'a, A>>,
            ) -> ::gqlift::dynamic::Publication<Column<'a>, Parents<'a, A>> {
                #publication
            }
        });
    }
}
