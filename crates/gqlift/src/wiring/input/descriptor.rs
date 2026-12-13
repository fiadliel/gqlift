//! Generated input metadata and shared views of static and runtime types.

use super::CustomScalar;

/// Built-in scalar coercion rules.
#[derive(Clone, Copy, Debug)]
pub enum Scalar {
    /// Unicode text.
    String,
    /// Text or integer identity.
    Id,
    /// Signed 32-bit integer.
    Int,
    /// Finite double-precision number.
    Float,
    /// Boolean only.
    Boolean,
}
/// A named enum's exact GraphQL values, shared by both binding paths.
#[derive(Clone, Copy, Debug)]
pub struct Enum {
    /// Original GraphQL type name.
    pub name: &'static str,
    /// Allowed values, retaining their original case and spelling.
    pub values: &'static [&'static str],
}
/// A named input object. References allow recursive schema definitions.
pub struct Object {
    /// Original GraphQL type name.
    pub name: &'static str,
    /// Fields in schema declaration order, including defaults.
    pub fields: &'static [ObjectField],
    /// Exactly one field must be supplied, with a non-null value.
    pub one_of: bool,
}
impl std::fmt::Debug for Object {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Object")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}
/// One field of an input object.
pub struct ObjectField {
    /// Original GraphQL field name.
    pub name: &'static str,
    /// Field coercion rule.
    pub ty: Type,
    /// Schema default, or `Expr::Missing`.
    pub default: Expr,
}
/// A compiled input shape, required unless wrapped in `Nullable`.
#[derive(Clone, Copy, Debug)]
pub enum Type {
    /// A built-in scalar.
    Scalar(Scalar),
    /// A named application scalar's coercion callback.
    Custom(&'static CustomScalar),
    /// A named enum.
    Enum(&'static Enum),
    /// An input object, possibly recursive.
    Object(fn() -> &'static Object),
    /// A list, including singleton-to-list coercion.
    List(&'static Type),
    /// A nullable boundary.
    Nullable(&'static Type),
}

/// Borrowed view of an input type, shared by static and runtime descriptors.
pub enum TypeKind<'a> {
    /// Built-in leaf rule.
    Scalar(Scalar),
    /// Application scalar validation.
    Custom(&'a CustomScalar),
    /// Named enum membership rule.
    Enum(&'a Enum),
    /// Input object fields and defaults.
    Object(&'a Object),
    /// List item rule.
    List(&'a dyn TypeShape),
    /// Nullable inner rule.
    Nullable(&'a dyn TypeShape),
}
/// Type-directed coercion independent of descriptor ownership.
pub trait TypeShape: Sync {
    /// View this type without allocating metadata.
    fn kind(&self) -> TypeKind<'_>;
}

pub(crate) struct TypeDisplay<'a>(pub &'a dyn TypeShape);

impl std::fmt::Display for TypeDisplay<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fn write_type(
            ty: &dyn TypeShape,
            f: &mut std::fmt::Formatter<'_>,
            nullable: bool,
        ) -> std::fmt::Result {
            match ty.kind() {
                TypeKind::Nullable(inner) => return write_type(inner, f, true),
                TypeKind::List(inner) => write!(f, "[{}]", TypeDisplay(inner))?,
                TypeKind::Scalar(scalar) => f.write_str(match scalar {
                    Scalar::String => "String",
                    Scalar::Id => "ID",
                    Scalar::Int => "Int",
                    Scalar::Float => "Float",
                    Scalar::Boolean => "Boolean",
                })?,
                TypeKind::Enum(definition) => f.write_str(definition.name)?,
                TypeKind::Object(definition) => f.write_str(definition.name)?,
                TypeKind::Custom(definition) => f.write_str(definition.name)?,
            }
            if !nullable {
                f.write_str("!")?;
            }
            Ok(())
        }
        write_type(self.0, f, false)
    }
}
impl TypeShape for Type {
    fn kind(&self) -> TypeKind<'_> {
        match self {
            Self::Scalar(scalar) => TypeKind::Scalar(*scalar),
            Self::Custom(definition) => TypeKind::Custom(definition),
            Self::Enum(definition) => TypeKind::Enum(definition),
            Self::Object(definition) => TypeKind::Object(definition()),
            Self::List(inner) => TypeKind::List(*inner),
            Self::Nullable(inner) => TypeKind::Nullable(*inner),
        }
    }
}

/// Static literal/variable expressions emitted by the generator.
#[derive(Clone, Copy, Debug)]
pub enum Expr {
    Missing,
    Null,
    Text(&'static str),
    Enum(&'static str),
    Int(&'static str),
    Float(f64),
    Boolean(bool),
    List(&'static [Expr]),
    Object(&'static [(&'static str, Expr)]),
    Variable(usize),
    /// Final field-argument read in a generated operation's binding order.
    LastVariable(usize),
}
/// A generated variable declaration; defaults retain literal syntax.
pub struct Variable {
    pub name: &'static str,
    pub ty: Type,
    pub default: Expr,
}
/// A selected field's argument connection and schema default.
#[derive(Debug)]
pub struct Argument {
    pub name: &'static str,
    pub ty: Type,
    pub value: Expr,
    pub default: Expr,
}
