//! Optional runtime GraphQL parsing and validation over generated schema dispatch.
//!
//! Enable the `interpreter` Cargo feature to use this module.
//!
//! This module supports the same scalar, enum, input-object, object, list, argument, and
//! variable slice as registered execution, including interfaces, unions,
//! fragments, field merging, `@skip`/`@include`, `__typename`, and serial mutation
//! roots, schema introspection, and subscriptions with all supported output shapes.
//! With `operation-directives` and schema opt-in, custom operation directives are
//! exposed through the generated operation context.
//! Custom directives on fields, fragments, and variables remain unsupported.

mod limits;
mod operation;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use apollo_compiler::{
    ExecutableDocument, Schema as ApolloSchema,
    ast::{self, OperationType, Type},
    validation::{DiagnosticList, Valid},
};
use gqlift_frontend::collect;
pub use limits::{Limits, LimitsBuilder};
pub use operation::ParsedOperation;
use snafu::{ResultExt, Snafu};

use crate::{
    dynamic::{self, Expr, InputType, Plan, Selection, Variable},
    operation::Kind,
    wiring::input::Scalar,
};

/// Retained compiler diagnostics, including source locations.
#[derive(Debug)]
pub struct Diagnostics {
    errors: DiagnosticList,
    context: DiagnosticContext,
}

#[derive(Clone, Copy, Debug)]
enum DiagnosticContext {
    Syntax,
    Validation(ErrorDisclosure),
}

// Apollo's kind accessor is unstable; keep the dependency in this one place.
// The exact compiler version is pinned in the workspace. Unknown and newly
// introduced kinds stay redacted until their message contents are reviewed.
fn document_only(diagnostic: &apollo_compiler::validation::DiagnosticData) -> bool {
    matches!(
        diagnostic.unstable_error_name(),
        Some(
            "UndefinedVariable"
                | "UnusedVariable"
                | "UniqueVariable"
                | "UniqueArgument"
                | "UndefinedFragment"
                | "UnusedFragment"
                | "RecursiveFragmentDefinition"
                | "OperationNameCollision"
                | "FragmentNameCollision"
                | "AmbiguousAnonymousOperation"
        )
    )
}

pub use crate::ErrorDisclosure;

/// A client-facing preparation diagnostic, without terminal formatting.
#[derive(Debug)]
pub struct Diagnostic {
    /// Short explanation of the invalid document.
    pub message: String,
    /// Positions in the submitted query, starting at line 1 and column 1.
    pub locations: Vec<crate::Location>,
}

impl Diagnostics {
    fn syntax(errors: DiagnosticList) -> Self {
        Self {
            errors,
            context: DiagnosticContext::Syntax,
        }
    }

    fn validation(errors: DiagnosticList, disclosure: ErrorDisclosure) -> Self {
        Self {
            errors,
            context: DiagnosticContext::Validation(disclosure),
        }
    }

    /// Return short messages and query locations for GraphQL responses.
    ///
    /// Schema excerpts, suggestions, and terminal reports are omitted. Validation
    /// messages follow [`ErrorDisclosure`]; syntax errors retain their explanations.
    pub fn errors(&self) -> impl ExactSizeIterator<Item = Diagnostic> + '_ {
        use apollo_compiler::diagnostic::ToCliReport as _;

        gqlift_frontend::ordered_diagnostics(&self.errors).map(|diagnostic| {
            let error = diagnostic.to_json();
            let detailed = match self.context {
                DiagnosticContext::Syntax
                | DiagnosticContext::Validation(ErrorDisclosure::Detailed) => true,
                DiagnosticContext::Validation(ErrorDisclosure::Redacted) => {
                    document_only(diagnostic.error)
                }
            };
            let message = if detailed {
                error.message
            } else {
                "The document is not valid for this schema.".to_owned()
            };
            let query_location = diagnostic.error.location().is_some_and(|span| {
                diagnostic
                    .sources
                    .get(&span.file_id())
                    .is_some_and(|source| source.path() == std::path::Path::new("<query>"))
            });
            let locations = if query_location {
                error
                    .locations
                    .into_iter()
                    .map(|location| crate::Location {
                        line: location.line,
                        column: location.column,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            Diagnostic { message, locations }
        })
    }
}
impl std::fmt::Display for Diagnostics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for diagnostic in gqlift_frontend::ordered_diagnostics(&self.errors) {
            std::fmt::Display::fmt(&diagnostic, f)?;
        }
        Ok(())
    }
}
impl std::error::Error for Diagnostics {}
/// Retained operation-selection diagnostics from the compiler adapter.
#[derive(Debug)]
pub struct OperationError {
    source: apollo_compiler::request::RequestError,
    available: Vec<String>,
    omitted: usize,
    suggestion: Option<String>,
}
impl OperationError {
    fn new(
        source: apollo_compiler::request::RequestError,
        document: &ExecutableDocument,
        requested: Option<&str>,
    ) -> Self {
        let mut available: Vec<_> = document
            .operations
            .named
            .keys()
            .map(ToString::to_string)
            .collect();
        available.sort_unstable();
        let suggestion = requested.and_then(|name| {
            let mut closest: Vec<_> = available
                .iter()
                .map(|candidate| (strsim::damerau_levenshtein(name, candidate), candidate))
                .collect();
            closest.sort_unstable();
            let (distance, candidate) = closest.first()?;
            let threshold = name.len().div_ceil(3).clamp(1, 3);
            (*distance <= threshold && closest.get(1).is_none_or(|(next, _)| next != distance))
                .then(|| (*candidate).clone())
        });
        let omitted = available.len().saturating_sub(10);
        available.truncate(10);
        Self {
            source,
            available,
            omitted,
            suggestion,
        }
    }
}
impl std::fmt::Display for OperationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.source.message().fmt(f)?;
        if let Some(suggestion) = &self.suggestion {
            write!(f, ". Did you mean `{suggestion}`?")?;
        }
        if !self.available.is_empty() {
            let separator = if self.suggestion.is_some() { " " } else { ". " };
            write!(
                f,
                "{separator}Available operations: {}",
                self.available.join(", ")
            )?;
            if self.omitted > 0 {
                write!(f, ", …and {} more", self.omitted)?;
            }
            f.write_str(".")?;
        }
        Ok(())
    }
}
impl std::error::Error for OperationError {}
/// Runtime preparation failure; execution has not started.
#[derive(Debug, Snafu)]
pub enum Error {
    /// A runtime document exceeded a preparation budget before execution.
    #[snafu(display("{resource} exceeds {limit}"))]
    LimitExceeded {
        /// Stable resource identifier: `document_bytes`, `tokens`, `field_depth`,
        /// `expanded_selections`, `aliases`, `root_fields`, `directives`, or
        /// `plan_selections`.
        resource: &'static str,
        /// Configured maximum.
        limit: usize,
    },
    /// The operation document is not valid GraphQL syntax.
    #[snafu(display("Invalid GraphQL syntax."))]
    Parse {
        /// Underlying parser diagnostics.
        source: Diagnostics,
    },
    /// Invalid schema or operation, with original diagnostics retained.
    #[snafu(display("Invalid GraphQL document."))]
    Validation {
        /// Underlying compiler diagnostics.
        source: Diagnostics,
    },
    /// The requested operation cannot be selected.
    #[snafu(display("Cannot select the GraphQL operation."))]
    Operation {
        /// Underlying operation-selection error.
        source: OperationError,
    },
    /// A parser adapter produced an inconsistent plan.
    #[snafu(display("Invalid GraphQL execution plan."))]
    Plan {
        /// Structural plan failure.
        source: dynamic::PlanError,
    },
    /// Schema introspection was disabled when generating runtime metadata.
    #[snafu(display("Schema introspection is disabled for this request."))]
    IntrospectionDisabled,
    /// A validated feature is outside the current interpreted slice.
    #[snafu(display("GraphQL feature {feature:?} is not supported."))]
    Unsupported {
        /// Unsupported feature identifier.
        feature: String,
    },
}
impl Error {
    /// Stable diagnostic code, independent of the displayed explanation.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::LimitExceeded { .. } => "query_limit",
            Self::Parse { .. } => "document_parse",
            Self::Validation { .. } => "document_validation",
            Self::Operation { .. } => "operation_selection",
            Self::Plan { .. } => "plan_validation",
            Self::IntrospectionDisabled => "introspection_disabled",
            Self::Unsupported { .. } => "unsupported_feature",
        }
    }
}
impl From<gqlift_frontend::Error> for Error {
    fn from(error: gqlift_frontend::Error) -> Self {
        match error {
            gqlift_frontend::Error::Unsupported { feature } => unsupported(feature),
        }
    }
}

fn unsupported(feature: impl Into<String>) -> Error {
    Error::Unsupported {
        feature: feature.into(),
    }
}

#[derive(Debug)]
struct MetadataIndex {
    fields: std::collections::HashMap<(usize, &'static str), usize>,
    input_types: std::collections::HashMap<&'static str, NamedInputType>,
}

#[derive(Clone, Copy, Debug)]
enum NamedInputType {
    Custom(&'static crate::wiring::input::CustomScalar),
    Enum(&'static crate::wiring::input::Enum),
    Object(&'static crate::wiring::input::Object),
}

impl MetadataIndex {
    fn new(metadata: &'static dynamic::Metadata) -> Self {
        let fields = metadata
            .fields
            .iter()
            .enumerate()
            .map(|(id, definition)| ((definition.owner, definition.name), id))
            .collect();
        let mut input_types = std::collections::HashMap::with_capacity(
            metadata.scalars.len() + metadata.enums.len() + metadata.input_objects.len(),
        );
        for definition in metadata.scalars {
            input_types.insert(definition.name, NamedInputType::Custom(definition));
        }
        for definition in metadata.enums {
            input_types.insert(definition.name, NamedInputType::Enum(definition));
        }
        for definition in metadata.input_objects {
            input_types.insert(definition.name, NamedInputType::Object(definition));
        }
        Self {
            fields,
            input_types,
        }
    }
}

/// Parse, validate, and plan runtime queries using generated metadata.
///
/// Construct once from the generated `schema::dynamic::METADATA`, then call
/// [`Self::prepare`] for each query document. This type prepares operations;
/// the generated `schema::Schema` trait connects your application's Rust types
/// to resolver contracts.
#[derive(Debug)]
pub struct Interpreter {
    metadata: &'static dynamic::Metadata,
    index: MetadataIndex,
    validated: Valid<ApolloSchema>,
    limits: Limits,
    error_disclosure: ErrorDisclosure,
}

impl Interpreter {
    /// Validate generated SDL once and use the default [`Limits`] for query text.
    ///
    /// # Errors
    /// Returns schema diagnostics for invalid metadata.
    pub fn new(metadata: &'static dynamic::Metadata) -> Result<Self, Error> {
        Self::with_limits(metadata, Limits::default())
    }

    /// Validate generated SDL and configure immutable runtime preparation limits.
    /// Build-time registered operations are not checked against these limits.
    ///
    /// # Errors
    /// Returns schema diagnostics for invalid metadata.
    pub fn with_limits(
        metadata: &'static dynamic::Metadata,
        limits: Limits,
    ) -> Result<Self, Error> {
        let validated =
            ApolloSchema::parse_and_validate(metadata.sdl, "<schema>").map_err(|error| {
                Error::Validation {
                    source: Diagnostics::validation(error.errors, ErrorDisclosure::default()),
                }
            })?;
        Ok(Self {
            metadata,
            index: MetadataIndex::new(metadata),
            validated,
            limits,
            error_disclosure: ErrorDisclosure::default(),
        })
    }

    /// Choose client-facing validation detail independently of introspection.
    ///
    /// Defaults to [`ErrorDisclosure::Redacted`]. Use
    /// [`ErrorDisclosure::Detailed`] for development or trusted clients.
    #[must_use]
    pub fn with_error_disclosure(mut self, disclosure: ErrorDisclosure) -> Self {
        self.error_disclosure = disclosure;
        self
    }
    /// Parse and validate arbitrary runtime operation text, then build an owned plan.
    /// Names, literals, and selection count are supplied by this request.
    ///
    /// # Errors
    /// Returns preparation-limit, parse, validation, operation-selection,
    /// unsupported-feature, or plan-construction errors.
    pub fn prepare(&self, document: &str, operation_name: Option<&str>) -> Result<Plan, Error> {
        self.parse(document, operation_name)?.prepare()
    }

    /// Parse, validate the entire document, and select an operation without planning.
    ///
    /// # Errors
    /// Returns preparation-limit, parse, validation, or operation-selection diagnostics.
    pub fn parse(
        &self,
        document: &str,
        operation_name: Option<&str>,
    ) -> Result<ParsedOperation<'_>, Error> {
        Limits::check(
            "document_bytes",
            self.limits.max_document_bytes,
            document.len(),
        )?;
        let mut parser = ast::Document::parser().token_limit(self.limits.max_tokens);
        let parsed = crate::__gqlift_phase!("parse", parser.parse_ast(document, "<query>"));
        // Apollo reports the first token beyond its limit. The token-boundary
        // regression guards this contract across dependency upgrades.
        Limits::check("tokens", self.limits.max_tokens, parser.tokens_reached())?;
        let mut parsed_document = parsed.map_err(|error| Error::Parse {
            source: Diagnostics::syntax(error.errors),
        })?;
        self.limits.document(&parsed_document)?;
        // Validation diagnostics can refer to schema definitions as well as
        // query text, so each document needs the schema's source locations.
        Arc::make_mut(&mut parsed_document.sources).extend(
            self.validated
                .sources
                .iter()
                .map(|(id, source)| (*id, source.clone())),
        );
        let document = crate::__gqlift_phase!(
            "validate",
            parsed_document
                .to_executable_validate(&self.validated)
                .map_err(|error| Error::Validation {
                    source: Diagnostics::validation(error.errors, self.error_disclosure),
                })
        )?;
        let operation = document
            .operations
            .get(operation_name)
            .map_err(|source| Error::Operation {
                source: OperationError::new(source, &document, operation_name),
            })?
            .clone();
        let introspection = gqlift_frontend::uses_introspection(&document, &operation);
        if !self.metadata.introspection && introspection {
            return Err(Error::IntrospectionDisabled);
        }
        Ok(ParsedOperation::new(
            self,
            document,
            operation,
            introspection,
        ))
    }

    fn plan(
        &self,
        document: &Valid<ExecutableDocument>,
        operation: &apollo_compiler::executable::Operation,
        introspection: bool,
    ) -> Result<Plan, Error> {
        let kind = match operation.operation_type {
            OperationType::Query => Kind::Query,
            OperationType::Mutation => Kind::Mutation,
            OperationType::Subscription => Kind::Subscription,
        };
        let root = match kind {
            Kind::Subscription => self
                .metadata
                .subscription
                .ok_or_else(|| unsupported("missing_subscription_root"))?,
            Kind::Query => self.metadata.query,
            Kind::Mutation => self
                .metadata
                .mutation
                .ok_or_else(|| unsupported("missing_mutation_root"))?,
        };
        if !operation.directives.is_empty()
            && (!cfg!(feature = "operation-directives") || !self.metadata.operation_directives)
        {
            return Err(unsupported("operation_directives_disabled"));
        }
        let names = operation
            .variables
            .iter()
            .map(|variable| variable.name.to_string())
            .collect::<Vec<_>>();
        let variables = operation_variables(&self.index, document, operation, &names)?;
        let mut selections = Vec::new();
        let roots = collect(
            &CollectionContext {
                metadata: self.metadata,
                index: &self.index,
                schema: &self.validated,
                document,
                variables: &names,
                max_selections: self.limits.max_plan_selections,
            },
            &[collect::ConditionalSet::root(&operation.selection_set)],
            &[root],
            &mut selections,
        )?;
        let plan = Plan::new(
            self.metadata,
            kind,
            variables,
            selections,
            roots,
            introspection,
        )
        .context(PlanSnafu)?;
        #[cfg(any(feature = "telemetry-operations", feature = "operation-directives"))]
        let plan = plan.with_operation_name(operation.name.as_ref().map(ToString::to_string));
        #[cfg(feature = "operation-directives")]
        let plan = {
            let directives = operation
                .directives
                .iter()
                .map(|directive| {
                    let definition = &self.validated.directive_definitions[&directive.name];
                    let arguments = definition
                        .arguments
                        .iter()
                        .map(|argument| {
                            directive
                                .arguments
                                .iter()
                                .find(|value| value.name == argument.name)
                                .map_or(Ok(Expr::Missing), |argument| {
                                    expression(&argument.value, &names)
                                })
                        })
                        .collect::<Result<Vec<_>, Error>>()?;
                    Ok(dynamic::OperationDirective {
                        name: directive.name.to_string(),
                        arguments,
                    })
                })
                .collect::<Result<Vec<_>, Error>>()?;
            plan.with_operation_directives(directives)
                .context(PlanSnafu)?
        };
        Ok(plan)
    }
}
fn operation_variables(
    index: &MetadataIndex,
    document: &Valid<ExecutableDocument>,
    operation: &apollo_compiler::executable::Operation,
    names: &[String],
) -> Result<Vec<Variable>, Error> {
    let condition_variables = collect::condition_variables(document, &operation.selection_set);
    operation
        .variables
        .iter()
        .map(|variable| {
            if !variable.directives.is_empty() {
                return Err(unsupported("variable_directives"));
            }
            Ok(Variable {
                name: variable.name.to_string(),
                // Defaults still apply, but directive argument usage rules
                // out null even when the declaration itself is nullable.
                ty: if condition_variables.contains(variable.name.as_str()) {
                    InputType::Scalar(Scalar::Boolean)
                } else {
                    input_type(index, &variable.ty)?
                },
                default: match &variable.default_value {
                    Some(value) => expression(value, names)?,
                    None => Expr::Missing,
                },
            })
        })
        .collect::<Result<Vec<_>, Error>>()
}
fn input_type(index: &MetadataIndex, ty: &Type) -> Result<InputType, Error> {
    let inner = match ty {
        Type::Named(name) | Type::NonNullNamed(name) => match name.as_str() {
            "String" => InputType::Scalar(Scalar::String),
            "ID" => InputType::Scalar(Scalar::Id),
            "Int" => InputType::Scalar(Scalar::Int),
            "Float" => InputType::Scalar(Scalar::Float),
            "Boolean" => InputType::Scalar(Scalar::Boolean),
            name => match index.input_types.get(name).copied() {
                Some(NamedInputType::Custom(definition)) => InputType::Custom(definition),
                Some(NamedInputType::Enum(definition)) => InputType::Enum(definition),
                Some(NamedInputType::Object(definition)) => InputType::Object(definition),
                None => return Err(unsupported(format!("input_type:{name}"))),
            },
        },
        Type::List(inner) | Type::NonNullList(inner) => {
            InputType::List(Box::new(input_type(index, inner)?))
        }
    };
    Ok(if matches!(ty, Type::Named(_) | Type::List(_)) {
        InputType::Nullable(Box::new(inner))
    } else {
        inner
    })
}
fn expression(value: &ast::Value, variables: &[String]) -> Result<Expr, Error> {
    Ok(match value {
        ast::Value::Null => Expr::Null,
        ast::Value::String(value) => Expr::Text(value.clone()),
        ast::Value::Int(value) => Expr::Int(value.to_string()),
        ast::Value::Float(value) => Expr::Float(
            value
                .try_to_f64()
                .map_err(|_| unsupported("input_float_literal_range"))?,
        ),
        ast::Value::Boolean(value) => Expr::Boolean(*value),
        ast::Value::List(values) => Expr::List(
            values
                .iter()
                .map(|value| expression(value, variables))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        ast::Value::Variable(name) => Expr::Variable(
            variables
                .iter()
                .position(|variable| variable == name.as_str())
                .expect("validated variable"),
        ),
        ast::Value::Enum(value) => Expr::Enum(value.to_string()),
        ast::Value::Object(fields) => Expr::Object(
            fields
                .iter()
                .map(|(name, value)| Ok((name.to_string(), expression(value, variables)?)))
                .collect::<Result<_, Error>>()?,
        ),
    })
}
impl From<gqlift_frontend::Location> for crate::Location {
    fn from(location: gqlift_frontend::Location) -> Self {
        Self {
            line: location.line,
            column: location.column,
        }
    }
}
struct CollectionContext<'a> {
    metadata: &'static dynamic::Metadata,
    index: &'a MetadataIndex,
    schema: &'a ApolloSchema,
    document: &'a ExecutableDocument,
    variables: &'a [String],
    max_selections: usize,
}

fn collect(
    context: &CollectionContext<'_>,
    sets: &[collect::ConditionalSet],
    owners: &[usize],
    selections: &mut Vec<Selection>,
) -> Result<Vec<usize>, Error> {
    let CollectionContext {
        metadata,
        index,
        schema,
        document,
        variables,
        max_selections,
    } = *context;
    let mut selected = Vec::new();
    for &owner in owners {
        for collected in collect::fields(schema, document, sets, metadata.objects[owner])? {
            Limits::check("plan_selections", max_selections, selections.len() + 1)?;
            let field = &collected.field;
            let key = field.alias.as_ref().unwrap_or(&field.name).as_str();
            let id = index
                .fields
                .get(&(owner, field.name.as_str()))
                .copied()
                .ok_or_else(|| unsupported(format!("schema_field:{}", field.name)))?;
            let definition = &metadata.fields[id];
            let arguments = definition
                .arguments
                .iter()
                .map(|argument| {
                    match field
                        .arguments
                        .iter()
                        .find(|value| value.name.as_str() == argument.name)
                    {
                        Some(value) => expression(&value.value, variables),
                        None => Ok(Expr::Missing),
                    }
                })
                .collect::<Result<Vec<_>, _>>()?;
            let index = selections.len();
            selections.push(Selection {
                field: id,
                key: Arc::from(key),
                locations: collected.locations.into_iter().map(Into::into).collect(),
                occurrences: collected
                    .occurrences
                    .into_iter()
                    .map(|occurrence| crate::wiring::selection::Occurrence {
                        position: occurrence.position,
                        location: occurrence.location.map(Into::into),
                        tests: occurrence
                            .guard
                            .tests
                            .into_iter()
                            .map(|test| crate::wiring::selection::Test {
                                variable: variables
                                    .iter()
                                    .position(|name| name == &test.variable)
                                    .expect("validated condition variable"),
                                expected: test.expected,
                            })
                            .collect(),
                    })
                    .collect(),
                arguments,
                children: Vec::new(),
            });
            if !collected.children.is_empty() {
                selections[index].children =
                    collect(context, &collected.children, definition.objects, selections)?;
            }
            selected.push(index);
        }
    }
    Ok(selected)
}
