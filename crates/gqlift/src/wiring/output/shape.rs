//! Shape policy for publication, completion, and encoding.

use std::marker::PhantomData;

use super::{
    Aborted, Buffer, Codec, Completion, CompletionStatus, Node, ObjectRow, RowId, Value, failure,
};

/// Schema-generated publication into several concrete model columns.
pub trait AbstractLayout {
    type Input: Send;
    type Store: Default;
    fn clear(store: &mut Self::Store);
    fn publish(value: Self::Input, store: &mut Self::Store) -> ObjectRow;
}
/// Identify the concrete type of one abstract model without building row columns.
pub trait SingleAbstractLayout: AbstractLayout {
    /// The concrete type ID used by response completion and encoding.
    fn object_type(value: &Self::Input) -> usize;
}
/// An abstract object leaf whose layout publishes into separate typed columns.
pub struct Abstract<L>(PhantomData<fn() -> L>);

/// Response-only abstract topology, after models have been stored in typed columns.
pub struct ResponseLayout;
impl AbstractLayout for ResponseLayout {
    type Input = ObjectRow;
    type Store = ();
    fn clear((): &mut ()) {}
    fn publish(value: ObjectRow, (): &mut ()) -> ObjectRow {
        value
    }
}

/// A required scalar or enum leaf using the runtime's scalar normalization.
pub struct Scalar<C>(PhantomData<fn() -> C>);
/// A required object leaf retained in a model column.
pub struct Object<M>(PhantomData<fn() -> M>);
/// A required list. Item nullability is described by its inner shape.
pub struct List<S>(PhantomData<fn() -> S>);
/// A nullable boundary around any shape.
pub struct Nullable<S>(PhantomData<fn() -> S>);
/// A GraphQL nullable boundary whose Rust input is non-null (`@semanticNonNull`).
///
/// Resolvers supply `S::Input` directly without `Option`, while GraphQL
/// completion catches errors at this boundary and turns them into `null`
/// without bubbling to ancestors.
pub struct SemanticNonNull<S>(PhantomData<fn() -> S>);

/// Internal shape protocol shared by publication, completion, and encoding.
pub trait Shape<'a> {
    type Input: Send;
    type Leaf: Send;
    type Store: Default;
    /// The same response topology without publication-only model parameters.
    type Response: Shape<'a, Leaf = Self::Leaf>;
    fn clear(store: &mut Self::Store);
    fn publish(
        input: Self::Input,
        store: &mut Self::Store,
        items: &mut Vec<Node<Self::Leaf>>,
        clean: &mut bool,
    ) -> Node<Self::Leaf>;
    /// Complete this value and report whether null must propagate to its parent.
    fn complete(
        node: &mut Node<Self::Leaf>,
        items: &mut [Node<Self::Leaf>],
        cx: &mut Completion<'_>,
        leaf: &mut impl FnMut(&mut Self::Leaf, &mut Completion<'_>) -> CompletionStatus,
    ) -> CompletionStatus;
    fn write(
        node: &Node<Self::Leaf>,
        items: &[Node<Self::Leaf>],
        output: &mut Buffer<'_>,
        leaf: &mut impl FnMut(&Self::Leaf, &mut Buffer<'_>) -> Result<(), Aborted>,
    ) -> Result<(), Aborted>;
}

/// An object output that can retain at most one model, including nullable outputs.
/// Lists deliberately do not implement this protocol.
///
/// ```compile_fail
/// use gqlift::wiring::output::{List, Object, SingleShape};
/// fn singular<S: SingleShape<'static>>() {}
/// singular::<List<Object<u32>>>();
/// ```
pub trait SingleShape<'a>: Shape<'a> {
    /// One concrete model or abstract model alternative.
    type Model: Send;
    /// Normalize one output while retaining its optional model.
    fn publish_single(input: Self::Input) -> (Option<Self::Model>, Node<Self::Leaf>);
}

impl<M: Send> SingleShape<'_> for Object<M> {
    type Model = M;
    fn publish_single(input: M) -> (Option<M>, Node<RowId>) {
        (Some(input), Node::Value(RowId(0)))
    }
}

impl<L: SingleAbstractLayout> SingleShape<'_> for Abstract<L> {
    type Model = L::Input;
    fn publish_single(input: Self::Input) -> (Option<Self::Model>, Node<ObjectRow>) {
        let row = ObjectRow {
            object: L::object_type(&input),
            index: 0,
        };
        (Some(input), Node::Value(row))
    }
}

impl<'a, S: SingleShape<'a>> SingleShape<'a> for Nullable<S> {
    type Model = S::Model;
    fn publish_single(input: Self::Input) -> (Option<Self::Model>, Node<Self::Leaf>) {
        input.map_or((None, Node::Null), S::publish_single)
    }
}

impl<'a, S: SingleShape<'a>> SingleShape<'a> for SemanticNonNull<S> {
    type Model = S::Model;
    fn publish_single(input: Self::Input) -> (Option<Self::Model>, Node<Self::Leaf>) {
        S::publish_single(input)
    }
}

impl<'a, C: Codec> Shape<'a> for Scalar<C> {
    type Input = C::Input<'a>;
    type Leaf = Value<'a>;
    type Store = ();
    type Response = Self;
    fn clear((): &mut ()) {}
    fn publish(
        input: Self::Input,
        (): &mut (),
        _: &mut Vec<Node<Self::Leaf>>,
        clean: &mut bool,
    ) -> Node<Self::Leaf> {
        match C::normalize(input) {
            Ok(Value::Null) => {
                *clean = false;
                Node::Null
            }
            Ok(value) => Node::Value(value),
            Err(error) => {
                *clean = false;
                Node::Error(Some(error))
            }
        }
    }
    fn complete(
        node: &mut Node<Self::Leaf>,
        _: &mut [Node<Self::Leaf>],
        cx: &mut Completion<'_>,
        _: &mut impl FnMut(&mut Self::Leaf, &mut Completion<'_>) -> CompletionStatus,
    ) -> CompletionStatus {
        if failure(node, cx).propagates_null() {
            cx.failure_status()
        } else {
            CompletionStatus::Complete
        }
    }
    fn write(
        node: &Node<Self::Leaf>,
        _: &[Node<Self::Leaf>],
        output: &mut Buffer<'_>,
        _: &mut impl FnMut(&Self::Leaf, &mut Buffer<'_>) -> Result<(), Aborted>,
    ) -> Result<(), Aborted> {
        match node {
            Node::Value(value) => crate::json::scalar(output, value),
            Node::Null | Node::Error(_) => output.extend_from_slice(b"null"),
            Node::List(_) => unreachable!("scalar list must have a List shape"),
        }
    }
}

impl<M: Send> Shape<'_> for Object<M> {
    type Input = M;
    type Leaf = RowId;
    type Store = Vec<M>;
    type Response = Object<()>;
    fn clear(store: &mut Self::Store) {
        store.clear();
    }
    fn publish(
        input: M,
        store: &mut Self::Store,
        _: &mut Vec<Node<RowId>>,
        _: &mut bool,
    ) -> Node<RowId> {
        let row = RowId(store.len());
        store.push(input);
        Node::Value(row)
    }
    fn complete(
        node: &mut Node<RowId>,
        _: &mut [Node<RowId>],
        cx: &mut Completion<'_>,
        leaf: &mut impl FnMut(&mut RowId, &mut Completion<'_>) -> CompletionStatus,
    ) -> CompletionStatus {
        complete_object(node, cx, leaf)
    }
    fn write(
        node: &Node<RowId>,
        _: &[Node<RowId>],
        output: &mut Buffer<'_>,
        leaf: &mut impl FnMut(&RowId, &mut Buffer<'_>) -> Result<(), Aborted>,
    ) -> Result<(), Aborted> {
        write_object(node, output, leaf)
    }
}
fn complete_object<L>(
    node: &mut Node<L>,
    cx: &mut Completion<'_>,
    leaf: &mut impl FnMut(&mut L, &mut Completion<'_>) -> CompletionStatus,
) -> CompletionStatus {
    if failure(node, cx).propagates_null() {
        return cx.failure_status();
    }
    let Node::Value(row) = node else {
        unreachable!("object shape requires a row")
    };
    let status = leaf(row, cx);
    if status.propagates_null() {
        *node = Node::Null;
    }
    status
}
fn write_object<L>(
    node: &Node<L>,
    output: &mut Buffer<'_>,
    leaf: &mut impl FnMut(&L, &mut Buffer<'_>) -> Result<(), Aborted>,
) -> Result<(), Aborted> {
    match node {
        Node::Value(row) => leaf(row, output),
        Node::Null | Node::Error(_) => output.extend_from_slice(b"null"),
        Node::List(_) => unreachable!("object list requires a List shape"),
    }
}
impl<L: AbstractLayout> Shape<'_> for Abstract<L> {
    type Input = L::Input;
    type Leaf = ObjectRow;
    type Store = L::Store;
    type Response = Abstract<ResponseLayout>;
    fn clear(store: &mut Self::Store) {
        L::clear(store);
    }
    fn publish(
        input: Self::Input,
        store: &mut Self::Store,
        _: &mut Vec<Node<ObjectRow>>,
        _: &mut bool,
    ) -> Node<ObjectRow> {
        Node::Value(L::publish(input, store))
    }
    fn complete(
        node: &mut Node<ObjectRow>,
        _: &mut [Node<ObjectRow>],
        cx: &mut Completion<'_>,
        leaf: &mut impl FnMut(&mut ObjectRow, &mut Completion<'_>) -> CompletionStatus,
    ) -> CompletionStatus {
        complete_object(node, cx, leaf)
    }
    fn write(
        node: &Node<ObjectRow>,
        _: &[Node<ObjectRow>],
        output: &mut Buffer<'_>,
        leaf: &mut impl FnMut(&ObjectRow, &mut Buffer<'_>) -> Result<(), Aborted>,
    ) -> Result<(), Aborted> {
        write_object(node, output, leaf)
    }
}

impl<'a, S: Shape<'a>> Shape<'a> for Nullable<S> {
    type Input = Option<S::Input>;
    type Leaf = S::Leaf;
    type Store = S::Store;
    type Response = Nullable<S::Response>;
    fn clear(store: &mut Self::Store) {
        S::clear(store);
    }
    fn publish(
        input: Self::Input,
        store: &mut Self::Store,
        items: &mut Vec<Node<Self::Leaf>>,
        clean: &mut bool,
    ) -> Node<Self::Leaf> {
        input.map_or(Node::Null, |input| S::publish(input, store, items, clean))
    }
    fn complete(
        node: &mut Node<Self::Leaf>,
        items: &mut [Node<Self::Leaf>],
        cx: &mut Completion<'_>,
        leaf: &mut impl FnMut(&mut Self::Leaf, &mut Completion<'_>) -> CompletionStatus,
    ) -> CompletionStatus {
        if !matches!(node, Node::Null) && S::complete(node, items, cx, leaf).propagates_null() {
            *node = Node::Null;
        }
        CompletionStatus::Complete
    }
    fn write(
        node: &Node<Self::Leaf>,
        items: &[Node<Self::Leaf>],
        output: &mut Buffer<'_>,
        leaf: &mut impl FnMut(&Self::Leaf, &mut Buffer<'_>) -> Result<(), Aborted>,
    ) -> Result<(), Aborted> {
        S::write(node, items, output, leaf)
    }
}

impl<'a, S: Shape<'a>> Shape<'a> for SemanticNonNull<S> {
    type Input = S::Input;
    type Leaf = S::Leaf;
    type Store = S::Store;
    type Response = Nullable<S::Response>;
    fn clear(store: &mut Self::Store) {
        S::clear(store);
    }
    fn publish(
        input: Self::Input,
        store: &mut Self::Store,
        items: &mut Vec<Node<Self::Leaf>>,
        clean: &mut bool,
    ) -> Node<Self::Leaf> {
        S::publish(input, store, items, clean)
    }
    fn complete(
        node: &mut Node<Self::Leaf>,
        items: &mut [Node<Self::Leaf>],
        cx: &mut Completion<'_>,
        leaf: &mut impl FnMut(&mut Self::Leaf, &mut Completion<'_>) -> CompletionStatus,
    ) -> CompletionStatus {
        if !matches!(node, Node::Null) && S::complete(node, items, cx, leaf).propagates_null() {
            *node = Node::Null;
        }
        CompletionStatus::Complete
    }
    fn write(
        node: &Node<Self::Leaf>,
        items: &[Node<Self::Leaf>],
        output: &mut Buffer<'_>,
        leaf: &mut impl FnMut(&Self::Leaf, &mut Buffer<'_>) -> Result<(), Aborted>,
    ) -> Result<(), Aborted> {
        S::write(node, items, output, leaf)
    }
}

impl<'a, S: Shape<'a>> Shape<'a> for List<S> {
    type Input = Vec<S::Input>;
    type Leaf = S::Leaf;
    type Store = S::Store;
    type Response = List<S::Response>;
    fn clear(store: &mut Self::Store) {
        S::clear(store);
    }
    fn publish(
        input: Self::Input,
        store: &mut Self::Store,
        items: &mut Vec<Node<Self::Leaf>>,
        clean: &mut bool,
    ) -> Node<Self::Leaf> {
        let range = items.len()..items.len() + input.len();
        items.resize_with(range.end, || Node::Null);
        for (index, value) in range.clone().zip(input) {
            let node = S::publish(value, store, items, clean);
            items[index] = node;
        }
        Node::List(range)
    }
    fn complete(
        node: &mut Node<Self::Leaf>,
        items: &mut [Node<Self::Leaf>],
        cx: &mut Completion<'_>,
        leaf: &mut impl FnMut(&mut Self::Leaf, &mut Completion<'_>) -> CompletionStatus,
    ) -> CompletionStatus {
        if failure(node, cx).propagates_null() {
            return cx.failure_status();
        }
        let Node::List(range) = node else {
            unreachable!("list shape requires a range")
        };
        let mut status = CompletionStatus::Complete;
        for (offset, index) in range.clone().enumerate() {
            let mut item = std::mem::replace(&mut items[index], Node::Null);
            status.merge(cx.index(offset, |cx| S::complete(&mut item, items, cx, leaf)));
            items[index] = item;
        }
        if status.propagates_null() {
            *node = Node::Null;
        }
        status
    }
    fn write(
        node: &Node<Self::Leaf>,
        items: &[Node<Self::Leaf>],
        output: &mut Buffer<'_>,
        leaf: &mut impl FnMut(&Self::Leaf, &mut Buffer<'_>) -> Result<(), Aborted>,
    ) -> Result<(), Aborted> {
        match node {
            Node::List(range) => {
                output.push(b'[')?;
                for (offset, index) in range.clone().enumerate() {
                    if offset != 0 {
                        output.push(b',')?;
                    }
                    S::write(&items[index], items, output, leaf)?;
                }
                output.push(b']')
            }
            Node::Null | Node::Error(_) => output.extend_from_slice(b"null"),
            Node::Value(_) => unreachable!("list shape requires a range"),
        }
    }
}
