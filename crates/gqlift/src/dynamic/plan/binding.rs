//! Bind request variables and arguments, then schedule included fields in execution order.

use std::sync::Arc;

#[cfg(feature = "operation-directives")]
use super::OperationDirective;
use super::{Plan, Selection};
use crate::{
    dynamic::FieldLocations,
    wiring::input::{self, Input, InputError},
};

/// Request-bound field inclusion, ordering, and interpreted query positions.
pub struct Selected<'a> {
    pub(in crate::dynamic) plan: &'a Plan,
    pub(in crate::dynamic) selections: &'a [Selection],
    pub(in crate::dynamic) order: crate::wiring::selection::Bound,
    pub(in crate::dynamic) locations: Vec<FieldLocations>,
    pub(in crate::dynamic) schedule: Vec<Step>,
    branch_roots: &'a [bool],
    branch_count: usize,
    execution_slots: Vec<usize>,
}

const EXCLUDED: usize = usize::MAX;

/// A bound subtree occupies one contiguous span in preorder. Generated
/// dispatch ends a span at each variant whose children are shared.
pub(in crate::dynamic) struct Step {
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

impl Plan {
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
