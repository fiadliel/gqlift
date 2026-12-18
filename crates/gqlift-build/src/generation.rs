//! Shared generation settings and source preparation for file and in-memory builds.

use std::path::{Path, PathBuf};

use snafu::ResultExt;
use syn::parse::Parser;

use crate::{
    Compiler, ConfigError, EnumMapping, Error, codegen, endpoints,
    error::InvalidSchemaModuleSnafu,
    sources::{self, Sources},
};

/// Settings shared by schema analysis and emission, independent of file publication.
/// Only the file-based compiler infers runtime dispatch from Cargo metadata.
#[derive(Clone, Copy, bon::Builder)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "Independent opt-in compiler capabilities."
)]
pub(crate) struct Options<'a> {
    #[builder(default)]
    pub(crate) schema_groups: &'a [(String, PathBuf)],
    #[builder(default)]
    pub(crate) runtime_dispatch: bool,
    #[builder(default)]
    pub(crate) operation_directives: bool,
    #[builder(default)]
    pub(crate) operation_contracts: bool,
    #[builder(default)]
    pub(crate) contract_operations: &'a [String],
    #[builder(default)]
    pub(crate) endpoints: &'a [endpoints::Endpoint],
    #[builder(default)]
    pub(crate) authorize_field: bool,
    #[builder(default)]
    pub(crate) authorize_operation: bool,
    #[builder(default)]
    pub(crate) async_guard_directives: &'a [String],
    #[builder(default = true)]
    pub(crate) introspection: bool,
    #[builder(default)]
    pub(crate) introspection_visibility: bool,
    #[builder(default)]
    pub(crate) scalars: &'a [(String, String)],
    #[builder(default)]
    pub(crate) enum_mappings: &'a [(String, EnumMapping)],
    #[builder(default)]
    pub(crate) instrumented_resolvers: &'a [String],
    #[builder(default)]
    pub(crate) lookahead_fields: &'a [String],
    pub(crate) fields_path: Option<&'a str>,
    pub(crate) schema_module: Option<&'a str>,
}

impl Compiler {
    pub(super) fn options(&self) -> Options<'_> {
        Options {
            schema_groups: &self.schema_groups,
            runtime_dispatch: self.runtime_dispatch,
            operation_directives: self.operation_directives,
            operation_contracts: self.operation_contracts,
            contract_operations: &self.contract_operations,
            endpoints: &self.endpoints,
            authorize_field: self.authorize_field,
            authorize_operation: self.authorize_operation,
            async_guard_directives: &self.async_guard_directives,
            introspection: self.introspection,
            introspection_visibility: self.introspection_visibility,
            scalars: &self.scalars,
            enum_mappings: &self.enum_mappings,
            instrumented_resolvers: &self.instrumented_resolvers,
            lookahead_fields: &self.lookahead_fields,
            fields_path: self.fields_path.as_deref(),
            schema_module: self.schema_module.as_deref(),
        }
    }
}

pub(crate) struct ModulePaths {
    pub fields: syn::Path,
    pub schema_module: Option<syn::Path>,
}

impl Options<'_> {
    /// Guards need request metadata even when clients cannot supply directives.
    pub(crate) fn operation_context(self) -> bool {
        self.operation_directives || self.authorize_operation
    }

    #[cfg(test)]
    pub(crate) fn generate_text(self, schema: &str, operations: &str) -> Result<String, Error> {
        self.generate_with_paths(
            schema,
            Path::new("schema"),
            operations,
            Path::new("operations"),
        )
    }

    pub(crate) fn generate_with_paths(
        self,
        schema: &str,
        schema_path: &Path,
        operations: &str,
        operations_path: &Path,
    ) -> Result<String, Error> {
        let file = self.generate(
            vec![(schema_path, schema.to_owned())],
            vec![(operations_path, operations.to_owned())],
            None,
        )?;
        Ok(prettyplease::unparse(&file))
    }

    pub(crate) fn generate(
        self,
        schema: Sources<'_>,
        operations: Sources<'_>,
        snapshot: Option<&mut String>,
    ) -> Result<syn::File, Error> {
        self.generate_with_manifest(
            schema,
            operations,
            snapshot,
            None,
            &mut crate::manifest::Manifest::default(),
        )
    }

    pub(crate) fn generate_with_manifest(
        self,
        schema: Sources<'_>,
        operations: Sources<'_>,
        snapshot: Option<&mut String>,
        import: Option<&Path>,
        manifest: &mut crate::manifest::Manifest,
    ) -> Result<syn::File, Error> {
        let mut group_paths = std::collections::BTreeSet::new();
        for (_, path) in self.schema_groups {
            if !group_paths.insert(path) {
                return Err(ConfigError::DuplicateSchemaGroupPath { path: path.clone() }.into());
            }
        }
        let paths = ModulePaths {
            fields: self
                .fields_path
                .map(helpers_path)
                .transpose()?
                .unwrap_or_else(|| syn::parse_quote!(schema)),
            schema_module: self
                .schema_module
                .map(|path| {
                    syn::Path::parse_mod_style
                        .parse_str(path)
                        .context(InvalidSchemaModuleSnafu { path })
                })
                .transpose()?,
        };
        let schema = sources::schema(schema)?;
        let mut document = sources::operations(&schema, operations)?.into_inner();
        if let Some(path) = import {
            manifest.import(path, &schema, &mut document)?;
        }
        codegen::generate(&schema, &document, snapshot, self, &paths, manifest)
    }
}

pub(super) fn helpers_path(path: &str) -> Result<syn::Path, Error> {
    // A configured path must resolve identically in every resolver module.
    syn::Path::parse_mod_style
        .parse_str(path)
        .ok()
        .filter(|module| {
            module.leading_colon.is_none()
                && module.segments[0].ident == "crate"
                && module
                    .segments
                    .iter()
                    .skip(1)
                    .all(|s| codegen::is_rust_identifier(&s.ident.to_string()))
        })
        .ok_or_else(|| {
            ConfigError::InvalidFieldsPath {
                path: path.to_owned(),
            }
            .into()
        })
}
