//! Feature selection belongs to gqlift, even when these macros expand downstream.
//! Disabled expansions preserve the original expression and future type.

#[cfg(not(all(feature = "telemetry-resolvers", feature = "opentelemetry")))]
#[doc(hidden)]
#[macro_export]
macro_rules! __gqlift_otel_resolver {
    ($owner:expr, $field:expr, $coordinate:expr, $invoke:expr) => {
        $invoke
    };
}

#[cfg(all(feature = "telemetry-resolvers", feature = "opentelemetry"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __gqlift_otel_resolver {
    ($owner:expr, $field:expr, $coordinate:expr, $invoke:expr) => {
        $crate::telemetry::opentelemetry::resolver($owner, $field, $coordinate, move || $invoke)
    };
}

#[cfg(not(all(feature = "telemetry-operations", feature = "opentelemetry")))]
#[doc(hidden)]
#[macro_export]
macro_rules! __gqlift_otel_operation {
    ($kind:expr, $name:expr, $body:block) => {
        $body
    };
}

#[cfg(all(feature = "telemetry-operations", feature = "opentelemetry"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __gqlift_otel_operation {
    ($kind:expr, $name:expr, $body:block) => {
        // The generated body must return the enclosing run signature's result;
        // `return` and `?` target this async block when instrumentation is enabled.
        $crate::telemetry::opentelemetry::operation($kind, $name, async $body).await
    };
}

#[cfg(not(all(feature = "telemetry-phases", feature = "opentelemetry")))]
#[doc(hidden)]
#[macro_export]
macro_rules! __gqlift_otel_phase {
    ($phase:expr, $body:expr) => {
        $body
    };
}

#[cfg(all(feature = "telemetry-phases", feature = "opentelemetry"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __gqlift_otel_phase {
    ($phase:expr, $body:expr) => {
        $crate::telemetry::opentelemetry::phase($phase, || $body)
    };
}

#[cfg(not(all(feature = "telemetry-resolvers", feature = "fastrace")))]
#[doc(hidden)]
#[macro_export]
macro_rules! __gqlift_fastrace_resolver {
    ($owner:expr, $field:expr, $coordinate:expr, $invoke:expr) => {
        $invoke
    };
}

#[cfg(all(feature = "telemetry-resolvers", feature = "fastrace"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __gqlift_fastrace_resolver {
    ($owner:expr, $field:expr, $coordinate:expr, $invoke:expr) => {
        $crate::telemetry::fastrace::resolver($owner, $field, $coordinate, move || $invoke)
    };
}

#[cfg(not(all(feature = "telemetry-operations", feature = "fastrace")))]
#[doc(hidden)]
#[macro_export]
macro_rules! __gqlift_fastrace_operation {
    ($kind:expr, $name:expr, $body:block) => {
        $body
    };
}

#[cfg(all(feature = "telemetry-operations", feature = "fastrace"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __gqlift_fastrace_operation {
    ($kind:expr, $name:expr, $body:block) => {
        // The generated body must return the enclosing run signature's result;
        // `return` and `?` target this async block when instrumentation is enabled.
        $crate::telemetry::fastrace::operation($kind, $name, async $body).await
    };
}

#[cfg(not(all(feature = "telemetry-phases", feature = "fastrace")))]
#[doc(hidden)]
#[macro_export]
macro_rules! __gqlift_fastrace_phase {
    ($phase:expr, $body:expr) => {
        $body
    };
}

#[cfg(all(feature = "telemetry-phases", feature = "fastrace"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __gqlift_fastrace_phase {
    ($phase:expr, $body:expr) => {
        $crate::telemetry::fastrace::phase($phase, || $body)
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __gqlift_resolver {
    ($owner:expr, $field:expr, $coordinate:expr, $invoke:expr) => {
        // Metadata is evaluated once per enabled backend. Keep owner, field,
        // and coordinate expressions cheap, Copy, and free of side effects.
        // Each backend adds a future wrapper; the resolver body still runs once.
        $crate::__gqlift_otel_resolver!(
            $owner,
            $field,
            $coordinate,
            $crate::__gqlift_fastrace_resolver!($owner, $field, $coordinate, $invoke)
        )
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __gqlift_operation {
    ($kind:expr, $name:expr, $body:block) => {
        // Each backend adds a future wrapper and evaluates kind and name again.
        // Keep these metadata expressions cheap, Copy, and free of side effects.
        // The operation body still runs once.
        $crate::__gqlift_otel_operation!($kind, $name, {
            $crate::__gqlift_fastrace_operation!($kind, $name, $body)
        })
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __gqlift_phase {
    ($phase:expr, $body:expr) => {
        $crate::__gqlift_otel_phase!($phase, $crate::__gqlift_fastrace_phase!($phase, $body))
    };
}
