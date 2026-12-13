//! Expected classifications for both Apollo types and runtime descriptors.
use gqlift_http_contract::binding::Shape;

pub const CASES: &[(&str, Shape)] = &[
    ("ID!", Shape::Leaf),
    ("ID", Shape::NullableLeaf),
    ("State!", Shape::Leaf),
    ("Date", Shape::NullableLeaf),
    ("Filter!", Shape::Object),
    ("Filter", Shape::Object),
    ("[ID!]", Shape::LeafList),
    ("[State!]!", Shape::LeafList),
    ("[Date!]!", Shape::LeafList),
    ("[ID]!", Shape::OtherList),
    ("[Filter!]", Shape::OtherList),
    ("[[ID!]!]!", Shape::OtherList),
];
