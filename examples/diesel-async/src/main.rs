//! Run a PostgreSQL-backed GraphQL connection on Tokio with diesel-async.

mod app;
#[cfg(feature = "server")]
mod auth;
mod db;
#[cfg(feature = "server")]
mod server;
#[cfg(test)]
mod tests;

use app::{Api, Request};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut interpreted = false;
    let mut allow_email = false;
    let mut allow_write = false;
    let mut operation = "People";
    let mut args = std::env::args().skip(1).peekable();
    while let Some(flag) = args.peek().map(String::as_str) {
        match flag {
            "--dynamic" => interpreted = true,
            "--allow-email" => allow_email = true,
            "--allow-write" => allow_write = true,
            "--rename" => operation = "RenamePersonAndTeam",
            _ => break,
        }
        args.next();
    }
    let command = args.next().unwrap_or_else(|| "{}".into());
    if args.next().is_some() {
        return Err("Expected flags followed by one JSON variables object, or setup".into());
    }
    if command == "auth-fixtures" {
        #[cfg(feature = "server")]
        return auth::write_fixtures().await;
        #[cfg(not(feature = "server"))]
        return Err("Enable the server feature to generate auth fixtures".into());
    }
    let api = Api {
        database: db::Database::connect(&std::env::var("DATABASE_URL")?).await?,
    };
    if command == "setup" {
        api.database.setup().await?;
        println!("Example tables and seed rows are ready.");
        return Ok(());
    }
    if command == "serve" {
        #[cfg(feature = "server")]
        return server::serve(api).await;
        #[cfg(not(feature = "server"))]
        return Err("Enable the server feature to serve HTTP".into());
    }
    let tenant_id = std::env::var("TENANT_ID")
        .unwrap_or_else(|_| "1".into())
        .parse()?;
    if tenant_id <= 0 {
        return Err("TENANT_ID must be positive".into());
    }
    // Trusted CLI inputs stand in for authenticated, asynchronously prepared identity.
    let mut scopes = Vec::new();
    if allow_email {
        scopes.push("people:email".to_owned());
    }
    if allow_write {
        scopes.push("people:write".to_owned());
    }
    let request = Request { tenant_id, scopes };
    let variables = serde_json::from_str(&command)?;
    let output = app::execute(&api, request, operation, &variables, interpreted).await?;
    println!("{}", std::str::from_utf8(&output)?);
    Ok(())
}
