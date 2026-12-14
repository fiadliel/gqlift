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
/// When the request and loaders already have owners, use
/// [`ResolverContext::borrowed`] to pass a view directly to execution.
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
        Self::new((), ())
    }
}

impl<C, L> ResolverContext<C, L> {
    /// Take ownership of the supplied request and loaders.
    #[must_use]
    pub const fn new(request: C, loaders: L) -> Self {
        Self { request, loaders }
    }

    /// Borrow externally owned resources directly for execution and encoding.
    ///
    /// The view is `Copy` even for non-cloneable loaders. Pass it by value.
    ///
    /// ```
    /// use gqlift::ResolverContext;
    /// let request = String::from("demo");
    /// let loaders = ();
    /// let context = ResolverContext::borrowed(&request, &loaders);
    /// assert!(std::ptr::eq(context.request, &request));
    /// ```
    #[must_use]
    pub fn borrowed<'a>(request: &'a C, loaders: &'a L) -> BorrowedResolverContext<'a, C, L> {
        BorrowedResolverContext {
            request,
            loaders,
            options: ExecutionOptions::default(),
        }
    }

    /// Borrow this context's resources with default execution settings.
    #[must_use]
    pub fn as_borrowed(&self) -> BorrowedResolverContext<'_, C, L> {
        Self::borrowed(&self.request, &self.loaders)
    }

    /// Borrow these resources with options for one execution.
    #[must_use]
    pub fn with_options<'a>(
        &'a self,
        options: ExecutionOptions<'a>,
    ) -> BorrowedResolverContext<'a, C, L> {
        self.as_borrowed().with_options(options)
    }

    /// Borrow these resources with a fresh operation budget through encoding.
    #[must_use]
    pub fn with_budget<'a>(
        &'a self,
        budget: &'a ExecutionBudget,
    ) -> BorrowedResolverContext<'a, C, L> {
        self.as_borrowed().with_budget(budget)
    }

    /// Borrow these resources with explicit GraphQL error behavior.
    #[must_use]
    pub fn with_on_error(&self, on_error: ErrorBehavior) -> BorrowedResolverContext<'_, C, L> {
        self.as_borrowed().with_on_error(on_error)
    }
}

/// Borrowed request resources and options for a single execution.
///
/// Create a view with [`ResolverContext::borrowed`] or [`ResolverContext::as_borrowed`].
/// Schema adapters accept this view by value.
pub struct BorrowedResolverContext<'a, C = (), L = ()> {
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
/// Pass a reference to owned resources or a borrowed view.
pub trait IntoResolverContext<'a, C: Sync + 'a, L: Sync + 'a>: Send {
    /// Borrow request resources for execution and response encoding.
    fn into_resolver_context(self) -> BorrowedResolverContext<'a, C, L>;
}

impl<'a, C: Sync + 'a, L: Sync + 'a> IntoResolverContext<'a, C, L> for &'a ResolverContext<C, L> {
    fn into_resolver_context(self) -> BorrowedResolverContext<'a, C, L> {
        self.as_borrowed()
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
pub struct ExecutionContext<'a, C, L, O = (), V = ()> {
    /// Borrowed application request data.
    pub request: &'a C,
    /// Borrowed loader set.
    pub loaders: &'a L,
    /// Constraints shared only within this execution.
    pub response: &'a crate::ResponsePolicy,
    /// Prepared operation information supplied by the generated schema.
    pub operation: O,
    /// A borrowed visibility mask when the generated schema opts into filtering.
    pub introspection: V,
    /// Error behavior selected for this execution.
    pub on_error: crate::execution::ErrorBehavior,
}

impl<C, L, O: Copy, V: Copy> Copy for ExecutionContext<'_, C, L, O, V> {}

impl<C, L, O: Copy, V: Copy> Clone for ExecutionContext<'_, C, L, O, V> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, C, L, O, V> ExecutionContext<'a, C, L, O, V> {
    /// Attach the object visibility decisions for this execution.
    pub fn with_introspection(
        self,
        visibility: &'a crate::wiring::introspection::Visibility,
    ) -> ExecutionContext<'a, C, L, O, &'a crate::wiring::introspection::Visibility> {
        ExecutionContext {
            request: self.request,
            loaders: self.loaders,
            response: self.response,
            operation: self.operation,
            introspection: visibility,
            on_error: self.on_error,
        }
    }

    /// Attach schema-specific, prepared operation information.
    pub fn with_operation<T>(self, operation: T) -> ExecutionContext<'a, C, L, T, V> {
        ExecutionContext {
            request: self.request,
            loaders: self.loaders,
            response: self.response,
            operation,
            introspection: self.introspection,
            on_error: self.on_error,
        }
    }
}

impl<'a, C, L> BorrowedResolverContext<'a, C, L> {
    /// Replace all options for this execution.
    #[must_use]
    pub fn with_options(mut self, options: ExecutionOptions<'a>) -> Self {
        self.options = options;
        self
    }

    /// Change GraphQL error behavior while preserving the execution budget.
    #[must_use]
    pub fn with_on_error(mut self, on_error: ErrorBehavior) -> Self {
        self.options.on_error = on_error;
        self
    }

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
            introspection: (),
            on_error: self.options.on_error,
        }
    }
}
