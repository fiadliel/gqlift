//! Add correction hints to Apollo's original source reports.

use std::fmt;

use apollo_compiler::{
    Schema,
    diagnostic::{Color, ToCliReport as _},
    schema::ExtendedType,
    validation::DiagnosticList,
};

/// Compiler diagnostics retained as an error-chain cause.
#[derive(Debug)]
pub struct Diagnostics {
    errors: DiagnosticList,
    hints: Vec<Option<String>>,
}

impl Diagnostics {
    pub(crate) fn new(errors: DiagnosticList, schema: &Schema) -> Self {
        let hints = gqlift_frontend::ordered_diagnostics(&errors)
            .map(|diagnostic| {
                let span = diagnostic.error.location()?;
                let source = diagnostic.sources.get(&span.file_id())?;
                let name = source.source_text().get(span.offset()..span.end_offset())?;
                // Apollo's diagnostic kinds and compatibility messages are
                // unstable. Its exact version is pinned in the workspace;
                // unfamiliar shapes simply receive no hint.
                match diagnostic.error.unstable_error_name()? {
                    "UndefinedDefinition" => suggestion(
                        name.trim_matches(|c: char| c.is_whitespace() || "[]!".contains(c)),
                        schema.types.keys().map(apollo_compiler::Name::as_str),
                    ),
                    "UndefinedField" => {
                        let message = diagnostic.error.unstable_compat_message()?;
                        let parent = message
                            .strip_prefix(&format!("Cannot query field \"{name}\" on type \""))?
                            .strip_suffix("\".")?;
                        let fields = match schema.types.get(parent)? {
                            ExtendedType::Object(ty) => &ty.fields,
                            ExtendedType::Interface(ty) => &ty.fields,
                            _ => return None,
                        };
                        suggestion(name, fields.keys().map(apollo_compiler::Name::as_str))
                    }
                    _ => None,
                }
            })
            .collect();
        Self { errors, hints }
    }
}

impl fmt::Display for Diagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (diagnostic, hint) in
            gqlift_frontend::ordered_diagnostics(&self.errors).zip(&self.hints)
        {
            let mut report = diagnostic.error.to_report(diagnostic.sources, Color::Never);
            // Apollo repeats the parser message in the heading and span label.
            // Keep the detail beside the offending token, including EOF.
            if diagnostic.error.location().is_some()
                && diagnostic.error.to_string().starts_with("syntax error: ")
            {
                report.with_message("GraphQL syntax error");
            }
            if let Some(hint) = hint {
                report.with_help(hint);
            }
            report.fmt(f)?;
        }
        Ok(())
    }
}

impl std::error::Error for Diagnostics {}

fn suggestion<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<String> {
    let threshold = (name.len() / 4).clamp(1, 3);
    let mut matches: Vec<_> = candidates
        .filter(|candidate| !candidate.starts_with("__"))
        .filter(|candidate| candidate.len().abs_diff(name.len()) <= threshold)
        .filter_map(|candidate| {
            let distance = strsim::damerau_levenshtein(name, candidate);
            (distance > 0 && distance <= threshold).then_some((distance, candidate))
        })
        .collect();
    matches.sort_unstable();
    if matches.is_empty() {
        return None;
    }
    let names: Vec<_> = matches
        .into_iter()
        .take(3)
        .map(|(_, name)| format!("`{name}`"))
        .collect();
    Some(format!("Did you mean {}?", names.join(" or ")))
}
