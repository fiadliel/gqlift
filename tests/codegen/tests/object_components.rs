//! Reuse an ordinary object's named fragment across projected endpoint responses.

use gqlift_openapi::{Document, Endpoint, EndpointMetadata, Method};
use serde_json::json;

mod schema {
    gqlift::include_schema!("object-components.rs");
}

#[test]
fn object_fragment_is_shared_by_single_list_and_mutation_responses() {
    use schema::operations::{add_book, get_book, list_books};

    let mut document = Document::new("Books", "1");
    document
        .route(
            Method::Get,
            "GetBook",
            &Endpoint::<get_book::Op>::new("/book", &[])
                .unwrap()
                .project("book")
                .unwrap(),
            EndpointMetadata::default(),
        )
        .unwrap();
    document
        .route(
            Method::Get,
            "ListBooks",
            &Endpoint::<list_books::Op>::new("/books", &[])
                .unwrap()
                .project("books")
                .unwrap(),
            EndpointMetadata::default(),
        )
        .unwrap();
    document
        .route(
            Method::Post,
            "AddBook",
            &Endpoint::<add_book::Op>::new("/books", &[])
                .unwrap()
                .project("addBook")
                .unwrap(),
            EndpointMetadata::default(),
        )
        .unwrap();

    let document = document.into_json().unwrap();
    let schemas = &document["components"]["schemas"];
    let reference = json!({"$ref": "#/components/schemas/BookFields"});
    assert_eq!(schemas["GetBook.ResponseBody"], reference);
    assert_eq!(schemas["ListBooks.ResponseBody"]["items"], reference);
    assert_eq!(schemas["AddBook.ResponseBody"], reference);
    assert_eq!(schemas["BookFields"]["x-graphql-type"], "Book");
    assert_eq!(schemas["BookFields"]["description"], "A published book.");
    assert_eq!(schemas["BookFields"]["required"], json!(["id", "title"]));
    assert_eq!(
        schemas["BookFields"]["properties"]["title"]["type"],
        "string"
    );
}

#[test]
fn ordinary_selections_and_fragments_with_extra_fields_stay_inline() {
    use gqlift_openapi::OperationSchema;
    use schema::operations::{
        extra_book_field, inline_add_book, inline_get_book, inline_list_books,
    };

    for (contract, root, list) in [
        (&inline_get_book::CONTRACT, "book", false),
        (&inline_list_books::CONTRACT, "books", true),
        (&inline_add_book::CONTRACT, "addBook", false),
        (&extra_book_field::CONTRACT, "book", false),
    ] {
        let data = OperationSchema::new(contract).unwrap().data;
        assert!(data.get("$defs").is_none());
        let mut book = &data["properties"][root];
        if list {
            book = &book["items"];
        }
        assert_eq!(book["type"], "object");
        assert_eq!(book["description"], "A published book.");
        assert_eq!(book["properties"]["id"]["type"], "string");
        assert_eq!(book["properties"]["title"]["type"], "string");
        assert!(book.get("$ref").is_none());
    }
}

#[test]
fn location_rejects_float_fields_and_identifies_unselected_fields() {
    use gqlift_openapi::Response;
    use schema::operations::{add_book, book_rating};

    let endpoint = Endpoint::<book_rating::Op>::new("/books", &[])
        .unwrap()
        .project("book")
        .unwrap()
        .with_responses(vec![Response::json(201).location("/books/{rating}")])
        .unwrap();
    let error = endpoint.validate_http().unwrap_err().to_string();
    assert!(
        error.contains("must be an unconditional, non-null ID, String, Int, Boolean, or enum"),
        "{error}"
    );
    assert!(!error.contains("not selected"), "{error}");
    assert!(
        gqlift::wiring::output::Value::Float(1e21)
            .primitive_text()
            .is_none()
    );

    let endpoint = Endpoint::<add_book::Op>::new("/books", &[])
        .unwrap()
        .project("addBook")
        .unwrap()
        .with_responses(vec![Response::json(201).location("/books/{isbn}")])
        .unwrap();
    let error = endpoint.validate_http().unwrap_err().to_string();
    assert!(
        error.contains("Location field \"isbn\" is not selected by AddBook's projection"),
        "{error}"
    );
}

#[test]
fn response_and_parameter_descriptions_follow_graphql_definitions() {
    use gqlift_openapi::Binding;
    use schema::operations::books_by_author;

    let mut document = Document::new("Books", "1");
    let endpoint = Endpoint::<books_by_author::Op>::new(
        "/authors/{id}/books",
        &[
            Binding::Path {
                variable: "authorId",
                name: "id",
            },
            Binding::Query {
                variable: "count",
                name: "first",
            },
        ],
    )
    .unwrap();
    document
        .route(
            Method::Get,
            "BooksByAuthor",
            &endpoint,
            EndpointMetadata::default(),
        )
        .unwrap();
    let document = document.into_json().unwrap();
    let schemas = &document["components"]["schemas"];
    assert_eq!(
        schemas["BooksByAuthor.ResponseBody"]["properties"]["author"]["description"],
        "The requested author."
    );
    let summary = &schemas["BookSummary"];
    assert_eq!(summary["description"], "Book with its author.");
    assert_eq!(summary["properties"]["author"]["description"], "A writer.");
    let parameters = document["paths"]["/authors/{id}/books"]["get"]["parameters"]
        .as_array()
        .unwrap();
    for (location, name, text) in [
        ("path", "id", "Author identifier."),
        ("query", "first", "Maximum number of books."),
    ] {
        let parameter = parameters
            .iter()
            .find(|p| p["in"] == location && p["name"] == name)
            .unwrap();
        assert_eq!(parameter["description"], text);
    }
}

#[test]
fn explicit_variable_descriptions_win_and_shared_arguments_are_ambiguous() {
    use gqlift_openapi::OperationSchema;
    use schema::operations::{explicit_limit, nested_limit, shared_limit};

    let explicit = OperationSchema::new(&explicit_limit::CONTRACT).unwrap();
    assert_eq!(
        explicit.variables["properties"]["count"]["description"],
        "Requested page size."
    );
    for contract in [&shared_limit::CONTRACT, &nested_limit::CONTRACT] {
        let shared = OperationSchema::new(contract).unwrap();
        assert!(
            shared.variables["properties"]["count"]
                .get("description")
                .is_none()
        );
    }
}
