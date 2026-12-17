//! Request-time inclusion and order shared by registered and interpreted work.

use crate::input::{Input, Value};

/// A directive test against an already coerced Boolean variable.
#[derive(Clone, Debug)]
pub struct Test {
    /// Slot in the operation's variable buffer.
    pub variable: usize,
    /// Whether the variable must be true or false.
    pub expected: bool,
}
/// One potential field occurrence before request-time collection.
#[derive(Clone, Debug)]
pub struct Occurrence {
    /// Conjunction of inherited and local directive tests.
    pub tests: Vec<Test>,
    /// Position within the concrete selection group.
    pub position: usize,
    /// Position in client query text, when available.
    pub location: Option<crate::Location>,
}
/// Compare a directive's variable with its required Boolean value.
#[must_use]
pub fn test(value: &Input<Value<'_>>, expected: bool) -> bool {
    matches!(value, Input::Value(Value::Boolean(true))) == expected
}
/// Included field indices in each selection set, in first-included order.
#[derive(Clone, Debug)]
pub struct Bound {
    ranks: Vec<usize>,
    groups: Vec<Vec<usize>>,
}
impl Bound {
    /// Build groups: zero is the root; field n's children belong to group n + 1.
    /// An omitted field has rank `usize::MAX`.
    ///
    /// # Panics
    /// Parent and rank lengths must agree, and group IDs must be in range.
    #[must_use]
    pub fn new(parents: &[usize], ranks: Vec<usize>) -> Self {
        assert_eq!(parents.len(), ranks.len());
        let mut groups = vec![Vec::new(); ranks.len() + 1];
        for (index, (&parent, &rank)) in parents.iter().zip(&ranks).enumerate() {
            if rank != usize::MAX {
                groups[parent].push(index);
            }
        }
        for group in &mut groups {
            group.sort_unstable_by_key(|&index| (ranks[index], index));
        }
        Self { ranks, groups }
    }
    pub(crate) fn copy_group(&mut self, source: usize, target: usize) {
        debug_assert_eq!(self.groups[target], [] as [usize; 0]);
        self.groups[target] = self.groups[source].clone();
    }
    /// Whether a potential field has any included occurrence.
    ///
    /// # Panics
    /// The index must refer to a potential field.
    #[must_use]
    pub fn active(&self, index: usize) -> bool {
        self.ranks[index] != usize::MAX
    }
    /// Ordered included fields for one selection group.
    ///
    /// # Panics
    /// The group must be the root or a potential field's child group.
    #[must_use]
    pub fn fields(&self, group: usize) -> &[usize] {
        &self.groups[group]
    }
}
