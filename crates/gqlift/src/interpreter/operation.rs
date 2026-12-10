use apollo_compiler::{ExecutableDocument, Node, executable::Operation, validation::Valid};
use gqlift_frontend::operation_document;

use super::{Error, Interpreter};
use crate::dynamic::Plan;

/// A validated document with a selected operation, ready for matching or planning.
#[derive(Debug)]
pub struct ParsedOperation<'a> {
    interpreter: &'a Interpreter,
    document: Valid<ExecutableDocument>,
    operation: Node<Operation>,
    introspection: bool,
}

impl<'a> ParsedOperation<'a> {
    pub(crate) fn new(
        interpreter: &'a Interpreter,
        document: Valid<ExecutableDocument>,
        operation: Node<Operation>,
        introspection: bool,
    ) -> Self {
        Self {
            interpreter,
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
            self.interpreter
                .plan(&self.document, &self.operation, self.introspection)
        )
    }
}
