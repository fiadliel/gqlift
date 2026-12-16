//! Build one schema and one executable document while retaining each source map.

use std::{
    fs,
    path::{Path, PathBuf},
};

use apollo_compiler::{
    ExecutableDocument, Schema,
    parser::SourceMap,
    validation::{DiagnosticList, Valid},
};
use snafu::ResultExt;

use crate::{Diagnostics, Error, IoSnafu};

pub(super) type Sources<'a> = Vec<(&'a Path, String)>;

pub(super) fn read<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) -> Result<Sources<'a>, Error> {
    paths
        .into_iter()
        .map(|path| {
            let text = fs::read_to_string(path).with_context(|_| IoSnafu {
                path: std::path::absolute(path).unwrap_or_else(|_| path.clone()),
            })?;
            Ok((path.as_path(), text))
        })
        .collect()
}

pub(super) fn schema(files: Sources<'_>) -> Result<Valid<Schema>, Error> {
    let mut builder = Schema::builder();
    for (path, text) in files {
        builder = builder.parse(text, path);
    }
    // As in Apollo's parse_and_validate, report semantic errors alongside
    // parse and definition errors, including errors in other files.
    let (schema, mut errors) = match builder.build() {
        Ok(schema) => (schema, DiagnosticList::new(SourceMap::default())),
        Err(error) => (error.partial, error.errors),
    };
    let partial = match schema.validate() {
        Ok(valid) if errors.is_empty() => return Ok(valid),
        Ok(valid) => valid.into_inner(),
        Err(error) => {
            errors.merge(error.errors);
            error.partial
        }
    };
    Err(Error::Validation {
        source: Diagnostics::new(errors, &partial),
    })
}

pub(super) fn operations(
    schema: &Valid<Schema>,
    files: Sources<'_>,
) -> Result<Valid<ExecutableDocument>, Error> {
    let mut errors = DiagnosticList::new(SourceMap::default());
    let mut builder = ExecutableDocument::builder(Some(schema), &mut errors);
    for (path, text) in files {
        // Apollo requires a definition per document, but registration files
        // may be empty (including comment-only placeholders).
        if !operations_are_empty(&text) {
            builder = builder.parse(text, path);
        }
    }
    match builder.build().validate(schema) {
        Ok(document) if errors.is_empty() => return Ok(document),
        Ok(_) => {}
        Err(more) => errors.merge(more.errors),
    }
    Err(Error::Validation {
        source: Diagnostics::new(errors, schema),
    })
}

fn operations_are_empty(source: &str) -> bool {
    source.split(['\r', '\n']).all(|line| {
        let before_comment = line.split_once('#').map_or(line, |(before, _)| before);
        before_comment
            .chars()
            .all(|c| matches!(c, ' ' | '\t' | ',' | '\u{feff}'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Compiler, ConfigError};

    #[test]
    fn sdl_syntax_diagnostic_is_printed_once() {
        let Err(Error::Validation { source }) = schema(vec![(
            Path::new("schema.graphql"),
            "type Query { book: String".into(),
        )]) else {
            panic!("expected invalid SDL")
        };
        let report = source.to_string();
        assert_eq!(
            report.matches("expected R_CURLY, got EOF").count(),
            1,
            "{report}"
        );
        assert!(report.contains("schema.graphql:1:26"), "{report}");
    }

    #[test]
    fn directive_arguments_can_reuse_input_types_through_deeper_paths() {
        use std::fmt::Write as _;

        // The short path validates the tail first. Following the long path
        // through that same tail again would exceed Apollo's recursion limit.
        let mut sdl = String::from(
            "directive @d(short: Level20, long: Level0) on FIELD\n\
             type Query { value: Int }\ninput Level40 { n: Int }\n",
        );
        for i in 0..40 {
            writeln!(sdl, "input Level{i} {{ next: Level{} }}", i + 1).unwrap();
        }
        schema(vec![(Path::new("schema.graphql"), sdl)]).unwrap();
    }

    #[test]
    fn multi_file_extensions_fragments_and_empty_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name| dir.path().join(name);
        let schema = path("schema.graphql");
        let extra = path("extra.graphql");
        let query = path("query.graphql");
        let fragment = path("fragment.graphql");
        let placeholder = path("empty.graphql");
        let output = path("bindings.rs");
        fs::write(
            &schema,
            "type Query { version: Int! } type Person { name: String! }",
        )
        .unwrap();
        fs::write(&extra, "extend type Query { person: Person! }").unwrap();
        fs::write(&query, "query Read { person { ...Details } }").unwrap();
        fs::write(&fragment, "fragment Details on Person { name }").unwrap();
        fs::write(&placeholder, "# reserved").unwrap();
        let compiler = Compiler::builder()
            .schemas([&extra, &schema])
            .operation_files([&query, &placeholder, &fragment])
            .split_files(false) // Inspect operation declarations in the entry file.
            .output(&output)
            .build();
        compiler.compile().unwrap();
        let generated = fs::read_to_string(&output).unwrap();
        assert!(generated.contains("pub mod read"));
        fs::write(&placeholder, "query Version { version }").unwrap();
        compiler.compile().unwrap();
        assert!(
            fs::read_to_string(&output)
                .unwrap()
                .contains("pub mod version")
        );

        Compiler::builder()
            .schema(&schema)
            .operation_files(Vec::<PathBuf>::new())
            .split_files(false)
            .output(&output)
            .build()
            .compile()
            .unwrap();
        assert!(
            !fs::read_to_string(&output)
                .unwrap()
                .contains("pub mod read")
        );
        let error = Compiler::builder()
            .schemas(Vec::<PathBuf>::new())
            .output(&output)
            .build()
            .compile()
            .unwrap_err();
        assert!(matches!(
            error,
            Error::Config {
                source: ConfigError::MissingSchema
            }
        ));
    }

    #[test]
    fn multi_file_errors_keep_source_locations_and_previous_output() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name| dir.path().join(name);
        let schema = path("schema.graphql");
        let people = path("people.graphql");
        let query = path("query.graphql");
        let shared = path("shared.graphql");
        let output = path("bindings.rs");
        fs::write(&schema, "type Query { person: Person }").unwrap();
        fs::write(&people, "type Person { name: String }").unwrap();
        fs::write(&query, "query Read { person { ...Details } }").unwrap();
        fs::write(&output, "unchanged").unwrap();
        let compiler = Compiler::builder()
            .schemas([&schema, &people])
            .operation_files([&query, &shared])
            .output(&output)
            .build();
        let error = compiler.compile().unwrap_err();
        assert!(error.to_string().contains("shared.graphql"), "{error}");
        let check = |expected: &[&str]| {
            let Error::Validation { source } = compiler.compile().unwrap_err() else {
                panic!("expected GraphQL diagnostics")
            };
            let report = source.to_string();
            for text in expected {
                assert!(report.contains(text), "{text} missing from {report}");
            }
            assert_eq!(fs::read_to_string(&output).unwrap(), "unchanged");
        };
        fs::write(&shared, "# shared\nfragment Details on Person {\n  nmae\n}").unwrap();
        check(&[
            "shared.graphql:3:3",
            "people.graphql:1:6",
            "Did you mean `name`?",
        ]);
        fs::write(&shared, "query Read { person { name } }").unwrap();
        check(&["query.graphql:1:7", "shared.graphql:1:7"]);
        fs::write(&shared, "fragment Details on Person { name }").unwrap();
        fs::write(
            &query,
            "query Read { person { ...Details } }\nfragment Details on Person { name }",
        )
        .unwrap();
        check(&["query.graphql:2:10", "shared.graphql:1:10"]);
        fs::write(
            &people,
            "type Person { name: String }\nextend type Query { person: Person }",
        )
        .unwrap();
        check(&["schema.graphql:1:", "people.graphql:2:"]);
    }
}
