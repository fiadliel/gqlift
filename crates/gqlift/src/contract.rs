//! Optional descriptions and direct encoding for fixed-operation transports.
//!
//! Enabled in generated code by `Compiler::operation_contracts(true)`. These
//! descriptors are not consulted by ordinary GraphQL execution or encoding.

mod scalars;

use crate::input::{Input, InputError, Value};

pub use crate::wiring::input::{Expr, Variable};
pub use crate::wiring::output::{Aborted, Buffer};

/// A selected output's wire type, independent of Rust storage layout.
#[derive(Debug)]
pub enum Type {
    /// A built-in or application scalar, identified by its GraphQL name.
    Scalar(&'static str),
    /// An enum's wire values.
    Enum {
        /// GraphQL enum name, used to find its optional documentation.
        name: &'static str,
        /// Accepted wire values.
        values: &'static [&'static str],
    },
    /// Concrete object alternatives. Alternatives may overlap without `__typename`.
    Object(&'static [Variant]),
    /// A list with independently described element nullability.
    List(&'static Self),
    /// A nullable value (distinct from an absent field).
    Nullable(&'static Self),
}

/// One concrete selected object shape.
#[derive(Debug)]
pub struct Variant {
    /// Concrete GraphQL object type.
    pub name: &'static str,
    /// Eligible named fragment covering this entire concrete selection.
    pub fragment: Option<&'static str>,
    /// Selected response fields for that concrete type.
    pub fields: &'static [Field],
}

/// A collected response field.
#[derive(Debug)]
pub struct Field {
    /// Response key, including any alias.
    pub name: &'static str,
    /// Completed wire value.
    pub ty: Type,
    /// Whether selection directives can omit this field.
    pub conditional: bool,
    /// Schema field description.
    pub description: Option<&'static str>,
    /// Whether the schema field is deprecated.
    pub deprecated: bool,
    /// Authored or directive-default deprecation reason; null remains absent.
    pub deprecation_reason: Option<&'static str>,
    /// Concrete value of a selected `__typename`, including aliases.
    pub constant: Option<&'static str>,
}

/// Documentation for a variable, input field, or enum member.
#[derive(Debug)]
pub struct MemberDocumentation {
    /// Original GraphQL name, before endpoint renaming.
    pub name: &'static str,
    /// Authored description.
    pub description: Option<&'static str>,
    /// Whether the member is deprecated, independently of its reason.
    pub deprecated: bool,
    /// Authored or directive-default deprecation reason.
    pub deprecation_reason: Option<&'static str>,
}

/// Documentation for a reachable object, input object, or enum.
#[derive(Debug)]
pub struct TypeDocumentation {
    /// GraphQL type name.
    pub name: &'static str,
    /// Authored type description.
    pub description: Option<&'static str>,
    /// Input fields or enum values, in schema order.
    pub members: &'static [MemberDocumentation],
}

/// Optional contract metadata, separate from runtime coercion descriptors.
#[derive(Debug, Default)]
pub struct Documentation {
    /// Variable descriptions, falling back to a single direct field argument.
    pub variables: &'static [MemberDocumentation],
    /// Reachable input objects, enums, and documented output objects.
    pub types: &'static [TypeDocumentation],
    /// Names and descriptions of eligible response fragments in this operation.
    pub fragments: &'static [(&'static str, &'static str)],
}
impl Documentation {
    /// Empty metadata for manually authored contracts.
    pub const EMPTY: Self = Self {
        variables: &[],
        types: &[],
        fragments: &[],
    };
}

/// A precompiled operation's variables and successful response shape.
pub struct Operation {
    /// Exact GraphQL operation name.
    pub name: &'static str,
    /// Description from the GraphQL operation definition, when supplied.
    pub description: Option<&'static str>,
    /// Query, mutation, or subscription.
    pub kind: crate::operation::Kind,
    /// Generated request policies can reject execution (authorization,
    /// introspection checks, or operation-context construction).
    pub request_policy: bool,
    /// Existing coercion descriptors, shared with the generated decoder.
    pub variables: &'static [Variable],
    /// Documentation carried only by optional operation contracts.
    pub documentation: Documentation,
    /// Schema-generated descriptions bound to the registered scalar codecs.
    pub scalars: &'static [Scalar],
    /// Selected root response fields.
    pub fields: &'static [Field],
}

/// Input to a fixed operation. Ordinary [`crate::input::VariableValues`]
/// providers automatically support strict endpoint decoding. Adapters that
/// already bound the request can reuse the checked declaration order.
pub trait EndpointInput: Sync {
    /// Check the input object and reject undeclared names before reading values.
    ///
    /// # Errors
    /// Returns an input error if the request does not match the declarations.
    fn validate_for(&self, declarations: &[Variable]) -> Result<(), InputError>;

    /// Read a declared variable by name, preserving omission and explicit null.
    /// The index is a hint. The name is authoritative even for a stale index.
    ///
    /// # Errors
    /// Decoding errors include the variable name and any nested path.
    fn get_at(&self, index: usize, name: &str) -> Result<Input<Value<'_>>, InputError>;
}

/// Generated identity and input decoder for one compiled operation.
pub trait OperationType: Sized + Send + Sync + 'static {
    /// Static transport-neutral description.
    const CONTRACT: &'static Operation;
    /// Prepared inputs borrowing request values.
    type Inputs<'a>: Sync;
    /// Decode strict input values for this operation.
    /// # Errors
    /// Returns input validation failures before execution.
    fn decode(variables: &(impl EndpointInput + ?Sized)) -> Result<Self::Inputs<'_>, InputError>;
}

/// Generated execution that constructs resources after operation directive binding.
#[cfg(feature = "operation-directives")]
pub trait ContextualExecute<A>: Execute<A> {
    /// Schema-specific typed operation view.
    type OperationContext<'a>: Copy + Send + Sync;
    /// Bind inputs, construct request resources, execute, and encode endpoint data.
    ///
    /// # Errors
    /// Returns input, context, execution, or encoding failures.
    fn run_into_with_context<F>(
        api: &A,
        variables: &(impl EndpointInput + ?Sized),
        options: crate::execution::ExecutionOptions<'_>,
        encoding: EndpointEncoding<'_>,
        context: F,
    ) -> impl Future<Output = Result<EncodedEndpoint, ExecutionError>> + Send
    where
        Self::Request: Send,
        Self::Loaders: Send,
        F: for<'a> FnOnce(
                Self::OperationContext<'a>,
            )
                -> crate::Result<crate::ResolverContext<Self::Request, Self::Loaders>>
            + Send;
}

/// A fixed subscription's setup notification or one complete projected result.
pub enum SubscriptionEvent {
    /// Inputs and authorization were checked and the source is established.
    Ready,
    /// Successful JSON data, without a GraphQL envelope.
    Data(Vec<u8>),
}

/// Generated fixed-subscription execution, independent of its wire format.
pub trait Subscribe<A>: OperationType {
    /// Owned request state, refreshed for every event.
    type Request: Send + Sync;
    /// Fresh loader caches for setup and each event.
    type Loaders: Send + Sync;

    /// Establish a source and send complete projected events in source order.
    /// Awaiting `send` applies backpressure; breaking or dropping the future cancels.
    /// Every execution failure is terminal; partial GraphQL data is never sent.
    ///
    /// # Errors
    /// Returns input, authorization, source, context, or event execution failures.
    fn stream<F, Fut, S, SendFut>(
        api: &A,
        variables: &(impl EndpointInput + ?Sized),
        projection: Option<Projection>,
        options: crate::subscription::Options,
        resources: F,
        send: S,
    ) -> impl Future<Output = Result<(), crate::subscription::Error>> + Send
    where
        F: FnMut() -> Fut + Send,
        Fut: Future<Output = crate::Result<(Self::Request, Self::Loaders)>> + Send,
        S: FnMut(SubscriptionEvent) -> SendFut + Send,
        SendFut: Future<Output = std::ops::ControlFlow<()>> + Send;
}

/// Metadata produced while encoding a successful fixed-endpoint response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedEndpoint {
    /// Final execution cache constraints.
    pub cache_policy: crate::CachePolicy,
    /// Request header dependencies captured from the completed execution.
    pub vary: crate::Vary,
    /// Concrete GraphQL type name of the projected abstract root field, if any.
    pub typename: Option<&'static str>,
    /// Whether the projected nullable root field resolved to `null` with no execution errors.
    pub is_null: bool,
}

/// Settings for direct fixed-endpoint encoding and response metadata capture.
#[derive(bon::Builder)]
pub struct EndpointEncoding<'a> {
    /// Destination for the complete successful JSON representation.
    #[builder(start_fn)]
    pub output: &'a mut Vec<u8>,
    /// Validated root projection; omission encodes all successful data.
    pub projection: Option<&'a Projection>,
    /// Fallback byte budget for standalone encoding and subscription events.
    pub encoding_budget: Option<&'a crate::execution::ExecutionBudget>,
    /// Requested field names, populated directly from completed response columns.
    pub fields: Option<&'a mut ResponseFieldValues>,
}

/// Requested projected field names and their completed primitive text values.
/// Values are captured directly from response columns, without decoding JSON.
pub type ResponseFieldValues = std::collections::BTreeMap<String, Option<String>>;

/// Generated execution bridge retaining operation identity across request stages.
pub trait Execute<A>: OperationType {
    /// Application request state.
    type Request: Sync;
    /// Application loader set.
    type Loaders: crate::execution::Serve<Self::Request>;
    /// Reusable operation storage.
    type Storage: Default;
    /// Completed response columns.
    type Data<'a>: ResponseFields<Op = Self> + crate::execution::Completed<'a>
    where
        A: 'a;
    /// Bind strict endpoint variables, execute with temporary storage, and encode
    /// the successful data object or registered root projection.
    ///
    /// This bridge keeps operation-specific input and storage lifetimes inside
    /// generated code. Honor `context.options` through execution and encoding.
    ///
    /// # Errors
    /// Returns owned input, request, field, projection, or encoding diagnostics.
    /// Serialization failures may leave partial output.
    fn run_into<'a>(
        api: &'a A,
        context: crate::BorrowedResolverContext<'a, Self::Request, Self::Loaders>,
        variables: &'a (impl EndpointInput + ?Sized),
        encoding: EndpointEncoding<'a>,
    ) -> impl std::future::Future<Output = Result<EncodedEndpoint, ExecutionError>> + Send + 'a
    where
        A: 'a,
        Self::Request: 'a,
        Self::Loaders: 'a;

    /// Execute prepared inputs with caller-owned storage.
    fn execute<'a>(
        api: &'a A,
        context: crate::BorrowedResolverContext<'a, Self::Request, Self::Loaders>,
        inputs: &'a Self::Inputs<'a>,
        storage: &'a mut Self::Storage,
    ) -> impl std::future::Future<Output = crate::Response<'a, Self::Data<'a>>> + Send + 'a
    where
        A: 'a,
        Self::Request: 'a,
        Self::Loaders: 'a,
        Self::Storage: 'a;
}

/// Runtime classification of an unconditional projected root field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldOutcome {
    /// A non-null concrete object, list, scalar, or enum value.
    #[default]
    Value,
    /// A nullable root field that resolved to `null` with no execution errors.
    Null,
    /// An abstract (union or interface) root field that resolved to a concrete object type.
    Abstract(&'static str),
}

/// Generated direct encoding support; implementations do not build JSON trees.
pub trait ResponseFields {
    /// Generated operation identity.
    type Op: OperationType;
    /// Contract for this concrete operation response.
    const CONTRACT: &'static Operation;

    /// Append an unconditional root value by response key.
    ///
    /// Returns `None` for unknown or conditional fields, without writing bytes.
    /// Serialization failure may leave partial output in the caller's buffer.
    fn encode_field(&self, key: &str, output: &mut Buffer<'_>) -> Option<Result<(), Aborted>>;

    /// Classify an unconditional projected root field directly from its completed column.
    fn field_outcome(&self, _key: &str) -> FieldOutcome {
        FieldOutcome::Value
    }

    /// Read a supported scalar or enum child of an unconditional root object by response aliases.
    /// Returns `None` for absent, null, conditional, or unsupported values.
    fn projected_field_text(&self, _root: &str, _key: &str) -> Option<String> {
        None
    }
}

/// A root projection validated once when an endpoint is registered.
#[derive(Clone, Copy)]
pub struct Projection {
    operation: &'static Operation,
    field: &'static Field,
}

/// Projection registration or encoding failure.
#[derive(Debug, snafu::Snafu)]
pub enum ProjectionError {
    /// The response key does not exist or can be skipped.
    #[snafu(display("Projection requires an unconditional root response key"))]
    InvalidField,
    /// A projection was used with a different compiled operation.
    #[snafu(display("Projection belongs to a different operation"))]
    WrongOperation,
    /// Execution failed; inspect the response's request and field errors.
    #[snafu(display("Failed execution has no successful projected response"))]
    Execution,
    /// The projected bytes exceeded the attached execution budget.
    #[snafu(display("Projected response exceeds the response byte limit"))]
    ResponseLimit,
    /// Direct JSON encoding failed.
    #[snafu(display("Projected response encoding failed: {source}"))]
    Encoding {
        /// Underlying serialization error.
        source: serde_json::Error,
    },
}

/// An owned failure from fixed-endpoint binding, execution, or encoding.
///
/// Endpoints return no success body when any part of the operation fails,
/// including fields outside a projection. Applications choose HTTP status codes
/// and error bodies using these diagnostics; private backend causes remain intact.
#[derive(Debug, snafu::Snafu)]
#[snafu(module)]
#[non_exhaustive]
pub enum ExecutionError {
    /// Invalid endpoint parameters or operation variables; no resolver ran.
    #[snafu(display("Invalid endpoint inputs: {source}"))]
    #[snafu(context(false))]
    Input {
        /// Retained coercion diagnostic, including its input path.
        source: InputError,
    },
    /// Request policy prevented operation execution.
    #[snafu(display("Endpoint request rejected: {source}"))]
    Request {
        /// Retained policy failure and any private cause.
        source: crate::ResolverError,
    },
    /// Field completion or an execution budget failed.
    #[snafu(display("Endpoint execution failed"))]
    Fields {
        /// Errors in selection order, retaining paths, extensions, and causes.
        errors: Vec<crate::FieldError>,
    },
    /// The successful output could not be serialized.
    #[snafu(display("Endpoint response encoding failed: {source}"))]
    Encoding {
        /// Underlying serialization failure.
        source: serde_json::Error,
    },
    /// Invalid projection or a response without successful data.
    #[snafu(display("Endpoint projection failed: {source}"))]
    Projection {
        /// Retained projection diagnostic.
        source: ProjectionError,
    },
}

impl Projection {
    /// Validate a selected root key, including aliases. No allocation is needed.
    ///
    /// # Errors
    /// Rejects unknown and conditional root keys.
    pub fn field(operation: &'static Operation, key: &str) -> Result<Self, ProjectionError> {
        let field = operation
            .fields
            .iter()
            .find(|field| field.name == key && !field.conditional)
            .ok_or(ProjectionError::InvalidField)?;
        Ok(Self { operation, field })
    }

    /// The operation this projection was validated against.
    #[must_use]
    pub fn operation(&self) -> &'static Operation {
        self.operation
    }

    /// The projected value's description, shared with documentation adapters.
    #[must_use]
    pub fn descriptor(&self) -> &'static Field {
        self.field
    }
}

impl<D: ResponseFields> crate::Response<'_, D> {
    /// Encode successful endpoint data and capture requested response fields.
    ///
    /// Configure projection, budget, and metadata fields through `EndpointEncoding`.
    /// Any execution error rejects the complete output and retains its diagnostics.
    ///
    /// # Errors
    /// Returns request, field, projection, or serialization failures. Response-size
    /// overflow discards partial bytes. Serialization failures may leave partial output.
    /// The budget attached during execution takes precedence over an encoding budget.
    pub fn encode_endpoint_into<'a>(
        self,
        encoding: EndpointEncoding<'_>,
    ) -> Result<EncodedEndpoint, ExecutionError>
    where
        D: crate::execution::Completed<'a>,
    {
        let EndpointEncoding {
            output,
            projection,
            encoding_budget: budget,
            fields,
        } = encoding;
        let budget = self.budget.or(budget);
        let start = output.len();
        let cache_policy = self.cache_policy();
        let data = match self.outcome {
            crate::ResponseOutcome::Rejected(source) => {
                return Err(ExecutionError::Request { source });
            }
            crate::ResponseOutcome::Completed { errors, .. }
            | crate::ResponseOutcome::Aborted(errors)
                if !errors.is_empty() =>
            {
                return Err(ExecutionError::Fields { errors });
            }
            crate::ResponseOutcome::Completed {
                data,
                root_null: false,
                ..
            } => data,
            _ => {
                return Err(ExecutionError::Projection {
                    source: ProjectionError::Execution,
                });
            }
        };
        let (encoded, written, typename, is_null) = {
            let mut buffer = match budget {
                Some(budget) => {
                    crate::wiring::output::Buffer::bounded(output, budget.max_response_bytes())
                }
                None => crate::wiring::output::Buffer::unbounded(output),
            };
            let (encoded, typename, is_null) = match projection {
                Some(projection) => {
                    if !std::ptr::eq(D::CONTRACT, projection.operation) {
                        return Err(ExecutionError::Projection {
                            source: ProjectionError::WrongOperation,
                        });
                    }
                    let encoded = data
                        .encode_field(projection.field.name, &mut buffer)
                        .ok_or(ExecutionError::Projection {
                            source: ProjectionError::InvalidField,
                        })?;
                    let (typename, is_null) = match data.field_outcome(projection.field.name) {
                        FieldOutcome::Value => (None, false),
                        FieldOutcome::Null => (None, true),
                        FieldOutcome::Abstract(name) => (Some(name), false),
                    };
                    (encoded, typename, is_null)
                }
                None => (data.encode_data(&mut buffer), None, false),
            };
            let encoded = match encoded {
                Ok(()) => Ok(()),
                Err(crate::wiring::output::Aborted) => Err(buffer
                    .take_error()
                    .unwrap_or(crate::wiring::output::WriteError::LimitExceeded)),
            };
            (encoded, buffer.written(), typename, is_null)
        };
        match encoded {
            Ok(()) => {
                for (key, value) in fields.into_iter().flatten() {
                    *value = projection.and_then(|projection| {
                        data.projected_field_text(projection.descriptor().name, key)
                    });
                }
                if let Some(budget) = budget {
                    budget.record_response_bytes(written);
                }
                Ok(EncodedEndpoint {
                    vary: self.vary,
                    cache_policy,
                    typename,
                    is_null,
                })
            }
            Err(crate::wiring::output::WriteError::LimitExceeded) => {
                output.truncate(start);
                let Some(budget) = budget else {
                    unreachable!("unbounded buffer cannot exceed limit");
                };
                let error = budget.response_limit_exceeded();
                Err(ExecutionError::Fields {
                    errors: vec![crate::FieldError {
                        error,
                        path: Vec::new(),
                        locations: Vec::new(),
                    }],
                })
            }
            Err(crate::wiring::output::WriteError::Json(source)) => {
                Err(ExecutionError::Encoding { source })
            }
        }
    }

    fn successful_data(&self) -> Result<&D, ProjectionError> {
        match &self.outcome {
            crate::ResponseOutcome::Completed {
                data,
                root_null: false,
                errors,
            } if errors.is_empty() => Ok(data),
            _ => Err(ProjectionError::Execution),
        }
    }

    /// Append the complete successful data object without a GraphQL envelope.
    ///
    /// # Errors
    /// Rejects execution errors without writing bytes. Serialization errors may
    /// leave partial output, which the transport must discard. Budget overflow
    /// rolls back this append and returns [`ProjectionError::ResponseLimit`].
    pub fn encode_success_into<'a>(&self, output: &mut Vec<u8>) -> Result<(), ProjectionError>
    where
        D: crate::execution::Completed<'a>,
    {
        let data = self.successful_data()?;
        self.encode_success(output, |buffer| Some(data.encode_data(buffer)))
    }

    /// Append a successful root value directly, without a GraphQL envelope.
    ///
    /// The complete operation has already executed. Any execution error, even
    /// outside the projection, rejects the response without writing data. Error
    /// paths remain unchanged. A successful nullable field encodes as JSON null.
    ///
    /// # Errors
    /// Rejects mismatched operations and failed execution before writing bytes.
    /// Serialization errors may leave partial output. Budget overflow rolls back
    /// this append and returns [`ProjectionError::ResponseLimit`].
    pub fn encode_projected_into(
        &self,
        projection: &Projection,
        output: &mut Vec<u8>,
    ) -> Result<(), ProjectionError> {
        if !std::ptr::eq(D::CONTRACT, projection.operation) {
            return Err(ProjectionError::WrongOperation);
        }
        let data = self.successful_data()?;
        self.encode_success(output, |buffer| {
            data.encode_field(projection.field.name, buffer)
        })
    }

    fn encode_success(
        &self,
        output: &mut Vec<u8>,
        encode: impl FnOnce(&mut Buffer<'_>) -> Option<Result<(), Aborted>>,
    ) -> Result<(), ProjectionError> {
        let start = output.len();
        let mut buffer = match self.budget {
            Some(budget) => Buffer::bounded(output, budget.max_response_bytes()),
            None => Buffer::unbounded(output),
        };
        match encode(&mut buffer).ok_or(ProjectionError::InvalidField)? {
            Ok(()) => {
                if let Some(budget) = self.budget {
                    budget.record_response_bytes(buffer.written());
                }
                Ok(())
            }
            Err(Aborted) => match buffer.take_error() {
                Some(crate::wiring::output::WriteError::Json(source)) => {
                    Err(ProjectionError::Encoding { source })
                }
                _ => {
                    output.truncate(start);
                    let budget = self.budget.expect("unbounded buffer cannot exceed limit");
                    let _ = budget.response_limit_exceeded();
                    Err(ProjectionError::ResponseLimit)
                }
            },
        }
    }
}

/// A custom scalar's schema functions, generated from its configured codec type.
pub struct Scalar {
    /// GraphQL scalar name.
    pub name: &'static str,
    /// Evaluate the non-null input schema during document generation.
    pub json_input: fn() -> serde_json::Value,
    /// Evaluate the non-null output schema during document generation.
    pub json_output: fn() -> serde_json::Value,
    /// Optional transport-neutral textual representation.
    pub text: fn() -> Option<TextRepresentation>,
}

/// Schema descriptions required of configured codecs when contracts are enabled.
/// Methods run during endpoint registration, never during query execution.
///
/// All returned schemas, including [`TextRepresentation::schema`], use JSON
/// Schema semantics. Regular-expression `pattern` values must be ECMAScript
/// compatible; they are passed through to `OpenAPI` without translation. Patterns
/// match substrings unless explicitly anchored (for example, `^[A-Z]{3}$`).
///
/// Implementations may supply ECMAScript patterns directly, regardless of the
/// codec's runtime regex dialect. A codec using another dialect owns any required
/// translation: `RegularExpression<P>` validates with I-Regexp and translates
/// its expression in its implementation of this trait.
pub trait ScalarContract: crate::scalar::Scalar {
    /// JSON Schema for a non-null input wire value.
    fn json_input() -> serde_json::Value;
    /// JSON Schema for a non-null output wire value.
    fn json_output() -> serde_json::Value;
    /// Describe a supported textual representation, or return unsupported.
    /// Conversion precedes the existing scalar parser; the schema must describe
    /// the values accepted by both steps. Defaults to unsupported.
    #[must_use]
    fn text() -> Option<TextRepresentation> {
        None
    }
}

/// Conversion of text before the existing scalar parser runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextEncoding {
    /// Borrow text unchanged, including empty strings and leading zeros.
    String,
    /// Parse a signed decimal integer, represented as an i128 wire value.
    Integer,
    /// Parse a finite f64, using the codec's numeric input behavior.
    Number,
    /// Accept exactly `true` or `false`.
    Boolean,
}

/// A primitive textual representation paired with its conversion policy.
/// The schema describes the decoded primitive, including codec constraints.
/// It must be self-contained and have a root `type` matching `encoding`, or be
/// the boolean schema `false`.
pub struct TextRepresentation {
    /// Accepted primitive values after text conversion and scalar validation.
    pub schema: serde_json::Value,
    /// Convert text without invoking the codec; generated binding validates once.
    pub encoding: TextEncoding,
}
