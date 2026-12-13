//! Concrete traversal after typed scalar publication has normalized its leaves.

use super::{
    Aborted, Buffer, Cell, Codec, Column, Completion, CompletionStatus, Inline, List, Node,
    Nullable, Scalar, SemanticNonNull, Shape, Value, failure,
};
use crate::ResolverError;

/// List nesting and nullability of a normalized scalar response.
pub struct ScalarLayout {
    nullable: bool,
    items: Option<&'static Self>,
}

/// Publication shapes whose leaves all normalize to the common scalar value.
pub trait ScalarShape<'a>: Shape<'a, Leaf = Value<'a>, Store = ()> {
    /// Runtime policy retained after the publication codec is no longer needed.
    const LAYOUT: ScalarLayout;
}

impl<C: Codec> ScalarShape<'_> for Scalar<C> {
    const LAYOUT: ScalarLayout = ScalarLayout {
        nullable: false,
        items: None,
    };
}

impl<'a, S: ScalarShape<'a>> ScalarShape<'a> for List<S> {
    const LAYOUT: ScalarLayout = ScalarLayout {
        nullable: false,
        items: Some(&S::LAYOUT),
    };
}

impl<'a, S: ScalarShape<'a>> ScalarShape<'a> for Nullable<S> {
    const LAYOUT: ScalarLayout = ScalarLayout {
        nullable: true,
        ..S::LAYOUT
    };
}

impl<'a, S: ScalarShape<'a>> ScalarShape<'a> for SemanticNonNull<S> {
    const LAYOUT: ScalarLayout = ScalarLayout {
        nullable: true,
        ..S::LAYOUT
    };
}

/// One normalized root scalar, independent of its publication codec.
/// `layout: None` marks an unvisited cell for an absent nullable parent.
pub struct ScalarCell<'a> {
    node: Node<Value<'a>>,
    layout: Option<&'static ScalarLayout>,
}

impl ScalarCell<'_> {
    /// Read a completed primitive without encoding and decoding JSON.
    #[must_use]
    pub fn text_value(&self, row: usize) -> Option<String> {
        assert_eq!(row, 0);
        match &self.node {
            Node::Value(value) => value.primitive_text(),
            _ => None,
        }
    }

    /// A root scalar discarded at an execution boundary.
    #[must_use]
    pub fn aborted<'a, S: ScalarShape<'a>>(error: Option<ResolverError>) -> ScalarCell<'a> {
        ScalarCell {
            node: error.map_or(Node::Null, |e| Node::Error(Some(e))),
            layout: Some(&S::LAYOUT),
        }
    }
    /// Whether this cell contains no error or non-null null requiring completion.
    #[must_use]
    #[inline]
    pub const fn is_clean(&self) -> bool {
        match self.layout {
            None => true,
            Some(layout) => {
                matches!(self.node, Node::Value(_))
                    || (layout.nullable && matches!(self.node, Node::Null))
            }
        }
    }

    /// Complete the root scalar using the shared traversal.
    ///
    /// # Panics
    /// Panics if `row` is not zero or if called on an absent-parent cell.
    #[inline]
    pub fn complete(&mut self, row: usize, cx: &mut Completion<'_>) -> CompletionStatus {
        assert_eq!(row, 0);
        if matches!(self.node, Node::Value(_)) {
            return CompletionStatus::Complete;
        }
        let layout = self.layout.expect("absent scalar cell has no parent row");
        complete(&mut self.node, &mut [], layout, cx)
    }

    /// Whether the completed root scalar is `null`.
    ///
    /// # Panics
    /// Panics if `row` is not zero.
    #[must_use]
    #[inline]
    pub fn is_null(&self, row: usize) -> bool {
        assert_eq!(row, 0);
        matches!(self.node, Node::Null)
    }

    /// Encode the completed root scalar.
    ///
    /// # Panics
    /// Panics if `row` is not zero.
    ///
    /// # Errors
    /// Returns [`Aborted`] if the output buffer reaches its byte limit before encoding completes.
    #[inline]
    pub fn write(&self, row: usize, output: &mut Buffer<'_>) -> Result<(), Aborted> {
        assert_eq!(row, 0);
        if let Node::Value(value) = &self.node {
            crate::json::scalar(output, value)
        } else {
            write(&self.node, &[], output)
        }
    }
}

impl<'a, S: Inline<'a> + ScalarShape<'a>> Cell<'a, S> {
    /// Retain only the normalized root value and its response policy.
    #[must_use]
    pub fn into_scalar_response(self) -> ScalarCell<'a> {
        ScalarCell {
            node: self.node,
            layout: Some(&S::LAYOUT),
        }
    }
}

/// Normalize one root scalar into the concrete response representation.
pub fn scalar_cell<'a, S: Inline<'a> + ScalarShape<'a>>(
    result: Result<S::Input, ResolverError>,
) -> ScalarCell<'a> {
    super::cell::<S>(result).into_scalar_response()
}

/// Normalize a scalar field with at most one parent, without allocating a row vector.
/// An absent parent leaves an unvisited clean cell.
///
/// # Panics
/// Panics if more than one result is supplied.
pub fn scalar_cell_rows<'a, S: Inline<'a> + ScalarShape<'a>>(
    results: impl IntoIterator<Item = Result<S::Input, ResolverError>>,
) -> ScalarCell<'a> {
    let mut results = results.into_iter();
    let cell = results.next().map_or(
        ScalarCell {
            node: Node::Null,
            layout: None,
        },
        scalar_cell::<S>,
    );
    assert!(
        results.next().is_none(),
        "inline scalar has at most one parent"
    );
    cell
}

/// Normalized scalar rows and list topology, independent of publication codecs.
pub struct ScalarColumn<'a> {
    rows: Vec<Node<Value<'a>>>,
    items: Vec<Node<Value<'a>>>,
    layout: &'static ScalarLayout,
    clean: bool,
}

impl ScalarColumn<'_> {
    /// Read a completed primitive without encoding and decoding JSON.
    #[must_use]
    pub fn text_value(&self, row: usize) -> Option<String> {
        match self.rows.get(row) {
            Some(Node::Value(value)) => value.primitive_text(),
            _ => None,
        }
    }

    /// Empty scalar topology for an aborted root or its descendants.
    #[must_use]
    pub fn aborted<'a, S: ScalarShape<'a>>(
        error: Option<ResolverError>,
        root: bool,
    ) -> ScalarColumn<'a> {
        ScalarColumn {
            rows: if root {
                vec![error.map_or(Node::Null, |e| Node::Error(Some(e)))]
            } else {
                Vec::new()
            },
            items: Vec::new(),
            layout: &S::LAYOUT,
            clean: !root,
        }
    }
    /// Whether publication observed no errors or non-null nulls in this column.
    #[must_use]
    #[inline]
    pub const fn is_clean(&self) -> bool {
        self.clean
    }
    /// Complete one parent row using the shared scalar traversal.
    ///
    /// # Panics
    /// Panics if `row` is outside the published rows.
    #[inline]
    pub fn complete(&mut self, row: usize, cx: &mut Completion<'_>) -> CompletionStatus {
        if matches!(self.rows[row], Node::Value(_)) {
            return CompletionStatus::Complete;
        }
        complete(&mut self.rows[row], &mut self.items, self.layout, cx)
    }

    /// Whether the completed scalar row is `null`.
    #[must_use]
    #[inline]
    pub fn is_null(&self, row: usize) -> bool {
        matches!(self.rows.get(row), Some(Node::Null))
    }

    /// Encode one completed row and its nested lists.
    ///
    /// # Panics
    /// Panics if `row` is outside the published rows.
    ///
    /// # Errors
    /// Returns [`Aborted`] if the output buffer reaches its byte limit before encoding completes.
    #[inline]
    pub fn write(&self, row: usize, output: &mut Buffer<'_>) -> Result<(), Aborted> {
        if let Node::Value(value) = &self.rows[row] {
            crate::json::scalar(output, value)
        } else {
            write(&self.rows[row], &self.items, output)
        }
    }
}

impl<'a, S: ScalarShape<'a>> Column<'a, S> {
    /// Remove publication codecs without copying or reallocating topology buffers.
    #[must_use]
    pub fn into_scalar_response(self) -> ScalarColumn<'a> {
        ScalarColumn {
            rows: self.rows,
            items: self.items,
            layout: &S::LAYOUT,
            clean: self.clean,
        }
    }
}

// Keep the algorithms out of downstream generic and callback instances. Only
// the small row-access and normalized-leaf fast paths above are available for
// cross-crate inlining.
fn complete(
    node: &mut Node<Value<'_>>,
    items: &mut [Node<Value<'_>>],
    layout: &ScalarLayout,
    cx: &mut Completion<'_>,
) -> CompletionStatus {
    if matches!(node, Node::Value(_)) {
        return CompletionStatus::Complete;
    }
    if layout.nullable && matches!(node, Node::Null) {
        return CompletionStatus::Complete;
    }
    let status = if failure(node, cx).propagates_null() {
        cx.failure_status()
    } else {
        let Node::List(range) = node else {
            unreachable!("scalar topology requires a value or list")
        };
        let item_layout = layout.items.expect("scalar list requires an item layout");
        let mut status = CompletionStatus::Complete;
        for (offset, index) in range.clone().enumerate() {
            // Publication has already validated scalar leaves. Only lists and
            // potential failures need a traversal path and recursive completion.
            if matches!(items[index], Node::Value(_))
                || (item_layout.nullable && matches!(items[index], Node::Null))
            {
                continue;
            }
            let mut item = std::mem::replace(&mut items[index], Node::Null);
            status.merge(cx.index(offset, |cx| complete(&mut item, items, item_layout, cx)));
            items[index] = item;
        }
        status
    };
    if status.propagates_null() {
        *node = Node::Null;
    }
    if layout.nullable {
        CompletionStatus::Complete
    } else {
        status
    }
}

// Keep the direct Node::Value branches in ScalarCell and ScalarColumn.
// Routing every primitive through list traversal slows the scalar_column benchmark.
#[inline]
fn write(
    node: &Node<Value<'_>>,
    items: &[Node<Value<'_>>],
    output: &mut Buffer<'_>,
) -> Result<(), Aborted> {
    match node {
        Node::List(range) => write_list(&items[range.clone()], items, output),
        _ => write_leaf(node, output),
    }
}

// Ranges in nested lists are relative to the entire item column.
fn write_list(
    rows: &[Node<Value<'_>>],
    items: &[Node<Value<'_>>],
    output: &mut Buffer<'_>,
) -> Result<(), Aborted> {
    crate::json::array(output, rows, |output, row| write(row, items, output))
}

#[inline]
pub(super) fn write_leaf(node: &Node<Value<'_>>, output: &mut Buffer<'_>) -> Result<(), Aborted> {
    match node {
        Node::Value(value) => crate::json::scalar(output, value),
        Node::Null | Node::Error(_) => output.extend_from_slice(b"null"),
        Node::List(_) => unreachable!("scalar list must have a List shape"),
    }
}

#[cfg(test)]
mod tests {
    use std::{borrow::Cow, sync::Arc};

    use super::*;
    use crate::{Location, wiring::output::publish};

    #[test]
    fn single_parent_cells_preserve_borrows_and_missing_parents() {
        type Text = Scalar<super::super::Text>;
        let text = "borrowed".to_owned();
        let cell = scalar_cell_rows::<Text>([Ok(Cow::Borrowed(text.as_str()))]);
        let Node::Value(Value::Text(Cow::Borrowed(value))) = cell.node else {
            panic!("scalar cell retains borrowed text");
        };
        assert_eq!(value.as_ptr(), text.as_ptr());
        std::assert_matches!(scalar_cell_rows::<Text>([]).node, Node::Null);
        assert!(
            std::panic::catch_unwind(|| {
                scalar_cell_rows::<Text>([Ok(Cow::Borrowed("one")), Ok(Cow::Borrowed("two"))]);
            })
            .is_err()
        );
    }

    fn assert_parity<'a, S: ScalarShape<'a>>(input: impl Fn() -> S::Input) {
        for on_error in [
            crate::execution::ErrorBehavior::Propagate,
            crate::execution::ErrorBehavior::Null,
        ] {
            let mut typed = publish::<S>([Ok(input())], &mut ());
            let published = publish::<S>([Ok(input())], &mut ());
            let rows = published.rows.as_ptr();
            let items = published.items.as_ptr();
            let mut scalar = published.into_scalar_response();
            assert_eq!(scalar.rows.as_ptr(), rows);
            assert_eq!(scalar.items.as_ptr(), items);
            let mut typed_errors = Vec::new();
            let mut scalar_errors = Vec::new();
            let locations = Some(Arc::from([Location { line: 2, column: 3 }]));
            let typed_status = Completion::builder()
                .errors(&mut typed_errors)
                .on_error(on_error)
                .build()
                .field_at("values", locations.clone(), |cx| {
                    typed.complete(0, cx, |_, _| CompletionStatus::Complete)
                });
            let scalar_status = Completion::builder()
                .errors(&mut scalar_errors)
                .on_error(on_error)
                .build()
                .field_at("values", locations, |cx| scalar.complete(0, cx));
            assert_eq!(scalar_status, typed_status);
            assert_eq!(scalar_errors.len(), typed_errors.len());
            for (actual, expected) in scalar_errors.iter().zip(&typed_errors) {
                assert_eq!(actual.path, expected.path);
                assert_eq!(actual.locations, expected.locations);
                assert_eq!(actual.error.code(), expected.error.code());
                assert_eq!(actual.message(), expected.message());
            }
            let mut typed_bytes = Vec::new();
            typed
                .write(0, &mut Buffer::unbounded(&mut typed_bytes), |_, _| Ok(()))
                .unwrap();
            let mut scalar_bytes = Vec::new();
            scalar
                .write(0, &mut Buffer::unbounded(&mut scalar_bytes))
                .unwrap();
            assert_eq!(scalar_bytes, typed_bytes);
        }
    }

    #[test]
    fn nested_scalar_nullability_matches_typed_traversal_without_copying_buffers() {
        type Float = Scalar<super::super::Float>;
        assert_parity::<List<List<Float>>>(|| vec![vec![1.0, f64::NAN], vec![f64::NAN]]);
        assert_parity::<List<List<Nullable<Float>>>>(|| {
            vec![vec![Some(1.0), Some(f64::NAN), None], vec![]]
        });
        assert_parity::<List<Nullable<List<Float>>>>(|| {
            vec![Some(vec![f64::NAN]), None, Some(vec![f64::NAN])]
        });
        assert_parity::<List<Nullable<List<Nullable<Float>>>>>(|| {
            vec![Some(vec![Some(f64::NAN), None]), None, Some(vec![])]
        });
        assert_parity::<Nullable<List<List<Float>>>>(|| {
            Some(vec![vec![1.0, f64::NAN], vec![f64::NAN]])
        });
        assert_parity::<Nullable<List<List<Nullable<Float>>>>>(|| {
            Some(vec![vec![Some(f64::NAN), None], vec![]])
        });
        assert_parity::<Nullable<List<Nullable<List<Float>>>>>(|| {
            Some(vec![Some(vec![f64::NAN]), None, Some(vec![f64::NAN])])
        });
        assert_parity::<Nullable<List<Nullable<List<Nullable<Float>>>>>>(|| {
            Some(vec![Some(vec![Some(f64::NAN), None]), None, Some(vec![])])
        });
        assert_parity::<Nullable<List<Float>>>(|| None);
        assert_parity::<List<Scalar<super::super::Text>>>(|| {
            vec![Cow::Borrowed("borrowed\"text"), Cow::Owned("owned".into())]
        });
    }
}
