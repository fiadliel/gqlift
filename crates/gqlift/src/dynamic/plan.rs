//! Schema and plan metadata, validation, and request input binding.

use std::sync::Arc;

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
    fn validated_root(&self, kind: Kind) -> Result<usize, PlanError> {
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
        let root = match kind {
            Kind::Subscription => self
                .subscription
                .ok_or_else(|| bad("missing_subscription_root"))?,
            Kind::Query => self.query,
            Kind::Mutation => self.mutation.ok_or_else(|| bad("missing_mutation_root"))?,
        };
        for field in self.fields {
            if field.owner >= self.objects.len()
                || field.output.is_some_and(|id| id >= self.objects.len())
                || field.objects.iter().any(|&id| id >= self.objects.len())
                || (field.output.is_none() && !field.objects.is_empty())
            {
                return Err(bad("schema_type"));
            }
        }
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
#[derive(Debug)]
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
#[derive(Debug)]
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
/// Validated runtime operation. Construction belongs to a parser/validator adapter.
#[derive(Debug)]
pub struct Plan {
    #[cfg(any(feature = "telemetry-operations", feature = "operation-directives"))]
    operation_name: Option<String>,
    #[cfg(feature = "operation-directives")]
    directives: Vec<OperationDirective>,
    schema: &'static Metadata,
    kind: Kind,
    variables: Vec<Variable>,
    selections: Vec<Selection>,
    roots: Vec<usize>,
    introspection: bool,
}
/// Request-bound field inclusion, ordering, and interpreted query positions.
pub struct Selected<'a> {
    pub(super) plan: &'a Plan,
    pub(super) order: crate::wiring::selection::Bound,
    pub(super) locations: Vec<Arc<[crate::Location]>>,
    pub(super) schedule: Vec<Step>,
    // usize::MAX marks excluded selections, keeping entries one word (8 bytes
    // on 64-bit targets) rather than the two words required by Option<usize>.
    execution_slots: Vec<usize>,
}

/// A bound subtree occupies one contiguous span in preorder.
pub(super) struct Step {
    pub index: usize,
    pub len: usize,
}
impl Step {
    fn collect(order: &crate::wiring::selection::Bound, capacity: usize) -> Vec<Self> {
        fn append(index: usize, order: &crate::wiring::selection::Bound, steps: &mut Vec<Step>) {
            let start = steps.len();
            steps.push(Step { index, len: 0 });
            for &child in order.fields(index + 1) {
                append(child, order, steps);
            }
            steps[start].len = steps.len() - start;
        }
        let mut steps = if order.fields(0).is_empty() {
            Vec::new()
        } else {
            Vec::with_capacity(capacity)
        };
        for &root in order.fields(0) {
            append(root, order, &mut steps);
        }
        steps
    }
}
impl Selected<'_> {
    /// Destination order for bound execution, shared by queries, mutations, and events.
    #[doc(hidden)]
    pub fn execution_fields(&self) -> impl ExactSizeIterator<Item = usize> + '_ {
        self.schedule.iter().map(|step| step.index)
    }
    /// Position of a plan selection in the bound execution schedule.
    /// Excluded selections and descendants of excluded fields have no slot.
    #[doc(hidden)]
    #[must_use]
    pub fn execution_slot(&self, index: usize) -> Option<usize> {
        self.execution_slots
            .get(index)
            .copied()
            .filter(|&slot| slot != usize::MAX)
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
        let selection = &self.plan.selections[index];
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
        let bad = |code| PlanError { code };
        let expressions = bound_expressions(
            variables
                .iter_mut()
                .map(|v| &mut v.default)
                .chain(selections.iter_mut().flat_map(|s| &mut s.arguments)),
        );
        let mut valid_types = true;
        for variable in &mut variables {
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
        let root = schema.validated_root(kind)?;
        if kind == Kind::Subscription && roots.len() != 1 {
            return Err(bad("subscription_root_count"));
        }
        let mut variable_names = std::collections::HashSet::new();
        for variable in &variables {
            if !variable_names.insert(variable.name.as_str()) {
                return Err(bad("duplicate_variable"));
            }
            if !check_expr(&variable.default, 0) {
                return Err(bad("default_variable"));
            }
        }
        let mut seen = vec![false; selections.len()];
        let root_types = [root];
        let mut pending = vec![(roots.as_slice(), root_types.as_slice(), 1)];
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
                check_conditions(selected, &mut variables)?;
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
        Ok(Self {
            #[cfg(any(feature = "telemetry-operations", feature = "operation-directives"))]
            operation_name: None,
            #[cfg(feature = "operation-directives")]
            directives: Vec::new(),
            schema,
            kind,
            variables,
            selections,
            roots,
            introspection,
        })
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
    /// Immutable, checked selections in document order.
    #[must_use]
    pub fn selections(&self) -> &[Selection] {
        &self.selections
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
    ///
    /// # Panics
    /// The variables must contain every declared slot.
    #[must_use]
    pub fn select(&self, variables: &[Input<input::Value<'_>>]) -> Selected<'_> {
        assert_eq!(variables.len(), self.variables.len());
        let mut parents = vec![0; self.selections.len()];
        let mut fallback = vec![0; self.selections.len()];
        for (rank, &root) in self.roots.iter().enumerate() {
            fallback[root] = rank;
        }
        for (index, selected) in self.selections.iter().enumerate() {
            for (rank, &child) in selected.children.iter().enumerate() {
                parents[child] = index + 1;
                fallback[child] = rank;
            }
        }
        let mut ranks = Vec::with_capacity(self.selections.len());
        let mut locations = Vec::with_capacity(self.selections.len());
        for (index, selected) in self.selections.iter().enumerate() {
            if selected.occurrences.is_empty() {
                ranks.push(fallback[index]);
                locations.push(Arc::clone(&selected.locations));
                continue;
            }
            let mut included = selected
                .occurrences
                .iter()
                .filter(|occurrence| {
                    occurrence.tests.iter().all(|test| {
                        crate::wiring::selection::test(&variables[test.variable], test.expected)
                    })
                })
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
            locations.push(positions.into());
        }
        let order = crate::wiring::selection::Bound::new(&parents, ranks);
        let schedule = Step::collect(&order, self.selections.len());
        let mut execution_slots = if schedule.is_empty() {
            Vec::new()
        } else {
            vec![usize::MAX; self.selections.len()]
        };
        for (slot, step) in schedule.iter().enumerate() {
            execution_slots[step.index] = slot;
        }
        Selected {
            plan: self,
            order,
            locations,
            schedule,
            execution_slots,
        }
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
        let selected = &self.selections[selection];
        let definitions = self.schema.fields[selected.field].arguments;
        let values = selected
            .arguments
            .iter()
            .map(|expr| expr.evaluate(variables));
        input::bind_evaluated_arguments(definitions, values, scalars)
    }
}
