//! Parser-independent plan, dispatch, and execution contracts for interpreted work.
//!
//! The optional interpreter builds a plan. Generated schema adapters retain
//! concrete models and call the same resolvers and shape operations as registered
//! execution. Dynamic scheduling boxes field futures, never application models.

mod execute;
mod locations;
mod plan;

pub(crate) use locations::FieldLocations;

#[cfg(feature = "operation-directives")]
pub use plan::OperationDirective;
#[cfg(all(feature = "operation-directives", feature = "interpreter"))]
pub(crate) use plan::{ExecutableDirectives, FieldDirectives};

#[doc(hidden)]
pub use pin_project_lite::pin_project;

pub use execute::{
    Column, Data, Dispatch, Publication, Resolve, RowBatch, RowHooks, execute, execute_event,
};
pub use plan::{
    Expr, Field, InputType, Metadata, Plan, PlanBuilder, PlanError, Selected, Selection, Variable,
};

#[cfg(test)]
mod tests;
