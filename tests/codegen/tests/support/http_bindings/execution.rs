//! Endpoint execution, projection, and serialization errors.

use super::*;

#[test]
fn typed_endpoint_owns_projection_for_execution_and_documentation() {
    use schema::operations::transport as op;
    let endpoint = endpoint().project("chosen").unwrap();
    let body = json!({"strength":7});
    let path = [("person", "007")];
    let request = endpoint.bind(&path, &[], Some(&body)).unwrap();
    let inputs = request.decode().unwrap();
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let mut storage = op::Storage::default();
    let response = block_on(endpoint.execute(&Api, context, &inputs, &mut storage));
    let mut output = Vec::new();
    endpoint.encode(&response, &mut output).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&output).unwrap(),
        json!(["007"])
    );
    let mut document = Document::new("Typed", "1");
    document
        .route(
            Method::Post,
            "Typed",
            &endpoint,
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    assert_eq!(
        document.into_json().unwrap()["components"]["schemas"]["Typed.ResponseBody"]["type"],
        "array"
    );
}

#[test]
fn endpoint_runner_owns_generic_execution_and_projection() {
    use gqlift::{CachePolicy, contract::Execute};
    use gqlift_openapi::EndpointOutput;
    // Generic application code no longer handles operation-specific GAT lifetimes.
    async fn run<O: Execute<Api, Request = AtomicUsize, Loaders = ()>>(
        endpoint: &Endpoint<O>,
        context: &ResolverContext<AtomicUsize>,
        body: &Value,
    ) -> EndpointOutput {
        endpoint.run(&Api, context).body(body).call().await.unwrap()
    }
    let response = {
        let endpoint = Endpoint::<schema::operations::endpoint_lists::Op>::new("/ids", &[])
            .unwrap()
            .project("ids")
            .unwrap();
        let context = ResolverContext::new(AtomicUsize::new(0), ());
        let body = json!({"ids": ["007", "2"]});
        block_on(run(&endpoint, &context, &body))
    };
    assert_eq!(response.body, br#"["007","2"]"#);
    assert_eq!(
        response.vary.iter().collect::<Vec<_>>(),
        ["accept-language"]
    );
    assert_eq!(
        response.cache_policy,
        CachePolicy::public(std::time::Duration::from_secs(30))
    );

    let endpoint = endpoint();
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let path = [("person", "007")];
    let query = [("tag", "1"), ("tag", "2"), ("details", "false")];
    let mut output = b"prefix:".to_vec();
    let cache = block_on(
        endpoint
            .run_into(&Api, &context, &mut output)
            .path(&path)
            .query(&query)
            .body(&json!({"strength": 7}))
            .call(),
    )
    .unwrap();
    assert_eq!(cache.vary.iter().collect::<Vec<_>>(), ["accept-language"]);
    assert_eq!(
        cache.cache_policy,
        CachePolicy::public(std::time::Duration::from_secs(30))
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&output[7..]).unwrap(),
        json!({"chosen":["007"],"people":[{"id":"1"}],"ids":["1","2"]})
    );
}

#[test]
fn endpoint_runner_rejects_inputs_and_keeps_owned_execution_errors() {
    use gqlift_openapi::ExecutionError;
    use schema::operations::{endpoint_lists, failed, null, update};
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let endpoint = Endpoint::<endpoint_lists::Op>::new("/ids", &[]).unwrap();
    let mut output = b"prefix:".to_vec();
    for body in [json!({"ids": 1}), json!({"ids": ["1"], "unknown": 2})] {
        let error = block_on(
            endpoint
                .run_into(&Api, context, &mut output)
                .body(&body)
                .call(),
        )
        .unwrap_err();
        std::assert_matches!(error, ExecutionError::Input { .. });
        assert_eq!(state.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert_eq!(output, b"prefix:");
    }
    // A nullable projected result is success; an unrelated field error rejects output.
    let endpoint = Endpoint::<null::Op>::new("/null", &[])
        .unwrap()
        .project("missing")
        .unwrap();
    assert_eq!(
        block_on(endpoint.run(&Api, context).call()).unwrap().body,
        b"null"
    );
    let error = {
        let endpoint = Endpoint::<failed::Op>::new("/failed", &[])
            .unwrap()
            .project("count")
            .unwrap();
        block_on(endpoint.run_into(&Api, context, &mut output).call()).unwrap_err()
    };
    let ExecutionError::Fields { errors } = error else {
        panic!("{error:?}")
    };
    assert_eq!(errors[0].error.code(), Some("test_failure"));
    assert!(std::error::Error::source(&errors[0].error).is_some());
    assert_eq!(
        serde_json::to_value(&errors[0].path).unwrap(),
        json!(["fail"])
    );
    assert_eq!(output, b"prefix:");

    // Projecting one mutation root does not suppress later side effects.
    let endpoint = Endpoint::<update::Op>::new("/update", &[])
        .unwrap()
        .project("result")
        .unwrap();
    let response = block_on(endpoint.run(&Api, context).call()).unwrap();
    assert_eq!(state.load(std::sync::atomic::Ordering::Relaxed), 2);
    assert_eq!(response.cache_policy, gqlift::CachePolicy::NoStore);
}

#[test]
fn endpoint_runner_applies_operation_budgets_before_projecting() {
    use gqlift::{
        contract::ExecutionError,
        execution::{ExecutionBudget, ExecutionLimits},
    };
    use schema::operations::update;
    let state = AtomicUsize::new(0);
    let context = ResolverContext::borrowed(&state, &());
    let endpoint = Endpoint::<update::Op>::new("/update", &[])
        .unwrap()
        .project("result")
        .unwrap();
    let budget = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(0).build());
    let error = block_on(endpoint.run(&Api, context.with_budget(&budget)).call()).unwrap_err();
    let ExecutionError::Fields { errors } = error else {
        panic!("{error:?}")
    };
    assert_eq!(errors[0].error.code(), Some("execution_limit"));
    assert_eq!(state.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[test]
fn endpoint_encoding_retains_request_rejections() {
    use gqlift_openapi::ExecutionError;
    let error = {
        let response: gqlift::Response<schema::operations::failed::Data<'_>> =
            gqlift::wiring::introspection_disabled();
        response
            .encode_endpoint_into(
                gqlift::contract::EndpointEncoding::builder(&mut Vec::new()).build(),
            )
            .unwrap_err()
    };
    let ExecutionError::Request { source } = error else {
        panic!("{error:?}")
    };
    assert_eq!(source.code(), Some("introspection_disabled"));
}

mod broken_encoding {
    use gqlift::{
        contract::{Execute, OperationType, ResponseFields},
        execution::{Completed, CompletionStatus},
    };

    use super::{Api, AtomicUsize, InputError, schema};

    pub(super) struct Broken;
    pub(super) struct Data;
    impl OperationType for Broken {
        const CONTRACT: &'static gqlift::contract::Operation = &schema::operations::null::CONTRACT;
        type Inputs<'a> = ();
        fn decode(_: &(impl gqlift::contract::EndpointInput + ?Sized)) -> Result<(), InputError> {
            Ok(())
        }
    }
    impl Completed<'_> for Data {
        fn encode_data(
            &self,
            output: &mut gqlift::wiring::output::Buffer<'_>,
        ) -> Result<(), gqlift::wiring::output::Aborted> {
            output.extend_from_slice(b"{partial")?;
            Err(output.fail(serde_json::Error::io(std::io::Error::other(
                "serialization failed",
            ))))
        }
        fn take_errors(
            &mut self,
            _: &mut Vec<gqlift::FieldError>,
            _on_error: gqlift::execution::ErrorBehavior,
        ) -> CompletionStatus {
            CompletionStatus::Complete
        }
    }
    impl ResponseFields for Data {
        type Op = Broken;
        const CONTRACT: &'static gqlift::contract::Operation = Broken::CONTRACT;
        fn encode_field(
            &self,
            _: &str,
            output: &mut gqlift::wiring::output::Buffer<'_>,
        ) -> Option<Result<(), gqlift::wiring::output::Aborted>> {
            Some(self.encode_data(output))
        }
    }
    impl Execute<Api> for Broken {
        type Request = AtomicUsize;
        type Loaders = ();
        type Storage = ();
        type Data<'a> = Data;
        fn execute<'a>(
            _: &'a Api,
            _: gqlift::BorrowedResolverContext<'a, AtomicUsize, ()>,
            (): &'a (),
            (): &'a mut (),
        ) -> impl Future<Output = gqlift::Response<'a, Data>> + Send + 'a
        where
            Api: 'a,
            Self::Request: 'a,
            Self::Loaders: 'a,
            Self::Storage: 'a,
        {
            std::future::ready(gqlift::wiring::completed(
                Data,
                Vec::new(),
                CompletionStatus::Complete,
            ))
        }
        fn run_into<'a>(
            _: &'a Api,
            _: gqlift::BorrowedResolverContext<'a, AtomicUsize, ()>,
            _: &'a (impl gqlift::contract::EndpointInput + ?Sized),
            encoding: gqlift::contract::EndpointEncoding<'a>,
        ) -> impl Future<
            Output = Result<gqlift::contract::EncodedEndpoint, gqlift_openapi::ExecutionError>,
        > + Send
        + 'a
        where
            Api: 'a,
            Self::Request: 'a,
            Self::Loaders: 'a,
        {
            std::future::ready(
                gqlift::wiring::completed(Data, Vec::new(), CompletionStatus::Complete)
                    .encode_endpoint_into(encoding),
            )
        }
    }
}

#[test]
fn endpoint_runner_discards_partial_serialization() {
    for projected in [false, true] {
        let endpoint = Endpoint::<broken_encoding::Broken>::new("/broken", &[]).unwrap();
        let endpoint = if projected {
            endpoint.project("missing").unwrap()
        } else {
            endpoint
        };
        let context = ResolverContext::new(AtomicUsize::new(0), ());
        let mut output = b"prefix:".to_vec();
        let error = block_on(endpoint.run_into(&Api, &context, &mut output).call()).unwrap_err();
        std::assert_matches!(error, gqlift_openapi::ExecutionError::Encoding { .. });
        assert_eq!(output, b"prefix:");
    }
}
