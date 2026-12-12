//! Schema-based Smith operations compared with Apollo's independent executor.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "Fixture resolvers implement asynchronous contracts."
)]

use std::{cell::RefCell, collections::HashSet, sync::LazyLock};

use apollo_compiler::{
    ExecutableDocument,
    executable::Operation,
    resolvers::Execution,
    response::{ExecutionResponse, JsonMap, ResponseDataPathSegment},
};
use futures::executor::block_on;
use gqlift::operation::Registered;
use proptest::{
    prelude::*,
    test_runner::{FileFailurePersistence, TestRunner},
};
use serde_json::{Value, json};

#[path = "../smith/fixture.rs"]
mod fixture;
#[path = "../smith/generator.rs"]
mod generator;
#[path = "support/response.rs"]
mod response;
use fixture::{Api, Reference};
use generator::{APOLLO, operations};
mod schema {
    gqlift::include_schema!("smith.rs");
}

static INTERPRETER: LazyLock<gqlift::interpreter::Interpreter> =
    LazyLock::new(|| gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap());

#[derive(Clone, Copy)]
enum Assignment {
    AllFalse,
    AllTrue,
    Mixed,
    Complement,
}

const VARIABLE_SETS: [&str; 5] = ["missing", "all false", "all true", "mixed", "complement"];

#[derive(Default)]
struct Coverage {
    documents: usize,
    clean_documents: usize,
    clean: [usize; VARIABLE_SETS.len()],
    resolver_errors: [usize; VARIABLE_SETS.len()],
    variable_errors: [usize; VARIABLE_SETS.len()],
}

impl Coverage {
    fn add(&mut self, other: &Self) {
        self.documents += other.documents;
        self.clean_documents += other.clean_documents;
        for index in 0..VARIABLE_SETS.len() {
            self.clean[index] += other.clean[index];
            self.resolver_errors[index] += other.resolver_errors[index];
            self.variable_errors[index] += other.variable_errors[index];
        }
    }

    fn report(&self, label: &str) {
        eprintln!(
            "{label}: {}/{} documents have an error-free execution",
            self.clean_documents, self.documents
        );
        for (index, assignment) in VARIABLE_SETS.iter().enumerate() {
            eprintln!(
                "{label}, {assignment}: {} error-free, {} with resolver errors, {} variable rejections",
                self.clean[index], self.resolver_errors[index], self.variable_errors[index]
            );
        }
    }
}

fn variables(operation: &Operation, assignment: Assignment) -> Result<Value, TestCaseError> {
    let mut values = serde_json::Map::new();
    let mut next_boolean = true;
    for variable in &operation.variables {
        let value = match variable.ty.inner_named_type().as_str() {
            "Boolean" => {
                let enabled = match assignment {
                    Assignment::AllFalse => false,
                    Assignment::AllTrue => true,
                    Assignment::Mixed => next_boolean,
                    Assignment::Complement => !next_boolean,
                };
                next_boolean = !next_boolean;
                json!(enabled)
            }
            "String" => match assignment {
                Assignment::AllFalse => Value::Null,
                Assignment::AllTrue | Assignment::Mixed => json!("wire:\"\\\n"),
                Assignment::Complement => json!(""),
            },
            name => {
                return Err(TestCaseError::fail(format!(
                    "unexpected fixture input type {name} for variable ${}",
                    variable.name
                )));
            }
        };
        values.insert(variable.name.to_string(), value);
    }
    Ok(Value::Object(values))
}

fn assert_response(
    expected: &Result<String, String>,
    actual: &Result<String, String>,
    executor: &str,
    variables: &Value,
) -> Result<(), TestCaseError> {
    match (expected, actual) {
        (Err(_), Err(_)) => {}
        (Ok(expected), Ok(actual)) => {
            let expected_response: ExecutionResponse = serde_json::from_str(expected).unwrap();
            let actual_response: ExecutionResponse = serde_json::from_str(actual).unwrap();
            let mut errors = HashSet::new();
            for error in &actual_response.errors {
                prop_assert!(
                    errors.insert((&error.path, &error.message)),
                    "duplicate error {:?}\nexecutor: {}\nvariables: {}",
                    error,
                    executor,
                    variables
                );
            }
            if expected_response.errors.is_empty() && actual_response.errors.is_empty() {
                prop_assert_eq!(
                    actual,
                    expected,
                    "executor: {}\nvariables: {}",
                    executor,
                    variables
                );
            } else {
                // Apollo stops siblings when a non-null failure discards their
                // parent. Gqlift may report more errors from concurrent siblings.
                prop_assert_eq!(
                    serde_json::to_string(&actual_response.data).unwrap(),
                    serde_json::to_string(&expected_response.data).unwrap(),
                    "null propagation differs\nexecutor: {}\nvariables: {}",
                    executor,
                    variables
                );
                prop_assert_eq!(
                    actual_response.errors.is_empty(),
                    expected_response.errors.is_empty(),
                    "error presence differs\nexecutor: {}\nvariables: {}",
                    executor,
                    variables
                );
                for error in &expected_response.errors {
                    prop_assert!(
                        actual_response
                            .errors
                            .iter()
                            .any(|actual| actual.message == error.message
                                && actual.path == error.path),
                        "missing Apollo error {:?}\nexecutor: {}\nvariables: {}\nactual: {}",
                        error,
                        executor,
                        variables,
                        actual
                    );
                }
                let data = serde_json::to_value(&expected_response.data).unwrap();
                for error in &actual_response.errors {
                    let reported = expected_response.errors.iter().any(|expected| {
                        expected.message == error.message && expected.path == error.path
                    });
                    let cancelled = expected_response.errors.iter().any(|expected| {
                        null_boundary(&data, &expected.path)
                            .is_some_and(|boundary| error.path.starts_with(boundary))
                    });
                    prop_assert!(
                        reported || cancelled,
                        "unexpected error outside an Apollo-nullified subtree: {:?}\nexecutor: {}\nvariables: {}",
                        error,
                        executor,
                        variables
                    );
                }
            }
        }
        (Err(error), Ok(_)) => {
            return Err(TestCaseError::fail(format!(
                "{executor} accepted variables Apollo rejected: {error}\nvariables: {variables}"
            )));
        }
        (Ok(_), Err(error)) => {
            return Err(TestCaseError::fail(format!(
                "Apollo accepted variables {executor} rejected: {error}\nvariables: {variables}"
            )));
        }
    }
    Ok(())
}

fn null_boundary<'a>(
    data: &Value,
    path: &'a [ResponseDataPathSegment],
) -> Option<&'a [ResponseDataPathSegment]> {
    let mut value = data;
    for (depth, segment) in path.iter().enumerate() {
        if value.is_null() {
            return Some(&path[..depth]);
        }
        value = match segment {
            ResponseDataPathSegment::Field(name) => value.get(name.as_str())?,
            ResponseDataPathSegment::ListIndex(index) => value.get(*index)?,
        };
    }
    value.is_null().then_some(path)
}

fn compare(
    document: &str,
    registered: Option<schema::registered::Operation>,
) -> Result<Coverage, TestCaseError> {
    let plan = match INTERPRETER.prepare(document, None) {
        Ok(plan) => plan,
        // Smith can generate valid documents beyond the server's admission
        // budgets. They are outside this execution-conformance property.
        Err(gqlift::interpreter::Error::LimitExceeded { resource, limit }) => {
            let message =
                format!("operation exceeds interpreter preparation limit: {resource} > {limit}");
            return Err(if let Some(registered) = registered {
                TestCaseError::fail(format!(
                    "compiled operation {}: {message}",
                    registered.name()
                ))
            } else {
                TestCaseError::reject(message)
            });
        }
        Err(error) => {
            return Err(TestCaseError::fail(format!(
                "preparation failed: {error:?}"
            )));
        }
    };
    let executable = ExecutableDocument::parse_and_validate(&APOLLO, document, "operation.graphql")
        .map_err(|error| {
            TestCaseError::fail(format!("Smith generated an invalid operation: {error}"))
        })?;
    let operation = executable.operations.get(None).unwrap();
    let context = gqlift::ResolverContext::new((), ());
    let mut storage = schema::dynamic::Storage::default();
    let mut coverage = Coverage::default();
    for (index, variables) in [
        json!({}),
        variables(operation, Assignment::AllFalse)?,
        variables(operation, Assignment::AllTrue)?,
        variables(operation, Assignment::Mixed)?,
        variables(operation, Assignment::Complement)?,
    ]
    .into_iter()
    .enumerate()
    {
        let reference_variables: JsonMap = serde_json::from_value(variables.clone()).unwrap();
        let expected = Execution::new(&APOLLO, &executable)
            .raw_variable_values(&reference_variables)
            .execute_sync(&Reference::Query);
        match &expected {
            Ok(response) if response.errors.is_empty() => coverage.clean[index] += 1,
            Ok(_) => coverage.resolver_errors[index] += 1,
            Err(_) => coverage.variable_errors[index] += 1,
        }
        let expected = expected
            .map(|mut response| {
                // Apollo decorates callback errors; compare the fixture's
                // original public message with Gqlift's public message.
                for error in &mut response.errors {
                    if let Some(message) = error.message.strip_prefix("resolver error: ") {
                        error.message = message.to_owned();
                    }
                }
                serde_json::to_string(&response).unwrap()
            })
            .map_err(|error| error.message().to_string());
        let actual = match schema::dynamic::decode(&plan, &variables) {
            Ok(inputs) => {
                let actual = block_on(schema::dynamic::execute(
                    &Api,
                    &context,
                    &inputs,
                    &mut storage,
                ));
                Ok(String::from_utf8(response::encode(&actual)).unwrap())
            }
            Err(error) => Err(error.to_string()),
        };
        assert_response(&expected, &actual, "interpreted execution", &variables)?;
        if let Some(registered) = registered {
            let mut output = Vec::new();
            let registered =
                match block_on(registered.run_into(&Api, &context, &variables, &mut output)) {
                    Ok(_) => Ok(String::from_utf8(output).unwrap()),
                    Err(gqlift::operation::Error::Input { source }) => Err(source.to_string()),
                    Err(error) => {
                        return Err(TestCaseError::fail(format!(
                            "registered execution failed: {error:?}"
                        )));
                    }
                };
            assert_response(&expected, &registered, "registered execution", &variables)?;
            if let (Ok(registered), Ok(interpreted)) = (&registered, &actual) {
                response::assert_equivalent(registered.as_bytes(), interpreted.as_bytes());
            }
        }
    }
    coverage.documents = 1;
    coverage.clean_documents = usize::from(coverage.clean.iter().any(|&count| count > 0));
    Ok(coverage)
}

#[test]
fn registered_operations_match_apollo() {
    let operations = schema::registered::Operation::ALL;
    let cases =
        ExecutableDocument::parse_and_validate(&APOLLO, generator::CASES, "cases.graphql").unwrap();
    assert_eq!(
        operations.len(),
        generator::REGISTERED_CASES + cases.operations.named.len()
    );
    let mut inline_fragments = 0;
    let mut named_fragments = 0;
    let mut coverage = Coverage::default();
    for &operation in operations {
        let result = compare(operation.document(), Some(operation)).unwrap_or_else(|error| {
            panic!(
                "registered operation {} failed: {error}\n{}",
                operation.name(),
                operation.document()
            )
        });
        if operation.name().starts_with("Smith") {
            inline_fragments += operation.document().matches("... on ").count();
            named_fragments += operation.document().matches("fragment ").count();
            coverage.add(&result);
        }
    }
    assert!(
        inline_fragments > 0,
        "generated corpus lost typed inline fragments"
    );
    assert!(named_fragments > 0, "generated corpus lost named fragments");
    eprintln!(
        "generated corpus: {inline_fragments} typed inline fragments, {named_fragments} named fragments"
    );
    coverage.report("registered corpus");
}

#[test]
fn null_propagation_reaches_the_expected_nullable_boundary() {
    for (name, data, paths) in [
        (
            "NullableField",
            json!({"node":{"id":"1","scores":null},"numbers":[0,-1,42]}),
            json!([["node", "scores"]]),
        ),
        (
            "NullableParent",
            json!({"group":null,"numbers":[0,-1,42]}),
            json!([["group", "node", "name"]]),
        ),
        (
            "NullableItems",
            json!({"nodes":[null,null,null],"numbers":[0,-1,42]}),
            json!([["nodes", 0, "name"], ["nodes", 2, "name"]]),
        ),
        (
            "RequiredItems",
            json!({"group":null,"numbers":[0,-1,42]}),
            json!([["group", "nodes", 0, "name"]]),
        ),
        (
            "NullableList",
            json!({"group":{"maybeNodes":null},"numbers":[0,-1,42]}),
            json!([["group", "maybeNodes", 0, "name"]]),
        ),
        (
            "RequiredRoot",
            Value::Null,
            json!([["requiredGroup", "node", "name"]]),
        ),
    ] {
        let operation = schema::registered::Operation::by_name(name).unwrap();
        let mut output = Vec::new();
        let context = gqlift::ResolverContext::new((), ());
        block_on(operation.run_into(&Api, &context, &json!({}), &mut output)).unwrap();
        let actual: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(actual["data"], data, "{name}");
        let actual_paths = actual["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|error| &error["path"])
            .collect::<Vec<_>>();
        for path in paths.as_array().unwrap() {
            assert!(
                actual_paths.contains(&path),
                "{name}: missing {path}, got {actual_paths:?}"
            );
        }
    }
}

#[test]
fn registered_fragment_names_do_not_collide_across_documents() {
    let original = schema::registered::Operation::by_name("DeepAbstract")
        .unwrap()
        .document();
    let left =
        generator::registered_document(original, &apollo_compiler::Name::new("Left").unwrap())
            .unwrap();
    let right =
        generator::registered_document(original, &apollo_compiler::Name::new("Right").unwrap())
            .unwrap();
    ExecutableDocument::parse_and_validate(&APOLLO, format!("{left}\n{right}"), "combined.graphql")
        .unwrap();
    compare(&left, None).unwrap();
    compare(&right, None).unwrap();
}

#[test]
fn duplicate_errors_fail_conformance() {
    let expected = json!({
        "data":{"node":null},
        "errors":[{"message":"name failed","path":["node","name"]}]
    });
    let mut actual = expected.clone();
    actual["errors"]
        .as_array_mut()
        .unwrap()
        .push(expected["errors"][0].clone());
    assert!(matches!(
        assert_response(
            &Ok(expected.to_string()),
            &Ok(actual.to_string()),
            "duplicate probe",
            &json!({})
        ),
        Err(TestCaseError::Fail(_))
    ));
}

#[test]
fn fragment_directives_are_independent_at_different_depths() {
    let operation = schema::registered::Operation::by_name("FragmentDepths").unwrap();
    for show in [false, true] {
        let mut output = Vec::new();
        let context = gqlift::ResolverContext::new((), ());
        block_on(operation.run_into(&Api, &context, &json!({"show":show}), &mut output)).unwrap();
        let identity = json!({"id":"1","name":"fragment:Ada"});
        let (outer, inner) = if show {
            (identity, json!({}))
        } else {
            (json!({}), identity)
        };
        assert_eq!(
            serde_json::from_slice::<Value>(&output).unwrap(),
            json!({"data":{"node":outer,"group":{"node":inner}}})
        );
    }
}

#[test]
fn generated_operations_match_apollo() {
    let mut runner = TestRunner::new(ProptestConfig {
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(
            "tests/smith.proptest-regressions",
        ))),
        source_file: Some(file!()),
        ..ProptestConfig::default()
    });
    let coverage = RefCell::new(Coverage::default());
    runner
        .run(&operations(), |document| {
            coverage.borrow_mut().add(&compare(&document?, None)?);
            Ok(())
        })
        .unwrap_or_else(|error| panic!("{error}"));
    coverage.into_inner().report("runtime properties");
}
