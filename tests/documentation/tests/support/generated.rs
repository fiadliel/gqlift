use std::{fs, path::Path};

/// Compare every owned part, including operations and dispatch outside the entry file.
pub fn assert_same_parts(guide: &str) {
    let out = Path::new(env!("OUT_DIR"));
    let expected = out.join(format!("{guide}-schema.rs.parts"));
    let checked = out.join(format!("{guide}-checked-schema.rs.parts"));
    let manifest = fs::read_to_string(expected.join("manifest")).unwrap();
    assert_eq!(
        fs::read_to_string(checked.join("manifest")).unwrap(),
        manifest
    );
    for part in manifest.lines().skip(1) {
        assert_eq!(
            fs::read_to_string(checked.join(part)).unwrap(),
            fs::read_to_string(expected.join(part)).unwrap(),
            "Generated {guide} part differs: {part}"
        );
    }
}
