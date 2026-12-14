//! Execute all three published loader tutorial checkpoints.

#![allow(
    dead_code,
    missing_docs,
    clippy::unused_async_trait_impl,
    reason = "Compile the published tutorial blocks without modifying their API."
)]

pub mod schema {
    gqlift::include_schema!("loading-schema.rs");
}

#[expect(
    clippy::unused_self,
    reason = "Keep the context method call identical across tutorial checkpoints."
)]
mod zero {
    include!(concat!(env!("OUT_DIR"), "/loading-zero/lib.rs"));

    mod server {
        include!(concat!(env!("OUT_DIR"), "/loading-zero/server.rs"));
        include!("support/model_http.rs");
    }
}

mod one {
    include!(concat!(env!("OUT_DIR"), "/loading-one/lib.rs"));

    mod server {
        include!(concat!(env!("OUT_DIR"), "/loading-one/server.rs"));
        include!("support/model_http.rs");
    }
}

mod two {
    include!(concat!(env!("OUT_DIR"), "/loading-two/lib.rs"));

    mod server {
        include!(concat!(env!("OUT_DIR"), "/loading-two/server.rs"));
        include!("support/model_http.rs");
    }
}

#[test]
fn zero_loaders() {
    zero::cli::run().unwrap();
}

#[test]
fn one_loader() {
    one::cli::run().unwrap();
}

#[test]
fn two_loaders() {
    two::cli::run().unwrap();
}
