//! Request resources and the borrowed view shared by generated resolvers.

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
}

/// Borrowed resources copied between generated field futures.
///
/// This is the execution engine's view, not an owner of request resources.
pub struct BorrowedResolverContext<'a, C, L> {
    /// Borrowed application request data.
    pub request: &'a C,
    /// Borrowed application loaders.
    pub loaders: &'a L,
    /// Error behavior for this execution. Ordinary context conversion uses `Propagate`.
    pub on_error: crate::execution::ErrorBehavior,
}

impl<C, L> Copy for BorrowedResolverContext<'_, C, L> {}
impl<C, L> Clone for BorrowedResolverContext<'_, C, L> {
    fn clone(&self) -> Self {
        *self
    }
}

/// Convert a reference to a public context into the generated engine's view.
///
/// Both owning and reference-valued contexts are borrowed by execution.
pub trait IntoResolverContext<'a, C: Sync + 'a, L: Sync + 'a>: Send {
    /// Borrow resources with an explicit per-execution GraphQL error behavior.
    fn with_on_error(
        self,
        on_error: crate::execution::ErrorBehavior,
    ) -> BorrowedResolverContext<'a, C, L>
    where
        Self: Sized,
    {
        let mut context = self.into_resolver_context();
        context.on_error = on_error;
        context
    }
    /// Borrow request resources for execution and response encoding.
    fn into_resolver_context(self) -> BorrowedResolverContext<'a, C, L>;
}

impl<'a, C: Sync + 'a, L: Sync + 'a> IntoResolverContext<'a, C, L> for &'a ResolverContext<C, L> {
    fn into_resolver_context(self) -> BorrowedResolverContext<'a, C, L> {
        BorrowedResolverContext {
            request: &self.request,
            loaders: &self.loaders,
            on_error: crate::execution::ErrorBehavior::default(),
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
            on_error: crate::execution::ErrorBehavior::default(),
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
    /// Attach the accumulator owned by this execution's storage.
    pub fn with_response(self, response: &'a crate::ResponsePolicy) -> ExecutionContext<'a, C, L> {
        ExecutionContext {
            request: self.request,
            loaders: self.loaders,
            response,
            operation: (),
            on_error: self.on_error,
        }
    }
}
