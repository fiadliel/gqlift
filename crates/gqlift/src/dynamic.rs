//! Parser-independent plan, dispatch, and execution contracts for interpreted work.
//!
//! The optional interpreter builds a plan. Generated schema adapters retain
//! concrete models and call the same resolvers and shape operations as registered
//! execution. Dynamic scheduling boxes field futures, never application models.

mod execute;
mod plan;

#[cfg(feature = "operation-directives")]
pub use plan::OperationDirective;

pub use execute::{
    Column, Data, Dispatch, Publication, Resolve, RowBatch, RowHooks, execute, execute_event,
};
pub use plan::{Expr, Field, InputType, Metadata, Plan, PlanError, Selected, Selection, Variable};

#[cfg(test)]
mod tests;

/// Compatibility spelling for [`Metadata`].
#[doc(hidden)]
pub use Metadata as Schema;
