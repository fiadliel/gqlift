# Development guide

Pick the part of Gqlift you're changing, then use the smallest check that can
tell you whether it works. Run commands from the repository root.

## Find your task

| You want to… | Read |
| --- | --- |
| Write or edit documentation | [Documentation conventions](documentation.md) and [documentation checks](test-documentation.md). |
| Change generated code | [Follow a field through the generator](generator.md). |
| Choose or run a test suite | [Test a code change](testing.md). |
| Understand execution internals | [Engine architecture](architecture.md). |
| Change loader behavior | [Loader architecture](loader.md). |
| Measure runtime costs | [Performance probes](performance.md) and [benchmark catalog](../../bench/README.md). |

## Build feedback

1. Choose a package and feature set that covers your change.
2. Finish a coherent edit before validating it.
3. Use `cargo check` for type feedback or `cargo test --no-run` to compile tests.
4. Run affected behavior with a test-name filter. Broaden the scope when you
   need integration coverage.

Keep the toolchain, profile, target, `RUSTFLAGS`, and cache directory stable.
Don't routinely clean artifacts. If Cargo unexpectedly rebuilds dependencies,
inspect its fingerprint diagnostics before rebuilding again.

The workspace's dev profile keeps file and line information for backtraces.
Use `full-debug` when you need local variables in a debugger; switching
profiles creates separate artifacts. Applications need profiles in their own
workspace manifest. See [Speed up development builds](../how-to/speed-up-builds.md).

For compile measurements, use the [compile harness](../../bench/compile/README.md).

## Documentation structure

Keep maintained instructions and architecture here. Put user-facing content in
the four [documentation sections](../README.md). Example READMEs describe their
own source and commands; public API contracts belong in rustdoc and reference.

The sibling `gqlift-development-notes` checkout holds dated investigations and
tentative designs. Promote accepted decisions into current docs and tests.
The project doesn't require that archive to build or run.

## Documentation and implementation conventions

Use bon builders and SNAFU context selectors. Keep underlying errors in the
cause chain instead of interpolating them into outer messages. Document public
API error and panic contracts where they apply.

Follow the [writing guide](documentation.md) across guides, READMEs, and rustdoc.
