//! Publish runtime capabilities to dependent Cargo build scripts.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!(
        "cargo::metadata=interpreter={}",
        u8::from(cfg!(feature = "interpreter"))
    );
}
