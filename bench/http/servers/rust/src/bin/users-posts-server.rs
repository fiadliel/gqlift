//! Run the reference-shaped users/posts comparison on the current engine.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    gqlift_bench_http::server::runtime()?.block_on(gqlift_bench_http::users_posts::serve())
}
