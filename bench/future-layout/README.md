# Generated future sizes and execution costs

Measure generated future sizes and the cost of executing wide operations.
Run the Criterion benchmark from the repository root:

```sh
cargo bench -p gqlift-codegen-tests --bench tuple-probe
```

The benchmark reports future and response sizes and checks encoded output.
Each resolver either returns immediately or suspends once. The benchmark selects
1, 50, or 100 fields and measures two tasks:

- Execute an operation and drop its response.
- Execute an operation, encode its response, and drop the response.

Both cases reuse operation storage. The encoding case also reuses an output
buffer allocated before timing. The benchmark excludes setup, size reporting,
and output checks from timed runs. Timed execution includes
`futures::executor::block_on`.

To check all cases and report sizes without collecting timing samples, add
`-- --test`:

```sh
cargo bench -p gqlift-codegen-tests --bench tuple-probe -- --test
```

Criterion chooses iteration counts automatically. To adjust sampling, use
`--sample-size`, `--measurement-time`, or `--warm-up-time` after `--`.
To compare revisions, save a baseline with `-- --save-baseline before`, then run
the changed revision with `-- --baseline before`. Criterion saves raw results and
HTML reports in `target/criterion/`. Keep the compiler, profile, target, flags,
and cache settings the same for both runs.

The benchmark reuses the integration-test package's generated operations and
resolver fixture. Regression tests check size limits in
[`future_sizes.rs`](../../tests/codegen/tests/future_sizes.rs).

Historical results and investigation notes are kept in the sibling
[development archive](../../../gqlift-development-notes/bench/future-layout/README.md).
Run its reproduction commands from the Gqlift checkout and use the
recorded source revisions when required.
