//! Request resources and the borrowed view shared by generated resolvers.

use crate::execution::{ErrorBehavior, ExecutionBudget, ExecutionOptions};

/// Application request data and loaders retained through execution and encoding.
///
/// Keep shared services on the API value passed to execution. Request data holds
/// identity, tenant, deadlines, or request resources; loaders batch and cache
/// backend reads. Pass `&context` to execution so resolvers can borrow its fields.
/// The caller keeps the context alive until response encoding finishes.
///
/// Use [`ResolverContext::empty`] when neither resource is needed:
///
/// ```
/// let context = gqlift::ResolverContext::empty();
/// let () = context.request;
/// let () = context.loaders;
/// ```
///
/// `Default` is available whenever both resource types implement `Default`:
///
/// ```
/// use gqlift::ResolverContext;
///
/// #[derive(Default)]
/// struct Request {
///     tenant: String,
/// }
/// let context = ResolverContext::<Request, ()>::default();
/// assert!(context.request.tenant.is_empty());
/// ```
///
/// Construct resources explicitly when they need application configuration:
///
/// ```
/// use gqlift::ResolverContext;
///
/// let context = ResolverContext {
///     request: String::from("demo"),
///     loaders: (),
/// };
/// assert_eq!(context.request, "demo");
/// ```
///
/// Fields may also hold references to resources owned elsewhere. Such borrowed
/// contexts are also passed as `&context`; their resources retain external
/// ownership.
#[derive(Debug, Default)]
pub struct ResolverContext<C = (), L = ()> {
    /// Application request data, exposed to field resolvers as `cx.request`.
    pub request: C,
    /// Application loader set, exposed to field resolvers as `cx.loaders`.
    pub loaders: L,
}

impl ResolverContext<(), ()> {
    /// Construct a context with no request data or loaders.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            request: (),
            loaders: (),
        }
    }
}

impl<C, L> ResolverContext<C, L> {
    /// Construct a context holding request data and loaders.
    ///
    /// Values become owned fields. References retain external ownership:
    /// `ResolverContext::new(&request, &loaders)` holds two borrowed resources.
    pub fn new(request: C, loaders: L) -> Self {
        Self { request, loaders }
    }

    /// Borrow these resources with options for one execution.
    pub fn with_options<'a, R: Sync + 'a, S: Sync + 'a>(
        &'a self,
        options: ExecutionOptions<'a>,
    ) -> BorrowedResolverContext<'a, R, S>
    where
        &'a Self: IntoResolverContext<'a, R, S>,
    {
        BorrowedResolverContext {
            options,
            ..self.into_resolver_context()
        }
    }

    /// Borrow these resources with a fresh operation budget through encoding.
    pub fn with_budget<'a, R: Sync + 'a, S: Sync + 'a>(
        &'a self,
        budget: &'a ExecutionBudget,
    ) -> BorrowedResolverContext<'a, R, S>
    where
        &'a Self: IntoResolverContext<'a, R, S>,
    {
        self.with_options(ExecutionOptions::builder().budget(budget).build())
    }

    /// Borrow these resources with explicit GraphQL error behavior.
    pub fn with_on_error<'a, R: Sync + 'a, S: Sync + 'a>(
        &'a self,
        on_error: ErrorBehavior,
    ) -> BorrowedResolverContext<'a, R, S>
    where
        &'a Self: IntoResolverContext<'a, R, S>,
    {
        self.with_options(ExecutionOptions::builder().on_error(on_error).build())
    }
}

/// Borrowed request resources and error behavior for a single execution.
///
/// Use [`ResolverContext::with_on_error`] to override the default behavior.
/// Schema adapters accept this view by value.
pub struct BorrowedResolverContext<'a, C, L> {
    /// Borrowed application request data.
    pub request: &'a C,
    /// Borrowed application loaders.
    pub loaders: &'a L,
    /// Options for this execution, including the budget used during encoding.
    pub options: ExecutionOptions<'a>,
}

impl<C, L> Copy for BorrowedResolverContext<'_, C, L> {}
impl<C, L> Clone for BorrowedResolverContext<'_, C, L> {
    fn clone(&self) -> Self {
        *self
    }
}

/// Convert application resources into the borrowed view used by schema adapters.
///
/// Both owning and reference-valued contexts are borrowed by execution.
pub trait IntoResolverContext<'a, C: Sync + 'a, L: Sync + 'a>: Send {
    /// Borrow request resources for execution and response encoding.
    fn into_resolver_context(self) -> BorrowedResolverContext<'a, C, L>;
}

impl<'a, C: Sync + 'a, L: Sync + 'a> IntoResolverContext<'a, C, L> for &'a ResolverContext<C, L> {
    fn into_resolver_context(self) -> BorrowedResolverContext<'a, C, L> {
        BorrowedResolverContext {
            request: &self.request,
            loaders: &self.loaders,
            options: ExecutionOptions::default(),
        }
    }
}

impl<'a, C: Sync + 'a, L: Sync + 'a> IntoResolverContext<'a, C, L>
    for &'a ResolverContext<&'a C, &'a L>
{
    fn into_resolver_context(self) -> BorrowedResolverContext<'a, C, L> {
        BorrowedResolverContext {
            request: self.request,
            loaders: self.loaders,
            options: ExecutionOptions::default(),
        }
    }
}

impl<'a, 'b: 'a, C: Sync + 'b, L: Sync + 'b> IntoResolverContext<'a, C, L>
    for &BorrowedResolverContext<'b, C, L>
{
    fn into_resolver_context(self) -> BorrowedResolverContext<'a, C, L> {
        *self
    }
}

impl<'a, 'b: 'a, C: Sync + 'b, L: Sync + 'b> IntoResolverContext<'a, C, L>
    for BorrowedResolverContext<'b, C, L>
{
    fn into_resolver_context(self) -> BorrowedResolverContext<'a, C, L> {
        self
    }
}

/// Execution-local view shared by generated guards and field futures.
pub struct ExecutionContext<'a, C, L, O = ()> {
    /// Borrowed application request data.
    pub request: &'a C,
    /// Borrowed loader set.
    pub loaders: &'a L,
    /// Constraints shared only within this execution.
    pub response: &'a crate::ResponsePolicy,
    /// Prepared operation information supplied by the generated schema.
    pub operation: O,
    /// Error behavior selected for this execution.
    pub on_error: crate::execution::ErrorBehavior,
}

impl<C, L, O: Copy> Copy for ExecutionContext<'_, C, L, O> {}

impl<C, L, O: Copy> Clone for ExecutionContext<'_, C, L, O> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, C, L, O> ExecutionContext<'a, C, L, O> {
    /// Attach schema-specific, prepared operation information.
    pub fn with_operation<T>(self, operation: T) -> ExecutionContext<'a, C, L, T> {
        ExecutionContext {
            request: self.request,
            loaders: self.loaders,
            response: self.response,
            operation,
            on_error: self.on_error,
        }
    }
}

impl<'a, C, L> BorrowedResolverContext<'a, C, L> {
    /// Add a budget while preserving this execution's error behavior.
    #[must_use]
    pub fn with_budget(mut self, budget: &'a ExecutionBudget) -> Self {
        self.options.budget = Some(budget);
        self
    }

    #[doc(hidden)]
    /// Attach the accumulator owned by this execution's storage.
    pub fn with_response(self, response: &'a crate::ResponsePolicy) -> ExecutionContext<'a, C, L> {
        ExecutionContext {
            request: self.request,
            loaders: self.loaders,
            response,
            operation: (),
            on_error: self.options.on_error,
        }
    }
}
