use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::{Error, Response, ResponseBody};

/// One concrete GraphQL union or interface member mapped to an HTTP response.
#[derive(Clone, Debug)]
pub struct Branch {
    /// Exact GraphQL concrete object type name (for example `"Person"` or `"PersonExists"`).
    pub type_name: String,
    /// HTTP response emitted when the projected field resolves to this concrete type.
    pub response: Response,
}

impl Branch {
    /// Map a concrete GraphQL object type name to its HTTP response.
    #[must_use]
    pub fn new(type_name: impl Into<String>, response: Response) -> Self {
        Self {
            type_name: type_name.into(),
            response,
        }
    }
}

struct SharedStatus<'a> {
    body: ResponseBody,
    headers: BTreeMap<String, &'a Value>,
    examples: BTreeMap<&'a str, &'a Value>,
}

/// Validate branch response mappings independently of the GraphQL schema.
///
/// Rejects duplicate type names, invalid branch responses, and conflicting
/// body, header, or example definitions among branches sharing the same HTTP status.
///
/// # Errors
/// Returns a contract error for duplicate branches, invalid responses, or
/// incompatible shared-status definitions.
pub fn validate_branches(branches: &[Branch]) -> Result<(), Error> {
    let mut types = BTreeSet::new();
    let mut by_status: BTreeMap<u16, SharedStatus<'_>> = BTreeMap::new();
    for branch in branches {
        if !types.insert(branch.type_name.as_str()) {
            return Err(Error::DuplicateBranch {
                type_name: branch.type_name.clone(),
            });
        }
        branch.response.validate_branch()?;
        let status = branch.response.status;
        if let Some(shared) = by_status.get_mut(&status) {
            if shared.body != branch.response.body {
                return Err(Error::BranchStatusBodyConflict { status });
            }
            for (name, definition) in &branch.response.headers {
                let key = name.to_ascii_lowercase();
                if let Some(existing) = shared.headers.get(&key) {
                    if *existing != definition {
                        return Err(Error::BranchHeaderConflict {
                            status,
                            name: name.clone(),
                        });
                    }
                } else {
                    shared.headers.insert(key, definition);
                }
            }
            for (name, example) in &branch.response.examples {
                if let Some(existing) = shared.examples.get(name.as_str()) {
                    if *existing != example {
                        return Err(Error::BranchExampleConflict {
                            status,
                            name: name.clone(),
                        });
                    }
                } else {
                    shared.examples.insert(name.as_str(), example);
                }
            }
        } else {
            let headers = branch
                .response
                .headers
                .iter()
                .map(|(name, definition)| (name.to_ascii_lowercase(), definition))
                .collect();
            let examples = branch
                .response
                .examples
                .iter()
                .map(|(name, example)| (name.as_str(), example))
                .collect();
            by_status.insert(
                status,
                SharedStatus {
                    body: branch.response.body,
                    headers,
                    examples,
                },
            );
        }
    }
    Ok(())
}
