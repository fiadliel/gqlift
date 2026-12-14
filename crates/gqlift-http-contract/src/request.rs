use std::{collections::BTreeSet, fmt};

use crate::Error;

/// HTTP input sources supported by fixed-endpoint variable bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// A complete path segment.
    Path,
    /// A scalar or repeated flat array in the query string.
    Query,
    /// One query parameter containing a JSON value.
    QueryJson,
    /// One scalar or enum request header.
    Header,
    /// A JSON request body property.
    Body,
    /// The entire JSON request object, bound to one input object variable.
    BodyRoot,
}

impl Source {
    /// External parameter namespace used to detect duplicate binding names.
    #[must_use]
    pub const fn location(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Header => "header",
            Self::Query | Self::QueryJson => "query",
            Self::Body | Self::BodyRoot => "body",
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Path => "path",
            Self::Header => "header",
            Self::Query => "query",
            Self::QueryJson => "query JSON",
            Self::Body => "body",
            Self::BodyRoot => "body root",
        })
    }
}

/// Check body sources after path inference and implicit body bindings.
///
/// # Errors
/// A whole-body binding must be the only variable read from the body.
pub fn validate_body_bindings(sources: impl IntoIterator<Item = Source>) -> Result<(), Error> {
    let mut body = None;
    for source in sources {
        if matches!(source, Source::Body | Source::BodyRoot) {
            if body == Some(Source::BodyRoot) || body.is_some() && source == Source::BodyRoot {
                return Err(Error::BodyRootConflict);
            }
            body = Some(source);
        }
    }
    Ok(())
}

/// Parse and validate `{name}` placeholders from an absolute route path template.
///
/// # Errors
/// Rejects relative paths, query/fragment delimiters, partial-segment or
/// non-ASCII-identifier placeholders, and repeated placeholder names.
pub fn placeholders(path: &str) -> Result<BTreeSet<&str>, Error> {
    if !path.starts_with('/') || path.contains(['?', '#']) {
        return Err(Error::InvalidPathTemplate {
            path: path.to_owned(),
        });
    }
    let mut names = BTreeSet::new();
    for segment in path.split('/') {
        if segment.contains(['{', '}']) {
            let name = segment
                .strip_prefix('{')
                .and_then(|s| s.strip_suffix('}'))
                .filter(|s| {
                    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                })
                .ok_or_else(|| Error::InvalidPathPlaceholder {
                    path: path.to_owned(),
                    segment: segment.to_owned(),
                })?;
            if !names.insert(name) {
                return Err(Error::DuplicatePathPlaceholder {
                    path: path.to_owned(),
                    name: name.to_owned(),
                });
            }
        }
    }
    Ok(names)
}

/// Check that every path placeholder has a binding and every path binding has a placeholder.
///
/// # Errors
/// Reports the names of unbound placeholders and unused path bindings.
pub fn validate_path_bindings<'a>(
    placeholders: &BTreeSet<&str>,
    bindings: impl IntoIterator<Item = &'a str>,
) -> Result<(), Error> {
    let paths: BTreeSet<_> = bindings.into_iter().collect();
    if paths == *placeholders {
        return Ok(());
    }
    Err(Error::PathPlaceholderMismatch {
        unbound: placeholders
            .difference(&paths)
            .map(|name| (*name).into())
            .collect(),
        unused: paths
            .difference(placeholders)
            .map(|name| (*name).into())
            .collect(),
    })
}
