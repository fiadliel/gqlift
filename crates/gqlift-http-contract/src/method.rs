use crate::Error;

/// Supported fixed-endpoint HTTP methods.
///
/// Applications must implement the replacement (`PUT`), partial-update
/// (`PATCH`), deletion (`DELETE`), and idempotency semantics promised by their
/// selected method. Streaming subscriptions use GET or POST with an explicit stream response.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Method {
    /// Read-only operation with all inputs in path, query or header parameters.
    Get,
    /// Query or mutation with optional JSON body fields.
    Post,
    /// Create or replace a resource through an application-defined idempotent mutation.
    Put,
    /// Partially update a resource through a mutation.
    Patch,
    /// Remove a resource through an application-defined idempotent mutation.
    Delete,
}

impl Method {
    /// HTTP method name used in requests and `Allow` headers.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }

    /// Lowercase `OpenAPI` Path Item key for this method.
    #[must_use]
    pub const fn openapi_key(self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::Post => "post",
            Self::Put => "put",
            Self::Patch => "patch",
            Self::Delete => "delete",
        }
    }

    /// Whether this method can execute the given GraphQL operation kind.
    #[must_use]
    pub const fn allows(self, kind: OperationKind) -> bool {
        match kind {
            OperationKind::Query => self.allows_query(),
            OperationKind::Mutation => self.allows_mutation(),
            OperationKind::Subscription => false,
        }
    }

    /// Whether this method can execute a GraphQL query operation.
    #[must_use]
    pub const fn allows_query(self) -> bool {
        matches!(self, Self::Get | Self::Post)
    }

    /// Whether this method can execute a GraphQL mutation operation.
    #[must_use]
    pub const fn allows_mutation(self) -> bool {
        !matches!(self, Self::Get)
    }
}

impl std::fmt::Display for Method {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// GraphQL operation kind checked against an endpoint's HTTP method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationKind {
    /// Read-only query operation.
    Query,
    /// Write mutation operation.
    Mutation,
    /// Streaming subscription operation.
    Subscription,
}

impl OperationKind {
    /// Lowercase GraphQL operation keyword.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::Mutation => "mutation",
            Self::Subscription => "subscription",
        }
    }
}

impl std::fmt::Display for OperationKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Reject a registration method that conflicts with an already-declared endpoint method.
///
/// # Errors
/// Returns [`Error::MethodConflict`] when `declared` is present and differs from `requested`.
pub fn check_declared_method(declared: Option<Method>, requested: Method) -> Result<(), Error> {
    if let Some(declared) = declared.filter(|declared| *declared != requested) {
        return Err(Error::MethodConflict {
            declared,
            requested,
        });
    }
    Ok(())
}

/// Validate an endpoint's HTTP method against the GraphQL operation kind and
/// whether variables remain bound to a JSON body.
///
/// # Errors
/// Rejects incompatible operation kinds or body bindings on GET.
pub fn validate_method(method: Method, kind: OperationKind, has_body: bool) -> Result<(), Error> {
    if !method.allows(kind) {
        return Err(Error::MethodOperation { method, kind });
    }
    if method == Method::Get && has_body {
        return Err(Error::GetBody);
    }
    Ok(())
}

/// Validate the method of an explicitly streaming subscription.
/// # Errors
/// Rejects write methods and GET body bindings.
pub fn validate_subscription_method(method: Method, has_body: bool) -> Result<(), Error> {
    if !matches!(method, Method::Get | Method::Post) {
        return Err(Error::MethodOperation {
            method,
            kind: OperationKind::Subscription,
        });
    }
    if method == Method::Get && has_body {
        return Err(Error::GetBody);
    }
    Ok(())
}
