//! Construct plans and validate the selection forest and its input expressions.

#[cfg(feature = "operation-directives")]
use super::{ExecutableDirectives, OperationDirective};
use super::{Expr, InputType, Metadata, Plan, PlanError, Selection, Variable};
use crate::{
    nesting::{MAX_DEPTH, Nested},
    operation::Kind,
    wiring::input::{self, TypeKind, TypeShape},
};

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

#[bon::bon]
impl Plan {
    /// Configure a selection forest produced by a parser adapter.
    /// The adapter must validate GraphQL syntax and field and argument compatibility.
    #[builder(finish_fn(doc {
        /// Check the plan against its generated schema.
        ///
        /// # Errors
        /// Rejects invalid metadata, IDs, owners, child shapes, argument slots,
        /// variable references, duplicate occurrences, cycles and unreachable selections.
        /// Selection paths and nested expression containers are limited to 128 levels.
    }))]
    pub fn builder(
        #[builder(start_fn)] schema: &'static Metadata,
        #[builder(start_fn)] kind: Kind,
        #[cfg(feature = "interpreter")]
        #[builder(field)]
        from_interpreter: bool,
        /// Variable slots in declaration order. Defaults to no variables.
        #[builder(default)]
        mut variables: Vec<Variable>,
        /// All selections indexed by their IDs.
        mut selections: Vec<Selection>,
        /// Top-level selection IDs in execution order.
        roots: Vec<usize>,
        /// Whether the original operation contains `__schema` or `__type`, including
        /// reachable fragments. Compute this before pruning any selections.
        introspection: bool,
        #[cfg(any(feature = "telemetry-operations", feature = "operation-directives"))]
        /// The validated name of the selected operation. Omit for anonymous operations.
        /// To pass an explicit absence, use `.maybe_operation_name(None::<String>)`.
        #[builder(into)]
        operation_name: Option<String>,
        #[cfg(feature = "operation-directives")]
        /// Validated operation directives in source order.
        #[builder(default)]
        mut operation_directives: Vec<OperationDirective>,
    ) -> Result<Self, PlanError> {
        #[cfg(not(feature = "interpreter"))]
        let from_interpreter = false;
        let check_inputs = !from_interpreter || cfg!(any(debug_assertions, test));
        // Drain every excessively deep tree before returning any validation error.
        #[cfg(feature = "operation-directives")]
        let directive_depth = bound_expressions(
            operation_directives
                .iter_mut()
                .flat_map(|d| &mut d.arguments),
        );
        if check_inputs {
            Self::bound_inputs(&mut variables, &mut selections)?;
        }
        #[cfg(feature = "operation-directives")]
        directive_depth?;
        let mut plan = Self {
            #[cfg(any(feature = "telemetry-operations", feature = "operation-directives"))]
            operation_name,
            #[cfg(feature = "operation-directives")]
            directives: operation_directives,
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
        };
        if !from_interpreter {
            schema.validate()?;
        }
        // Subscription root restrictions go beyond Apollo validation.
        if check_inputs || kind == Kind::Subscription {
            plan.validate_structure()?;
        }
        #[cfg(feature = "operation-directives")]
        if !plan
            .directives
            .iter()
            .flat_map(|d| &d.arguments)
            .all(|expr| check_expr(expr, plan.variables.len()))
        {
            return Err(PlanError {
                code: "directive_variable_id",
            });
        }
        Ok(plan)
    }

    // The interpreter validates metadata at construction and collects a bounded
    // forest from a validated document. Recheck it in debug and unit test builds.
    #[cfg(feature = "interpreter")]
    pub(crate) fn from_interpreter(schema: &'static Metadata, kind: Kind) -> PlanBuilder {
        let mut builder = Self::builder(schema, kind);
        builder.from_interpreter = true;
        builder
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
}
