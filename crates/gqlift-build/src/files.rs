//! Stable source units without changing the generated module tree.

mod publish;
#[cfg(test)]
mod tests;

use crate::{Error, GeneratedSyntaxSnafu, IoSnafu};
use quote::quote;
use sha2::{Digest, Sha256};
use snafu::ResultExt;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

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
    let parts = if split {
        render(&directory, file)?
    } else {
        Parts {
            entry: prettyplease::unparse(&file),
            files: BTreeMap::new(),
        }
    };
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
    fn include(&mut self, path: PathBuf, items: Vec<syn::Item>) -> Result<syn::Item, Error> {
        let source = prettyplease::unparse(&syn::File {
            shebang: None,
            attrs: vec![],
            items,
        });
        let full = self.directory.join(&path);
        let include = full
            .to_str()
            .ok_or_else(|| publish::error(&full, "generated include paths must be UTF-8"))?;
        let item = syn::parse2(quote!(include!(#include);)).context(GeneratedSyntaxSnafu)?;
        if self.files.insert(path, source).is_some() {
            return Err(publish::error(&full, "duplicate generated part identity").into());
        }
        Ok(item)
    }

    fn objects(&mut self, items: Vec<syn::Item>) -> Result<Vec<syn::Item>, Error> {
        let mut result = Vec::new();
        let mut pending = Vec::new();
        for item in items {
            let name = match &item {
                syn::Item::Mod(module) => Some(module.ident.to_string()),
                _ => None,
            };
            pending.push(item);
            if let Some(name) = name {
                // Each trait and its following context module form one unit.
                // Built-in objects have just the context module.
                result
                    .push(self.include(filename("objects", &name), std::mem::take(&mut pending))?);
            }
        }
        if !pending.is_empty() {
            result.push(self.include(PathBuf::from("objects/shared.rs"), pending)?);
        }
        Ok(result)
    }

    fn operations(&mut self, items: Vec<syn::Item>) -> Result<Vec<syn::Item>, Error> {
        let mut result = Vec::new();
        let mut shared = Vec::new();
        for item in items {
            if let syn::Item::Mod(module) = &item {
                if !shared.is_empty() {
                    result.push(self.include(
                        PathBuf::from("operations/shared.rs"),
                        std::mem::take(&mut shared),
                    )?);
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
            result.push(self.include(PathBuf::from("operations/shared.rs"), shared)?);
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
    let hash = format!("{:x}", Sha256::digest(name.as_bytes()));
    Path::new(group).join(format!("{prefix}_{}.rs", &hash[..16]))
}

fn render(directory: &Path, mut file: syn::File) -> Result<Parts, Error> {
    let mut renderer = Renderer {
        directory,
        files: BTreeMap::new(),
    };
    let mut entry = Vec::new();
    let mut common = Vec::new();
    let mut common_index = 0;
    for mut item in file.items {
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
        if let syn::Item::Mod(module) = &mut item
            && let Some((_, items)) = &mut module.content
            && (module.ident == "objects" || module.ident == "operations")
        {
            let children = std::mem::take(items);
            *items = if module.ident == "objects" {
                renderer.objects(children)?
            } else {
                renderer.operations(children)?
            };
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
