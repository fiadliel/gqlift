//! Follow the runtime crate's interpreter capability across dependency features.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-check-cfg=cfg(gqlift_interpreter)");
    if std::env::var_os("DEP_GQLIFT_0_1_INTERPRETER").is_some_and(|value| value == "1") {
        println!("cargo::rustc-cfg=gqlift_interpreter");
    }
}
