//! Generate schemas and application support from the published Markdown.

use std::{fs, path::Path};

fn replace_once(code: &str, from: &str, to: &str) -> String {
    assert_eq!(
        code.matches(from).count(),
        1,
        "expected one {from:?} in published snippet",
    );
    code.replacen(from, to, 1)
}

fn snippet(path: &str, name: &str) -> String {
    println!("cargo:rerun-if-changed={path}");
    let markdown = fs::read_to_string(path).unwrap();
    let marker = format!("<!-- snippet: {name} -->");
    let (_, rest) = markdown.split_once(&marker).expect("snippet marker");
    let mut lines = rest
        .lines()
        .skip_while(|line| !line.trim().starts_with("```"));
    let fence = lines.next().expect("snippet fence");
    let indent = fence.len() - fence.trim_start().len();
    let mut code = String::new();
    for line in lines.take_while(|line| line.trim() != "```") {
        let line = line.get(indent..).unwrap_or_default();
        let line = if fence.trim_start().starts_with("```rust") {
            line.strip_prefix("# ").unwrap_or(line)
        } else {
            line
        };
        code.push_str(line);
        code.push('\n');
    }
    code
}

fn loading_server(models: &str) -> String {
    // Compile the model lesson's handler against each successive set of
    // model and loader bindings.
    replace_once(
        &snippet(models, "model-server"),
        "use hello_api::",
        "use super::",
    )
}

fn loading_tutorial(out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let models = "../../docs/tutorials/domain-models.md";
    let tutorial = "../../docs/tutorials/batch-reads.md";
    let nested = "../../docs/tutorials/nested-loaders.md";
    let schema = out.join("loading.graphql");
    let operations = out.join("loading-operations.graphql");
    gqlift_build::write_if_changed(&schema, snippet(models, "loading-schema"))?;
    gqlift_build::write_if_changed(&operations, snippet(models, "loading-operation"))?;
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .schema(&schema)
        .operations(&operations)
        .output("loading-schema.rs")
        .build()
        .compile()?;

    let server = loading_server(models);
    // Assemble each checkpoint from the same blocks readers add or replace.
    for (stage, blocks) in [
        (
            "zero",
            vec![
                (models, "zero-bindings"),
                (models, "direct-person"),
                (models, "team-fields"),
                (models, "zero-context"),
            ],
        ),
        (
            "one",
            vec![
                (tutorial, "one-imports"),
                (tutorial, "one-models"),
                (tutorial, "rows-import"),
                (tutorial, "one-query"),
                (models, "direct-person"),
                (models, "team-fields"),
                (tutorial, "one-context"),
            ],
        ),
        (
            "two",
            vec![
                (tutorial, "one-imports"),
                (tutorial, "rows-import"),
                (nested, "two-imports"),
                (nested, "two-models"),
                (nested, "two-query"),
                (nested, "loaded-person"),
                (models, "team-fields"),
                (nested, "two-context"),
            ],
        ),
    ] {
        let directory = out.join(format!("loading-{stage}"));
        fs::create_dir_all(&directory)?;
        gqlift_build::write_if_changed(
            directory.join("store.rs"),
            snippet(models, "loading-store"),
        )?;
        if stage != "zero" {
            gqlift_build::write_if_changed(
                directory.join("people_source.rs"),
                snippet(tutorial, "people-source"),
            )?;
        }
        if stage == "two" {
            gqlift_build::write_if_changed(
                directory.join("teams_source.rs"),
                snippet(nested, "teams-source"),
            )?;
        }
        let mut application = replace_once(
            &snippet(models, "loading-api"),
            "pub mod schema {\n    gqlift::include_schema!();\n}",
            "pub use crate::schema;",
        );
        for (page, block) in blocks {
            application.push_str(&snippet(page, block));
        }
        let cli = replace_once(
            &snippet(models, "loading-cli"),
            "use hello_api::",
            "use super::",
        );
        let cli = replace_once(&cli, "fn main()", "pub fn run()");
        application.push_str("pub mod cli {\n");
        application.push_str(&cli);
        application.push_str("}\n");
        gqlift_build::write_if_changed(directory.join("lib.rs"), application)?;

        gqlift_build::write_if_changed(directory.join("server.rs"), &server)?;
    }
    Ok(())
}

fn subscription_guide(out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let subscriptions = "../../docs/how-to/serve-subscriptions.md";
    let subscription_schema = out.join("subscription.graphql");
    let subscription_operations = out.join("subscription-operations.graphql");
    gqlift_build::write_if_changed(
        &subscription_schema,
        snippet(subscriptions, "subscription-schema"),
    )?;
    gqlift_build::write_if_changed(
        &subscription_operations,
        snippet(subscriptions, "subscription-operation"),
    )?;
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .schema(&subscription_schema)
        .operations(&subscription_operations)
        .output("subscription-schema.rs")
        .build()
        .compile()?;
    // Keep fixture filenames and imports out of the published guide.
    let mut markdown = fs::read_to_string(subscriptions)?;
    for (name, from, to) in [
        (
            "subscription-library",
            "include_schema!()",
            "include_schema!(\"subscription-schema.rs\")",
        ),
        (
            "subscription-handler",
            "use hello_api::{Api, schema};",
            "use hello_api::subscriptions::{Api, schema};",
        ),
    ] {
        gqlift_build::write_if_changed(
            out.join(format!("{name}.rs")),
            replace_once(&snippet(subscriptions, name), from, to),
        )?;
        markdown = replace_once(&markdown, from, to);
    }
    gqlift_build::write_if_changed(out.join("serve-subscriptions.md"), markdown)?;
    published_build(
        out,
        "subscription",
        snippet(subscriptions, "subscription-build"),
        interpreter_enabled(),
    )
}

fn interpreter_enabled() -> bool {
    std::env::var_os("DEP_GQLIFT_0_1_INTERPRETER").is_some_and(|value| value == "1")
}

// Run the published build script outside Cargo with the fixture's dispatch
// setting. Keep the filename identical so formatting of include! paths matches.
fn published_build(
    out: &Path,
    name: &str,
    mut build: String,
    runtime_dispatch: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    fs::create_dir_all(out.join("checked"))?;
    let builder = format!(
        r#"Compiler::builder().runtime_dispatch({runtime_dispatch}).output(concat!(env!("OUT_DIR"), "/checked/{name}-schema.rs"))"#
    );
    build = replace_once(&build, "Compiler::builder()", &builder);
    for (input, suffix) in [("schema", ""), ("operations", "-operations")] {
        build = replace_once(
            &build,
            &format!(r#""{input}.graphql""#),
            &format!(r#"concat!(env!("OUT_DIR"), "/{name}{suffix}.graphql")"#),
        );
    }
    gqlift_build::write_if_changed(out.join(format!("{name}-build.rs")), build)?;
    Ok(())
}

fn security_guide(out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let guide = "../../docs/how-to/document-endpoint-security.md";
    let inspect = "../../docs/how-to/inspect-schema-metadata.md";
    gqlift_build::write_if_changed(
        out.join("inspect-metadata.rs"),
        [
            "inspect-permissions",
            "inspect-definition",
            "inspect-selection",
        ]
        .map(|name| snippet(inspect, name))
        .concat(),
    )?;
    let schema = out.join("security.graphql");
    let operations = out.join("security-operations.graphql");
    gqlift_build::write_if_changed(&schema, snippet(guide, "security-schema"))?;
    gqlift_build::write_if_changed(&operations, snippet(guide, "security-operation"))?;
    gqlift_build::Compiler::builder()
        .schema(&schema)
        .operations(&operations)
        .operation_contracts(true)
        .authorize_field(true)
        .output("security.rs")
        .build()
        .compile()?;
    gqlift_build::write_if_changed(
        out.join("security-guide.rs"),
        [
            "security-scopes",
            "security-guard",
            "security-mapping",
            "security-document",
        ]
        .map(|name| snippet(guide, name))
        .concat(),
    )?;
    Ok(())
}

fn rest_quickstart(out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use gqlift_build::endpoints::{Endpoint, Method, Response};

    let page = "../../docs/tutorials/rest-quickstart.md";
    let schema = out.join("people-rest.graphql");
    let operations = out.join("people-rest-operations.graphql");
    gqlift_build::write_if_changed(&schema, snippet(page, "schema"))?;
    gqlift_build::write_if_changed(&operations, snippet(page, "rest-operations"))?;
    gqlift_build::Compiler::builder()
        .schema(&schema)
        .operations(&operations)
        .runtime_dispatch(false)
        .endpoints(vec![
            Endpoint::builder()
                .operation("GetPerson")
                .name("by_id")
                .method(Method::Get)
                .path("/people/{id}")
                .projection("person")
                .on_null(Response::empty(404).description("Person not found"))
                .build(),
        ])
        .output("people-rest-schema.rs")
        .build()
        .compile()?;
    let server = snippet(page, "rest-main");
    let adapted = replace_once(
        &server,
        "include_schema!()",
        "include_schema!(\"people-rest-schema.rs\")",
    );
    gqlift_build::write_if_changed(out.join("people-rest-main.rs"), &adapted)?;
    let markdown = replace_once(&fs::read_to_string(page)?, &server, &adapted);
    gqlift_build::write_if_changed(out.join("rest-quickstart.md"), markdown)?;
    published_build(out, "people-rest", snippet(page, "rest-build"), false)
}

fn rest_guide(out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use gqlift_build::endpoints::{Endpoint, Method, Response, StreamFormat};

    let guide = "../../docs/how-to/expose-rest-endpoints.md";
    let schema = out.join("rest.graphql");
    let operations = out.join("rest-operations.graphql");
    gqlift_build::write_if_changed(&schema, snippet(guide, "rest-schema"))?;
    gqlift_build::write_if_changed(&operations, snippet(guide, "rest-operations"))?;
    // The integration test executes rest-build and compares its output with
    // this schema, so the published configuration must match this fixture.
    gqlift_build::Compiler::builder()
        .schema(&schema)
        .operations(&operations)
        .endpoints(vec![
            Endpoint::builder()
                .operation("GetPerson")
                .name("by_id")
                .method(Method::Get)
                .path("/people/{id}")
                .projection("person")
                .build(),
            Endpoint::builder()
                .operation("PatchPerson")
                .name("patch")
                .method(Method::Patch)
                .path("/people/{id}")
                .projection("patchPerson")
                .build(),
            Endpoint::builder()
                .operation("PersonUpdated")
                .name("stream")
                .method(Method::Get)
                .path("/people/{id}/events")
                .projection("personUpdated")
                .responses(vec![Response::stream(StreamFormat::ServerSentEvents)])
                .build(),
        ])
        .output("rest-schema.rs")
        .build()
        .compile()?;

    let mut markdown = fs::read_to_string(guide)?;
    for (name, from, to) in [
        (
            "rest-library",
            "include_schema!()",
            "include_schema!(\"rest-schema.rs\")",
        ),
        (
            "rest-server",
            "use hello_api::{Api, schema};",
            "use hello_api::rest::{Api, schema};",
        ),
    ] {
        gqlift_build::write_if_changed(
            out.join(format!("{name}.rs")),
            replace_once(&snippet(guide, name), from, to),
        )?;
        markdown = replace_once(&markdown, from, to);
    }
    gqlift_build::write_if_changed(out.join("expose-rest-endpoints.md"), markdown)?;

    published_build(
        out,
        "rest",
        snippet(guide, "rest-build"),
        interpreter_enabled(),
    )?;
    gqlift_build::write_if_changed(
        out.join("openapi-registration.rs"),
        snippet("../../docs/reference/openapi.md", "openapi-registration"),
    )?;
    Ok(())
}

fn local_field_helpers(out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let guide = "../../docs/how-to/speed-up-builds.md";
    let schema = out.join("local-fields.graphql");
    gqlift_build::write_if_changed(&schema, snippet(guide, "local-fields-schema"))?;
    gqlift_build::Compiler::builder()
        .schema(&schema)
        .runtime_dispatch(false)
        .output("local-fields-core.rs")
        .build()
        .compile()?;
    gqlift_build::Compiler::builder()
        .schema(&schema)
        .schema_module("::hello_api::shared_field_schema")
        .runtime_dispatch(false)
        .output("local-fields.rs")
        .build()
        .compile()?;

    // Keep the published application code verbatim. Only the doctest copy gets
    // the existing models and schema dependency that this how-to assumes.
    let application = snippet(guide, "local-fields-application");
    let setup = r"
mod api_dispatch {
    pub use hello_api::shared_field_schema as schema;
}
struct Api;
struct Person { id: String, name: String }
impl api_dispatch::schema::Schema for Api {
    type Request = ();
    type Loaders = ();
    type ModelPerson = Person;
}
";
    let verify = r#"
fn main() {
    let api = Api;
    let person = Person { id: "1".into(), name: "Ada".into() };
    let cx = local_fields::objects::person::context::Name {
        parent: &person, args: (), request: &(), loaders: &(),
        response: &gqlift::ResponsePolicy::STREAM,
    };
    let name = futures::executor::block_on(
        person::Resolvers::resolve_name(&api, cx)
    ).unwrap();
    assert_eq!(name, "Ada");
    assert_eq!(name.as_ptr(), person.name.as_ptr());
}
"#;
    let hidden = |code: &str| {
        let mut hidden = String::new();
        for line in code.lines() {
            hidden.push_str("# ");
            hidden.push_str(line);
            hidden.push('\n');
        }
        hidden
    };
    let indented = |code: &str| {
        let mut indented = String::new();
        for line in code.lines() {
            if !line.is_empty() {
                indented.push_str("   ");
            }
            indented.push_str(line);
            indented.push('\n');
        }
        indented
    };
    let tested = format!("{}{}{}", hidden(setup), application, hidden(verify));
    let markdown = replace_once(
        &fs::read_to_string(guide)?,
        &indented(&application),
        &indented(&tested),
    );
    gqlift_build::write_if_changed(out.join("speed-up-builds.md"), markdown)?;
    Ok(())
}

fn curl_payload(command: &str) -> &str {
    command
        .split_once("--data '")
        .expect("curl payload")
        .1
        .trim_end()
        .strip_suffix('\'')
        .expect("closing quote")
}

fn introspection_visibility(out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let guide = "../../docs/how-to/control-schema-introspection.md";
    let schema = out.join("visibility.graphql");
    let operations = out.join("visibility-operations.graphql");
    gqlift_build::write_if_changed(&schema, snippet(guide, "visibility-schema"))?;
    gqlift_build::write_if_changed(&operations, snippet(guide, "visibility-query"))?;
    let hook = snippet(guide, "visibility-hook");
    gqlift_build::write_if_changed(
        out.join("visibility-hook.rs"),
        format!(
            "impl schema::Schema for Api {{
            type Request = Option<Viewer>;
            type Loaders = ();
            {hook}
        }}"
        ),
    )?;
    gqlift_build::Compiler::builder()
        .schema(schema)
        .operations(operations)
        .runtime_dispatch(false)
        .introspection_visibility(true)
        .output("visibility.rs")
        .build()
        .compile()?;
    Ok(())
}

fn operation_directives(out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let guide = "../../docs/how-to/operation-directives.md";
    let schema = out.join("directives.graphql");
    let operation = out.join("directive-operation.graphql");
    gqlift_build::write_if_changed(&schema, snippet(guide, "directive-schema"))?;
    gqlift_build::write_if_changed(&operation, snippet(guide, "directive-operation"))?;
    gqlift_build::write_if_changed(
        out.join("directive-helpers.rs"),
        snippet(guide, "directive-helpers"),
    )?;
    gqlift_build::Compiler::builder()
        .schema(schema)
        .operations(operation)
        .runtime_dispatch(false)
        .operation_directives(true)
        .output("directives.rs")
        .build()
        .compile()?;
    Ok(())
}

fn async_guard(out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let guide = "../../docs/how-to/authorize-with-loaders.md";
    let schema = out.join("async-guard.graphql");
    let operation = out.join("async-guard-operation.graphql");
    gqlift_build::write_if_changed(&schema, snippet(guide, "async-guard-schema"))?;
    gqlift_build::write_if_changed(&operation, snippet(guide, "async-guard-operation"))?;
    gqlift_build::write_if_changed(
        out.join("async-guard-impl.rs"),
        snippet(guide, "async-guard-impl"),
    )?;
    gqlift_build::Compiler::builder()
        .schema(schema)
        .operations(operation)
        .runtime_dispatch(false)
        .async_guard_directive("permission")
        .output("async-guard.rs")
        .build()
        .compile()?;
    Ok(())
}

fn authentication(out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let guards = "../../docs/how-to/authorize-fields.md";
    let auth = "../../docs/how-to/authenticate-requests.md";
    let introspection = "../../docs/how-to/control-schema-introspection.md";
    gqlift_build::write_if_changed(
        out.join("introspection-probe.graphql"),
        snippet(introspection, "introspection-probe"),
    )?;
    for (guide, name, output) in [
        (guards, "guard", "guard-example.rs"),
        (guards, "access", "access.rs"),
        (auth, "public", "public.rs"),
    ] {
        let schema = out.join(format!("{name}.graphql"));
        gqlift_build::write_if_changed(&schema, snippet(guide, &format!("{name}-schema")))?;
        gqlift_build::Compiler::builder()
            .schema(&schema)
            .authorize_field(true)
            .runtime_dispatch(name != "guard")
            .output(output)
            .build()
            .compile()?;
    }
    for (guide, block) in [
        (auth, "viewer"),
        (auth, "auth-imports"),
        (auth, "required-handler"),
        (auth, "auth-app"),
        (auth, "optional-handler"),
        (auth, "public-guard"),
        (introspection, "introspection-guard"),
        (guards, "access-guard"),
    ] {
        gqlift_build::write_if_changed(out.join(format!("{block}.rs")), snippet(guide, block))?;
    }

    // Supply the surrounding application for the standalone guard doctest.
    let guard = snippet(guards, "access-guard");
    let viewer = snippet(auth, "viewer");
    let setup = format!(
        r#"# mod schema {{ gqlift::include_schema!("access.rs"); }}
# struct Api;
{viewer}"#
    );
    let markdown = replace_once(
        &fs::read_to_string(guards)?,
        &guard,
        &format!("{setup}{guard}"),
    );
    gqlift_build::write_if_changed(out.join("authorize-fields.md"), markdown)?;
    Ok(())
}

fn http_quickstart(out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let page = "../../docs/tutorials/http-quickstart.md";
    gqlift_build::write_if_changed(out.join("http-build.rs"), snippet(page, "http-build"))?;
    for (name, guide) in [
        ("http", page),
        ("extended", "../../docs/tutorials/extend-http-server.md"),
        ("search", "../../docs/tutorials/search.md"),
        ("rename", "../../docs/tutorials/rename-person.md"),
    ] {
        let schema = out.join(format!("{name}-quickstart.graphql"));
        gqlift_build::write_if_changed(&schema, snippet(guide, "schema"))?;
        let output = format!("{name}-quickstart.rs");
        gqlift_build::Compiler::builder()
            .schema(&schema)
            .runtime_dispatch(true)
            .output(output.clone())
            .build()
            .compile()?;
        let server = replace_once(
            &snippet(guide, "http-main"),
            "include_schema!()",
            &format!("include_schema!(\"{output}\")"),
        );
        gqlift_build::write_if_changed(out.join(format!("{name}-main.rs")), server)?;
        gqlift_build::write_if_changed(
            out.join(format!("{name}-query.json")),
            curl_payload(&snippet(guide, "http-query")),
        )?;
        gqlift_build::write_if_changed(
            out.join(format!("{name}-response.json")),
            snippet(guide, "http-response"),
        )?;
    }
    let cors = "../../docs/how-to/configure-cors.md";
    gqlift_build::write_if_changed(out.join("cors-layer.rs"), snippet(cors, "cors-layer"))?;
    let rename = "../../docs/tutorials/rename-person.md";
    for block in ["read-query", "blank-query"] {
        gqlift_build::write_if_changed(
            out.join(format!("{block}.json")),
            curl_payload(&snippet(rename, block)),
        )?;
    }
    gqlift_build::write_if_changed(
        out.join("read-response.json"),
        snippet(rename, "read-response"),
    )?;
    Ok(())
}

fn type_guides(out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use std::fmt::Write as _;

    let mut schema = String::new();
    let mut query = String::from("type Query { people: [Person!]!\n");
    let mut resolvers = include_str!("tests/support/type_resolvers.rs").to_owned();
    let mut cases = String::from("&[\n");
    for guide in [
        "add-union",
        "add-interface",
        "add-enum",
        "accept-input-object",
        "make-field-nullable",
        "add-mutation",
    ] {
        let path = format!("../../docs/how-to/{guide}.md");
        let block = |name| snippet(&path, name);
        if !matches!(guide, "make-field-nullable" | "add-mutation") {
            schema.push_str(&block("definition"));
        }
        let field = block("field");
        match guide {
            "add-enum" => writeln!(
                schema,
                "type Person implements Named {{ id: ID! name: String! {field} }}"
            )?,
            "add-mutation" => writeln!(schema, "type Mutation {{ {field} }}")?,
            _ => query.push_str(&field),
        }
        resolvers = replace_once(
            &resolvers,
            &format!("// snippet: {guide}"),
            &block("resolver"),
        );
        writeln!(
            cases,
            "({guide:?}, {:?}, {:?}),",
            block("operation"),
            block("response")
        )?;
    }
    cases.push(']');
    gqlift_build::write_if_changed(out.join("type-resolvers.rs"), resolvers)?;
    gqlift_build::write_if_changed(out.join("type-cases.rs"), cases)?;
    schema.push_str("type Team implements Named { id: ID! name: String! }\n");
    schema.push_str(&query);
    schema.push('}');
    let path = out.join("types.graphql");
    gqlift_build::write_if_changed(&path, schema)?;
    gqlift_build::Compiler::builder()
        .schema(path)
        .runtime_dispatch(true)
        .output("types.rs")
        .build()
        .compile()?;
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::env::var_os("OUT_DIR").ok_or("OUT_DIR is missing")?;
    let out = Path::new(&out);
    http_quickstart(out)?;
    authentication(out)?;
    introspection_visibility(out)?;
    async_guard(out)?;
    operation_directives(out)?;
    type_guides(out)?;
    loading_tutorial(out)?;
    subscription_guide(out)?;
    security_guide(out)?;
    rest_quickstart(out)?;
    rest_guide(out)?;
    local_field_helpers(out)?;
    getting_started(out)?;
    model_fields(out)
}

fn getting_started(out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let tutorial = "../../docs/tutorials/getting-started.md";
    let http = "../../docs/tutorials/serve-graphql.md";
    let compiled = "../../docs/tutorials/compiled-operations.md";
    let guide = "../../docs/how-to/add-field.md";
    let schema = out.join("schema.graphql");
    let operations = out.join("operations.graphql");
    // Compiler::compile tracks these generated inputs. Preserve their mtimes
    // when unchanged so they don't trigger another build-script run.
    gqlift_build::write_if_changed(&schema, snippet(tutorial, "schema"))?;
    gqlift_build::write_if_changed(&operations, snippet(compiled, "operations"))?;
    gqlift_build::write_if_changed(out.join("application.rs"), snippet(tutorial, "library"))?;
    // Compile complete files exactly as GitHub readers copy them, without
    // rustdoc's hidden-line processing or automatic main-function wrapper.
    for (page, name) in [
        (tutorial, "cli-build"),
        (compiled, "registered-build"),
        (tutorial, "cli-main"),
        (compiled, "static-main"),
        (compiled, "typed-static-main"),
        (http, "server-main"),
        ("../../docs/how-to/serve-websockets.md", "websocket-handler"),
    ] {
        gqlift_build::write_if_changed(out.join(format!("{name}.rs")), snippet(page, name))?;
    }
    let protection = "../../docs/how-to/protect-server.md";
    let router = snippet(protection, "protected-router");
    gqlift_build::write_if_changed(out.join("protected-router.rs"), &router)?;
    gqlift_build::write_if_changed(
        out.join("one-call-router.rs"),
        replace_once(
            &router,
            ".max_resolver_calls(1_000)",
            ".max_resolver_calls(1)",
        ),
    )?;
    gqlift_build::write_if_changed(
        out.join("limit-check.json"),
        curl_payload(&snippet(protection, "limit-check")),
    )?;
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .schema(&schema)
        .operations(&operations)
        .operation_contracts(true)
        .build()
        .compile()?;

    // The compiler reference extends the tutorial's Query in a separate SDL file.
    let projects = out.join("projects.graphql");
    gqlift_build::write_if_changed(&projects, "extend type Query { projectCount: Int! }")?;
    gqlift_build::Compiler::builder()
        .schema(&schema)
        .schema_group("Projects", &projects)
        .output("projects.rs")
        .build()
        .compile()?;

    let extended = out.join("extended.graphql");
    let extended_operations = out.join("extended-operations.graphql");
    gqlift_build::write_if_changed(&extended, snippet(guide, "extended-schema"))?;
    gqlift_build::write_if_changed(
        &extended_operations,
        format!(
            "{}\n{}",
            snippet(compiled, "operations"),
            snippet(guide, "farewell-operation")
        ),
    )?;
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .schema(&extended)
        .operations(&extended_operations)
        .output("extended.rs")
        .build()
        .compile()?;

    gqlift_build::write_if_changed(
        out.join("add-field.md"),
        replace_once(
            &fs::read_to_string(guide)?,
            "gqlift::include_schema!()",
            "gqlift::include_schema!(\"extended.rs\")",
        ),
    )?;

    Ok(())
}

fn model_fields(out: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let fields_guide = "../../docs/how-to/expose-model-fields.md";
    let fields_schema = out.join("fields-example.graphql");
    let fields_operations = out.join("fields-example-operations.graphql");
    gqlift_build::write_if_changed(&fields_schema, snippet(fields_guide, "fields-schema"))?;
    gqlift_build::write_if_changed(
        &fields_operations,
        snippet(fields_guide, "fields-operation"),
    )?;
    gqlift_build::write_if_changed(
        out.join("fields-models.rs"),
        // The standalone model snippet needs crate-level items for crate::AccountStatus.
        // The combined resolver test supplies its own main.
        replace_once(&snippet(fields_guide, "fields-models"), "fn main() {}", ""),
    )?;
    gqlift_build::Compiler::builder()
        .schema(&fields_schema)
        .operations(&fields_operations)
        .output("fields-example.rs")
        .enum_mapping(
            "Status",
            gqlift_build::EnumMapping::new("crate::AccountStatus").variant("ARCHIVED", "Retired"),
        )
        .build()
        .compile()?;

    let projection_schema = out.join("fields-projection-example.graphql");
    gqlift_build::write_if_changed(
        &projection_schema,
        snippet(fields_guide, "fields-projection-schema"),
    )?;
    gqlift_build::Compiler::builder()
        .schema(&projection_schema)
        .output("fields-projection-example.rs")
        .build()
        .compile()?;
    Ok(())
}
