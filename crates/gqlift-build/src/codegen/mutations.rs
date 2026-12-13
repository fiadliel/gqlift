//! Serial root execution with completion before the next side effect.

use super::{Field, Ident, Schema, TokenStream, column, format_ident, models, quote, response};

#[allow(
    clippy::too_many_lines,
    reason = "Each root contributes admission, execution, and fallback completion."
)]
pub(super) fn execution(
    schema: &Schema,
    roots: &[usize],
    fields: &[Field],
    columns: &[Ident],
    tasks: Option<&super::flat::Tasks<'_>>,
    shared: &super::leaf::Helpers,
) -> TokenStream {
    if roots.is_empty() {
        return quote!(async move {
            ::gqlift::wiring::completed(
                Data {
                    _types: ::std::marker::PhantomData,
                },
                ::std::vec::Vec::new(),
                ::gqlift::wiring::output::CompletionStatus::Complete,
            )
        });
    }
    let conditional = fields.first().is_some_and(|field| field.conditional);
    let selection_init = conditional.then(|| quote!(selection,));
    let slots = conditional.then(|| {
        let stores = fields
            .iter()
            .filter(|field| field.composite().is_some())
            .map(|field| {
                let store = models(field.index);
                let slot = format_ident!("pending_models_{}", field.index);
                quote!(let mut #slot = ::std::option::Option::Some(#store);)
            });
        quote!(#(#stores)*)
    });
    let steps = roots
        .iter()
        .map(|&root| {
            let run = match tasks {
                Some(tasks) => tasks.execution(&[root]),
                None => super::execution(schema, root, fields, shared),
            };
            let selected_indices = run
                .columns
                .fields()
                .map(|field| field.index)
                .collect::<Vec<_>>();
            let selected = selected_indices
                .iter()
                .copied()
                .map(column)
                .collect::<Vec<_>>();
            let pattern = run.columns.pattern();
            let clean = response::clean(selected_indices.iter().copied(), fields);
            let complete = response::completion(&[root], fields, &quote!(0), &quote!(completion));
            let fallback = |error: TokenStream| {
                let definitions = selected_indices.iter().map(|&index| {
                    let col = column(index);
                    let field = &fields[index];
                    let is_root = index == root;
                    let error = if is_root { error.clone() } else { quote!(::std::option::Option::None) };
                    let value = match field.output() {
                        super::Output::ScalarCell(_) => { let shape = field.shape(schema); quote!(::gqlift::wiring::output::ScalarCell::aborted::<#shape>(#error)) },
                        super::Output::ScalarRows(_) => { let shape = field.shape(schema); quote!(::gqlift::wiring::output::ScalarColumn::aborted::<#shape>(#error, #is_root)) },
                        _ => quote!(::gqlift::wiring::output::Column::aborted(#error, #is_root)),
                    };
                    let value = if conditional { quote!(::std::option::Option::Some(#value)) } else { value };
                    quote!(let #col = #value;)
                }).collect::<Vec<_>>();
                quote!({ #(#definitions)* #pattern })
            };
            let interrupted = fallback(quote!(::std::option::Option::Some(error)));
            let unstarted = fallback(quote!(::std::option::Option::None));
            let required = if fields[root].output().ty().propagates_error() {
                quote!(::gqlift::wiring::output::CompletionStatus::PropagateNull)
            } else {
                quote!(::gqlift::wiring::output::CompletionStatus::Complete)
            };
            let model_indices = run
                .columns
                .fields()
                .filter(|field| field.composite().is_some())
                .map(|field| field.index)
                .collect::<Vec<_>>();
            let stores = conditional.then(|| {
                let takes = model_indices.iter().map(|&index| {
                    let store = models(index);
                    let slot = format_ident!("pending_models_{index}");
                    quote!(let #store = #slot.take().expect("mutation root executes once");)
                });
                quote!(#(#takes)*)
            });
            let assignments = selected.iter().map(|col| {
                if conditional {
                    quote!(data.#col = #col;)
                } else {
                    quote!(data.#col = ::std::option::Option::Some(#col);)
                }
            });
            let ready = if conditional && roots.len() == 1 {
                quote!(selection.active(#root) && !status.propagates_null())
            } else {
                quote!(!status.propagates_null())
            };
            let assignments = assignments.collect::<Vec<_>>();
            let call = &run.call;
            quote! {
                if #ready {
                    if ::gqlift::execution::stopped(budget) {
                        let #pattern = #unstarted;
                        status = #required;
                        #(#assignments)*
                    } else {
                        #stores
                        let #pattern = ::gqlift::execution::root(budget, #call, |error| #interrupted).await;
                        #(let mut #selected = #selected;)*
                        #clean
                        status = if clean && !cfg!(debug_assertions) {
                            ::gqlift::wiring::output::CompletionStatus::Complete
                        } else {
                            let mut scratch = ::std::vec::Vec::new();
                            let mut completion = ::gqlift::wiring::output::Completion::builder().errors(if clean {
                                &mut scratch
                            } else {
                                &mut errors
                            }).on_error(on_error).build();
                            let result = { #(let #selected = &mut #selected;)* #complete };
                            if clean {
                                debug_assert!(
                                    !result.propagates_null() && scratch.is_empty(),
                                    "clean mutation root must produce no completion failures"
                                );
                                ::gqlift::wiring::output::CompletionStatus::Complete
                            } else {
                                result
                            }
                        };
                        #(#assignments)*
                    }
                }
            }
        })
        .collect::<Vec<_>>();
    let steps = if conditional {
        if roots.len() == 1 {
            steps[0].clone()
        } else {
            let cases = roots
                .iter()
                .zip(&steps)
                .map(|(root, body)| quote!(#root => { #body }));
            quote!(for &root in selection.fields(0) { match root { #(#cases,)* _ => unreachable!("registered root index") } })
        }
    } else {
        quote!(#(#steps)*)
    };
    quote! {
        async move {
            #slots
            let mut data = Data { #(#columns: ::std::option::Option::None,)* #selection_init _types: ::std::marker::PhantomData };
            let mut errors = ::std::vec::Vec::new();
            let mut status = ::gqlift::wiring::output::CompletionStatus::Complete;
            #steps
            ::gqlift::wiring::completed(data, errors, status)
        }
    }
}
