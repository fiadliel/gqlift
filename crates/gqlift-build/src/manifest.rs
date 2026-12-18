//! Check imported hashes against the original source before parsing.
use std::{collections::BTreeMap, fmt, fs, path::Path, sync::Arc};

use apollo_compiler::{ExecutableDocument, Schema, validation::Valid};
use serde::de::{Deserializer, MapAccess, Visitor};
use sha2::{Digest, Sha256};
use snafu::ResultExt;

use crate::{ConfigError, Error, IoSnafu, sources};

pub(super) fn invalid(reason: impl Into<String>) -> Error {
    ConfigError::DocumentManifest {
        reason: reason.into(),
    }
    .into()
}

fn identifier(source: &str) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(source.as_bytes())))
}

// Deserializing straight into a map silently replaces duplicate JSON keys.
struct Entries;
impl<'de> Visitor<'de> for Entries {
    type Value = BTreeMap<String, String>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object mapping document IDs to GraphQL source strings")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut entries = BTreeMap::new();
        while let Some((id, source)) = map.next_entry::<String, String>()? {
            let problem = match id.split_once(':') {
                None if id.is_empty() => Some("empty document ID"),
                Some(("sha256", _)) if id != identifier(&source) => {
                    Some("SHA-256 does not match the UTF-8 source")
                }
                Some((prefix, _)) if prefix != "sha256" && !prefix.starts_with("x-") => {
                    Some("reserved document ID prefix")
                }
                Some(("x-", _)) => Some("missing application name after x-"),
                Some((_, "")) => Some("empty document ID payload"),
                _ if entries.contains_key(&id) => Some("duplicate document ID"),
                _ => None,
            };
            if let Some(reason) = problem {
                return Err(serde::de::Error::custom(format!("{id:?}: {reason}")));
            }
            entries.insert(id, source);
        }
        Ok(entries)
    }
}

#[derive(Default)]
pub(super) struct Manifest {
    imported: BTreeMap<String, String>,
    documents: BTreeMap<String, String>,
}

impl Manifest {
    pub(super) fn import(
        &mut self,
        path: &Path,
        schema: &Valid<Schema>,
        document: &mut ExecutableDocument,
    ) -> Result<(), Error> {
        let json = fs::read_to_string(path).context(IoSnafu { path })?;
        let mut decoder = serde_json::Deserializer::from_str(&json);
        let malformed = |err| invalid(format!("{}: {err}", path.display()));
        self.documents = decoder.deserialize_map(Entries).map_err(malformed)?;
        decoder.end().map_err(malformed)?;
        for (id, source) in &self.documents {
            let label = format!("{}[{id:?}]", path.display());
            let entry = sources::operations(schema, vec![(Path::new(&label), source.clone())])?
                .into_inner();
            if entry.operations.named.len() != 1 || entry.operations.anonymous.is_some() {
                return Err(invalid(format!("{label} must contain one named operation")));
            }
            for (name, operation) in entry.operations.named {
                self.imported.insert(name.to_string(), id.clone());
                if document
                    .operations
                    .named
                    .insert(name.clone(), operation)
                    .is_some()
                {
                    return Err(invalid(format!("{label} duplicates operation {name}")));
                }
            }
            for (name, fragment) in entry.fragments {
                if document
                    .fragments
                    .get(&name)
                    .is_some_and(|existing| existing != &fragment)
                {
                    return Err(invalid(format!("{label} conflicts with fragment {name}")));
                }
                document.fragments.insert(name, fragment);
            }
            Arc::make_mut(&mut document.sources).extend(
                entry
                    .sources
                    .iter()
                    .map(|(key, value)| (*key, Arc::clone(value))),
            );
        }
        Ok(())
    }

    pub(super) fn register(&mut self, name: &str, normalized: &str) -> Result<String, Error> {
        if let Some(id) = self.imported.get(name) {
            return Ok(id.clone());
        }
        let id = identifier(normalized);
        if self
            .documents
            .insert(id.clone(), normalized.to_owned())
            .is_some()
        {
            return Err(invalid(format!("duplicate document ID {id}")));
        }
        Ok(id)
    }

    pub(super) fn json(&self) -> Result<Vec<u8>, Error> {
        let mut bytes = serde_json::to_vec_pretty(&self.documents)
            .map_err(|error| invalid(error.to_string()))?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Compiler;

    #[test]
    fn appendix_source_bytes() {
        assert_eq!(
            identifier("query ($id: ID!) {\n  user(id: $id) {\n    name\n  }\n}"),
            "sha256:7dba4bd717b41f10434822356a93c32b1fb4907b983e854300ad839f84cdcd6e"
        );
        assert_eq!(
            identifier("query($id:ID!){user(id:$id){name}}"),
            "sha256:71f7dc5758652baac68e4a10c50be732b741c892ade2883a99358f52b555286b"
        );
    }

    #[test]
    fn failed_rust_output_preserves_previous_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let schema = dir.path().join("schema.graphql");
        let export = dir.path().join("documents.json");
        fs::write(&schema, "type Query { a: Int }").unwrap();
        let previous = r#"{"old":"query Old { a }"}"#;
        fs::write(&export, previous).unwrap();
        let compiler = Compiler::builder()
            .schema(schema)
            .export_document_manifest(&export)
            .output(dir.path().join("missing/schema.rs"))
            .build();
        assert!(compiler.compile().is_err());
        assert_eq!(fs::read_to_string(export).unwrap(), previous);
    }

    #[test]
    fn compile_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name| dir.path().join(name);
        fs::write(path("schema"), "type Query { a: Int }").unwrap();
        fs::write(path("operations"), "query Local { a }").unwrap();
        let original = "query Saved{ ...F } fragment F on Query { a }\n";
        let hash = identifier(original);
        let input = serde_json::json!({(hash.clone()): original, "x-test:2": "query Other { ...F } fragment F on Query {a}"});
        fs::write(path("input"), input.to_string()).unwrap();
        let compiler = Compiler::builder()
            .schema(path("schema"))
            .operations(path("operations"))
            .document_manifest(path("input"))
            .export_document_manifest(path("export"))
            .split_files(false)
            .output(path("schema.rs"))
            .build();
        compiler.compile().unwrap();
        let bytes = fs::read(path("export")).unwrap();
        assert!(bytes.ends_with(b"}\n"));
        let exported: BTreeMap<String, String> = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(exported.len(), 3);
        assert_eq!(exported[&hash], original);
        let rust = fs::read_to_string(path("schema.rs")).unwrap();
        for (id, source) in &exported {
            assert!(rust.contains(id));
            if id != "x-test:2" {
                assert_eq!(id, &identifier(source));
            }
        }
        let changed = serde_json::json!({(hash.clone()): original.trim_end()});
        fs::write(path("input"), changed.to_string()).unwrap();
        assert!(
            compiler
                .compile()
                .unwrap_err()
                .to_string()
                .contains("SHA-256")
        );
        for bad in [
            r#"{"a":"query A { a }","a":"query B { a }"}"#,
            r#"{"a":"query A { a }","b":"query A { a }"}"#,
            r#"{"a":"query A { ...F } fragment F on Query { a }","b":"query B { ...F } fragment F on Query { alias:a }"}"#,
            r#"{"a":"query Local { a }"}"#,
            r#"{"a":"query A { a } query B { a }"}"#,
            r#"{"a":"{ a }"}"#,
            r#"{"reserved:1":"query A { a }"}"#,
            r#"{"x-:":"query A { a }"}"#,
            r#"{"x-:1":"query A { a }"}"#,
            r#"{"x-app:":"query A { a }"}"#,
            r#"{"sha256:123":"query A { a }"}"#,
            r#"{"a":"query A { invalid }"}"#,
        ] {
            fs::write(path("input"), bad).unwrap();
            assert!(compiler.compile().is_err(), "{bad}");
        }
    }
}
