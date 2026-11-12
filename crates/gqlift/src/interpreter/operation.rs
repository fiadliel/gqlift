use apollo_compiler::{ExecutableDocument, Node, executable::Operation, validation::Valid};
use gqlift_frontend::operation_document;

use super::{Error, Schema};
use crate::dynamic::Plan;

/// A validated document with a selected operation, ready for matching or planning.
#[derive(Debug)]
pub struct ParsedOperation<'a> {
    schema: &'a Schema,
    document: Valid<ExecutableDocument>,
    operation: Node<Operation>,
    introspection: bool,
}

impl<'a> ParsedOperation<'a> {
    pub(crate) fn new(
        schema: &'a Schema,
        document: Valid<ExecutableDocument>,
        operation: Node<Operation>,
        introspection: bool,
    ) -> Self {
        Self {
            schema,
            document,
            operation,
            introspection,
        }
    }

    /// Canonical selected operation plus reachable fragments, sorted by fragment name.
    /// Preserves selection order, names, directives, and literal values.
    #[must_use]
    pub fn normalized(&self) -> String {
        operation_document(&self.document, &self.operation)
    }

    /// Construct a runtime execution plan from the already validated document.
    ///
    /// # Errors
    /// Returns preparation-limit, unsupported-feature, or plan-construction errors.
    pub fn prepare(&self) -> Result<Plan, Error> {
        crate::__gqlift_phase!(
            "plan",
            self.schema
                .plan(&self.document, &self.operation, self.introspection)
        )
    }
}
