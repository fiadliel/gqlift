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
//! The same opt-in exposes variable annotations and active field occurrences.
//! Custom fragment directives remain unsupported.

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
    nesting::MAX_DEPTH,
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

        let mut positions = self
            .errors
            .iter()
            .next()
            .map(|d| gqlift_frontend::Locations::new(d.sources));
        gqlift_frontend::ordered_diagnostics(&self.errors).map(move |diagnostic| {
            let detailed = match self.context {
                DiagnosticContext::Syntax
                | DiagnosticContext::Validation(ErrorDisclosure::Detailed) => true,
                DiagnosticContext::Validation(ErrorDisclosure::Redacted) => {
                    document_only(diagnostic.error)
                }
            };
            let message = if detailed {
                diagnostic.error.to_string()
            } else {
                "The document is not valid for this schema.".to_owned()
            };
            let locations = diagnostic
                .error
                .location()
                .and_then(|span| {
                    let source = diagnostic.sources.get(&span.file_id())?;
                    if source.path() != std::path::Path::new("<query>") {
                        return None;
                    }
                    positions.as_mut()?.get(span).map(Into::into)
                })
                .into_iter()
                .collect();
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

fn invalid_plan(code: &'static str) -> Error {
    Error::Plan {
        source: dynamic::PlanError { code },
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

#[bon::bon]
impl Interpreter {
    /// Validate generated SDL once and use the default [`Limits`] for query text.
    ///
    /// # Errors
    /// Returns schema diagnostics for invalid metadata.
    pub fn new(metadata: &'static dynamic::Metadata) -> Result<Self, Error> {
        Self::builder(metadata).build()
    }

    /// Configure runtime preparation limits and client-facing error disclosure.
    ///
    /// [`InterpreterBuilder::build`] validates the metadata and generated SDL.
    /// Preparation limits apply only to documents submitted at runtime.
    #[builder(finish_fn(doc {
        /// Validate the metadata and generated SDL and create the interpreter.
        ///
        /// # Errors
        /// Returns an error if the metadata or generated SDL is invalid.
    }))]
    pub fn builder(
        #[builder(start_fn)] metadata: &'static dynamic::Metadata,
        /// Preparation limits for submitted documents.
        #[builder(default)]
        limits: Limits,
        /// Client-facing validation detail. Defaults to [`ErrorDisclosure::Redacted`].
        /// This setting is independent of introspection.
        #[builder(default)]
        error_disclosure: ErrorDisclosure,
    ) -> Result<Self, Error> {
        metadata.validate().context(PlanSnafu)?;
        // Collection visits each concrete owner once per sibling group.
        // Repeated owners would produce duplicate response keys.
        let mut last_field = vec![usize::MAX; metadata.objects.len()];
        for (id, field) in metadata.fields.iter().enumerate() {
            for &owner in field.objects {
                if std::mem::replace(&mut last_field[owner], id) == id {
                    return Err(invalid_plan("response_key"));
                }
            }
        }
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
            error_disclosure,
        })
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
        self.limits.check_document_bytes(document.len())?;
        let mut parser = ast::Document::parser().token_limit(self.limits.max_tokens);
        let parsed = crate::__gqlift_phase!("parse", parser.parse_ast(document, "<query>"));
        // Apollo reports the first token beyond its limit. The token-boundary
        // regression guards this contract across dependency upgrades.
        Limits::check("tokens", self.limits.max_tokens, parser.tokens_reached())?;
        let parsed_document = parsed.map_err(|error| Error::Parse {
            source: Diagnostics::syntax(error.errors),
        })?;
        self.limits.document(&parsed_document)?;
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
        operation: &apollo_compiler::Node<apollo_compiler::executable::Operation>,
        introspection: bool,
    ) -> Result<Plan, Error> {
        let kind = match operation.operation_type {
            OperationType::Query => Kind::Query,
            OperationType::Mutation => Kind::Mutation,
            OperationType::Subscription => Kind::Subscription,
        };
        let root = self
            .metadata
            .root(kind)
            .map_err(|error| unsupported(error.code))?;
        let enabled = cfg!(feature = "operation-directives") && self.metadata.operation_directives;
        if !enabled
            && operation
                .variables
                .iter()
                .any(|variable| !variable.directives.is_empty())
        {
            return Err(unsupported("variable_directives"));
        }
        if !enabled && !operation.directives.is_empty() {
            return Err(unsupported("operation_directives_disabled"));
        }
        let names = operation
            .variables
            .iter()
            .map(|variable| variable.name.to_string())
            .collect::<Vec<_>>();
        let variables = operation_variables(&self.index, document, operation, &names)?;
        let mut output = CollectedPlan {
            #[cfg(feature = "operation-directives")]
            executable: dynamic::ExecutableDirectives::default(),
            offsets: Vec::new(),
            selections: Vec::new(),
            shared: Vec::new(),
            expanded: 0,
        };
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
            1,
            &mut output,
        )?;
        let builder = Plan::from_interpreter(self.metadata, kind)
            .variables(variables)
            .selections(output.selections)
            .roots(roots)
            .introspection(introspection);
        #[cfg(any(feature = "telemetry-operations", feature = "operation-directives"))]
        let builder =
            builder.maybe_operation_name(operation.name.as_ref().map(ToString::to_string));
        #[cfg(feature = "operation-directives")]
        let builder = builder.operation_directives(executable_directives(
            &self.validated,
            &names,
            operation.directives.iter(),
        )?);
        let plan = builder
            .build()
            .context(PlanSnafu)?
            .share_children(output.shared);
        // The interpreter parses a single query file. Retain just its shared
        // text, independent of the schema, document AST and validation data.
        let file = operation.location().expect("parsed operation").file_id();
        let query = &document.sources[&file];
        let plan = plan.with_offsets(Arc::clone(query), output.offsets);
        #[cfg(feature = "operation-directives")]
        let plan = {
            for (index, variable) in operation.variables.iter().enumerate() {
                if !variable.directives.is_empty() {
                    let directives =
                        executable_directives(&self.validated, &names, variable.directives.iter())?;
                    output.executable.variables.push((index, directives));
                }
            }
            plan.with_executable_directives(output.executable)
                .context(PlanSnafu)?
        };
        Ok(plan)
    }
}

#[cfg(feature = "operation-directives")]
fn executable_directives<'a>(
    schema: &ApolloSchema,
    names: &[String],
    directives: impl Iterator<Item = &'a apollo_compiler::Node<apollo_compiler::ast::Directive>>,
) -> Result<Vec<dynamic::OperationDirective>, Error> {
    directives
        .map(|directive| {
            let definition = &schema.directive_definitions[&directive.name];
            let arguments = definition
                .arguments
                .iter()
                .map(|argument| {
                    directive
                        .arguments
                        .iter()
                        .find(|value| value.name == argument.name)
                        .map_or(Ok(Expr::Missing), |argument| {
                            expression(&argument.value, names)
                        })
                })
                .collect::<Result<Vec<_>, Error>>()?;
            Ok(dynamic::OperationDirective {
                name: directive.name.to_string(),
                arguments,
            })
        })
        .collect()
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
            Ok(Variable {
                name: variable.name.to_string(),
                // Defaults still apply, but directive argument usage rules
                // out null even when the declaration itself is nullable.
                ty: if condition_variables.contains(variable.name.as_str()) {
                    InputType::Scalar(Scalar::Boolean)
                } else {
                    input_type(index, &variable.ty, MAX_DEPTH)?
                },
                default: match &variable.default_value {
                    Some(value) => expression(value, names)?,
                    None => Expr::Missing,
                },
            })
        })
        .collect::<Result<Vec<_>, Error>>()
}
fn input_type(index: &MetadataIndex, ty: &Type, remaining: usize) -> Result<InputType, Error> {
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
            let remaining = remaining
                .checked_sub(1)
                .ok_or_else(|| invalid_plan("variable_type_depth"))?;
            InputType::List(Box::new(input_type(index, inner, remaining)?))
        }
    };
    Ok(if matches!(ty, Type::Named(_) | Type::List(_)) {
        InputType::Nullable(Box::new(inner))
    } else {
        inner
    })
}
fn expression(value: &ast::Value, variables: &[String]) -> Result<Expr, Error> {
    nested_expression(value, variables, MAX_DEPTH)
}

fn nested_expression(
    value: &ast::Value,
    variables: &[String],
    remaining: usize,
) -> Result<Expr, Error> {
    Ok(match value {
        ast::Value::List(_) | ast::Value::Object(_) if remaining == 0 => {
            return Err(invalid_plan("expression_depth"));
        }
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
                .map(|value| nested_expression(value, variables, remaining - 1))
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
                .map(|(name, value)| {
                    Ok((
                        name.to_string(),
                        nested_expression(value, variables, remaining - 1)?,
                    ))
                })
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

struct CollectedPlan {
    #[cfg(feature = "operation-directives")]
    executable: dynamic::ExecutableDirectives,
    offsets: Vec<u32>,
    selections: Vec<Selection>,
    // Each pair links sibling resolver variants with identical child syntax.
    shared: Vec<(usize, usize)>,
    expanded: usize,
}

impl CollectedPlan {
    #[cfg(feature = "operation-directives")]
    fn collect_directives(
        &mut self,
        schema: &ApolloSchema,
        variables: &[String],
        fields: &[collect::Occurrence],
    ) -> Result<(), Error> {
        if fields.iter().any(|o| o.directives().next().is_some()) {
            let occurrences = fields
                .iter()
                .map(|o| executable_directives(schema, variables, o.directives()))
                .collect::<Result<_, _>>()?;
            self.executable.fields.push(dynamic::FieldDirectives {
                index: self.selections.len(),
                first: self.offsets.len(),
                occurrences,
            });
        }
        Ok(())
    }

    fn occurrence(
        &mut self,
        occurrence: collect::Occurrence,
        variables: &[String],
    ) -> crate::wiring::selection::Occurrence {
        self.offsets
            .push(occurrence.offset.expect("field from parsed query"));
        crate::wiring::selection::Occurrence {
            position: occurrence.position,
            location: None,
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
        }
    }

    fn charge(&mut self, count: usize, limit: usize) -> Result<(), Error> {
        Limits::add("plan_selections", limit, &mut self.expanded, count)
    }
}

fn collect(
    context: &CollectionContext<'_>,
    sets: &[collect::ConditionalSet],
    owners: &[usize],
    depth: usize,
    output: &mut CollectedPlan,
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
    // Scope reuse to sibling variants. Distinct paths, even through the same
    // named fragment, retain their own selection and lookahead identities.
    let mut groups = std::collections::HashMap::new();
    for &owner in owners {
        for collected in collect::fields_for_execution(
            schema,
            document,
            sets,
            metadata.objects[owner],
            None,
            cfg!(feature = "operation-directives") && metadata.operation_directives,
        )? {
            if depth > MAX_DEPTH {
                return Err(invalid_plan("field_depth"));
            }
            output.charge(1, max_selections)?;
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
            // Implementations can narrow the interface's declared output.
            let group = if owners.len() > 1 && !collected.children.is_empty() {
                collect::ChildKey::from_sets(&collected.children)
                    .map(|syntax| (definition.objects, syntax))
            } else {
                None
            };
            let index = output.selections.len();
            #[cfg(feature = "operation-directives")]
            if metadata.operation_directives {
                output.collect_directives(schema, variables, &collected.occurrences)?;
            }
            let occurrences = collected
                .occurrences
                .into_iter()
                .map(|occurrence| output.occurrence(occurrence, variables))
                .collect();
            output.selections.push(Selection {
                field: id,
                key: Arc::from(key),
                locations: Arc::default(),
                occurrences,
                arguments,
                children: Vec::new(),
            });
            if !collected.children.is_empty() {
                if let Some(&(source, cost)) = group.as_ref().and_then(|key| groups.get(key)) {
                    output.charge(cost, max_selections)?;
                    output.shared.push((index, source));
                } else {
                    let before = output.expanded;
                    let children = collect(
                        context,
                        &collected.children,
                        definition.objects,
                        depth + 1,
                        output,
                    )?;
                    output.selections[index].children = children;
                    if let Some(key) = group {
                        groups.insert(key, (index, output.expanded - before));
                    }
                }
            }
            selected.push(index);
        }
    }
    Ok(selected)
}
