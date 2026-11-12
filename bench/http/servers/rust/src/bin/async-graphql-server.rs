//! Start the async-graphql People benchmark server.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    gqlift_bench_http::server::runtime()?.block_on(gqlift_bench_http::async_graphql_server::serve())
}
