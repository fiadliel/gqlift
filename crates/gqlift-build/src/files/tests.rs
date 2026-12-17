use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use super::{Parts, filename, publish, render};
use crate::{Compiler, Error, generation::Options};

const SCHEMA: &str = "type Query { person: Person! other: Other! } type Person { name(prefix: String): String! } type Other { name: String! }";
const OPERATIONS: &str = "query First($prefix: String) { person { name(prefix: $prefix) } } query Second { other { name } }";

fn compile(root: &Path, runtime: bool) {
    Compiler::builder()
        .schema(root.join("schema.graphql"))
        .operations(root.join("operations.graphql"))
        .output(root.join("schema.rs"))
        .runtime_dispatch(runtime)
        .build()
        .compile()
        .unwrap();
}

fn compile_mode(root: &Path, runtime: bool, split: bool) {
    Compiler::builder()
        .schema(root.join("schema.graphql"))
        .operations(root.join("operations.graphql"))
        .output(root.join("schema.rs"))
        .runtime_dispatch(runtime)
        .split_files(split)
        .build()
        .compile()
        .unwrap();
}

fn fixture(root: &Path) {
    fs::write(root.join("schema.graphql"), SCHEMA).unwrap();
    fs::write(root.join("operations.graphql"), OPERATIONS).unwrap();
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, (Vec<u8>, SystemTime)> {
    fn visit(root: &Path, path: &Path, files: &mut BTreeMap<PathBuf, (Vec<u8>, SystemTime)>) {
        for entry in fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                visit(root, &entry.path(), files);
            } else {
                files.insert(
                    entry.path().strip_prefix(root).unwrap().to_owned(),
                    (
                        fs::read(entry.path()).unwrap(),
                        entry.metadata().unwrap().modified().unwrap(),
                    ),
                );
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

fn age_files(root: &Path) {
    for path in snapshot(root).keys() {
        fs::File::options()
            .write(true)
            .open(root.join(path))
            .unwrap()
            .set_times(
                fs::FileTimes::new().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(60)),
            )
            .unwrap();
    }
}

fn expanded(path: &Path) -> syn::File {
    fn items(dir: &Path, input: Vec<syn::Item>) -> Vec<syn::Item> {
        let mut output = Vec::new();
        for mut item in input {
            if let syn::Item::Macro(m) = &item
                && m.mac.path.is_ident("include")
            {
                let path = syn::parse2::<syn::LitStr>(m.mac.tokens.clone()).unwrap();
                let relative = path.value();
                assert!(Path::new(&relative).is_relative(), "{relative}");
                output.extend(expanded(&dir.join(relative)).items);
                continue;
            }
            if let syn::Item::Mod(module) = &mut item {
                if let Some((_, children)) = &mut module.content {
                    *children = items(dir, std::mem::take(children));
                } else {
                    let attr = module.attrs.pop().unwrap();
                    assert!(attr.path().is_ident("path"));
                    let syn::Expr::Lit(expr) = &attr.meta.require_name_value().unwrap().value
                    else {
                        panic!()
                    };
                    let syn::Lit::Str(name) = &expr.lit else {
                        panic!()
                    };
                    module.content = Some((
                        syn::token::Brace::default(),
                        expanded(&dir.join(name.value())).items,
                    ));
                    module.semi = None;
                }
            }
            output.push(item);
        }
        output
    }

    let mut file = syn::parse_file(&fs::read_to_string(path).unwrap()).unwrap();
    file.items = items(path.parent().unwrap(), file.items);
    file
}

#[test]
fn both_dispatch_modes_preserve_the_standalone_syntax_tree() {
    for runtime in [false, true] {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        compile(root.path(), runtime);
        let original = Options::builder()
            .runtime_dispatch(runtime)
            .build()
            .generate(
                vec![(Path::new("schema"), SCHEMA.to_owned())],
                vec![(Path::new("operations"), OPERATIONS.to_owned())],
                None,
            )
            .unwrap();
        let original = syn::parse_file(&prettyplease::unparse(&original)).unwrap();
        let split = expanded(&root.path().join("schema.rs"));
        // Formatting a smaller source unit can omit optional trailing commas.
        // Reformat the expanded tree in one context before comparing syntax.
        let before = prettyplease::unparse(&original);
        let after = prettyplease::unparse(&split);
        if before != after {
            let index = before
                .bytes()
                .zip(after.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            let start = index.saturating_sub(60);
            panic!(
                "syntax differs at {index}: before {:?}, after {:?}",
                &before[start..(index + 120).min(before.len())],
                &after[start..(index + 120).min(after.len())]
            );
        }
        assert!(
            snapshot(root.path())
                .keys()
                .filter(|p| p.extension().is_some_and(|e| e == "rs"))
                .count()
                <= 20 // Includes the shared resolver trait module.
        );
    }
}

#[test]
fn operation_selection_keeps_split_files_stable_across_reordering_and_insertion() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    fixture(root);
    compile(root, false);
    age_files(root);
    let before = snapshot(root);
    let reordered = "query Second { other { name } } query First($prefix: String) { person { name(prefix: $prefix) } }";
    for document in [
        reordered.to_owned(),
        format!("query Added {{ __typename }} {reordered}"),
    ] {
        fs::write(root.join("operations.graphql"), document).unwrap();
        compile(root, false);
        let after = snapshot(root);
        for module in ["first", "second"] {
            let path = Path::new("schema.rs.parts").join(filename("operations", module));
            assert_eq!(before[&path], after[&path], "{module} changed");
        }
    }
}

#[test]
fn changing_a_shared_response_shape_preserves_other_operation_files() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    fixture(root);
    compile(root, false);
    age_files(root);
    let before = snapshot(root);

    // Both operations initially share a one-column response. Give the first
    // operation a second column, leaving the original shape to the second.
    fs::write(
        root.join("operations.graphql"),
        OPERATIONS.replace("name(prefix: $prefix)", "name(prefix: $prefix) plain: name"),
    )
    .unwrap();
    compile(root, false);
    let after = snapshot(root);
    let parts = Path::new("schema.rs.parts");
    let shared = parts.join("operations/shared.rs");
    let second = parts.join(filename("operations", "second"));
    assert_ne!(before[&shared].0, after[&shared].0);
    assert_eq!(before[&second], after[&second]);
}

#[test]
fn edits_preserve_unrelated_paths_bytes_and_timestamps_and_prune_only_owned_parts() {
    for runtime in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fixture(root);
        compile(root, runtime);
        age_files(root);
        let before = snapshot(root);
        compile(root, runtime);
        assert_eq!(before, snapshot(root));
        fs::write(
            root.join("operations.graphql"),
            OPERATIONS.replace("$prefix", "$caption"),
        )
        .unwrap();
        compile(root, runtime);
        let after = snapshot(root);
        for path in [
            filename("objects", "person"),
            filename("objects", "other"),
            filename("operations", "second"),
        ] {
            let path = Path::new("schema.rs.parts").join(path);
            assert_eq!(before[&path], after[&path]);
        }
        assert_eq!(
            before[Path::new("schema.rs")],
            after[Path::new("schema.rs")]
        );
        fs::write(
            root.join("schema.graphql"),
            SCHEMA.replace("prefix: String", "prefix: String, unused: Int"),
        )
        .unwrap();
        compile(root, runtime);
        let schema_edit = snapshot(root);
        for path in [
            filename("objects", "other"),
            filename("operations", "second"),
        ] {
            let path = Path::new("schema.rs.parts").join(path);
            assert_eq!(after[&path], schema_edit[&path]);
        }
        let unowned = root.join("schema.rs.parts/keep.rs");
        fs::write(&unowned, "unowned").unwrap();
        fs::write(
            root.join("operations.graphql"),
            OPERATIONS.replace("First", "Renamed"),
        )
        .unwrap();
        compile(root, runtime);
        assert!(
            !root
                .join("schema.rs.parts")
                .join(filename("operations", "first"))
                .exists()
        );
        assert_eq!(fs::read_to_string(unowned).unwrap(), "unowned");
        let before = snapshot(root);
        fs::write(root.join("operations.graphql"), "query Bad { missing }").unwrap();
        let result = Compiler::builder()
            .schema(root.join("schema.graphql"))
            .operations(root.join("operations.graphql"))
            .output(root.join("schema.rs"))
            .split_files(true)
            .build()
            .compile();
        std::assert_matches!(result, Err(Error::Validation { .. }));
        let mut after = snapshot(root);
        after.insert(
            PathBuf::from("operations.graphql"),
            before[Path::new("operations.graphql")].clone(),
        );
        assert_eq!(before, after);
    }
}

fn old_parts() -> Parts {
    Parts {
        entry: "old entry".into(),
        files: [
            ("a.rs".into(), "old a".into()),
            ("obsolete.rs".into(), "obsolete".into()),
        ]
        .into(),
    }
}
fn new_parts() -> Parts {
    Parts {
        entry: "new entry".into(),
        files: [
            ("a.rs".into(), "new a".into()),
            ("b.rs".into(), "new b".into()),
        ]
        .into(),
    }
}

#[test]
fn every_staging_and_publication_failure_restores_previous_files_and_allows_retry() {
    for step in [publish::Step::Stage, publish::Step::Replace] {
        for fail_at in 0..5 {
            let root = tempfile::tempdir().unwrap();
            let output = root.path().join("schema.rs");
            let parts = root.path().join("schema.rs.parts");
            publish::write(&output, &parts, old_parts()).unwrap();
            age_files(root.path());
            let before = snapshot(root.path());
            let mut count = 0;
            let error = publish::write_with(&output, &parts, new_parts(), |at, _| {
                if at == step {
                    let index = count;
                    count += 1;
                    if index == fail_at {
                        return Err(io::Error::other("injected failure"));
                    }
                }
                Ok(())
            })
            .unwrap_err();
            assert!(!matches!(error, crate::FileError::OutputRollback { .. }));
            assert_eq!(before, snapshot(root.path()), "failure {fail_at}");
            publish::write(&output, &parts, new_parts()).unwrap();
            assert_eq!(fs::read_to_string(&output).unwrap(), "new entry");
            assert!(!parts.join("obsolete.rs").exists());
        }
    }
}

#[test]
fn copied_backups_support_rollback_and_retry_without_hard_links() {
    let root = tempfile::tempdir().unwrap();
    let output = root.path().join("schema.rs");
    let parts = root.path().join("schema.rs.parts");
    publish::write(&output, &parts, old_parts()).unwrap();
    age_files(root.path());
    let before = snapshot(root.path());
    let attempt = |fail| {
        publish::write_with(&output, &parts, new_parts(), |step, path| match step {
            publish::Step::HardLink => Err(io::ErrorKind::Unsupported.into()),
            publish::Step::Replace if fail && path.ends_with("manifest") => {
                Err(io::Error::other("manifest failed"))
            }
            _ => Ok(()),
        })
    };
    assert!(attempt(true).is_err());
    assert_eq!(before, snapshot(root.path()));
    attempt(false).unwrap();
    assert_eq!(fs::read_to_string(output).unwrap(), "new entry");
    assert!(!parts.join("obsolete.rs").exists());
    assert_no_pending(&parts);
}

#[test]
fn optional_io_only_ignores_missing_files() {
    let path = Path::new("schema.rs");
    assert_eq!(super::optional_io(path, Ok(42)).unwrap(), Some(42));
    let missing = io::Result::<()>::Err(io::ErrorKind::NotFound.into());
    assert_eq!(super::optional_io(path, missing).unwrap(), None);

    let denied = io::Error::new(io::ErrorKind::PermissionDenied, "access denied");
    let error = super::optional_io::<()>(path, Err(denied)).unwrap_err();
    assert_eq!(error.to_string(), "Cannot access file schema.rs.");
    let cause = std::error::Error::source(&error)
        .unwrap()
        .downcast_ref::<io::Error>()
        .unwrap();
    assert_eq!(cause.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(cause.to_string(), "access denied");
}

#[test]
fn failed_rollback_retains_backups_and_a_recovery_map() {
    let root = tempfile::tempdir().unwrap();
    let output = root.path().join("schema.rs");
    let parts = root.path().join("schema.rs.parts");
    publish::write(&output, &parts, old_parts()).unwrap();
    let error = publish::write_with(&output, &parts, new_parts(), |step, path| {
        if step == publish::Step::Rollback {
            Err(io::Error::other("rollback failed"))
        } else if step == publish::Step::Replace && path.ends_with("b.rs") {
            Err(io::Error::other("replacement failed"))
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    let crate::FileError::OutputRollback {
        recovery,
        source,
        rollback,
    } = error
    else {
        panic!("expected rollback failure")
    };
    for (failure, file, message) in [
        (source, "b.rs", "replacement failed"),
        (rollback, "a.rs", "rollback failed"),
    ] {
        let crate::FileError::Io { path, source } = *failure else {
            panic!("expected I/O failure")
        };
        assert!(path.ends_with(file));
        assert_eq!(source.to_string(), message);
    }
    assert!(
        fs::read_to_string(recovery.join("recovery.txt"))
            .unwrap()
            .contains("a.rs")
    );
    assert_eq!(fs::read_to_string(recovery.join("0.old")).unwrap(), "old a");
    publish::write(&output, &parts, new_parts()).unwrap();
    assert!(!recovery.exists());
    assert!(!parts.join("pending").exists());
}

#[test]
fn failed_first_publication_leaves_no_generated_source_and_allows_retry() {
    for fail_at in 0..4 {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("schema.rs");
        let parts = root.path().join("schema.rs.parts");
        let mut count = 0;
        assert!(
            publish::write_with(&output, &parts, new_parts(), |step, _| {
                if step == publish::Step::Replace {
                    let index = count;
                    count += 1;
                    if index == fail_at {
                        return Err(io::Error::other("injected failure"));
                    }
                }
                Ok(())
            })
            .is_err()
        );
        assert!(!output.exists());
        assert!(!parts.join("a.rs").exists());
        assert!(!parts.join("b.rs").exists());
        assert!(!parts.join("manifest").exists());
        publish::write(&output, &parts, new_parts()).unwrap();
    }
    assert!(super::write(Path::new("/"), syn::parse_quote!(), true).is_err());
}

#[test]
fn manifests_and_unowned_collisions_cannot_replace_unrelated_files() {
    let root = tempfile::tempdir().unwrap();
    let output = root.path().join("schema.rs");
    let parts = root.path().join("schema.rs.parts");
    publish::write(&output, &parts, old_parts()).unwrap();
    fs::write(parts.join("b.rs"), "unowned").unwrap();
    let before = snapshot(root.path());
    assert!(publish::write(&output, &parts, new_parts()).is_err());
    assert_eq!(before, snapshot(root.path()));
    fs::write(
        parts.join("manifest"),
        "gqlift generated parts v1\n../outside.rs\n",
    )
    .unwrap();
    let before = snapshot(root.path());
    assert!(publish::write(&output, &parts, new_parts()).is_err());
    assert_eq!(before, snapshot(root.path()));
}

#[test]
fn semantic_filenames_handle_case_keywords_and_long_names() {
    assert_ne!(
        filename("objects", "Name").to_string_lossy().to_lowercase(),
        filename("objects", "name").to_string_lossy().to_lowercase()
    );
    assert_ne!(filename("objects", "r#type"), filename("objects", "rtype"));
    assert!(
        filename("objects", &"long".repeat(500))
            .file_name()
            .unwrap()
            .len()
            < 120
    );
}

#[test]
fn output_writers_are_serialized() {
    let root = tempfile::tempdir().unwrap();
    let output = root.path().join("schema.rs");
    let parts = root.path().join("schema.rs.parts");
    publish::write(&output, &parts, old_parts()).unwrap();
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(parts.join(".lock"))
        .unwrap();
    lock.lock().unwrap();
    assert!(publish::write(&output, &parts, new_parts()).is_err());
}

#[cfg(unix)]
#[test]
fn symlinks_in_output_and_parts_are_rejected_before_publication() {
    use std::os::unix::fs::symlink;
    for entry_link in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("schema.rs");
        let parts = root.path().join("schema.rs.parts");
        publish::write(&output, &parts, old_parts()).unwrap();
        let victim = root.path().join("outside.rs");
        fs::write(&victim, "outside").unwrap();
        let linked = if entry_link {
            output.clone()
        } else {
            parts.join("obsolete.rs")
        };
        fs::remove_file(&linked).unwrap();
        symlink(&victim, &linked).unwrap();
        assert!(publish::write(&output, &parts, new_parts()).is_err());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "outside");
        assert_eq!(fs::read_to_string(parts.join("a.rs")).unwrap(), "old a");
    }
}

#[test]
fn render_keeps_keywords_and_multiple_outputs_independent() {
    let root = tempfile::tempdir().unwrap();
    let file = Options::builder()
        .build()
        .generate(
            vec![(
                Path::new("schema"),
                "type Query { type: String } ".to_owned(),
            )],
            vec![(Path::new("operations"), "query Type { type }".to_owned())],
            None,
        )
        .unwrap();
    for name in ["one", "two"] {
        let parts = root.path().join(format!("{name}.rs.parts"));
        let output = root.path().join(format!("{name}.rs"));
        publish::write(&output, &parts, render(&parts, file.clone(), true).unwrap()).unwrap();
        assert!(parts.join(filename("operations", "r#type")).exists());
    }
}

fn assert_no_pending(parts: &Path) {
    assert!(!parts.join("pending").exists());
    assert!(fs::read_dir(parts).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".gqlift-stage-")
    }));
}

#[test]
fn output_modes_share_ownership_and_preserve_unknown_files() {
    for runtime in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fixture(root);
        let output = root.join("schema.rs");
        let parts = root.join("schema.rs.parts");
        for split in [false, true] {
            compile_mode(root, runtime, split);
            assert!(
                fs::read_to_string(&output)
                    .unwrap()
                    .contains(r#"#[path = "schema.rs.parts/objects.rs"]"#)
            );
            let path = if split {
                filename("objects", "person")
            } else {
                "objects.rs".into()
            };
            let objects = fs::read_to_string(parts.join(path)).unwrap();
            assert!(objects.contains("pub trait Resolvers"));
            assert!(objects.contains("pub mod context"));
            assert!(objects.contains("fn resolve_name"));
            assert!(!objects.contains("include!("));
        }
        let expanded_split = expanded(&output);
        let owned: Vec<_> = fs::read_to_string(parts.join("manifest"))
            .unwrap()
            .lines()
            .skip(1)
            .map(|name| parts.join(name))
            .collect();
        fs::write(parts.join("keep.rs"), "unowned").unwrap();
        fs::create_dir(parts.join("keep-directory")).unwrap();
        fs::write(parts.join("keep-directory/keep.txt"), "unowned too").unwrap();
        compile_mode(root, runtime, false);
        assert!(
            owned
                .iter()
                .all(|path| path.ends_with("objects.rs") || !path.exists())
        );
        assert_eq!(
            fs::read_to_string(parts.join("keep.rs")).unwrap(),
            "unowned"
        );
        assert_eq!(
            fs::read_to_string(parts.join("keep-directory/keep.txt")).unwrap(),
            "unowned too"
        );
        let compact = expanded(&output);
        assert_eq!(
            prettyplease::unparse(&expanded_split),
            prettyplease::unparse(&compact)
        );
        assert_eq!(
            fs::read_to_string(parts.join("manifest")).unwrap(),
            "gqlift generated parts v1\nobjects.rs\n"
        );
        assert_no_pending(&parts);
        age_files(root);
        let before = snapshot(root);
        compile_mode(root, runtime, false);
        assert_eq!(before, snapshot(root));
        compile(root, runtime);
        assert!(owned.iter().all(|path| path.is_file()));
        assert_no_pending(&parts);
    }
}

#[test]
fn compact_output_has_an_entry_and_resolver_module_and_uses_the_output_lock() {
    let root = tempfile::tempdir().unwrap();
    fixture(root.path());
    compile_mode(root.path(), false, false);
    let files = snapshot(root.path());
    assert_eq!(
        files
            .keys()
            .filter(|path| path.extension().is_some_and(|e| e == "rs"))
            .count(),
        2
    );
    let parts = root.path().join("schema.rs.parts");
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(parts.join(".lock"))
        .unwrap();
    lock.lock().unwrap();
    assert!(
        Compiler::builder()
            .schema(root.path().join("schema.graphql"))
            .operations(root.path().join("operations.graphql"))
            .output(root.path().join("schema.rs"))
            .build()
            .compile()
            .is_err()
    );
    assert_eq!(files, snapshot(root.path()));
}

#[test]
fn interrupted_staging_and_publication_are_reclaimed_on_retry() {
    for step in [
        publish::Step::Stage,
        publish::Step::Replace,
        publish::Step::Cleanup,
    ] {
        let steps = if step == publish::Step::Cleanup { 1 } else { 5 };
        for fail_at in 0..steps {
            for restore_old in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let output = root.path().join("schema.rs");
                let parts = root.path().join("schema.rs.parts");
                publish::write(&output, &parts, old_parts()).unwrap();
                fs::write(parts.join("keep.rs"), "unowned").unwrap();
                let mut count = 0;
                let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    publish::write_with(&output, &parts, new_parts(), |at, _| {
                        if at == step {
                            let index = count;
                            count += 1;
                            assert_ne!(index, fail_at, "simulated process interruption");
                        }
                        Ok(())
                    })
                }));
                assert!(interrupted.is_err());
                assert!(parts.join("pending").is_file());
                publish::write(
                    &output,
                    &parts,
                    if restore_old {
                        old_parts()
                    } else {
                        new_parts()
                    },
                )
                .unwrap();
                assert_eq!(
                    fs::read_to_string(&output).unwrap(),
                    if restore_old {
                        "old entry"
                    } else {
                        "new entry"
                    }
                );
                assert_eq!(parts.join("b.rs").exists(), !restore_old);
                assert_eq!(parts.join("obsolete.rs").exists(), restore_old);
                assert_eq!(
                    fs::read_to_string(parts.join("keep.rs")).unwrap(),
                    "unowned"
                );
                assert_no_pending(&parts);
            }
        }
    }
}

#[test]
fn interrupted_first_publication_can_switch_directly_to_single_output() {
    for fail_at in 0..4 {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("schema.rs");
        let parts = root.path().join("schema.rs.parts");
        let mut count = 0;
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                publish::write_with(&output, &parts, new_parts(), |step, _| {
                    if step == publish::Step::Replace {
                        let index = count;
                        count += 1;
                        assert_ne!(index, fail_at, "simulated process interruption");
                    }
                    Ok(())
                })
            }))
            .is_err()
        );
        publish::write(
            &output,
            &parts,
            Parts {
                entry: "single".into(),
                files: BTreeMap::new(),
            },
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&output).unwrap(), "single");
        assert!(!parts.join("a.rs").exists());
        assert!(!parts.join("b.rs").exists());
        assert_no_pending(&parts);
    }
}

#[test]
fn interrupted_cleanup_retries_without_replacing_committed_source() {
    let root = tempfile::tempdir().unwrap();
    let output = root.path().join("schema.rs");
    let parts = root.path().join("schema.rs.parts");
    publish::write(&output, &parts, old_parts()).unwrap();
    assert!(
        publish::write_with(&output, &parts, new_parts(), |step, _| {
            if step == publish::Step::Cleanup {
                Err(io::Error::other("cleanup interrupted"))
            } else {
                Ok(())
            }
        })
        .is_err()
    );
    let paths = [
        output,
        parts.join("a.rs"),
        parts.join("b.rs"),
        parts.join("manifest"),
    ];
    let before: Vec<_> = paths
        .iter()
        .map(|path| {
            (
                fs::read(path).unwrap(),
                fs::metadata(path).unwrap().modified().unwrap(),
            )
        })
        .collect();
    publish::write_with(&paths[0], &parts, new_parts(), |step, _| {
        assert!(step == publish::Step::Cleanup);
        Ok(())
    })
    .unwrap();
    let after: Vec<_> = paths
        .iter()
        .map(|path| {
            (
                fs::read(path).unwrap(),
                fs::metadata(path).unwrap().modified().unwrap(),
            )
        })
        .collect();
    assert_eq!(before, after);
    assert_no_pending(&parts);
}

#[test]
fn retry_reclaims_new_files_left_by_a_failed_rollback() {
    let root = tempfile::tempdir().unwrap();
    let output = root.path().join("schema.rs");
    let parts = root.path().join("schema.rs.parts");
    publish::write(&output, &parts, old_parts()).unwrap();
    let error = publish::write_with(&output, &parts, new_parts(), |step, path| {
        if (step == publish::Step::Replace && path == output.as_path())
            || (step == publish::Step::Rollback && path.ends_with("b.rs"))
        {
            Err(io::Error::other("injected failure"))
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    std::assert_matches!(error, crate::FileError::OutputRollback { .. });
    assert!(parts.join("b.rs").is_file());
    publish::write(&output, &parts, old_parts()).unwrap();
    assert!(!parts.join("b.rs").exists());
    assert_no_pending(&parts);
}

#[test]
fn invalid_pending_records_and_unknown_staging_files_preserve_output() {
    let root = tempfile::tempdir().unwrap();
    let output = root.path().join("schema.rs");
    let parts = root.path().join("schema.rs.parts");
    publish::write(&output, &parts, old_parts()).unwrap();
    for record in [
        "unknown",
        "gqlift pending publication v1\nfile ../outside.rs\n",
        "gqlift pending publication v1\nstage ../outside\n",
    ] {
        fs::write(parts.join("pending"), record).unwrap();
        let before = snapshot(root.path());
        assert!(publish::write(&output, &parts, new_parts()).is_err());
        assert_eq!(before, snapshot(root.path()));
    }
    let stage = parts.join(".gqlift-stage-1-0");
    fs::create_dir(&stage).unwrap();
    fs::write(stage.join("keep.txt"), "unowned").unwrap();
    fs::write(
        parts.join("pending"),
        "gqlift pending publication v1\nstage .gqlift-stage-1-0\n",
    )
    .unwrap();
    let before = snapshot(root.path());
    assert!(publish::write(&output, &parts, new_parts()).is_err());
    assert_eq!(before, snapshot(root.path()));
}

#[test]
fn failed_retry_preserves_the_previous_pending_record_and_backups() {
    let root = tempfile::tempdir().unwrap();
    let output = root.path().join("schema.rs");
    let parts = root.path().join("schema.rs.parts");
    publish::write(&output, &parts, old_parts()).unwrap();
    assert!(
        publish::write_with(&output, &parts, new_parts(), |step, _| {
            if step == publish::Step::Cleanup {
                Err(io::Error::other("retained staging"))
            } else {
                Ok(())
            }
        })
        .is_err()
    );
    age_files(root.path());
    let before = snapshot(root.path());
    assert!(
        publish::write_with(&output, &parts, old_parts(), |step, _| {
            if step == publish::Step::Stage {
                Err(io::Error::other("retry failed"))
            } else {
                Ok(())
            }
        })
        .is_err()
    );
    assert_eq!(before, snapshot(root.path()));
    publish::write(&output, &parts, old_parts()).unwrap();
    assert_no_pending(&parts);
}

#[cfg(unix)]
#[test]
fn pending_records_and_staging_never_follow_symlinks() {
    use std::os::unix::fs::symlink;
    for location in ["pending", "stage", "backup"] {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("schema.rs");
        let parts = root.path().join("schema.rs.parts");
        publish::write(&output, &parts, old_parts()).unwrap();
        let victim = root.path().join("outside.rs");
        fs::write(&victim, "outside").unwrap();
        let stage = parts.join(".gqlift-stage-1-0");
        if location == "pending" {
            symlink(&victim, parts.join("pending")).unwrap();
        } else {
            fs::write(
                parts.join("pending"),
                "gqlift pending publication v1\nstage .gqlift-stage-1-0\n",
            )
            .unwrap();
            if location == "stage" {
                symlink(root.path(), &stage).unwrap();
            } else {
                fs::create_dir(&stage).unwrap();
                symlink(&victim, stage.join("0.old")).unwrap();
            }
        }
        assert!(publish::write(&output, &parts, new_parts()).is_err());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "outside");
        assert_eq!(fs::read_to_string(&output).unwrap(), "old entry");
        assert_eq!(fs::read_to_string(parts.join("a.rs")).unwrap(), "old a");
    }
}
