//! Schema metadata and the validated operation shared across requests.

mod binding;
mod validation;

use std::sync::Arc;

#[cfg(feature = "interpreter")]
use super::locations::QueryPositions;
pub use binding::Selected;
pub(super) use binding::Step;

use crate::{
    nesting::MAX_DEPTH,
    operation::Kind,
    wiring::input::{self, Input, TypeKind, TypeShape},
};

/// Generated schema data used to validate and bind runtime operations.
///
/// Available as `schema::dynamic::METADATA` when runtime dispatch is generated.
/// This is data for the interpreter and execution engine; applications implement
/// the generated `schema::Schema` trait to supply their Rust types.
#[derive(Debug)]
pub struct Metadata {
    /// SDL for an optional runtime validator.
    pub sdl: &'static str,
    /// Whether operation preparation permits `__schema` and `__type`.
    /// This does not disable `__typename`.
    pub introspection: bool,
    /// Whether this generated schema enables custom operation directives.
    pub operation_directives: bool,
    /// Composite type names (objects, interfaces, and unions), indexed by type ID.
    pub objects: &'static [&'static str],
    /// Query root type ID.
    pub query: usize,
    /// Mutation root type ID, when the schema supports mutations.
    pub mutation: Option<usize>,
    /// Subscription root type ID, when supported by generated dispatch.
    pub subscription: Option<usize>,
    /// Enum definitions available to runtime variable binding.
    pub enums: &'static [input::Enum],
    /// All registered custom scalar validators, including unreachable types,
    /// matching the schema-wide application enum metadata policy.
    pub scalars: &'static [input::CustomScalar],
    /// Named input objects, including recursive field descriptors.
    pub input_objects: &'static [&'static input::Object],
    /// Schema fields, indexed by generated field ID.
    pub fields: &'static [Field],
}
impl Metadata {
    pub(crate) fn validate(&self) -> Result<(), PlanError> {
        let bad = |code| PlanError { code };
        if self.query >= self.objects.len() {
            return Err(bad("query_type"));
        }
        if self.mutation.is_some_and(|id| id >= self.objects.len()) {
            return Err(bad("mutation_type"));
        }
        if self.subscription.is_some_and(|id| id >= self.objects.len()) {
            return Err(bad("subscription_type"));
        }
        for field in self.fields {
            if field.owner >= self.objects.len()
                || field.output.is_some_and(|id| id >= self.objects.len())
                || field.objects.iter().any(|&id| id >= self.objects.len())
                || (field.output.is_none() && !field.objects.is_empty())
            {
                return Err(bad("schema_type"));
            }
        }
        Ok(())
    }

    pub(crate) fn root(&self, kind: Kind) -> Result<usize, PlanError> {
        let bad = |code| PlanError { code };
        let root = match kind {
            Kind::Subscription => self
                .subscription
                .ok_or_else(|| bad("missing_subscription_root"))?,
            Kind::Query => self.query,
            Kind::Mutation => self.mutation.ok_or_else(|| bad("missing_mutation_root"))?,
        };
        Ok(root)
    }
}

/// Schema-level field metadata shared by any runtime operation.
#[derive(Debug)]
pub struct Field {
    /// Object type ID that owns this resolver.
    pub owner: usize,
    /// Original GraphQL name.
    pub name: &'static str,
    /// Schema argument types and defaults. The expression slots are unused here.
    pub arguments: &'static [input::Argument],
    /// Named composite output ID, including an interface or union.
    pub output: Option<usize>,
    /// Concrete object IDs that may appear in this field's output.
    /// Empty for leaves and interfaces without concrete implementations.
    pub objects: &'static [usize],
}

/// Runtime-owned input type descriptors use the same coercion rules as static ones.
#[derive(Debug)]
pub enum InputType {
    /// Built-in leaf.
    Scalar(input::Scalar),
    /// Application scalar validation from generated schema metadata.
    Custom(&'static input::CustomScalar),
    /// Enum membership from the generated schema.
    Enum(&'static input::Enum),
    /// Input object from the generated schema.
    Object(&'static input::Object),
    /// List item shape.
    List(Box<InputType>),
    /// Nullable inner shape.
    Nullable(Box<InputType>),
}
impl TypeShape for InputType {
    fn kind(&self) -> TypeKind<'_> {
        match self {
            Self::Scalar(scalar) => TypeKind::Scalar(*scalar),
            Self::Custom(definition) => TypeKind::Custom(definition),
            Self::Enum(definition) => TypeKind::Enum(definition),
            Self::Object(definition) => TypeKind::Object(definition),
            Self::List(item) => TypeKind::List(&**item),
            Self::Nullable(inner) => TypeKind::Nullable(&**inner),
        }
    }
}
/// An owned expression from a validated runtime query.
#[derive(Clone, Debug)]
pub enum Expr {
    /// An omitted argument.
    Missing,
    /// Explicit null.
    Null,
    /// String literal.
    Text(String),
    /// Enum literal, distinct from a quoted string.
    Enum(String),
    /// Integer literal, preserving all digits.
    Int(String),
    /// Finite floating point literal.
    Float(f64),
    /// Boolean literal.
    Boolean(bool),
    /// List literal, which may contain variables.
    List(Vec<Expr>),
    /// Object literal. Omitted variables at field positions remain omitted.
    Object(Vec<(String, Expr)>),
    /// Variable slot in this plan.
    Variable(usize),
}
impl Expr {
    #[doc(hidden)]
    #[must_use]
    pub fn evaluate<'a>(
        &'a self,
        variables: &[Input<input::Value<'a>>],
    ) -> Input<input::Value<'a>> {
        self.evaluate_at(variables, MAX_DEPTH)
    }

    fn evaluate_at<'a>(
        &'a self,
        variables: &[Input<input::Value<'a>>],
        remaining: usize,
    ) -> Input<input::Value<'a>> {
        Input::Value(match self {
            Self::List(_) | Self::Object(_) if remaining == 0 => input::Value::Invalid,
            Self::Missing => return Input::Missing,
            Self::Null => return Input::Null,
            Self::Text(value) => input::Value::StringLiteral(value.as_str().into()),
            Self::Enum(value) => input::Value::Enum(value.as_str().into()),
            Self::Int(value) => input::Value::IntegerText(value.as_str().into()),
            Self::Float(value) => input::Value::FloatLiteral(*value),
            Self::Boolean(value) => input::Value::Boolean(*value),
            Self::Variable(index) => return variables[*index].clone(),
            Self::List(items) => input::list_value(
                items
                    .iter()
                    .map(|item| item.evaluate_at(variables, remaining - 1)),
            ),
            Self::Object(fields) => input::Value::Object(
                fields
                    .iter()
                    .map(|(name, value)| {
                        (
                            name.as_str().into(),
                            value.evaluate_at(variables, remaining - 1),
                        )
                    })
                    .collect(),
            ),
        })
    }
}
/// A runtime variable declaration.
#[derive(Debug)]
pub struct Variable {
    /// Variable name from this query.
    pub name: String,
    /// Validated built-in/list input shape.
    pub ty: InputType,
    /// Operation default, or Missing.
    pub default: Expr,
}
/// One selected field in a validated, flattened runtime plan.
#[derive(Clone, Debug)]
pub struct Selection {
    /// Schema field ID.
    pub field: usize,
    /// Runtime alias or field name. Shared when recording completion paths.
    pub key: Arc<str>,
    /// Query positions of all merged field occurrences. Empty for synthetic plans.
    pub locations: Arc<[crate::Location]>,
    /// Potential occurrences; empty means an unconditional synthetic selection.
    pub occurrences: Vec<crate::wiring::selection::Occurrence>,
    /// Argument expressions in schema declaration order.
    pub arguments: Vec<Expr>,
    /// Child selection indices.
    pub children: Vec<usize>,
}
/// An operation directive with arguments in schema definition order.
#[derive(Debug)]
#[cfg(feature = "operation-directives")]
pub struct OperationDirective {
    /// GraphQL directive name without `@`.
    pub name: String,
    /// Argument expressions, including missing arguments for schema defaults.
    pub arguments: Vec<Expr>,
}
#[cfg(feature = "operation-directives")]
#[derive(Debug, Default)]
pub(crate) struct ExecutableDirectives {
    pub(crate) variables: Vec<(usize, Vec<OperationDirective>)>,
    pub(crate) fields: Vec<FieldDirectives>,
}

#[cfg(feature = "operation-directives")]
#[derive(Debug)]
pub(crate) struct FieldDirectives {
    pub(crate) index: usize,
    pub(crate) first: usize,
    pub(crate) occurrences: Vec<Vec<OperationDirective>>,
}

/// Validated runtime operation. Construction belongs to a parser/validator adapter.
///
/// Interpreted plans share the original query source for their lifetime.
/// The first field error or explicit [`Self::selections`] inspection resolves
/// and caches source positions. Synthetic plans use their supplied positions.
#[derive(Debug)]
pub struct Plan {
    #[cfg(any(feature = "telemetry-operations", feature = "operation-directives"))]
    operation_name: Option<String>,
    #[cfg(feature = "operation-directives")]
    directives: Vec<OperationDirective>,
    #[cfg(feature = "operation-directives")]
    executable: ExecutableDirectives,
    schema: &'static Metadata,
    kind: Kind,
    variables: Vec<Variable>,
    selections: Vec<Selection>,
    #[cfg(feature = "interpreter")]
    query: Option<Arc<QueryPositions>>,
    #[cfg(feature = "interpreter")]
    inspected: std::sync::OnceLock<Vec<Selection>>,
    shared: Vec<(usize, usize)>,
    branch_roots: Vec<bool>,
    roots: Vec<usize>,
    introspection: bool,
}

/// A malformed parser-produced plan, rejected before binding or dispatch.
#[derive(Debug, snafu::Snafu)]
#[snafu(display("invalid_plan: {code}"))]
pub struct PlanError {
    /// Violated structural invariant.
    pub code: &'static str,
}

#[cfg(feature = "interpreter")]
fn copy_children(selections: &mut Vec<Selection>, parent: usize) {
    for slot in 0..selections[parent].children.len() {
        let child = selections[parent].children[slot];
        selections[parent].children[slot] = selections.len();
        selections.push(selections[child].clone());
    }
}

impl Plan {
    // Only the interpreter can link variants. Each target is an empty
    // composite sibling of its source with exactly the same possible owners.
    // Attaching after forest construction preserves Plan::new's tree contract.
    #[cfg(feature = "interpreter")]
    pub(crate) fn share_children(mut self, shared: Vec<(usize, usize)>) -> Self {
        if !shared.is_empty() {
            self.branch_roots.resize(self.selections.len(), false);
        }
        for &(target, source) in &shared {
            self.branch_roots[target] = true;
            self.branch_roots[source] = true;
            let fields = self.schema.fields;
            debug_assert!(source < target && self.selections[target].children.is_empty());
            debug_assert_eq!(
                fields[self.selections[target].field].objects,
                fields[self.selections[source].field].objects
            );
            let (earlier, later) = self.selections.split_at_mut(target);
            later[0].children.clone_from(&earlier[source].children);
        }
        self.shared = shared;
        self
    }

    /// Whether the operation contains `__schema` or `__type`, including skipped fields.
    #[must_use]
    pub fn uses_introspection(&self) -> bool {
        self.introspection
    }

    /// Whether roots execute concurrently or serially.
    #[must_use]
    pub fn kind(&self) -> Kind {
        self.kind
    }
    /// Retain the validated operation name. Anonymous operations use `None`.
    #[must_use]
    #[cfg(any(feature = "telemetry-operations", feature = "operation-directives"))]
    pub fn with_operation_name(mut self, name: Option<String>) -> Self {
        self.operation_name = name;
        self
    }

    /// The validated document's selected operation name, when provided by the adapter.
    #[must_use]
    #[cfg(any(feature = "telemetry-operations", feature = "operation-directives"))]
    pub fn operation_name(&self) -> Option<&str> {
        self.operation_name.as_deref()
    }
    #[cfg(feature = "operation-directives")]
    #[doc(hidden)]
    pub fn variable_definitions(&self) -> &[Variable] {
        &self.variables
    }

    #[cfg(feature = "operation-directives")]
    #[doc(hidden)]
    pub fn variable_directives(&self) -> &[(usize, Vec<OperationDirective>)] {
        &self.executable.variables
    }

    /// Authored operation directives, retaining occurrence order.
    #[must_use]
    #[cfg(feature = "operation-directives")]
    pub fn operation_directives(&self) -> &[OperationDirective] {
        &self.directives
    }
    /// Generated schema identity checked at the typed binding boundary.
    #[must_use]
    pub fn schema(&self) -> &'static Metadata {
        self.schema
    }
    /// Inspect each stored field and its source locations in collection order.
    /// Shared fields appear once. The returned slice includes all occurrences
    /// before directive evaluation. This resolves positions without cloning
    /// selections or expanding the tree used by [`Self::select`].
    pub fn selection_locations(
        &self,
    ) -> impl ExactSizeIterator<Item = (&Selection, &[crate::Location])> {
        #[cfg(feature = "interpreter")]
        let mut positions = self.query.as_ref().map(|query| query.positions());
        self.selections.iter().map(move |selection| {
            #[cfg(feature = "interpreter")]
            if let Some(remaining) = positions.as_mut() {
                let (locations, rest) = remaining.split_at(selection.occurrences.len());
                *remaining = rest;
                return (selection, locations);
            }
            (selection, selection.locations.as_ref())
        })
    }

    /// Flat selection tree indexed by [`Self::select`]. Each path through
    /// an abstract field has independent selection IDs and argument slots.
    /// The first inspection of an interpreted plan caches this expanded tree
    /// with source positions. Generated dispatch retains the compact layout.
    #[must_use]
    pub fn selections(&self) -> &[Selection] {
        #[cfg(feature = "interpreter")]
        if self.query.is_some() {
            return self.inspected.get_or_init(|| {
                let mut selections = self
                    .selection_locations()
                    .map(|(field, positions)| {
                        let mut selection = field.clone();
                        selection.locations = Arc::from(positions);
                        for (occurrence, &position) in
                            selection.occurrences.iter_mut().zip(positions)
                        {
                            occurrence.location = Some(position);
                        }
                        selection
                    })
                    .collect::<Vec<_>>();
                // Keep original IDs (especially roots) stable. Give every
                // additional parent its own copy of the complete subtree.
                let mut next = selections.len();
                for &(target, _) in &self.shared {
                    copy_children(&mut selections, target);
                }
                while next < selections.len() {
                    copy_children(&mut selections, next);
                    next += 1;
                }
                selections
            });
        }
        &self.selections
    }

    /// Generated dispatch only needs the field layout, without source positions.
    #[doc(hidden)]
    #[must_use]
    pub fn execution_selections(&self) -> &[Selection] {
        &self.selections
    }

    #[cfg(feature = "interpreter")]
    pub(crate) fn with_offsets(
        mut self,
        file: Arc<apollo_compiler::parser::SourceFile>,
        offsets: Vec<u32>,
    ) -> Self {
        debug_assert_eq!(
            offsets.len(),
            self.selections
                .iter()
                .map(|field| field.occurrences.len())
                .sum::<usize>()
        );
        self.query = Some(Arc::new(QueryPositions::new(file, offsets)));
        self
    }
    /// Root selection indices.
    #[must_use]
    pub fn roots(&self) -> &[usize] {
        &self.roots
    }
}
