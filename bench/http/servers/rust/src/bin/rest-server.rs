//! Run either the Gqlift REST endpoint or the direct Axum control.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    gqlift_bench_http::server::runtime()?.block_on(gqlift_bench_http::rest::serve())
}
