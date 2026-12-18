//! Stable source units without changing the generated module tree.

mod publish;
pub(super) mod snapshot;
#[cfg(test)]
mod tests;

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

use quote::quote;
use sha2::{Digest, Sha256};
use snafu::ResultExt;

use crate::{Error, FileError, GeneratedSyntaxSnafu, IoSnafu};

/// Only missing output files and directories count as absent. Keep all other
/// failures attached to the path that was accessed.
pub(super) fn optional_io<T>(path: &Path, result: io::Result<T>) -> Result<Option<T>, FileError> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        other => other.context(IoSnafu { path }).map(Some),
    }
}

pub(super) fn write_manifest(path: &Path, bytes: &[u8]) -> Result<(), FileError> {
    publish::regular(path)?;
    if optional_io(path, std::fs::read(path))?.as_deref() != Some(bytes) {
        publish::atomic_write(path, bytes, None)?;
    }
    Ok(())
}

pub(super) fn write(output: &Path, file: syn::File, split: bool) -> Result<(), Error> {
    let name = output
        .file_name()
        .ok_or_else(|| publish::error(output, "expected an output filename"))?;
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let output = parent
        .canonicalize()
        .context(IoSnafu { path: parent })?
        .join(name);
    let mut directory = output.as_os_str().to_owned();
    directory.push(".parts");
    let directory = PathBuf::from(directory);
    let parts = render(&directory, file, split)?;
    publish::write(&output, &directory, parts).map_err(Into::into)
}

struct Parts {
    entry: String,
    files: BTreeMap<PathBuf, String>,
}

struct Renderer<'a> {
    directory: &'a Path,
    files: BTreeMap<PathBuf, String>,
}

impl Renderer<'_> {
    fn store(&mut self, path: PathBuf, items: Vec<syn::Item>) -> Result<(), Error> {
        let source = prettyplease::unparse(&syn::File {
            shebang: None,
            frontmatter: None,
            attrs: vec![],
            items,
        });
        if self.files.contains_key(&path) {
            return Err(publish::error(
                &self.directory.join(path),
                "duplicate generated part identity",
            )
            .into());
        }
        self.files.insert(path, source);
        Ok(())
    }

    // Both include! and #[path] are emitted in the entry file beside the parts directory.
    fn entry_path(&self, path: &Path) -> Result<String, Error> {
        let directory = self
            .directory
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| publish::error(self.directory, "generated part paths must be UTF-8"))?;
        let name = path
            .to_str()
            .ok_or_else(|| publish::error(path, "generated part paths must be UTF-8"))?;
        Ok(format!("{directory}/{name}"))
    }

    fn include(&mut self, path: PathBuf, items: Vec<syn::Item>) -> Result<syn::Item, Error> {
        let include = self.entry_path(&path)?;
        let item = syn::parse2(quote!(include!(#include);)).context(GeneratedSyntaxSnafu)?;
        self.store(path, items)?;
        Ok(item)
    }

    // Keep resolver traits outside macro expansions so rust-analyzer can
    // qualify field contexts and omit docs in "Implement missing members".
    fn module(
        &mut self,
        module: &mut syn::ItemMod,
        path: PathBuf,
        relative: &Path,
    ) -> Result<(), Error> {
        let Some((_, items)) = module.content.take() else {
            return Ok(());
        };
        let name = relative
            .to_str()
            .ok_or_else(|| publish::error(relative, "generated module paths must be UTF-8"))?;
        module.attrs.push(syn::parse_quote!(#[path = #name]));
        module.semi = Some(syn::token::Semi::default());
        self.store(path, items)
    }

    fn objects(&mut self, module: &mut syn::ItemMod, split: bool) -> Result<(), Error> {
        if split && let Some((_, items)) = &mut module.content {
            for item in items {
                if let syn::Item::Mod(context) = item {
                    let path = filename("objects", &context.ident.to_string());
                    self.module(context, path.clone(), &path)?;
                }
            }
        }
        let relative = self.entry_path(Path::new("objects.rs"))?;
        self.module(module, "objects.rs".into(), Path::new(&relative))
    }

    fn operations(&mut self, items: Vec<syn::Item>) -> Result<Vec<syn::Item>, Error> {
        let mut result = Vec::new();
        let mut shared = Vec::new();
        let mut shared_index = 0usize;
        for item in items {
            if let syn::Item::Mod(module) = &item {
                if !shared.is_empty() {
                    let name = if shared_index == 0 {
                        PathBuf::from("operations/shared.rs")
                    } else {
                        PathBuf::from(format!("operations/shared_{shared_index}.rs"))
                    };
                    shared_index += 1;
                    result.push(self.include(name, std::mem::take(&mut shared))?);
                }
                result.push(self.include(
                    filename("operations", &module.ident.to_string()),
                    vec![item],
                )?);
            } else {
                shared.push(item);
            }
        }
        if !shared.is_empty() {
            let name = if shared_index == 0 {
                PathBuf::from("operations/shared.rs")
            } else {
                PathBuf::from(format!("operations/shared_{shared_index}.rs"))
            };
            result.push(self.include(name, shared)?);
        }
        Ok(result)
    }
}

fn filename(group: &str, name: &str) -> PathBuf {
    // Semantic identity, bounded length, and a case-sensitive suffix for common
    // case-insensitive filesystems. No hashes of implementation bodies.
    let prefix: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(80)
        .collect();
    let hash = hex::encode(&Sha256::digest(name.as_bytes())[..8]);
    Path::new(group).join(format!("{prefix}_{hash}.rs"))
}

fn render(directory: &Path, mut file: syn::File, split: bool) -> Result<Parts, Error> {
    let mut renderer = Renderer {
        directory,
        files: BTreeMap::new(),
    };
    let mut entry = Vec::new();
    let mut common = Vec::new();
    let mut common_index = 0;
    for mut item in file.items {
        if let syn::Item::Mod(module) = &mut item {
            if module.ident == "objects" {
                renderer.objects(module, split)?;
            } else if split
                && module.ident == "operations"
                && let Some((_, items)) = &mut module.content
            {
                *items = renderer.operations(std::mem::take(items))?;
            }
        }
        if !split {
            entry.push(item);
            continue;
        }
        let separate = matches!(&item, syn::Item::Mod(m) if matches!(m.ident.to_string().as_str(), "objects" | "operations" | "registered" | "dynamic"))
            || matches!(&item, syn::Item::Static(s) if s.ident == "__GQLIFT_INTROSPECTION");
        if !separate {
            common.push(item);
            continue;
        }
        if !common.is_empty() {
            entry.push(renderer.include(
                PathBuf::from(format!("contracts_{common_index}.rs")),
                std::mem::take(&mut common),
            )?);
            common_index += 1;
        }
        if matches!(&item, syn::Item::Mod(module) if module.ident == "objects" || module.ident == "operations")
        {
            entry.push(item);
        } else {
            let name = match &item {
                syn::Item::Mod(m) => m.ident.to_string(),
                _ => "introspection".to_owned(),
            };
            entry.push(renderer.include(PathBuf::from(format!("{name}.rs")), vec![item])?);
        }
    }
    if !common.is_empty() {
        entry.push(renderer.include(
            PathBuf::from(format!("contracts_{common_index}.rs")),
            common,
        )?);
    }
    file.items = entry;
    Ok(Parts {
        entry: prettyplease::unparse(&file),
        files: renderer.files,
    })
}
