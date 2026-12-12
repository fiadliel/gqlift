//! Check by default. Only an explicit update may publish a new baseline.

use std::{collections::BTreeSet, fmt::Write, fs, io, path::Path};

use super::publish;
use crate::FileError;

const HEADER: &str = "# gqlift operation snapshot v1\n";

pub(crate) fn check(path: &Path, body: &str, update: bool) -> Result<(), FileError> {
    publish::regular(path)?;
    let previous = match fs::read_to_string(path) {
        Ok(text) => text.replace("\r\n", "\n"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(source) => {
            return Err(FileError::Io {
                path: path.to_owned(),
                source,
            });
        }
    };
    let expected = format!("{HEADER}{body}");
    if previous == expected {
        return Ok(());
    }
    if !previous.is_empty() && !previous.starts_with(HEADER) {
        return Err(publish::error(
            path,
            "expected a gqlift operation snapshot, refusing to replace unrelated content",
        ));
    }
    if update {
        return publish::atomic_write(path, expected.as_bytes(), None);
    }
    let old = lines(&previous);
    let new = lines(&expected);
    let mut changes = String::new();
    for line in old.difference(&new) {
        writeln!(changes, "- {line}").unwrap();
    }
    for line in new.difference(&old) {
        writeln!(changes, "+ {line}").unwrap();
    }
    if changes.is_empty() {
        changes.push_str("Snapshot formatting changed.");
    }
    Err(FileError::OperationSnapshot {
        path: path.to_owned(),
        changes,
    })
}

// Qualify every changed line so identical fields on different operations stay distinct.
fn lines(text: &str) -> BTreeSet<String> {
    let mut operation = "";
    text.lines()
        .map(|line| {
            if let Some(field) = line.strip_prefix("  ") {
                format!("{operation} {field}")
            } else {
                operation = line;
                line.to_owned()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_snapshot_requires_explicit_acceptance() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operations.snapshot");
        let before = "query Old\n  data.name: String!\nquery Read\n  data.name: String!\n";
        let after = "query Read\n  data.name: ID!\n";
        assert!(check(&path, before, false).is_err());
        assert!(!path.exists());
        check(&path, before, true).unwrap();
        check(&path, before, false).unwrap();
        let FileError::OperationSnapshot { changes, .. } = check(&path, after, false).unwrap_err()
        else {
            panic!()
        };
        assert!(changes.contains("- query Old\n"));
        assert!(changes.contains("- query Read data.name: String!"));
        assert!(changes.contains("+ query Read data.name: ID!"));
        check(&path, before, false).unwrap();
        check(&path, after, true).unwrap();
        check(&path, after, false).unwrap();
        fs::write(&path, "unrelated").unwrap();
        assert!(check(&path, after, true).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "unrelated");
    }
}
