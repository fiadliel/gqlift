//! Complete fixed-endpoint execution, with operation-specific borrowing hidden.

use gqlift::{
    CachePolicy, IntoResolverContext,
    contract::{EncodedEndpoint, Execute, OperationType},
    input::VariableValues,
};
use snafu::ResultExt;

use crate::{Endpoint, ExecutionError, ParameterPairs};

/// Failure configuring, establishing, or executing a fixed subscription.
#[derive(Debug, snafu::Snafu)]
pub enum StreamError {
    /// The declaration cannot represent a subscription stream.
    #[snafu(display("Invalid subscription endpoint"))]
    Contract {
        /// Endpoint contract diagnostic.
        source: crate::Error,
    },
    /// Input, source, resource, or event execution failed.
    #[snafu(display("Subscription endpoint failed"))]
    Subscription {
        /// Retained subscription failure.
        source: gqlift::subscription::Error,
    },
}

/// Owned successful endpoint output, without a GraphQL envelope.
///
/// The body contains the complete data object or the endpoint's root projection.
/// Execution failures are returned separately as [`ExecutionError`].
#[derive(Clone)]
pub struct EndpointOutput {
    /// Primitive fields captured directly from the projected response for header templates.
    pub fields: gqlift::contract::ResponseFieldValues,
    /// Complete JSON output, independent of execution resources.
    pub body: Vec<u8>,
    /// Final execution cache constraints. Mutations always use no-store.
    pub cache_policy: CachePolicy,
    /// Execution dependencies, including bound headers even when omitted.
    /// Use [`Endpoint::representation_vary`] to include response policy as well.
    pub vary: gqlift::Vary,
    /// Concrete GraphQL type name of the projected abstract root field, if any.
    pub typename: Option<&'static str>,
    /// Whether the projected nullable root field resolved to `null` with no execution errors.
    pub is_null: bool,
}

impl std::fmt::Debug for EndpointOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EndpointOutput")
            .field("body", &String::from_utf8_lossy(&self.body))
            .field("fields", &self.fields)
            .field("cache_policy", &self.cache_policy)
            .field("vary", &self.vary)
            .field("typename", &self.typename)
            .field("is_null", &self.is_null)
            .finish()
    }
}

#[bon::bon]
impl<O: OperationType> Endpoint<O> {
    /// Validate a streaming declaration and construct transport-owned headers.
    /// # Errors
    /// Rejects a finite response or an invalid subscription response contract.
    pub fn stream_headers(&self) -> Result<http::HeaderMap, crate::Error> {
        self.validate_http()?;
        let format = self
            .stream_format()
            .ok_or(gqlift_http_contract::Error::StreamingPolicy)?;
        let mut headers = http::HeaderMap::new();
        headers.insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static(format.media_type()),
        );
        headers.insert(
            http::header::CACHE_CONTROL,
            http::HeaderValue::from_static("no-store"),
        );
        headers.insert("x-accel-buffering", http::HeaderValue::from_static("no"));
        self.representation_headers(&mut headers, &gqlift::Vary::new())?;
        Ok(headers)
    }
    /// Bind fixed HTTP inputs and stream successful subscription results.
    /// Validates the streaming response declaration before establishing a source.
    /// A Ready notification follows source setup; subsequent Data messages contain
    /// complete JSON values. Failures terminate without sending partial data.
    /// # Errors
    /// Returns strict input, source, resource, or event execution failures.
    #[builder]
    pub async fn stream<A: Sync, F, Fut, S, SendFut>(
        &self,
        #[builder(start_fn)] api: &A,
        #[builder(start_fn)] resources: F,
        #[builder(start_fn)] send: S,
        #[builder(default, into)] path: ParameterPairs<'_>,
        #[builder(default, into)] query: ParameterPairs<'_>,
        headers: Option<&http::HeaderMap>,
        body: Option<&dyn VariableValues>,
        limits: Option<gqlift::execution::ExecutionLimits>,
        timeout: Option<gqlift::subscription::Timeout>,
    ) -> Result<(), StreamError>
    where
        O: gqlift::contract::Subscribe<A>,
        F: FnMut() -> Fut + Send,
        Fut: Future<Output = gqlift::Result<(O::Request, O::Loaders)>> + Send,
        S: FnMut(gqlift::contract::SubscriptionEvent) -> SendFut + Send,
        SendFut: Future<Output = std::ops::ControlFlow<()>> + Send,
    {
        self.validate_http().context(ContractSnafu)?;
        if self.stream_format().is_none() {
            return Err(StreamError::Contract {
                source: gqlift_http_contract::Error::StreamingPolicy.into(),
            });
        }
        let operation = async {
            let variables = self.bind_with_headers(path, query, headers, body)?;
            let options = gqlift::subscription::Options::builder()
                .maybe_limits(limits)
                .maybe_timeout(timeout)
                .build();
            O::stream(
                api,
                &variables.provider,
                self.projection,
                options,
                resources,
                send,
            )
            .await
        };
        operation.await.context(SubscriptionSnafu)
    }
    /// Bind HTTP inputs, execute with temporary storage, and return owned JSON.
    ///
    /// Pass `context.with_budget(&budget)` for a caller-owned budget. Configure
    /// URL-decoded `path` and `query` pairs, request `headers` and optional JSON `body`, then `.call().await`. Preserve repeated
    /// query keys. Missing sources are empty, so operation defaults still apply.
    /// The endpoint owns projection selection and rejects errors anywhere in the
    /// operation, including outside the projected field.
    ///
    /// Use [`Self::run_into`] to reuse an output buffer, or [`Self::execute`] and
    /// [`Self::encode`] for caller-owned model storage and response inspection.
    ///
    /// # Errors
    /// Returns owned input, request, field, projection, or encoding diagnostics.
    /// HTTP extraction and error-to-status mapping belong to the application.
    #[builder]
    pub fn run<'a, A: Sync + 'a>(
        &'a self,
        #[builder(start_fn)] api: &'a A,
        #[builder(start_fn)] context: impl IntoResolverContext<'a, O::Request, O::Loaders> + 'a,
        #[builder(default, into)] path: ParameterPairs<'a>,
        #[builder(default, into)] query: ParameterPairs<'a>,
        headers: Option<&'a http::HeaderMap>,
        body: Option<&'a dyn VariableValues>,
    ) -> impl Future<Output = Result<EndpointOutput, ExecutionError>> + Send + 'a
    where
        O: Execute<A>,
        O::Request: 'a,
        O::Loaders: 'a,
    {
        let context = context.into_resolver_context();
        async move {
            let mut body_bytes = Vec::new();
            let mut fields = self.location_fields();
            let encoded = self
                .run_into(api, &context, &mut body_bytes)
                .path(path)
                .query(query)
                .maybe_headers(headers)
                .maybe_body(body)
                .fields(&mut fields)
                .call()
                .await?;
            Ok(EndpointOutput {
                fields,
                body: body_bytes,
                cache_policy: encoded.cache_policy,
                vary: encoded.vary,
                typename: encoded.typename,
                is_null: encoded.is_null,
            })
        }
    }

    /// Bind HTTP inputs and operation directives before constructing request resources.
    ///
    /// # Errors
    /// Returns input, context, execution, or encoding diagnostics.
    #[cfg(feature = "operation-directives")]
    #[builder]
    pub async fn run_with_context<'a, A: Sync + 'a, F>(
        &'a self,
        #[builder(start_fn)] api: &'a A,
        #[builder(start_fn)] context: F,
        #[builder(default, into)] path: ParameterPairs<'a>,
        #[builder(default, into)] query: ParameterPairs<'a>,
        headers: Option<&'a http::HeaderMap>,
        body: Option<&'a dyn VariableValues>,
        #[builder(default)] options: gqlift::execution::ExecutionOptions<'a>,
    ) -> Result<EndpointOutput, ExecutionError>
    where
        O: gqlift::contract::ContextualExecute<A>,
        O::Request: Send + 'a,
        O::Loaders: Send + 'a,
        F: for<'input> FnOnce(
                O::OperationContext<'input>,
            )
                -> gqlift::Result<gqlift::ResolverContext<O::Request, O::Loaders>>
            + Send
            + 'a,
    {
        let variables = self.bind_with_headers(path, query, headers, body)?;
        let mut body = Vec::new();
        let mut fields = self.location_fields();
        let mut encoded = O::run_into_with_context(
            api,
            &variables.provider,
            options,
            gqlift::contract::EndpointEncoding::builder(&mut body)
                .maybe_projection(self.projection.as_ref())
                .fields(&mut fields)
                .build(),
            context,
        )
        .await?;
        encoded.vary.merge(&self.bound_vary);
        Ok(EndpointOutput {
            fields,
            body,
            cache_policy: encoded.cache_policy,
            vary: encoded.vary,
            typename: encoded.typename,
            is_null: encoded.is_null,
        })
    }

    /// Bind HTTP inputs, execute, and append successful JSON to a reusable buffer.
    ///
    /// Accepts the same named arguments as [`Self::run`]. Returns final cache
    /// constraints and any projected abstract concrete type name. Use [`Self::respond`]
    /// for HTTP response construction; this method writes only JSON bytes. Temporary
    /// inputs and model storage are released before returning.
    ///
    /// # Errors
    /// Returns owned input, request, field, projection, or encoding diagnostics.
    /// Any failure restores the output buffer to its original length.
    #[builder]
    pub fn run_into<'a, A: Sync + 'a>(
        &'a self,
        #[builder(start_fn)] api: &'a A,
        #[builder(start_fn)] context: impl IntoResolverContext<'a, O::Request, O::Loaders> + 'a,
        #[builder(start_fn)] output: &'a mut Vec<u8>,
        #[builder(default, into)] path: ParameterPairs<'a>,
        #[builder(default, into)] query: ParameterPairs<'a>,
        headers: Option<&'a http::HeaderMap>,
        body: Option<&'a dyn VariableValues>,
        fields: Option<&'a mut gqlift::contract::ResponseFieldValues>,
    ) -> impl Future<Output = Result<EncodedEndpoint, ExecutionError>> + Send + 'a
    where
        O: Execute<A>,
        O::Request: 'a,
        O::Loaders: 'a,
    {
        let context = context.into_resolver_context();
        async move {
            gqlift::__gqlift_operation!(O::CONTRACT.kind, Some(O::CONTRACT.name), {
                let variables = self.bind_with_headers(path, query, headers, body)?;
                let original_len = output.len();
                let result = O::run_into(
                    api,
                    context,
                    &variables.provider,
                    gqlift::contract::EndpointEncoding::builder(output)
                        .maybe_projection(self.projection.as_ref())
                        .maybe_fields(fields)
                        .build(),
                )
                .await;
                match result {
                    Ok(mut encoded) => {
                        encoded.vary.merge(&self.bound_vary);
                        Ok(encoded)
                    }
                    Err(error) => {
                        output.truncate(original_len);
                        Err(error)
                    }
                }
            })
        }
    }
}
