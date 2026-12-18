//! Completion paths, error collection, and null failures.

use std::{mem::DropGuard, sync::Arc};

use snafu::IntoError;

use super::Node;
use crate::{FieldError, Location, PathSegment, ResolverError};

/// Whether completion requires the parent to become null.
///
/// Errors are collected separately. A nullable boundary can record errors and
/// return `Complete` after replacing its own value with null.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionStatus {
    /// The parent can retain this value, including a null at a nullable boundary.
    Complete,
    /// A non-null value failed; propagate null to the parent.
    PropagateNull,
}

impl CompletionStatus {
    /// Whether null must propagate to the parent.
    #[must_use]
    #[inline]
    pub const fn propagates_null(self) -> bool {
        matches!(self, Self::PropagateNull)
    }

    /// Retain null propagation from any sibling without skipping later completion.
    #[inline]
    pub fn merge(&mut self, next: Self) {
        if next.propagates_null() {
            *self = Self::PropagateNull;
        }
    }
}

/// A response key from static operation metadata or an owned runtime plan.
#[derive(Clone, Debug)]
pub enum FieldKey {
    /// Registered-operation key, shared without allocation.
    Static(&'static str),
    /// Interpreted-operation key, retained by shared ownership.
    Runtime(Arc<str>),
}
impl AsRef<str> for FieldKey {
    fn as_ref(&self) -> &str {
        match self {
            Self::Static(key) => key,
            Self::Runtime(key) => key,
        }
    }
}
impl From<&'static str> for FieldKey {
    fn from(key: &'static str) -> Self {
        Self::Static(key)
    }
}
impl From<Arc<str>> for FieldKey {
    fn from(key: Arc<str>) -> Self {
        Self::Runtime(key)
    }
}

enum PathPart {
    Field(FieldKey),
    Index(usize),
}

/// Error collection with one traversal path, copied only when recording an error.
#[derive(bon::Builder)]
pub struct Completion<'a> {
    errors: &'a mut Vec<FieldError>,
    #[builder(skip)]
    path: Vec<PathPart>,
    #[builder(skip)]
    locations: Option<crate::dynamic::FieldLocations>,
    #[builder(default)]
    on_error: crate::execution::ErrorBehavior,
}

impl Completion<'_> {
    /// Complete one serial root, reusing the traversal path across roots.
    /// Debug builds verify the clean fast path against full completion.
    #[inline]
    pub fn mutation_root(
        &mut self,
        clean: bool,
        run: impl FnOnce(&mut Self) -> CompletionStatus,
    ) -> CompletionStatus {
        if !clean {
            return run(self);
        }
        if cfg!(debug_assertions) {
            let before = self.errors.len();
            let status = run(self);
            debug_assert!(
                !status.propagates_null() && self.errors.len() == before,
                "clean mutation root must produce no completion failures"
            );
        }
        CompletionStatus::Complete
    }

    pub(super) fn failure_status(&self) -> CompletionStatus {
        match self.on_error {
            crate::execution::ErrorBehavior::Propagate => CompletionStatus::PropagateNull,
            crate::execution::ErrorBehavior::Null => CompletionStatus::Complete,
        }
    }

    /// Complete a field without query locations, including registered selections.
    pub fn field(
        &mut self,
        key: impl Into<FieldKey>,
        run: impl FnOnce(&mut Self) -> CompletionStatus,
    ) -> CompletionStatus {
        // Generated callbacks can capture every descendant column. Keep them
        // in one frame per field, even in unoptimized builds.
        run(&mut self.enter_field(key.into(), None))
    }

    /// Complete a field with the query positions of all merged occurrences.
    /// Pass `None` when client query text is unavailable.
    /// Restores the traversal path and locations even if the callback panics.
    pub fn field_at(
        &mut self,
        key: impl Into<FieldKey>,
        locations: Option<Arc<[Location]>>,
        run: impl FnOnce(&mut Self) -> CompletionStatus,
    ) -> CompletionStatus {
        run(&mut self.enter_field(
            key.into(),
            locations.map(crate::dynamic::FieldLocations::Known),
        ))
    }

    pub(crate) fn field_with_locations(
        &mut self,
        key: impl Into<FieldKey>,
        locations: Option<crate::dynamic::FieldLocations>,
        run: impl FnOnce(&mut Self) -> CompletionStatus,
    ) -> CompletionStatus {
        run(&mut self.enter_field(key.into(), locations))
    }

    fn enter_field(
        &mut self,
        key: FieldKey,
        locations: Option<crate::dynamic::FieldLocations>,
    ) -> impl std::ops::DerefMut<Target = &mut Self> {
        self.path.push(PathPart::Field(key));
        let previous = std::mem::replace(&mut self.locations, locations);
        DropGuard::new(self, |cx| {
            cx.locations = previous;
            cx.path.pop();
        })
    }

    pub(super) fn index(
        &mut self,
        index: usize,
        run: impl FnOnce(&mut Self) -> CompletionStatus,
    ) -> CompletionStatus {
        self.path.push(PathPart::Index(index));
        let mut completion = DropGuard::new(self, |cx| {
            cx.path.pop();
        });
        run(&mut completion)
    }

    pub(super) fn error(&mut self, error: ResolverError) {
        self.errors.push(
            crate::error::FieldSnafu {
                locations: self
                    .locations
                    .as_ref()
                    .map_or_default(crate::dynamic::FieldLocations::resolve),
                path: self
                    .path
                    .iter()
                    .map(|part| match part {
                        PathPart::Field(FieldKey::Static(key)) => PathSegment::Field(key),
                        PathPart::Field(FieldKey::Runtime(key)) => {
                            PathSegment::OwnedField(key.to_string())
                        }
                        PathPart::Index(index) => PathSegment::Index(*index),
                    })
                    .collect::<Vec<_>>(),
            }
            .into_error(error),
        );
    }
}

pub(super) fn failure<L>(node: &mut Node<L>, cx: &mut Completion<'_>) -> CompletionStatus {
    match node {
        Node::Error(error) => {
            if let Some(error) = error.take() {
                cx.error(error);
            }
            *node = Node::Null;
            CompletionStatus::PropagateNull
        }
        Node::Null => {
            cx.error(ResolverError::new(
                "Cannot return null for a non-nullable field.",
                "required_field_null",
            ));
            CompletionStatus::PropagateNull
        }
        _ => CompletionStatus::Complete,
    }
}
