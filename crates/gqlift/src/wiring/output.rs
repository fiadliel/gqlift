//! Shape-directed publication, completion, and JSON encoding for generated work.
//!
//! Models occupy reusable columns; flat list ranges and row identities retain
//! response topology. The shape vocabulary owns nullability and container policy.
//! [`Value`] stores normalized scalar and enum leaves for encoding; uncoerced
//! inputs use [`crate::input::Value`] and custom codecs use [`crate::scalar::Value`].

use std::{future::Future, marker::PhantomData, ops::Range};

use futures_util::FutureExt;
pub use futures_util::future::{OptionFuture, join};

use crate::ResolverError;

#[doc(hidden)]
pub use crate::json::{errors_into, path_into, request_error_into};

mod codec;
pub use codec::{Boolean, Codec, Custom, Float, Int, Text, impl_into_value_codec};

#[doc(hidden)]
pub mod __member;

mod completion;
use completion::failure;
pub use completion::{Completion, CompletionStatus, FieldKey};

mod parent;
pub use parent::{ParentRows, ParentValue};

mod shape;
pub use shape::{
    Abstract, AbstractLayout, List, Nullable, Object, ResponseLayout, Scalar, SemanticNonNull,
    Shape, SingleAbstractLayout, SingleShape,
};

mod value;
pub use value::{IntoValue, Value};

mod scalar;
pub use scalar::{
    ScalarCell, ScalarColumn, ScalarLayout, ScalarShape, scalar_cell, scalar_cell_rows,
};

mod writer;
pub use writer::{Aborted, Buffer, ObjectWriter, WriteError};
pub(crate) use writer::{EncodingError, ResponseWriter};

/// A leaf row in a published model column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowId(pub usize);

/// Concrete type and dense row within a published abstract-object column group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObjectRow {
    /// Generated concrete type ID.
    pub object: usize,
    /// Row in that concrete type's model column.
    pub index: usize,
}
/// Request-local topology, independently addressed from retained model rows.
#[derive(Debug)]
pub enum Node<L> {
    Value(L),
    List(Range<usize>),
    Null,
    Error(Option<ResolverError>),
}

/// Shapes whose single root row needs no list topology.
pub trait Inline<'a>: Shape<'a, Store = ()> {}
impl<C: Codec> Inline<'_> for Scalar<C> {}
impl<'a, S: Inline<'a>> Inline<'a> for Nullable<S> {}
impl<'a, S: Inline<'a>> Inline<'a> for SemanticNonNull<S> {}

/// One inline root scalar, using the same shape policy as repeated field columns.
pub struct Cell<'a, S: Inline<'a>> {
    node: Node<S::Leaf>,
    shape: PhantomData<fn() -> (&'a (), S)>,
}

impl<'a, S: Inline<'a>> Cell<'a, S> {
    /// Complete the single root row with the shared shape protocol.
    ///
    /// # Panics
    /// Panics if `row` is not zero.
    pub fn complete(
        &mut self,
        row: usize,
        cx: &mut Completion<'_>,
        mut leaf: impl FnMut(&mut S::Leaf, &mut Completion<'_>) -> CompletionStatus,
    ) -> CompletionStatus {
        assert_eq!(row, 0);
        S::complete(&mut self.node, &mut [], cx, &mut leaf)
    }

    /// Whether the single completed root row is `null`.
    ///
    /// # Panics
    /// Panics if `row` is not zero.
    #[must_use]
    pub fn is_null(&self, row: usize) -> bool {
        assert_eq!(row, 0);
        matches!(self.node, Node::Null)
    }

    /// Encode the single completed row.
    ///
    /// # Panics
    /// Panics if `row` is not zero.
    ///
    /// # Errors
    /// Returns an error if the scalar codec or leaf callback fails to encode.
    pub fn write(
        &self,
        row: usize,
        output: &mut Buffer<'_>,
        mut leaf: impl FnMut(&S::Leaf, &mut Buffer<'_>) -> Result<(), Aborted>,
    ) -> Result<(), Aborted> {
        assert_eq!(row, 0);
        S::write(&self.node, &[], output, &mut leaf)
    }
}

/// Normalize one root scalar without allocating a row vector.
pub fn cell<'a, S: Inline<'a>>(result: Result<S::Input, ResolverError>) -> Cell<'a, S> {
    Cell {
        node: match result {
            // ScalarCell::is_clean inspects the stored node and layout directly.
            Ok(value) => S::publish(value, &mut (), &mut Vec::new(), &mut true),
            Err(error) => Node::Error(Some(error)),
        },
        shape: PhantomData,
    }
}

/// Transform a future without an additional async state-machine layer.
pub fn map<F: Future, T>(future: F, f: impl FnOnce(F::Output) -> T) -> impl Future<Output = T> {
    future.map(f)
}

/// One field's result rows and flat list topology for the current request.
pub struct Column<'a, S: Shape<'a>> {
    rows: Vec<Node<S::Leaf>>,
    items: Vec<Node<S::Leaf>>,
    clean: bool,
    shape: PhantomData<fn() -> (&'a (), S)>,
}

impl<'a, S: Shape<'a>> Column<'a, S> {
    /// Empty response topology for an aborted mutation root or its descendants.
    pub fn aborted(error: Option<ResolverError>, root: bool) -> Self {
        Self {
            rows: if root {
                vec![error.map_or(Node::Null, |e| Node::Error(Some(e)))]
            } else {
                Vec::new()
            },
            items: Vec::new(),
            clean: !root,
            shape: PhantomData,
        }
    }
    /// Whether publication observed no errors or non-null nulls in this column.
    #[must_use]
    #[inline]
    pub const fn is_clean(&self) -> bool {
        self.clean
    }
    /// Remove publication-only model types without reallocating or copying nodes.
    #[must_use]
    pub fn into_response(self) -> Column<'a, S::Response> {
        Column {
            rows: self.rows,
            items: self.items,
            clean: self.clean,
            shape: PhantomData,
        }
    }
    /// Complete one parent row; the callback connects an object to its selected fields.
    pub fn complete(
        &mut self,
        row: usize,
        cx: &mut Completion<'_>,
        mut leaf: impl FnMut(&mut S::Leaf, &mut Completion<'_>) -> CompletionStatus,
    ) -> CompletionStatus {
        S::complete(&mut self.rows[row], &mut self.items, cx, &mut leaf)
    }

    /// Whether the completed value at `row` is `null`.
    #[must_use]
    pub fn is_null(&self, row: usize) -> bool {
        matches!(self.rows.get(row), Some(Node::Null))
    }

    /// Inspect the completed leaf at `row`, if present (not null, list, or error).
    #[must_use]
    pub fn leaf(&self, row: usize) -> Option<&S::Leaf> {
        match self.rows.get(row) {
            Some(Node::Value(leaf)) => Some(leaf),
            _ => None,
        }
    }

    /// Encode one completed row using the same shape that published it.
    ///
    /// # Errors
    /// Returns a scalar or child encoding error.
    pub fn write(
        &self,
        row: usize,
        output: &mut Buffer<'_>,
        mut leaf: impl FnMut(&S::Leaf, &mut Buffer<'_>) -> Result<(), Aborted>,
    ) -> Result<(), Aborted> {
        S::write(&self.rows[row], &self.items, output, &mut leaf)
    }
}

/// One or many row results passed to a single concrete publication path.
#[doc(hidden)]
pub enum Rows<T> {
    /// A single root or single-parent row result.
    One(Result<T, ResolverError>),
    /// Zero or more parent row results.
    Many(Vec<Result<T, ResolverError>>),
}

fn publish_result<'a, S: Shape<'a>>(
    result: Result<S::Input, ResolverError>,
    store: &mut S::Store,
    items: &mut Vec<Node<S::Leaf>>,
    clean: &mut bool,
) -> Node<S::Leaf> {
    match result {
        Ok(input) => S::publish(input, store, items, clean),
        Err(error) => {
            *clean = false;
            Node::Error(Some(error))
        }
    }
}

/// Publish one or many row results through a single monomorphized shape path.
#[doc(hidden)]
pub fn publish_rows<'a, S: Shape<'a>>(
    results: Rows<S::Input>,
    store: &mut S::Store,
) -> Column<'a, S> {
    S::clear(store);
    let mut items = Vec::new();
    let mut clean = true;
    let rows = match results {
        Rows::One(result) => vec![publish_result::<S>(result, store, &mut items, &mut clean)],
        Rows::Many(results) => {
            let mut rows = Vec::with_capacity(results.len());
            for result in results {
                rows.push(publish_result::<S>(result, store, &mut items, &mut clean));
            }
            rows
        }
    };
    Column {
        rows,
        items,
        clean,
        shape: PhantomData,
    }
}

/// Publish all field rows before borrowing the resulting model column.
pub fn publish<'a, S: Shape<'a>>(
    results: impl IntoIterator<Item = Result<S::Input, ResolverError>>,
    store: &mut S::Store,
) -> Column<'a, S> {
    S::clear(store);
    let results = results.into_iter();
    let mut rows = Vec::with_capacity(results.size_hint().0);
    let mut items = Vec::new();
    let mut clean = true;
    for result in results {
        rows.push(publish_result::<S>(result, store, &mut items, &mut clean));
    }
    Column {
        rows,
        items,
        clean,
        shape: PhantomData,
    }
}

/// Publish zero or one object result into storage that cannot hold extra models.
///
/// ```compile_fail
/// use gqlift::wiring::output::{Object, publish_single};
/// let mut model = None;
/// publish_single::<Object<u32>>(vec![Ok(1), Ok(2)], &mut model);
/// ```
pub fn publish_single<'a, S: SingleShape<'a>>(
    result: Option<Result<S::Input, ResolverError>>,
    store: &mut Option<S::Model>,
) -> Column<'a, S::Response> {
    let mut clean = true;
    let (model, node) = match result {
        Some(Ok(input)) => {
            let (model, node) = S::publish_single(input);
            (model, Some(node))
        }
        Some(Err(error)) => {
            clean = false;
            (None, Some(Node::Error(Some(error))))
        }
        None => (None, None),
    };
    *store = model;
    Column {
        rows: node.into_iter().collect(),
        items: Vec::new(),
        clean,
        shape: PhantomData,
    }
}

/// A root field's single row without an intermediate row-vector allocation.
pub fn one<F: Future>(future: F) -> impl Future<Output = std::iter::Once<F::Output>> {
    future.map(std::iter::once)
}

#[cfg(test)]
mod tests;
