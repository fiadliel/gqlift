//! Map root field definitions to resolver traits once, before lowering operations.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use sha2::{Digest, Sha256};

use super::{Error, Schema, TokenStream, format_ident, names, quote};

#[derive(Default)]
pub(super) struct Groups {
    fields: BTreeMap<String, BTreeMap<String, String>>,
    fully_grouped: BTreeSet<String>,
}

impl Groups {
    pub fn new(
        schema: &Schema,
        roots: &BTreeSet<String>,
        files: &[(String, PathBuf)],
    ) -> Result<Self, Error> {
        let mut groups = Self::default();
        if files.is_empty() {
            return Ok(groups);
        }
        let mut by_path = BTreeMap::new();
        for (name, path) in files {
            if !name.starts_with(|c: char| c.is_ascii_uppercase())
                || !name.bytes().all(|c| c.is_ascii_alphanumeric())
                || name == "Self"
            {
                return Err(crate::ConfigError::InvalidSchemaGroup { name: name.clone() }.into());
            }
            by_path.insert(path.as_path(), name);
        }
        for owner in roots {
            let object = schema.types[owner.as_str()]
                .as_object()
                .expect("validated root");
            let mut fields = BTreeMap::new();
            for (name, field) in &object.fields {
                if let Some(span) = field.location()
                    && let Some(file) = schema.sources.get(&span.file_id())
                    && let Some(&group) = by_path.get(file.path())
                {
                    fields.insert(name.to_string(), group.clone());
                }
            }
            if !fields.is_empty() {
                if fields.len() == object.fields.len() {
                    groups.fully_grouped.insert(owner.clone());
                }
                groups.fields.insert(owner.clone(), fields);
            }
        }
        Ok(groups)
    }

    pub fn get(&self, owner: &str, field: &str) -> Option<&str> {
        self.fields.get(owner)?.get(field).map(String::as_str)
    }

    pub fn names(&self, owner: &str) -> BTreeSet<&str> {
        self.fields
            .get(owner)
            .into_iter()
            .flat_map(|fields| fields.values().map(String::as_str))
            .collect()
    }

    pub fn has_default(&self, owner: &str) -> bool {
        !self.fully_grouped.contains(owner)
    }

    pub fn fingerprint(&self, hasher: &mut Sha256) {
        // Shards may refer to the same files through different paths.
        for (owner, fields) in &self.fields {
            for (field, group) in fields {
                for part in [owner, field, group] {
                    hasher.update((part.len() as u64).to_le_bytes());
                    hasher.update(part.as_bytes());
                }
            }
        }
    }
}

pub(super) fn path(owner: &str, group: Option<&str>) -> TokenStream {
    if let Some(group) = group {
        let module = names::object_module(owner);
        let ident = format_ident!("{group}");
        quote!(#module::groups::#ident)
    } else {
        let ident = names::object_trait(owner);
        quote!(#ident)
    }
}
