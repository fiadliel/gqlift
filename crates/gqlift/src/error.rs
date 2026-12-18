//! Shared public failures and occurrence-specific GraphQL diagnostics.

use std::{borrow::Cow, collections::BTreeMap, error::Error, fmt, sync::Arc};

use snafu::{IntoError, Snafu};

/// An owned, format-neutral error extension value.
#[derive(Clone, Debug, PartialEq)]
pub enum ExtensionValue {
    /// Explicit null.
    Null,
    /// Text, including application codes and enum values.
    String(Cow<'static, str>),
    /// A signed integer.
    Int(i64),
    /// A floating point number. JSON encodes nonfinite values as null.
    Float(f64),
    /// A boolean.
    Boolean(bool),
    /// Ordered list items.
    List(Vec<Self>),
    /// Named entries, encoded in key order by the JSON adapter.
    Map(BTreeMap<String, Self>),
}

impl From<&'static str> for ExtensionValue {
    fn from(value: &'static str) -> Self {
        Self::String(value.into())
    }
}
impl From<String> for ExtensionValue {
    fn from(value: String) -> Self {
        Self::String(value.into())
    }
}
impl From<bool> for ExtensionValue {
    fn from(value: bool) -> Self {
        Self::Boolean(value)
    }
}
impl From<i32> for ExtensionValue {
    fn from(value: i32) -> Self {
        Self::Int(value.into())
    }
}
impl From<i64> for ExtensionValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}
impl From<f64> for ExtensionValue {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

#[derive(Debug)]
struct PublicFailure {
    message: Cow<'static, str>,
    extensions: BTreeMap<String, ExtensionValue>,
}

#[derive(Debug, Snafu)]
enum Failure {
    #[snafu(display("{}", public.message))]
    Public { public: PublicFailure },
    #[snafu(display("{}", public.message))]
    Backend {
        public: PublicFailure,
        source: Box<dyn Error + Send + Sync>,
    },
}
impl Failure {
    fn public(&self) -> &PublicFailure {
        match self {
            Self::Public { public } | Self::Backend { public, .. } => public,
        }
    }
}

/// A public failure shared by resolvers, loader cache entries, and response errors.
///
/// Create a failure with [`Self::new`], or use [`Self::builder`] to add extensions
/// and a private cause. Cloning retains the same
/// payload without copying messages or extensions. Only the message and
/// extensions are encoded; the backend cause remains in SNAFU's source chain.
/// Add context by wrapping the failure in another error type, as [`FieldError`]
/// does for response paths and query locations.
/// For ordinary errors, import [`ResolverResultExt`] and call
/// `.resolver_err(message, code)?` or `.internal()?` on the result.
/// For an application error you own, [derive `ResolverError`](derive@crate::ResolverError)
/// to use `?` with the same public message and code across resolvers.
///
/// ```
/// let error = gqlift::ResolverError::builder()
///     .message("Profile is unavailable")
///     .code("profile_unavailable")
///     .extension("retryable", true)
///     .source(std::io::Error::other("backend disconnected"))
///     .build();
/// assert_eq!(error.code(), Some("profile_unavailable"));
/// ```
///
/// Completed failures cannot be modified:
///
/// ```compile_fail
/// let error = gqlift::ResolverError::from_code("backend_unavailable");
/// let changed = error.extension("retryable", true);
/// ```
#[derive(Clone, Debug)]
pub struct ResolverError {
    source: Arc<Failure>,
}

// Delegate transparently without Snafu's automatic From<Arc<Failure>>, which
// would expose a private implementation detail in conversion diagnostics.
impl fmt::Display for ResolverError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.source, formatter)
    }
}

impl Error for ResolverError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source.as_ref().source()
    }
}

impl snafu::ErrorCompat for ResolverError {}

// From is a standard-library trait, so it cannot carry our diagnostic. Route
// the approved conversions through a private bound whose label Rust can attach
// to a failing `?`. Applications can still define their own From conversions.
// Its name is readable because Rust also includes this bound in the headline.
#[diagnostic::on_unimplemented(
    message = "Choose a public resolver error for `{Self}` before using `?`",
    label = "import `gqlift::ResolverResultExt`, then use `.resolver_err(message, code)?` or `.internal()?`"
)]
pub(crate) trait ResolverErrorConversion {
    fn into_resolver_error(self) -> ResolverError;
}

impl<E: ResolverErrorConversion> From<E> for ResolverError {
    fn from(error: E) -> Self {
        error.into_resolver_error()
    }
}

/// Convert ordinary result errors into resolver failures with private causes.
///
/// Import this trait to choose a public message and code with
/// [`resolver_err`](Self::resolver_err), or use [`internal`](Self::internal)
/// for a generic internal error. Both retain the original cause for logging;
/// only the resolver message and extensions are serialized to clients.
/// The source must convert into an owned `Box<dyn Error + Send + Sync>`.
///
/// ```
/// use gqlift::ResolverResultExt;
///
/// fn parse_count(text: &str) -> gqlift::Result<u32> {
///     let count = text.parse::<u32>()
///         .resolver_err("Count must be an unsigned integer.", "invalid_count")?;
///     Ok(count)
/// }
///
/// assert_eq!(parse_count("42").unwrap(), 42);
/// assert_eq!(parse_count("many").unwrap_err().code(), Some("invalid_count"));
/// ```
pub trait ResolverResultExt<T>: Sized {
    /// Attach a public message and code while retaining the original error as a
    /// private source. Successful values pass through unchanged.
    ///
    /// # Errors
    /// Returns a [`ResolverError`] when the original result is an error.
    fn resolver_err(
        self,
        message: impl Into<Cow<'static, str>>,
        code: impl Into<Cow<'static, str>>,
    ) -> crate::Result<T>;

    /// Use the public message `Internal server error.` and code `internal_error`.
    /// The original error remains in the private source chain.
    ///
    /// ```
    /// use gqlift::ResolverResultExt;
    ///
    /// let result: std::io::Result<()> = Err(std::io::Error::other("connection reset"));
    /// let error = result.internal().unwrap_err();
    /// assert_eq!(error.message(), "Internal server error.");
    /// assert_eq!(error.code(), Some("internal_error"));
    /// ```
    ///
    /// # Errors
    /// Returns a [`ResolverError`] when the original result is an error.
    fn internal(self) -> crate::Result<T> {
        self.resolver_err("Internal server error.", "internal_error")
    }
}

impl<T, E> ResolverResultExt<T> for std::result::Result<T, E>
where
    E: Into<Box<dyn Error + Send + Sync>>,
{
    fn resolver_err(
        self,
        message: impl Into<Cow<'static, str>>,
        code: impl Into<Cow<'static, str>>,
    ) -> crate::Result<T> {
        self.map_err(|source| {
            ResolverError::builder()
                .message(message)
                .code(code)
                .source(source)
                .build()
        })
    }
}

/// Turn a missing value into a public resolver error.
///
/// ```
/// use gqlift::prelude::*;
///
/// let error = None::<u32>.resolver_err("Count required.", "missing_count").unwrap_err();
/// assert_eq!(error.code(), Some("missing_count"));
/// ```
pub trait ResolverOptionExt<T>: Sized {
    /// Return the value inside `Some`.
    ///
    /// # Errors
    /// For `None`, return the supplied public message and code without a private cause.
    fn resolver_err(
        self,
        message: impl Into<Cow<'static, str>>,
        code: impl Into<Cow<'static, str>>,
    ) -> crate::Result<T>;
}

impl<T> ResolverOptionExt<T> for Option<T> {
    fn resolver_err(
        self,
        message: impl Into<Cow<'static, str>>,
        code: impl Into<Cow<'static, str>>,
    ) -> crate::Result<T> {
        self.ok_or_else(|| ResolverError::new(message, code))
    }
}

/// Adapt a loader lookup for a nullable resolver field.
///
/// ```
/// use gqlift::prelude::*;
/// use gqlift_loader::{Loaded, Loader, Source};
///
/// async fn lookup<S: Source<Error = gqlift::ResolverError>>(
///     loader: &Loader<S>,
///     key: S::Key,
/// ) -> gqlift::Result<Option<Loaded<S::Value>>> {
///     loader.load(key).await.optional_record()
/// }
/// ```
pub trait LoadResultExt<T>: Sized {
    /// Return `Some(value)` on success or `None` for [`gqlift_loader::LoadError::MissingRecord`].
    ///
    /// # Errors
    /// Propagates all other failures using the same conversion as `?`.
    fn optional_record(self) -> crate::Result<Option<T>>;
}

impl<T, E: IntoResolverError> LoadResultExt<T> for gqlift_loader::LoadResult<T, E> {
    fn optional_record(self) -> crate::Result<Option<T>> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(gqlift_loader::LoadError::MissingRecord) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

/// Translate a shared backend failure into its public resolver representation.
///
/// Implement this on an application's source error type to propagate loader
/// failures through `?` in resolvers returning [`ResolverError`]. The `Arc`
/// receiver preserves the cached cause without requiring the backend error to
/// implement `Clone`. Only backend failures use this policy; Gqlift maps loader
/// lifecycle failures to its standard messages and codes.
/// The mapping runs on every conversion, so logging or metrics here may repeat
/// for callers sharing one cached backend failure.
///
/// Backend errors need no `std::error::Error` implementation or static lifetime;
/// retaining the cause with `.source(self)` requires
/// `Self: std::error::Error + Send + Sync + 'static`.
///
/// For third-party errors or field-specific mappings, use
/// [`ResolverError::from_load_error`] instead.
///
/// ```
/// use std::sync::Arc;
///
/// use gqlift::{IntoResolverError, ResolverError};
/// use gqlift_loader::LoadError;
///
/// #[derive(Debug, snafu::Snafu)]
/// #[snafu(display("database disconnected"))]
/// struct DbError;
///
/// impl IntoResolverError for DbError {
///     fn into_resolver_error(self: Arc<Self>) -> ResolverError {
///         ResolverError::builder()
///             .message("Database unavailable")
///             .code("database_unavailable")
///             .source(self)
///             .build()
///     }
/// }
///
/// fn propagate(result: Result<(), LoadError<DbError>>) -> gqlift::Result<()> {
///     result?;
///     Ok(())
/// }
///
/// let error = propagate(Err(LoadError::Backend(Arc::new(DbError)))).unwrap_err();
/// assert_eq!(error.code(), Some("database_unavailable"));
/// ```
pub trait IntoResolverError {
    /// Choose public metadata and optionally retain this shared failure as a cause.
    fn into_resolver_error(self: Arc<Self>) -> ResolverError;
}

impl IntoResolverError for ResolverError {
    fn into_resolver_error(self: Arc<Self>) -> ResolverError {
        Arc::unwrap_or_clone(self)
    }
}

impl IntoResolverError for ! {
    fn into_resolver_error(self: Arc<Self>) -> ResolverError {
        match *self {}
    }
}

#[diagnostic::do_not_recommend]
impl<E: IntoResolverError> ResolverErrorConversion for gqlift_loader::LoadError<E> {
    fn into_resolver_error(self) -> ResolverError {
        ResolverError::from_load_error(self, E::into_resolver_error)
    }
}

impl ResolverError {
    /// Map a loader failure, using `backend` only for its shared backend cause.
    ///
    /// Loader failures retain Gqlift's standard messages and codes, including a
    /// fallback for future variants. Loader misuse details are retained only in
    /// the private source. The backend type needs no error traits or
    /// static lifetime. Use this for third-party types or contextual mappings;
    /// implement [`IntoResolverError`] for a reusable application policy.
    ///
    /// ```
    /// use gqlift::ResolverError;
    /// use gqlift_loader::LoadError;
    ///
    /// let failure = LoadError::Backend(std::sync::Arc::new(std::io::Error::other(
    ///     "connection lost",
    /// )));
    /// let error = ResolverError::from_load_error(failure, |cause| {
    ///     ResolverError::builder()
    ///         .message("Could not load this user")
    ///         .code("user_unavailable")
    ///         .source(cause)
    ///         .build()
    /// });
    /// assert_eq!(error.code(), Some("user_unavailable"));
    /// ```
    pub fn from_load_error<E>(
        error: gqlift_loader::LoadError<E>,
        backend: impl FnOnce(Arc<E>) -> Self,
    ) -> Self {
        use gqlift_loader::LoadError;
        let (message, code) = match error {
            LoadError::Backend(error) => return backend(error),
            LoadError::MissingRecord => ("The requested record was not found.", "missing_record"),
            LoadError::Cancelled => ("The request was cancelled.", "driver_cancelled"),
            LoadError::Misuse(message) => {
                return Self::builder()
                    .message("Internal server error.")
                    .code("loader_misuse")
                    .source(LoadError::<!>::Misuse(message))
                    .build();
            }
            _ => ("The request could not complete.", "loader_error"),
        };
        Self::new(message, code)
    }
}

#[bon::bon]
impl ResolverError {
    /// Create a failure with a public message and a diagnostic code.
    ///
    /// Use [`Self::builder`] to add extensions or retain a private cause.
    ///
    /// ```
    /// let error = gqlift::ResolverError::new("Profile is unavailable", "profile_unavailable");
    /// assert_eq!(error.message(), "Profile is unavailable");
    /// assert_eq!(error.code(), Some("profile_unavailable"));
    /// ```
    #[must_use]
    pub fn new(message: impl Into<Cow<'static, str>>, code: impl Into<Cow<'static, str>>) -> Self {
        Self::builder().message(message).code(code).build()
    }

    /// Build a failure with a safe public message and an optional private cause.
    #[builder]
    pub fn builder(
        #[builder(field)] extensions: BTreeMap<String, ExtensionValue>,
        #[builder(into)] message: Cow<'static, str>,
        #[builder(into)] source: Option<Box<dyn Error + Send + Sync>>,
    ) -> Self {
        let public = PublicFailure {
            message,
            extensions,
        };
        let failure = match source {
            Some(source) => BackendSnafu { public }.into_error(source),
            None => PublicSnafu { public }.build(),
        };
        Self {
            source: Arc::new(failure),
        }
    }
    /// Use a diagnostic code as both the public message and `extensions.code`.
    pub fn from_code(code: impl Into<Cow<'static, str>>) -> Self {
        let code = code.into();
        Self::new(code.clone(), code)
    }
    /// Public text sent to the client.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.source.public().message
    }
    /// The conventional code, if the application supplied a string-valued one.
    #[must_use]
    pub fn code(&self) -> Option<&str> {
        match self.extensions().get("code") {
            Some(ExtensionValue::String(code)) => Some(code),
            _ => None,
        }
    }
    /// Format-neutral public metadata.
    #[must_use]
    pub fn extensions(&self) -> &BTreeMap<String, ExtensionValue> {
        &self.source.public().extensions
    }

    /// Append a GraphQL error object with public message and extensions only.
    /// Request and source errors have no response path or field locations.
    pub fn encode_into(&self, output: &mut Vec<u8>) {
        crate::json::unbounded_error(output, |buffer| {
            crate::json::request_error_into(buffer, self)
        });
    }
}

impl<S: resolver_error_builder::State> ResolverErrorBuilder<S> {
    /// Insert or replace the conventional string-valued `code` extension.
    pub fn code(self, code: impl Into<Cow<'static, str>>) -> Self {
        self.extension("code", ExtensionValue::String(code.into()))
    }

    /// Insert or replace a public extension before building the failure.
    /// Values exceeding 128 nested lists or maps become null, preserving the
    /// original error and its other extensions.
    pub fn extension(mut self, name: impl Into<String>, value: impl Into<ExtensionValue>) -> Self {
        use crate::nesting::Nested;
        let value = value.into().bounded().unwrap_or(ExtensionValue::Null);
        self.extensions.insert(name.into(), value);
        self
    }
}

/// A position in query text, starting at line 1 and column 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Location {
    /// One-based line number.
    pub line: usize,
    /// One-based column number, counting Unicode scalar values.
    pub column: usize,
}

/// A shared failure attached to one completed field occurrence.
#[derive(Clone, Debug, Snafu)]
#[snafu(display("GraphQL field error at {path:?}"), visibility(pub(crate)))]
pub struct FieldError {
    /// Public payload and private cause, shared with the resolver or loader cache.
    #[snafu(source)]
    pub error: ResolverError,
    /// Aliases and list indices from the response root to the failed value.
    pub path: Vec<crate::PathSegment>,
    /// Query positions of merged occurrences, in collection order. Empty when
    /// client query text is unavailable, including registered execution.
    pub locations: Vec<Location>,
}
impl FieldError {
    /// Append one public GraphQL error object, including its response path
    /// and query locations when available. Private causes stay in Rust.
    pub fn encode_into(&self, output: &mut Vec<u8>) {
        crate::json::unbounded_error(output, |buffer| crate::json::field_error_into(buffer, self));
    }

    /// Public text sent to the client.
    #[must_use]
    pub fn message(&self) -> &str {
        self.error.message()
    }
}
