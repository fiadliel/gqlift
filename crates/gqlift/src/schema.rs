//! Generated schema definitions and execution bridges, independent of transport.

use crate::{
    dynamic,
    input::VariableValues,
    operation::{Error, ExecutionResult, Registered},
    wiring::ResolverContext,
};

/// A generated schema's registered operations and optional runtime metadata.
///
/// Implemented by the generated `schema::Definition` in the application's schema
/// module. Server adapters use this type to connect operation selection and
/// execution to the same generated schema.
pub trait Definition: Send + Sync + 'static {
    /// An actual compiled operation in this schema.
    type Operation: Registered;
    /// Metadata paired with this schema's generated runtime dispatch.
    /// `None` when bindings were generated without runtime dispatch.
    /// Handwritten definitions setting `Some` must also implement
    /// [`Executable::execute_dynamic`]. Budgeted and subscription adapters must
    /// implement [`BudgetedExecutable::execute_dynamic_budgeted`] and
    /// [`crate::subscription::Executable::execute_dynamic_subscription_with_options`],
    /// respectively. Generated definitions supply matching metadata and dispatch.
    const RUNTIME_SCHEMA: Option<&'static dynamic::Metadata> = None;
}

/// Generated execution bridge for a schema definition and application API.
///
/// Adapters use this contract without knowing the schema's concrete storage types.
/// Request context, loaders, and variable values remain borrowed through encoding.
pub trait Executable<A>: Definition {
    /// Application request state selected by the generated schema.
    type Request: Sync;
    /// Application-owned loader set selected by the generated schema.
    type Loaders: Sync;

    /// Bind variables, execute a compiled operation, and append encoded bytes.
    /// Returns execution status and response policy without inspecting the bytes.
    ///
    /// # Errors
    /// Returns variable-coercion or response-encoding failures.
    fn execute_registered(
        operation: Self::Operation,
        api: &A,
        context: ResolverContext<'_, Self::Request, Self::Loaders>,
        variables: &(impl VariableValues + ?Sized),
        output: &mut Vec<u8>,
    ) -> impl Future<Output = Result<ExecutionResult, Error>> + Send;

    /// Bind and execute a runtime plan, encoding while request resources are alive.
    /// Returns execution status and response policy without inspecting the bytes.
    ///
    /// # Errors
    /// Returns binding or encoding failures, or [`Error::DynamicDisabled`] when
    /// this schema was generated without runtime dispatch. Server builders reject
    /// runtime documents when [`Definition::RUNTIME_SCHEMA`] is absent.
    fn execute_dynamic(
        _api: &A,
        _context: ResolverContext<'_, Self::Request, Self::Loaders>,
        _plan: &dynamic::Plan,
        _variables: &(impl VariableValues + ?Sized),
        _output: &mut Vec<u8>,
    ) -> impl Future<Output = Result<ExecutionResult, Error>> + Send {
        async { Err(Error::DynamicDisabled) }
    }
}

/// Budgeted execution supplied by generated schema adapters.
pub trait BudgetedExecutable<A>: Executable<A> {
    /// Execute a registered operation with an operation budget.
    ///
    /// # Errors
    /// Returns variable-coercion or response-encoding failures.
    fn execute_registered_budgeted(
        operation: Self::Operation,
        api: &A,
        context: ResolverContext<'_, Self::Request, Self::Loaders>,
        budget: &crate::execution::ExecutionBudget,
        variables: &(impl VariableValues + ?Sized),
        output: &mut Vec<u8>,
    ) -> impl Future<Output = Result<ExecutionResult, Error>> + Send;
    /// Execute an interpreted operation with an operation budget.
    ///
    /// # Errors
    /// Returns binding/encoding failures or `DynamicDisabled`.
    fn execute_dynamic_budgeted(
        _api: &A,
        _context: ResolverContext<'_, Self::Request, Self::Loaders>,
        _budget: &crate::execution::ExecutionBudget,
        _plan: &dynamic::Plan,
        _variables: &(impl VariableValues + ?Sized),
        _output: &mut Vec<u8>,
    ) -> impl Future<Output = Result<ExecutionResult, Error>> + Send {
        async { Err(Error::DynamicDisabled) }
    }
}

/// Execution with an application context factory after operation input coercion.
#[cfg(feature = "operation-directives")]
pub trait ContextualExecutable<A>: Executable<A> {
    /// Schema-specific selected operation and typed directives.
    type OperationContext<'a>: Copy + Send + Sync;
    /// Bind a registered operation before constructing request resources.
    ///
    /// # Errors
    /// Returns input or encoding failures. Context rejections are encoded request errors.
    fn execute_registered_with_context<F>(
        operation: Self::Operation,
        api: &A,
        variables: &(impl VariableValues + ?Sized),
        budget: Option<&crate::execution::ExecutionBudget>,
        on_error: crate::execution::ErrorBehavior,
        output: &mut Vec<u8>,
        context: F,
    ) -> impl Future<Output = Result<ExecutionResult, Error>> + Send
    where
        Self::Request: Send,
        Self::Loaders: Send,
        F: for<'a> FnOnce(
                Self::OperationContext<'a>,
            )
                -> crate::Result<crate::ResolverContext<Self::Request, Self::Loaders>>
            + Send;
    /// Bind a runtime operation before constructing request resources.
    ///
    /// # Errors
    /// Returns input, encoding, or disabled-dispatch failures.
    fn execute_dynamic_with_context<F>(
        _api: &A,
        _plan: &dynamic::Plan,
        _variables: &(impl VariableValues + ?Sized),
        _budget: Option<&crate::execution::ExecutionBudget>,
        _on_error: crate::execution::ErrorBehavior,
        _output: &mut Vec<u8>,
        _context: F,
    ) -> impl Future<Output = Result<ExecutionResult, Error>> + Send
    where
        Self::Request: Send,
        Self::Loaders: Send,
        F: for<'a> FnOnce(
                Self::OperationContext<'a>,
            )
                -> crate::Result<crate::ResolverContext<Self::Request, Self::Loaders>>
            + Send,
    {
        async { Err(Error::DynamicDisabled) }
    }
}
