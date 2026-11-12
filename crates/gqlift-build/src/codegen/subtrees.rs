//! Opaque future boundaries for wide parallel root selections.

use super::{Schema, TokenStream, columns::Execution, models, quote};

// Keep small operations unchanged. Each wider operation retains the same
// balanced join tree, but checks bounded pieces behind explicit output types.
const WIDTH: usize = 32;

// Each execution carries the columns used to name its completed shape.
struct Builder<'a> {
    schema: &'a Schema,
    has_inputs: bool,
    bounds: &'a TokenStream,
    helpers: Vec<TokenStream>,
}

impl Builder<'_> {
    fn chunk<'a>(&mut self, runs: &[Execution<'a>]) -> Execution<'a> {
        if runs.len() > WIDTH {
            let middle = runs.len() / 2;
            let left = self.chunk(&runs[..middle]);
            let right = self.chunk(&runs[middle..]);
            return Execution::join(&[left, right]);
        }
        let name = super::format_ident!("__gqlift_subtree_{}", self.helpers.len());
        let run = Execution::join(runs);
        let output = run.columns.ty(self.schema);
        let body = &run.call;
        let input_parameter = self.has_inputs.then(|| quote!(inputs: &'a Inputs<'a>,));
        let input = self.has_inputs.then(|| quote!(inputs,));
        let selection = run
            .columns
            .fields()
            .any(|field| field.conditional)
            .then(|| quote!(let selection = &inputs.selection;));
        let bounds = self.bounds;
        let indices = run
            .columns
            .fields()
            .filter_map(|field| {
                field
                    .composite()
                    .map(|selection| (field, selection.output()))
            })
            .collect::<Vec<_>>();
        let stores = indices
            .iter()
            .map(|&(field, _)| models(field.index))
            .collect::<Vec<_>>();
        let parameters = indices
            .iter()
            .zip(&stores)
            .map(|(&(field, output), name)| {
                let ty = output.store_type(self.schema, field.ownership());
                quote!(#name: &'a mut #ty,)
            })
            .collect::<Vec<_>>();
        self.helpers.push(quote! {
            fn #name<'a, A: #bounds>(
                api: &'a A,
                context: super::super::__GqliftExecutionContext<'a, A>,
                budget: ::std::option::Option<&'a ::gqlift::execution::ExecutionBudget>,
                #input_parameter
                #(#parameters)*
            ) -> impl ::std::future::Future<Output = #output> + ::std::marker::Send + 'a {
                #selection
                #body
            }
        });
        Execution {
            call: quote!(#name::<A>(api, context, budget, #input #(#stores,)*)),
            columns: run.columns,
        }
    }
}

pub(super) fn generate<'a>(
    schema: &Schema,
    runs: &[Execution<'a>],
    has_inputs: bool,
    bounds: &TokenStream,
) -> (Execution<'a>, TokenStream) {
    if runs.len() <= WIDTH {
        return (Execution::join(runs), TokenStream::new());
    }
    let mut builder = Builder {
        schema,
        has_inputs,
        bounds,
        helpers: Vec::new(),
    };
    let run = builder.chunk(runs);
    let helpers = builder.helpers;
    (run, quote!(#(#helpers)*))
}
