//! Loader failures, invalidation, and consumer lifetimes.

use super::*;

#[test]
fn optional_record_only_suppresses_missing_loader_records() {
    use loading::{LoadError, LoadResult};

    type Lookup = LoadResult<u8, ResolverError>;
    assert_eq!(Lookup::Ok(5).optional_record().unwrap(), Some(5));
    assert_eq!(
        Lookup::Err(LoadError::MissingRecord)
            .optional_record()
            .unwrap(),
        None
    );
    for (failure, code) in [
        (LoadError::Cancelled, "driver_cancelled"),
        (LoadError::Misuse("No driver"), "loader_misuse"),
        (
            LoadError::Backend(ResolverError::from_code("missing_record").into()),
            "missing_record",
        ),
    ] {
        let error = Lookup::Err(failure).optional_record().unwrap_err();
        assert_eq!(error.code(), Some(code));
    }
}

#[test]
fn missing_loader_records_have_readable_messages_and_stable_codes() {
    use futures_util::FutureExt;
    struct Missing;
    impl loading::Source for Missing {
        type Error = ResolverError;
        type Context = ();
        type Key = u8;
        type Value = ();
        fn fetch(
            &self,
            (): &(),
            _: &[u8],
        ) -> impl Future<Output = loading::SourceRows<u8, (), Self::Error>> {
            std::future::ready(Ok(Vec::new()))
        }
    }
    let loader = loading::Loader::new(Missing);
    let result = loading::drive(loader.load(1), &loader, &())
        .now_or_never()
        .expect("ready source must complete");
    let Err(error) = result else {
        panic!("missing key should fail")
    };
    let error = ResolverError::from(error);
    assert_eq!(error.code(), Some("missing_record"));
    assert_eq!(error.message(), "The requested record was not found.");
}

#[test]
fn loader_error_conversion_preserves_backend_metadata_and_lifecycle_codes() {
    use gqlift_loader::LoadError;
    let original = ResolverError::builder()
        .message("The directory is unavailable.")
        .code("directory_unavailable")
        .extension("retryable", true)
        .source(std::io::Error::other("private backend cause"))
        .build();
    let converted = ResolverError::from(LoadError::Backend(std::sync::Arc::new(original.clone())));
    assert!(std::ptr::eq(original.extensions(), converted.extensions()));
    assert!(std::ptr::eq(
        std::error::Error::source(&original).unwrap(),
        std::error::Error::source(&converted).unwrap(),
    ));
    for (failure, code, message) in [
        (
            LoadError::<ResolverError>::MissingRecord,
            "missing_record",
            "The requested record was not found.",
        ),
        (
            LoadError::Cancelled,
            "driver_cancelled",
            "The request was cancelled.",
        ),
        (
            LoadError::Misuse("No active driver."),
            "loader_misuse",
            "Internal server error.",
        ),
    ] {
        let mapped = ResolverError::from(failure.clone());
        assert_eq!(mapped.code(), Some(code));
        assert_eq!(mapped.message(), message);
        // ! sources receive the same lifecycle mapping.
        let infallible: LoadError<!> = match failure {
            LoadError::<ResolverError>::MissingRecord => LoadError::MissingRecord,
            LoadError::Cancelled => LoadError::Cancelled,
            LoadError::Misuse(message) => LoadError::Misuse(message),
            _ => unreachable!("only known lifecycle errors are tested"),
        };
        let mapped = ResolverError::from(infallible);
        assert_eq!(mapped.code(), Some(code));
        assert_eq!(mapped.message(), message);
    }
}

#[test]
fn loader_error_conversion_supports_custom_backends_and_question_mark() {
    use std::sync::Arc;

    use futures_util::FutureExt;

    #[derive(Debug, snafu::Snafu)]
    #[snafu(display("private backend cause"))]
    struct BackendFailure;

    impl IntoResolverError for BackendFailure {
        fn into_resolver_error(self: Arc<Self>) -> ResolverError {
            ResolverError::builder()
                .message("Database unavailable")
                .code("database_unavailable")
                .extension("retryable", true)
                .source(self)
                .build()
        }
    }

    struct Database;
    impl loading::Source for Database {
        type Context = ();
        type Key = u8;
        type Value = ();
        type Error = BackendFailure;

        fn fetch(
            &self,
            (): &(),
            _: &[u8],
        ) -> impl Future<Output = loading::SourceRows<u8, (), Self::Error>> {
            std::future::ready(Err(BackendFailure))
        }
    }

    async fn resolve(loader: &loading::Loader<Database>) -> Result<loading::Loaded<()>> {
        let value = loader.load(1).await?;
        Ok(value)
    }

    let loader = loading::Loader::new(Database);
    let (first, second) = loading::drive(
        async {
            (
                resolve(&loader).await.unwrap_err(),
                resolve(&loader).await.unwrap_err(),
            )
        },
        &loader,
        &(),
    )
    .now_or_never()
    .expect("ready source must complete");
    for error in [&first, &second] {
        assert_eq!(error.message(), "Database unavailable");
        assert_eq!(error.code(), Some("database_unavailable"));
        assert_eq!(
            error.extensions().get("retryable"),
            Some(&ExtensionValue::Boolean(true))
        );
    }
    let cause = |error: &ResolverError| {
        std::error::Error::source(error)
            .unwrap()
            .downcast_ref::<Arc<BackendFailure>>()
            .unwrap()
            .clone()
    };
    assert!(Arc::ptr_eq(&cause(&first), &cause(&second)));
    assert_eq!(cause(&first).to_string(), "private backend cause");
}

#[test]
fn loader_error_conversion_supports_borrowed_opaque_backends() {
    use std::sync::Arc;

    // Intentionally no Clone, Display, Debug, or Error implementations.
    struct BackendFailure<'a>(&'a str);
    impl IntoResolverError for BackendFailure<'_> {
        fn into_resolver_error(self: Arc<Self>) -> ResolverError {
            ResolverError::new(self.0.to_owned(), "application_failure")
        }
    }

    let message = String::from("Public explanation");
    let failure = loading::LoadError::Backend(Arc::new(BackendFailure(&message)));
    let mapped = ResolverError::from(failure.clone());
    assert_eq!(mapped.message(), message);
    assert_eq!(mapped.code(), Some("application_failure"));

    let contextual = ResolverError::from_load_error(failure, |cause| {
        ResolverError::new(
            format!("Could not load user: {}", cause.0),
            "user_unavailable",
        )
    });
    assert_eq!(
        contextual.message(),
        "Could not load user: Public explanation"
    );
    assert_eq!(contextual.code(), Some("user_unavailable"));
}

#[test]
fn loader_misuse_details_stay_in_the_source_chain() {
    let error = ResolverError::from(loading::LoadError::<ResolverError>::Misuse(
        "private driver detail",
    ));
    assert_eq!(
        std::error::Error::source(&error).unwrap().to_string(),
        "private driver detail"
    );
    let mut bytes = Vec::new();
    error.encode_into(&mut bytes);
    assert!(
        !String::from_utf8(bytes)
            .unwrap()
            .contains("private driver detail")
    );
}

#[test]
fn loader_error_conversion_helper_keeps_standard_lifecycle_mapping() {
    for (failure, code, message) in [
        (
            loading::LoadError::<()>::MissingRecord,
            "missing_record",
            "The requested record was not found.",
        ),
        (
            loading::LoadError::Cancelled,
            "driver_cancelled",
            "The request was cancelled.",
        ),
        (
            loading::LoadError::Misuse("No active driver."),
            "loader_misuse",
            "Internal server error.",
        ),
    ] {
        let error = ResolverError::from_load_error(failure, |_| {
            panic!("lifecycle failures must not invoke the backend mapping")
        });
        assert_eq!(error.code(), Some(code));
        assert_eq!(error.message(), message);
    }
}

#[test]
fn invalidation_preserves_pending_consumers_and_releases_unobserved_generations() {
    use std::{
        future::poll_fn,
        sync::{
            Arc, Mutex, Weak,
            atomic::{AtomicUsize, Ordering},
        },
        task::Poll,
    };

    use futures_util::FutureExt;
    struct Changing {
        calls: AtomicUsize,
        values: Mutex<Vec<Weak<usize>>>,
    }
    impl loading::Source for Changing {
        type Error = ResolverError;
        type Context = ();
        type Key = u8;
        type Value = Arc<usize>;
        fn fetch(
            &self,
            (): &(),
            keys: &[u8],
        ) -> impl Future<Output = loading::SourceRows<u8, Arc<usize>, Self::Error>> {
            assert_eq!(keys, &[1]);
            let value = Arc::new(self.calls.fetch_add(1, Ordering::Relaxed));
            self.values.lock().unwrap().push(Arc::downgrade(&value));
            std::future::ready(Ok(vec![(1, Ok(value))]))
        }
    }
    for after_completion in [false, true] {
        for abandon_all in [false, true] {
            let loader = loading::Loader::new(Changing {
                calls: AtomicUsize::new(0),
                values: Mutex::new(Vec::new()),
            });
            loading::drive(
                async {
                    assert!(!loader.invalidate(&1));
                    let mut first = Box::pin(loader.load(1));
                    let mut sibling = Box::pin(loader.load(1));
                    poll_fn(|cx| {
                        assert!(first.as_mut().poll(cx).is_pending());
                        assert!(sibling.as_mut().poll(cx).is_pending());
                        Poll::Ready(())
                    })
                    .await;
                    if after_completion {
                        poll_fn(|_| {
                            if loader.source.calls.load(Ordering::Relaxed) > 0 {
                                Poll::Ready(())
                            } else {
                                Poll::Pending
                            }
                        })
                        .await;
                    }
                    assert!(loader.invalidate(&1));
                    if abandon_all {
                        drop(first);
                        drop(sibling);
                        assert!(!loader.has_pending());
                    } else {
                        let first = first.await.unwrap();
                        assert_eq!(**first, 0);
                        drop(first);
                        assert!(loader.source.values.lock().unwrap()[0].upgrade().is_some());
                        let sibling = sibling.await.unwrap();
                        assert_eq!(**sibling, 0);
                        drop(sibling);
                    }
                    // Dropping both readers before dispatch removes the invalidated
                    // generation without fetching it. Otherwise its value must be gone.
                    let prior_fetches = usize::from(after_completion || !abandon_all);
                    assert_eq!(loader.source.calls.load(Ordering::Relaxed), prior_fetches);
                    if prior_fetches != 0 {
                        assert!(loader.source.values.lock().unwrap()[0].upgrade().is_none());
                    }
                    let fresh = loader.load(1).await.unwrap();
                    assert_eq!(**fresh, prior_fetches);
                    assert!(loader.invalidate(&1));
                    drop(fresh);
                    assert!(
                        loader.source.values.lock().unwrap()[prior_fetches]
                            .upgrade()
                            .is_none()
                    );
                },
                &loader,
                &(),
            )
            .now_or_never()
            .unwrap();
        }
    }
}
