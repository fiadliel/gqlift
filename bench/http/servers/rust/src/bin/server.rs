//! Start the optional Axum server for the People application.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    gqlift_bench_http::server::runtime()?.block_on(gqlift_bench_http::server::serve())
}
