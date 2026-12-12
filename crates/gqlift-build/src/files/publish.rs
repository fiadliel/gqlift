//! Track pending ownership, stage changes, then publish files and prune old parts.

use super::Parts;
use crate::{FileError as Error, IoSnafu};
use snafu::ResultExt;
use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs,
    io::{self, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::SystemTime,
};

const HEADER: &str = "gqlift generated parts v1\n";
const PENDING_HEADER: &str = "gqlift pending publication v1\n";
static STAGE_ID: AtomicU64 = AtomicU64::new(0);

pub(super) fn error(path: &Path, message: &str) -> Error {
    Error::Io {
        path: path.to_owned(),
        source: io::Error::other(message.to_owned()),
    }
}

pub(super) fn regular(path: &Path) -> Result<(), Error> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            Err(error(path, "generated output must not be a symlink"))
        }
        Ok(m) if !m.is_file() => Err(error(path, "expected a generated file")),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(Error::Io {
            path: path.to_owned(),
            source,
        }),
    }
}

fn directory(path: &Path) -> Result<(), Error> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() || !m.is_dir() => Err(error(
            path,
            "expected an output directory, without symlinks",
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(Error::Io {
            path: path.to_owned(),
            source,
        }),
    }
}

fn owned(manifest: &Path) -> Result<BTreeSet<PathBuf>, Error> {
    regular(manifest)?;
    let text = match fs::read_to_string(manifest) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(source) => {
            return Err(Error::Io {
                path: manifest.to_owned(),
                source,
            });
        }
    };
    let text = text
        .strip_prefix(HEADER)
        .ok_or_else(|| error(manifest, "unrecognized generated-parts manifest"))?;
    text.lines()
        .map(|line| {
            let path = PathBuf::from(line);
            if !part_path(&path) {
                return Err(error(manifest, "invalid generated part path"));
            }
            Ok(path)
        })
        .collect()
}

fn part_path(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "rs")
        && path.components().all(|c| matches!(c, Component::Normal(_)))
}

#[derive(Default)]
struct Pending {
    files: BTreeSet<PathBuf>,
    stages: BTreeSet<PathBuf>,
}

impl Pending {
    fn read(path: &Path) -> Result<Self, Error> {
        regular(path)?;
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => {
                return Err(Error::Io {
                    path: path.to_owned(),
                    source,
                });
            }
        };
        let text = text
            .strip_prefix(PENDING_HEADER)
            .ok_or_else(|| error(path, "unrecognized pending-publication record"))?;
        let mut pending = Self::default();
        for line in text.lines() {
            if let Some(name) = line.strip_prefix("file ") {
                let name = PathBuf::from(name);
                if !part_path(&name) {
                    return Err(error(path, "invalid pending part path"));
                }
                pending.files.insert(name);
            } else if let Some(name) = line.strip_prefix("stage ") {
                let valid = name
                    .strip_prefix(".gqlift-stage-")
                    .and_then(|suffix| suffix.split_once('-'))
                    .is_some_and(|(pid, id)| {
                        !pid.is_empty()
                            && !id.is_empty()
                            && pid.bytes().chain(id.bytes()).all(|c| c.is_ascii_digit())
                    });
                if !valid {
                    return Err(error(path, "invalid pending staging path"));
                }
                pending.stages.insert(PathBuf::from(name));
            } else {
                return Err(error(path, "invalid pending-publication entry"));
            }
        }
        Ok(pending)
    }

    fn text(&self) -> String {
        let mut text = String::from(PENDING_HEADER);
        for path in &self.files {
            writeln!(text, "file {}", path.display()).unwrap();
        }
        for path in &self.stages {
            writeln!(text, "stage {}", path.display()).unwrap();
        }
        text
    }
}

pub(super) fn atomic_write(
    path: &Path,
    bytes: &[u8],
    modified: Option<SystemTime>,
) -> Result<(), Error> {
    let mut next =
        tempfile::NamedTempFile::new_in(path.parent().unwrap()).context(IoSnafu { path })?;
    next.write_all(bytes).context(IoSnafu { path })?;
    if let Some(modified) = modified {
        next.as_file()
            .set_times(fs::FileTimes::new().set_modified(modified))
            .context(IoSnafu { path })?;
    }
    next.persist(path).map_err(|e| Error::Io {
        path: path.to_owned(),
        source: e.error,
    })?;
    Ok(())
}

struct PreviousRecord {
    bytes: Option<Vec<u8>>,
    modified: Option<SystemTime>,
}

impl PreviousRecord {
    fn read(path: &Path) -> Result<Self, Error> {
        match fs::metadata(path) {
            Ok(metadata) => Ok(Self {
                bytes: Some(fs::read(path).context(IoSnafu { path })?),
                modified: Some(metadata.modified().context(IoSnafu { path })?),
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self {
                bytes: None,
                modified: None,
            }),
            Err(source) => Err(Error::Io {
                path: path.to_owned(),
                source,
            }),
        }
    }

    fn restore(&self, path: &Path) -> Result<(), Error> {
        if let Some(bytes) = &self.bytes {
            atomic_write(path, bytes, self.modified)
        } else {
            remove_file(path)
        }
    }
}

fn remove_file(path: &Path) -> Result<(), Error> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(Error::Io {
            path: path.to_owned(),
            source,
        }),
    }
}

fn stage_files(path: &Path) -> Result<Option<Vec<PathBuf>>, Error> {
    directory(path)?;
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(Error::Io {
                path: path.to_owned(),
                source,
            });
        }
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.context(IoSnafu { path })?;
        let file = entry.path();
        regular(&file)?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| error(&file, "unknown staging file"))?;
        let numbered = name.split_once('.').is_some_and(|(number, extension)| {
            !number.is_empty()
                && number.bytes().all(|c| c.is_ascii_digit())
                && matches!(extension, "old" | "new")
        });
        if name != "recovery.txt" && !numbered {
            return Err(error(
                &file,
                "unknown staging file; retained for inspection",
            ));
        }
        files.push(file);
    }
    Ok(Some(files))
}

fn remove_stage(path: &Path) -> Result<(), Error> {
    if let Some(files) = stage_files(path)? {
        for file in files {
            remove_file(&file)?;
        }
        fs::remove_dir(path).context(IoSnafu { path })?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Stage,
    Replace,
    Rollback,
    Cleanup,
}

struct Change {
    path: PathBuf,
    next: Option<PathBuf>,
    previous: Option<PathBuf>,
}

pub(super) fn write(output: &Path, parts_dir: &Path, parts: Parts) -> Result<(), Error> {
    write_with(output, parts_dir, parts, |_, _| Ok(()))
}

pub(super) fn write_with(
    output: &Path,
    parts_dir: &Path,
    parts: Parts,
    mut hook: impl FnMut(Step, &Path) -> io::Result<()>,
) -> Result<(), Error> {
    directory(parts_dir)?;
    fs::create_dir_all(parts_dir).context(IoSnafu { path: parts_dir })?;
    let _lock = lock_output(parts_dir)?;
    let manifest = parts_dir.join("manifest");
    let pending_path = parts_dir.join("pending");
    let mut pending = Pending::read(&pending_path)?;
    let original_pending = PreviousRecord::read(&pending_path)?;
    let mut previous = owned(&manifest)?;
    previous.extend(pending.files.iter().cloned());
    for stage in &pending.stages {
        stage_files(&parts_dir.join(stage))?;
    }
    let current = parts.files.keys().cloned().collect::<BTreeSet<_>>();
    let mut manifest_text = String::from(HEADER);
    for path in &current {
        writeln!(manifest_text, "{}", path.display()).unwrap();
    }
    let mut plan = parts
        .files
        .into_iter()
        .map(|(path, source)| (parts_dir.join(path), Some(source)))
        .collect::<Vec<_>>();
    plan.push((output.to_owned(), Some(parts.entry)));
    plan.extend(
        previous
            .difference(&current)
            .map(|p| (parts_dir.join(p), None)),
    );
    // Commit ownership only after obsolete files have been removed. The pending
    // record retains both sets if publication is interrupted at any earlier step.
    plan.push((manifest.clone(), Some(manifest_text)));
    // Inspect every owned path before modifying published files. Unknown files
    // are never adopted or pruned; links are not followed inside owned output.
    for (path, _) in &plan {
        regular(path)?;
        if path.starts_with(parts_dir) {
            for parent in path.ancestors().skip(1).take_while(|p| *p != parts_dir) {
                directory(parent)?;
            }
            if path != &manifest
                && !previous.contains(path.strip_prefix(parts_dir).unwrap())
                && path.exists()
            {
                return Err(error(path, "generated part collides with an unowned file"));
            }
        }
    }
    let mut prepared = Vec::new();
    for (path, source) in plan {
        let old = match fs::read(&path) {
            Ok(old) => Some(old),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(source) => return Err(Error::Io { path, source }),
        };
        if old.as_deref() == source.as_deref().map(str::as_bytes) {
            continue;
        }
        prepared.push((path, source, old.is_some()));
    }
    if prepared.is_empty() {
        return finish_pending(parts_dir, &pending_path, &pending, &mut hook);
    }
    let stage_name = next_stage_name(parts_dir, &pending)?;
    let stage = parts_dir.join(&stage_name);
    pending.files = previous.union(&current).cloned().collect();
    pending.stages.insert(stage_name);
    // Journal ownership before creating staging or publishing new part names.
    // A retry can then reclaim every registered path after a terminated process.
    atomic_write(&pending_path, pending.text().as_bytes(), None)?;
    let mut created = false;
    let result = (|| {
        fs::create_dir(&stage).context(IoSnafu { path: &stage })?;
        created = true;
        publish_changes(&stage, prepared, &mut hook)?;
        Ok(())
    })();
    if let Err(source) = result {
        if matches!(source, Error::OutputRollback { .. }) {
            return Err(source);
        }
        let restored = (|| {
            if created {
                remove_stage(&stage)?;
            }
            original_pending.restore(&pending_path)
        })();
        return Err(if let Err(rollback) = restored {
            Error::OutputRollback {
                source: Box::new(source),
                rollback: Box::new(rollback),
                recovery: parts_dir.to_owned(),
            }
        } else {
            source
        });
    }
    for removed in previous.difference(&current) {
        let parent = parts_dir.join(removed).parent().unwrap().to_owned();
        let _ = fs::remove_dir(parent);
    }
    finish_pending(parts_dir, &pending_path, &pending, &mut hook)
}

fn finish_pending(
    parts_dir: &Path,
    pending_path: &Path,
    pending: &Pending,
    hook: &mut impl FnMut(Step, &Path) -> io::Result<()>,
) -> Result<(), Error> {
    for stage in &pending.stages {
        let stage = parts_dir.join(stage);
        hook(Step::Cleanup, &stage).context(IoSnafu { path: &stage })?;
        remove_stage(&stage)?;
    }
    remove_file(pending_path)
}

fn next_stage_name(parts_dir: &Path, pending: &Pending) -> Result<PathBuf, Error> {
    loop {
        let name = PathBuf::from(format!(
            ".gqlift-stage-{}-{}",
            std::process::id(),
            STAGE_ID.fetch_add(1, Ordering::Relaxed)
        ));
        if pending.stages.contains(&name) {
            continue;
        }
        match fs::symlink_metadata(parts_dir.join(&name)) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(name),
            Err(source) => {
                return Err(Error::Io {
                    path: parts_dir.join(name),
                    source,
                });
            }
        }
    }
}

fn publish_changes(
    stage: &Path,
    prepared: Vec<(PathBuf, Option<String>, bool)>,
    hook: &mut impl FnMut(Step, &Path) -> io::Result<()>,
) -> Result<(), Error> {
    let mut changes = Vec::new();
    for (path, source, existed) in prepared {
        hook(Step::Stage, &path).context(IoSnafu { path: &path })?;
        let index = changes.len();
        let previous = if existed {
            let backup = stage.join(format!("{index}.old"));
            fs::hard_link(&path, &backup).context(IoSnafu { path: &path })?;
            Some(backup)
        } else {
            None
        };
        let next = if let Some(source) = source {
            let next = stage.join(format!("{index}.new"));
            fs::write(&next, source).context(IoSnafu { path: &path })?;
            Some(next)
        } else {
            None
        };
        fs::create_dir_all(path.parent().unwrap()).context(IoSnafu { path: &path })?;
        changes.push(Change {
            path,
            next,
            previous,
        });
    }
    let mut recovery = String::new();
    for (i, change) in changes.iter().enumerate() {
        // Escaping keeps paths containing newlines unambiguous in the recovery map.
        #[allow(
            clippy::unnecessary_debug_formatting,
            reason = "Recovery paths must be quoted and escaped."
        )]
        writeln!(
            recovery,
            "{i}.old -> {:?} (previously existed: {})",
            change.path,
            change.previous.is_some()
        )
        .unwrap();
    }
    fs::write(stage.join("recovery.txt"), recovery).context(IoSnafu { path: stage })?;
    for (index, change) in changes.iter().enumerate() {
        let result = hook(Step::Replace, &change.path).and_then(|()| match &change.next {
            Some(next) => fs::rename(next, &change.path),
            None => fs::remove_file(&change.path),
        });
        if let Err(source) = result {
            let source = Error::Io {
                path: change.path.clone(),
                source,
            };
            let mut rollback = None;
            for changed in changes[..index].iter().rev() {
                let result =
                    hook(Step::Rollback, &changed.path).and_then(|()| match &changed.previous {
                        Some(old) => fs::rename(old, &changed.path),
                        None => fs::remove_file(&changed.path),
                    });
                if let Err(source) = result {
                    rollback.get_or_insert(Error::Io {
                        path: changed.path.clone(),
                        source,
                    });
                }
            }
            return Err(if let Some(rollback) = rollback {
                Error::OutputRollback {
                    source: Box::new(source),
                    rollback: Box::new(rollback),
                    recovery: stage.to_owned(),
                }
            } else {
                source
            });
        }
    }
    Ok(())
}

fn lock_output(parts_dir: &Path) -> Result<fs::File, Error> {
    let lock_path = parts_dir.join(".lock");
    regular(&lock_path)?;
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .context(IoSnafu { path: &lock_path })?;
    lock.try_lock()
        .map_err(io::Error::other)
        .context(IoSnafu { path: &lock_path })?;
    Ok(lock)
}
