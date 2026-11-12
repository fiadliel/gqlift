//! Command-line entry point for the People application.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    gqlift_example_people::run_cli()
}
