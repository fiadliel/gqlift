# Input-object conversion cost

Compare input-object binding in a chosen revision and the working tree.
Use a Jujutsu revset that selects exactly one baseline revision. Both revisions
must support the generated API used by `probe.rs.in`. Both snapshots use the
same schema, operations, native values, and JSON variables.

Run from the repository root with cached dependencies. Preparation, each Cargo
build, and measurement are separate commands:

```sh
python3 bench/input-objects/run.py prepare --directory target/input-objects/my-run --baseline 09beff9f
python3 bench/input-objects/run.py build --directory target/input-objects/my-run --variant baseline
python3 bench/input-objects/run.py build --directory target/input-objects/my-run --variant current
python3 bench/input-objects/run.py measure --directory target/input-objects/my-run --rounds 11 --iterations 20000
```

The standalone package, release profile, disabled default features, compiler
limits, toolchain, environment flags, and `target/` Cargo cache stay fixed.
Baseline and working-tree library sources are frozen before compilation; only
the snapshot workspace member list is restricted to the necessary libraries.
Source hashes, fixture hashes, binary hashes, build commands, and environment
details are recorded. Each executable is copied out of the shared Cargo target
directory before the next variant is built. Artifacts are never cleaned.
Only one command in this experiment may run at a time.

The five successful-input workloads are:

- `numeric_32`: one object with 32 required integer fields.
- `mixed_flat`: integers, a Boolean, a float, borrowed text, a four-item string
  list, and an omitted field receiving its schema default.
- `nested_list_32`: a mixed head object, 32 mixed child objects, and an explicitly
  null optional object.
- `shared_branch`: the same nested object supplied to two aliased fields through
  one variable. Both responses are checked. Typed decode measures one object.
- `recursive_16`: 16 mixed objects joined by nullable, boxed recursive fields.

For each workload the probe measures three phases independently:

- **Typed decode:** convert already-coerced input values into resolver input
  structs, then drop the result. Input cloning happens before measurement.
- **Native bind:** consume native input objects, apply shared variable and
  argument coercion/defaults, create typed argument buffers, then drop them.
  Native-object cloning happens before measurement.
- **JSON bind:** bind from a pre-parsed `serde_json::Value` variable object,
  including shared coercion and typed arguments. JSON parsing is excluded.

Complete bindings are checked by executing each registered operation and
verifying its response outside measurement. All results and consumed inputs are
passed through `black_box`. Each phase is warmed first. Across 11 paired samples,
baseline/current process order alternates, and phase order rotates. Flat cases
use 20,000 iterations per sample; nested cases use 2,000.

Timing uses the normal allocator. A separate executable with `stats_alloc`
counts allocations over the same loops; its timings are discarded. Allocation
counts exclude prepared source batches and include allocations during conversion
and binding. Drops are included in timing. Allocated bytes include positive
reallocation growth; reallocation counts and growth are also recorded separately.

Historical results and investigation notes are kept in the sibling
[development archive](../../../gqlift-development-notes/bench/input-objects/README.md).
Run its reproduction commands from the Gqlift checkout and use the
recorded source revisions when required.
