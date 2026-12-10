# Custom scalar binding allocations

Count allocations and codec parses during scalar binding. Run the opt-in
probe from the repository root:

```sh
cargo bench -p gqlift-codegen-tests --bench scalar-binding --profile dev
```

The probe uses `stats_alloc` and a thread-local codec parse counter. It warms each
case, then reports per-binding averages over 100 repetitions. Variables are a
pre-parsed JSON object with two arrays and a nested object. Plan construction,
transport parsing, resolver execution, and response encoding are outside the
measurement. Binding results are passed through `black_box` and dropped inside
the measured region. The shared-variable case references the same object in two
aliased fields. The probe checks allocations, not elapsed time.

Historical results and investigation notes are kept in the sibling
[development archive](../../../gqlift-development-notes/bench/scalar-inputs/README.md).
Run its reproduction commands from the Gqlift checkout and use the
recorded source revisions when required.
