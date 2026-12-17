//! Completed-column layout shared by execution, patterns, and response types.

use super::{Field, Schema, TokenStream, column, quote};

#[derive(Clone)]
pub(super) struct Layout<'a>(Tree<'a>);

#[derive(Clone)]
enum Tree<'a> {
    Unit,
    Column(&'a Field),
    Pair(Box<Self>, Box<Self>),
}

impl<'a> Layout<'a> {
    fn pair(left: Self, right: Self) -> Self {
        Self(Tree::Pair(Box::new(left.0), Box::new(right.0)))
    }

    pub(super) fn pattern(&self) -> TokenStream {
        self.0.emit(&mut |field| {
            let col = column(field.index);
            quote!(#col)
        })
    }

    pub(super) fn ty(&self, schema: &Schema) -> TokenStream {
        self.0.emit(&mut |field| {
            let ty = field.output().column_type(schema, &quote!('a));
            if field.conditional {
                quote!(::std::option::Option<#ty>)
            } else {
                ty
            }
        })
    }

    fn absent(&self) -> TokenStream {
        self.0.emit(&mut |_| quote!(::std::option::Option::None))
    }

    pub(super) fn fields(&self) -> impl Iterator<Item = &'a Field> + '_ {
        let mut pending = vec![&self.0];
        std::iter::from_fn(move || {
            while let Some(tree) = pending.pop() {
                match tree {
                    Tree::Unit => {}
                    Tree::Column(field) => return Some(*field),
                    Tree::Pair(left, right) => {
                        pending.push(right);
                        pending.push(left);
                    }
                }
            }
            None
        })
    }
}

impl<'a> Tree<'a> {
    fn emit(&self, column: &mut impl FnMut(&'a Field) -> TokenStream) -> TokenStream {
        match self {
            Self::Unit => quote!(()),
            Self::Column(field) => column(field),
            Self::Pair(left, right) => {
                let left = left.emit(column);
                let right = right.emit(column);
                quote!((#left, #right))
            }
        }
    }
}

/// A future expression and the completed columns it produces. Joining futures
/// constructs their output layout at the same split point.
#[derive(Clone)]
pub(super) struct Execution<'a> {
    pub call: TokenStream,
    pub columns: Layout<'a>,
}

impl<'a> Execution<'a> {
    /// Flat field helpers already apply conditional inclusion.
    pub(super) fn column(field: &'a Field, call: TokenStream) -> Self {
        Self {
            call,
            columns: Layout(Tree::Column(field)),
        }
    }

    pub(super) fn nested_column(field: &'a Field, call: TokenStream) -> Self {
        Self::when_selected(field, call, None)
    }

    pub(super) fn object(
        field: &'a Field,
        publish: &TokenStream,
        parents: &TokenStream,
        children: Self,
    ) -> Self {
        let col = column(field.index);
        let pattern = children.columns.pattern();
        let calls = children.call;
        let call = quote!(async move {
            let #col = #publish;
            #parents
            let #pattern = #calls.await;
            (#col, #pattern)
        });
        Self::when_selected(field, call, Some(children.columns))
    }

    // Children carry their own inclusion state; wrap only the explicit root.
    fn when_selected(field: &'a Field, call: TokenStream, children: Option<Layout<'a>>) -> Self {
        let root = Layout(Tree::Column(field));
        if !field.conditional {
            let columns = match children {
                None => root,
                Some(children) => Layout::pair(root, children),
            };
            return Self { call, columns };
        }
        let col = column(field.index);
        let included = quote!(::std::option::Option::Some(#col));
        let (columns, included) = match children {
            None => (root, included),
            Some(children) => {
                let pattern = children.pattern();
                (Layout::pair(root, children), quote!((#included, #pattern)))
            }
        };
        let index = field.index;
        let pattern = columns.pattern();
        let none = columns.absent();
        Self {
            call: quote!(async move {
                if selection.active(#index) { let #pattern = #call.await; #included } else { #none }
            }),
            columns,
        }
    }

    fn balanced<T>(
        values: &[Self],
        empty: fn() -> T,
        leaf: fn(&Self) -> T,
        pair: fn(T, T) -> T,
    ) -> T {
        match values {
            [] => empty(),
            [value] => leaf(value),
            _ => {
                let (left, right) = values.split_at(values.len() / 2);
                pair(
                    Self::balanced(left, empty, leaf, pair),
                    Self::balanced(right, empty, leaf, pair),
                )
            }
        }
    }

    /// Metadata tasks are ready in parent-first order. Keep the same balanced
    /// column layout without constructing a tree of joined futures.
    pub(super) fn sequence(values: &[Self]) -> Self {
        let columns = Self::balanced(
            values,
            || Layout(Tree::Unit),
            |task| task.columns.clone(),
            Layout::pair,
        );
        let steps = values.iter().map(|task| {
            let pattern = task.columns.pattern();
            let call = &task.call;
            quote!(let #pattern = #call.await;)
        });
        let result = columns.pattern();
        Self {
            call: quote!(async move { #(#steps)* #result }),
            columns,
        }
    }

    pub(super) fn join(values: &[Self]) -> Self {
        Self::balanced(
            values,
            || Self {
                call: quote!(::std::future::ready(())),
                columns: Layout(Tree::Unit),
            },
            Self::clone,
            |left, right| {
                let left_call = left.call;
                let right_call = right.call;
                Self {
                    call: quote!(::gqlift::wiring::output::join(#left_call, #right_call)),
                    columns: Layout::pair(left.columns, right.columns),
                }
            },
        )
    }

    pub(super) fn scoped(self, declarations: &TokenStream) -> Self {
        let call = self.call;
        Self {
            call: quote!(async move { #declarations #call.await }),
            columns: self.columns,
        }
    }
}
