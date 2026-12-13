# Measure execution performance

For end-to-end HTTP measurements and comparisons with other servers, use the
[zrk HTTP harness](../../bench/http/README.md). It supports local managed People
servers, externally managed targets, and generators on other Rex hosts.

For changes to the response writers, use the [JSON benchmarks](../../bench/json/README.md).
The `response-encoding` target times completed values in reusable buffers.
The `json-escaping` target compares string libraries in a synthetic traversal.

The test and timing probe share a resolver fixture and generated operations.
To measure current future and output sizes and execution costs:

```sh
cargo bench -p gqlift-codegen-tests --bench tuple-probe --offline
```

To check sizes and encoded output without collecting timing samples, add `-- --test`.
The Criterion benchmark compares resolvers that return immediately with resolvers
that suspend once. Timed runs include future construction, execution, and response
destruction. Encoding cases reuse a buffer allocated before timing. Criterion
manages warmup and sampling and saves results and HTML reports in `target/criterion/`.
To compare revisions, save a baseline with `-- --save-baseline before`, then run
the changed revision with `-- --baseline before`.
These scalar workloads do not measure HTTP throughput or application latency.
Record the compiler, target, profile, and cache state alongside measurements.

