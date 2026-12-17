//! Schema and plan metadata, validation, and request input binding.

use std::sync::Arc;

use super::FieldLocations;
#[cfg(feature = "interpreter")]
use super::locations::QueryPositions;

use crate::{
    nesting::{MAX_DEPTH, Nested},
    operation::Kind,
    wiring::input::{self, Input, InputError, TypeKind, TypeShape},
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
/// Request-bound field inclusion, ordering, and interpreted query positions.
pub struct Selected<'a> {
    pub(super) plan: &'a Plan,
    pub(super) selections: &'a [Selection],
    pub(super) order: crate::wiring::selection::Bound,
    pub(super) locations: Vec<FieldLocations>,
    pub(super) schedule: Vec<Step>,
    branch_roots: &'a [bool],
    branch_count: usize,
    execution_slots: Vec<usize>,
}

const EXCLUDED: usize = usize::MAX;

/// A bound subtree occupies one contiguous span in preorder. Generated
/// dispatch ends a span at each variant whose children are shared.
pub(super) struct Step {
    pub index: usize,
    pub len: usize,
}
impl Step {
    fn collect(
        order: &crate::wiring::selection::Bound,
        capacity: usize,
        roots: &[bool],
    ) -> Vec<Self> {
        fn append(
            index: usize,
            order: &crate::wiring::selection::Bound,
            roots: &[bool],
            steps: &mut Vec<Step>,
        ) {
            let start = steps.len();
            steps.push(Step { index, len: 1 });
            if roots.get(index) == Some(&true) {
                return;
            }
            for &child in order.fields(index + 1) {
                append(child, order, roots, steps);
            }
            steps[start].len = steps.len() - start;
        }
        let mut steps = if order.fields(0).is_empty() {
            Vec::new()
        } else {
            Vec::with_capacity(capacity)
        };
        for &root in order.fields(0) {
            append(root, order, roots, &mut steps);
        }
        steps
    }
}
impl<'a> Selected<'a> {
    #[cfg(feature = "operation-directives")]
    #[doc(hidden)]
    #[must_use]
    pub fn occurrences(&self, index: usize) -> crate::wiring::directives::Occurrences {
        crate::wiring::directives::Occurrences::new(
            index,
            self.locations[index].indices().len().max(1),
        )
    }

    #[cfg(feature = "operation-directives")]
    #[doc(hidden)]
    pub fn field_directives(&self) -> impl Iterator<Item = (usize, &'a [OperationDirective])> + '_ {
        self.plan.executable.fields.iter().flat_map(|field| {
            self.locations[field.index]
                .indices()
                .iter()
                .map(move |&i| (field.index, field.occurrences[i - field.first].as_slice()))
        })
    }

    fn new(
        plan: &'a Plan,
        selections: &'a [Selection],
        order: crate::wiring::selection::Bound,
        locations: Vec<FieldLocations>,
        branch_roots: &'a [bool],
    ) -> Self {
        let schedule = Step::collect(&order, selections.len(), branch_roots);
        let mut branch_count = 0;
        let execution_slots = if schedule.is_empty() {
            Vec::new()
        } else {
            let mut slots = vec![EXCLUDED; selections.len()];
            for (slot, step) in schedule.iter().enumerate() {
                debug_assert_eq!(slots[step.index], EXCLUDED);
                slots[step.index] = slot;
                if branch_roots.get(step.index) == Some(&true) {
                    branch_count += 1;
                }
            }
            slots
        };
        Self {
            plan,
            selections,
            order,
            locations,
            schedule,
            branch_roots,
            branch_count,
            execution_slots,
        }
    }

    /// Destination order for bound execution, shared by queries, mutations, and events.
    pub fn execution_fields(&self) -> impl ExactSizeIterator<Item = usize> + '_ {
        self.schedule.iter().map(|step| step.index)
    }
    /// Number of active incremental storage roots in the flat schedule.
    #[doc(hidden)]
    #[must_use]
    pub fn branch_count(&self) -> usize {
        self.branch_count
    }
    /// Whether this selection starts incremental child storage.
    #[doc(hidden)]
    #[must_use]
    pub fn branching(&self, index: usize) -> bool {
        self.branch_roots.get(index) == Some(&true)
    }
    /// Scheduled positions for a selection. Each selection has at most one slot.
    pub fn execution_slots(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        self.execution_slot(index).into_iter()
    }
    /// Unique position in the bound schedule, or None for unscheduled fields.
    #[must_use]
    pub fn execution_slot(&self, index: usize) -> Option<usize> {
        self.execution_slots
            .get(index)
            .copied()
            .filter(|&slot| slot != EXCLUDED)
    }
    /// Subscription destination order; equivalent to `execution_fields`.
    #[doc(hidden)]
    pub fn event_fields(&self) -> impl ExactSizeIterator<Item = usize> + '_ {
        self.execution_fields()
    }
}

impl crate::lookahead::Source for Selected<'_> {
    fn children(&self, index: usize) -> &[usize] {
        self.order.fields(index + 1)
    }

    fn info(&self, index: usize) -> crate::lookahead::Info<'_> {
        let selection = &self.selections[index];
        let field = &self.plan.schema.fields[selection.field];
        crate::lookahead::Info {
            owner: self.plan.schema.objects[field.owner],
            name: field.name,
            key: &selection.key,
        }
    }
}
/// A malformed parser-produced plan, rejected before binding or dispatch.
#[derive(Debug, snafu::Snafu)]
#[snafu(display("invalid_plan: {code}"))]
pub struct PlanError {
    /// Violated structural invariant.
    pub code: &'static str,
}
fn check_conditions(selected: &Selection, variables: &mut [Variable]) -> Result<(), PlanError> {
    fn boolean(ty: &dyn TypeShape) -> bool {
        match ty.kind() {
            TypeKind::Scalar(input::Scalar::Boolean) => true,
            TypeKind::Nullable(inner) => boolean(inner),
            _ => false,
        }
    }
    for occurrence in &selected.occurrences {
        if occurrence.tests.iter().any(|test| {
            variables
                .get(test.variable)
                .is_none_or(|variable| !boolean(&variable.ty))
        }) {
            return Err(PlanError {
                code: "condition_variable",
            });
        }
        // Enforce the Boolean! use during binding for plans from any adapter,
        // including variables declared nullable with an operation default.
        for test in &occurrence.tests {
            variables[test.variable].ty = InputType::Scalar(input::Scalar::Boolean);
        }
        if occurrence
            .location
            .is_some_and(|location| location.line == 0 || location.column == 0)
        {
            return Err(PlanError {
                code: "field_location",
            });
        }
    }
    Ok(())
}
// Inspect all owned expressions before any early return. Even dropping an
// unchecked adapter tree recursively can exceed the thread stack.
fn bound_expressions<'a>(expressions: impl Iterator<Item = &'a mut Expr>) -> Result<(), PlanError> {
    let mut valid = true;
    for expr in expressions {
        if !expr.fits(MAX_DEPTH) {
            std::mem::replace(expr, Expr::Missing).discard();
            valid = false;
        }
    }
    valid.then_some(()).ok_or(PlanError {
        code: "expression_depth",
    })
}

fn check_expr(expr: &Expr, count: usize) -> bool {
    match expr {
        Expr::Variable(index) => *index < count,
        Expr::List(items) => items.iter().all(|item| check_expr(item, count)),
        Expr::Object(fields) => fields.iter().all(|(_, value)| check_expr(value, count)),
        _ => true,
    }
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
    /// Check a parser-produced selection forest against its generated schema.
    /// This checks execution structure, not GraphQL language validation or
    /// field/argument compatibility. The adapter must perform those checks first.
    ///
    /// `introspection` must describe whether the original selected operation contains
    /// `__schema` or `__type`, including reachable fragments and fields removed by
    /// pruning. The adapter must compute it before pruning; this constructor does
    /// not infer it from the remaining selections.
    ///
    /// # Errors
    /// Rejects bad IDs, owners, child shapes, argument slots, variable references,
    /// duplicate occurrences, cycles, and unreachable selections. Selection paths
    /// and nested expression containers are limited to 128 levels each.
    pub fn new(
        schema: &'static Metadata,
        kind: Kind,
        mut variables: Vec<Variable>,
        mut selections: Vec<Selection>,
        roots: Vec<usize>,
        introspection: bool,
    ) -> Result<Self, PlanError> {
        Self::bound_inputs(&mut variables, &mut selections)?;
        let mut plan = Self::assemble(schema, kind, variables, selections, roots, introspection);
        schema.validate()?;
        plan.validate_structure()?;
        Ok(plan)
    }

    // Interpreter construction checks the metadata. Apollo validates variables,
    // operation_variables strengthens condition types, and collect groups keys
    // per owner and builds a depth-bounded forest with fresh selection IDs.
    #[cfg(feature = "interpreter")]
    pub(crate) fn from_interpreter(
        schema: &'static Metadata,
        kind: Kind,
        variables: Vec<Variable>,
        selections: Vec<Selection>,
        roots: Vec<usize>,
        introspection: bool,
    ) -> Result<Self, PlanError> {
        let mut plan = Self::assemble(schema, kind, variables, selections, roots, introspection);
        // Run the adapter checks in release unit tests too. Integration tests
        // exercise the production path with the public validator as an oracle.
        if cfg!(any(debug_assertions, test)) {
            Self::bound_inputs(&mut plan.variables, &mut plan.selections)?;
        }
        // Subscription root restrictions are execution rules beyond Apollo's
        // validation. Keep them fallible even in optimized builds.
        if cfg!(any(debug_assertions, test)) || kind == Kind::Subscription {
            plan.validate_structure()?;
        }
        Ok(plan)
    }

    fn bound_inputs(
        variables: &mut [Variable],
        selections: &mut [Selection],
    ) -> Result<(), PlanError> {
        let bad = |code| PlanError { code };
        let expressions = bound_expressions(
            variables
                .iter_mut()
                .map(|v| &mut v.default)
                .chain(selections.iter_mut().flat_map(|s| &mut s.arguments)),
        );
        let mut valid_types = true;
        for variable in variables {
            if !variable.ty.fits(MAX_DEPTH) {
                std::mem::replace(&mut variable.ty, InputType::Scalar(input::Scalar::Int))
                    .discard();
                valid_types = false;
            }
        }
        expressions?;
        if !valid_types {
            return Err(bad("variable_type_depth"));
        }
        Ok(())
    }

    fn validate_structure(&mut self) -> Result<(), PlanError> {
        let schema = self.schema;
        let kind = self.kind;
        let root = schema.root(kind)?;
        let variables = &mut self.variables;
        let selections = &self.selections;
        let roots = self.roots.as_slice();
        let bad = |code| PlanError { code };
        if kind == Kind::Subscription && roots.len() != 1 {
            return Err(bad("subscription_root_count"));
        }
        let mut variable_names = std::collections::HashSet::new();
        for variable in variables.iter() {
            if !variable_names.insert(variable.name.as_str()) {
                return Err(bad("duplicate_variable"));
            }
            if !check_expr(&variable.default, 0) {
                return Err(bad("default_variable"));
            }
        }
        let mut seen = vec![false; selections.len()];
        let root_types = [root];
        let mut pending = vec![(roots, root_types.as_slice(), 1)];
        while let Some((siblings, owners, depth)) = pending.pop() {
            if depth > MAX_DEPTH && !siblings.is_empty() {
                return Err(bad("field_depth"));
            }
            let mut keys = std::collections::HashSet::new();
            for &index in siblings {
                let selected = selections.get(index).ok_or_else(|| bad("selection_id"))?;
                if std::mem::replace(&mut seen[index], true) {
                    return Err(bad("repeated_selection"));
                }
                let field = schema
                    .fields
                    .get(selected.field)
                    .ok_or_else(|| bad("field_id"))?;
                if !owners.contains(&field.owner) {
                    return Err(bad("field_owner"));
                }
                if !keys.insert((field.owner, selected.key.as_ref())) {
                    return Err(bad("response_key"));
                }
                if selected
                    .locations
                    .iter()
                    .any(|location| location.line == 0 || location.column == 0)
                {
                    return Err(bad("field_location"));
                }
                if kind == Kind::Subscription
                    && owners == root_types.as_slice()
                    && (field.name.starts_with("__")
                        || selected
                            .occurrences
                            .iter()
                            .any(|occurrence| !occurrence.tests.is_empty()))
                {
                    return Err(bad("subscription_root_selection"));
                }
                check_conditions(selected, variables)?;
                if selected.arguments.len() != field.arguments.len() {
                    return Err(bad("argument_slots"));
                }
                if !selected
                    .arguments
                    .iter()
                    .all(|expr| check_expr(expr, variables.len()))
                {
                    return Err(bad("variable_id"));
                }
                if field.output.is_some() {
                    pending.push((&selected.children, field.objects, depth + 1));
                } else if !selected.children.is_empty() {
                    return Err(bad("scalar_children"));
                }
            }
        }
        if seen.contains(&false) {
            return Err(bad("unreachable_selection"));
        }
        Ok(())
    }

    fn assemble(
        schema: &'static Metadata,
        kind: Kind,
        variables: Vec<Variable>,
        selections: Vec<Selection>,
        roots: Vec<usize>,
        introspection: bool,
    ) -> Self {
        Self {
            #[cfg(any(feature = "telemetry-operations", feature = "operation-directives"))]
            operation_name: None,
            #[cfg(feature = "operation-directives")]
            directives: Vec::new(),
            #[cfg(feature = "operation-directives")]
            executable: ExecutableDirectives::default(),
            schema,
            kind,
            variables,
            selections,
            #[cfg(feature = "interpreter")]
            query: None,
            #[cfg(feature = "interpreter")]
            inspected: std::sync::OnceLock::new(),
            shared: Vec::new(),
            branch_roots: Vec::new(),
            roots,
            introspection,
        }
    }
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
    /// Attach validated operation directives from the parser adapter.
    ///
    /// # Errors
    /// Rejects expressions referring to undeclared variable slots.
    #[cfg(feature = "operation-directives")]
    pub fn with_operation_directives(
        mut self,
        mut directives: Vec<OperationDirective>,
    ) -> Result<Self, PlanError> {
        bound_expressions(directives.iter_mut().flat_map(|d| &mut d.arguments))?;
        if !directives.iter().all(|directive| {
            directive
                .arguments
                .iter()
                .all(|expr| check_expr(expr, self.variables.len()))
        }) {
            return Err(PlanError {
                code: "directive_variable_id",
            });
        }
        self.directives = directives;
        Ok(self)
    }
    #[cfg(all(feature = "operation-directives", feature = "interpreter"))]
    pub(crate) fn with_executable_directives(
        mut self,
        mut data: ExecutableDirectives,
    ) -> Result<Self, PlanError> {
        let variables = data.variables.iter_mut().flat_map(|(_, ds)| ds);
        let fields = data
            .fields
            .iter_mut()
            .flat_map(|field| field.occurrences.iter_mut().flatten());
        bound_expressions(variables.chain(fields).flat_map(|d| &mut d.arguments))?;
        self.executable = data;
        Ok(self)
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

    /// Coerce every variable before constructing resolver work.
    ///
    /// # Errors
    /// Returns a request error for invalid variable input.
    pub fn decode_variables<'a>(
        &'a self,
        variables: &'a (impl input::VariableValues + ?Sized),
    ) -> Result<Vec<Input<input::Value<'a>>>, InputError> {
        self.decode_variables_cached(variables, &mut input::NoCache)
    }

    /// Bind variables with schema-generated typed scalar storage.
    #[doc(hidden)]
    pub fn decode_variables_cached<'a>(
        &'a self,
        variables: &'a (impl input::VariableValues + ?Sized),
        scalars: &mut impl input::ScalarCache<'a>,
    ) -> Result<Vec<Input<input::Value<'a>>>, InputError> {
        variables.validate()?;
        self.variables
            .iter()
            .map(|variable| {
                let value =
                    crate::input::bounded_variable(&variable.name, variables.get(&variable.name)?)?;
                input::coerce_input_cached(
                    &variable.name,
                    &variable.ty,
                    value,
                    || variable.default.evaluate(&[]),
                    scalars,
                )
                .map_err(|error| error.for_variable(&variable.ty))
            })
            .collect()
    }
    /// Evaluate directive conditions after variable coercion, without resolver work.
    /// Custom dispatchers should bind arguments by [`Self::selections`] index
    /// and supply one destination per [`Selected::execution_fields`] entry.
    /// Shared subtrees are expanded once, even for excluded fields, so IDs
    /// stay stable across requests with different variables.
    ///
    /// # Panics
    /// The variables must contain every declared slot.
    #[must_use]
    pub fn select(&self, variables: &[Input<input::Value<'_>>]) -> Selected<'_> {
        self.bind_order(variables, false)
    }

    /// Generated adapters bind compact selections and supply child destinations
    /// incrementally below shared branches.
    #[doc(hidden)]
    #[must_use]
    pub fn select_for_dispatch(&self, variables: &[Input<input::Value<'_>>]) -> Selected<'_> {
        self.bind_order(variables, !self.shared.is_empty())
    }

    fn bind_order(&self, variables: &[Input<input::Value<'_>>], branching: bool) -> Selected<'_> {
        assert_eq!(variables.len(), self.variables.len());
        let flat = !branching && !self.shared.is_empty();
        let selections = if flat {
            self.selections()
        } else {
            &self.selections
        };
        let mut parents = vec![0; selections.len()];
        let mut fallback = vec![0; selections.len()];
        for (rank, &root) in self.roots.iter().enumerate() {
            fallback[root] = rank;
        }
        for (index, selected) in selections.iter().enumerate() {
            for (rank, &child) in selected.children.iter().enumerate() {
                // The first variant is the canonical owner of shared children.
                if parents[child] == 0 {
                    parents[child] = index + 1;
                }
                fallback[child] = rank;
            }
        }
        let mut ranks = Vec::with_capacity(selections.len());
        let mut locations = Vec::with_capacity(selections.len());
        #[cfg(feature = "interpreter")]
        let mut base = 0;
        for (index, selected) in selections.iter().enumerate() {
            if selected.occurrences.is_empty() {
                ranks.push(fallback[index]);
                locations.push(FieldLocations::Known(Arc::clone(&selected.locations)));
                continue;
            }
            let active = |occurrence: &crate::wiring::selection::Occurrence| {
                occurrence.tests.iter().all(|test| {
                    crate::wiring::selection::test(&variables[test.variable], test.expected)
                })
            };
            #[cfg(feature = "interpreter")]
            if !flat && let Some(query) = &self.query {
                // The interpreter stores occurrences in collection order.
                let start = base;
                base += selected.occurrences.len();
                let mut included = selected
                    .occurrences
                    .iter()
                    .enumerate()
                    .filter(|(_, occurrence)| active(occurrence));
                let Some((first, occurrence)) = included.next() else {
                    ranks.push(usize::MAX);
                    locations.push(FieldLocations::Known(Arc::default()));
                    continue;
                };
                ranks.push(occurrence.position);
                let first = start + first;
                locations.push(if let Some((second, _)) = included.next() {
                    let indices = [first, start + second]
                        .into_iter()
                        .chain(included.map(|(i, _)| start + i))
                        .collect();
                    FieldLocations::merged(query, indices)
                } else {
                    FieldLocations::Single(Arc::clone(query), first)
                });
                continue;
            }
            let mut included = selected
                .occurrences
                .iter()
                .filter(|o| active(o))
                .collect::<Vec<_>>();
            included.sort_by_key(|occurrence| occurrence.position);
            ranks.push(
                included
                    .first()
                    .map_or(usize::MAX, |occurrence| occurrence.position),
            );
            let mut positions = Vec::new();
            for occurrence in included {
                if let Some(location) = occurrence.location
                    && !positions.contains(&location)
                {
                    positions.push(location);
                }
            }
            locations.push(FieldLocations::Known(positions.into()));
        }
        let mut order = crate::wiring::selection::Bound::new(&parents, ranks);
        let branch_roots = if branching {
            for &(target, source) in &self.shared {
                order.copy_group(source + 1, target + 1);
            }
            self.branch_roots.as_slice()
        } else {
            &[]
        };
        Selected::new(self, selections, order, locations, branch_roots)
    }

    /// Bind one field using schema defaults and runtime expressions.
    ///
    /// # Errors
    /// Argument failures belong to this field's completion, not request failure.
    ///
    /// # Panics
    /// Panics if `selection` is out of bounds or `variables` lacks a referenced slot.
    pub fn arguments<'a>(
        &'a self,
        selection: usize,
        variables: &[Input<input::Value<'a>>],
    ) -> Result<Vec<Input<input::Value<'a>>>, InputError> {
        self.arguments_cached(selection, variables, &mut input::NoCache)
    }

    /// Bind arguments while reusing already-parsed scalar variables.
    #[doc(hidden)]
    pub fn arguments_cached<'a>(
        &'a self,
        selection: usize,
        variables: &[Input<input::Value<'a>>],
        scalars: &mut impl input::ScalarCache<'a>,
    ) -> Result<Vec<Input<input::Value<'a>>>, InputError> {
        // Expansion only appends copies and rewrites child IDs. Original
        // argument expressions are identical in both layouts.
        let selected = self
            .selections
            .get(selection)
            .unwrap_or_else(|| &self.selections()[selection]);
        let definitions = self.schema.fields[selected.field].arguments;
        let values = selected
            .arguments
            .iter()
            .map(|expr| expr.evaluate(variables));
        input::bind_evaluated_arguments(definitions, values, scalars)
    }
}
