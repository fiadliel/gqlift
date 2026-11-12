//! Start the optional Axum server for the People application.

use snafu::{ResultExt, WhateverLocal};

#[snafu::report]
#[tokio::main]
async fn main() -> Result<(), WhateverLocal> {
    gqlift_example_people::server::serve()
        .await
        .whatever_context("Could not start the People API")
}
