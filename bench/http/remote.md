# Run load tests on separate machines

Use this procedure when the server and generator need separate CPU and
network budgets. Run repository commands from its root on the selected host.

## Separate machines with Rex and Tailscale

The HTTP target and generator location are independent. The runner can execute
on any generator machine with Python, zrk, and a checkout containing this harness.
Use the target machine's reachable Tailscale address as `--url`. `localhost`
always means the **generator** machine.

Start the target server on its own machine, binding to its Tailscale address:

```sh
cargo build -p gqlift-bench-http --features server --release --bin server
GQLIFT_ADDR=100.x.y.z:3000 target/release/server
```

Configure a Rex host and create/select a session on the generator machine. Then:

```sh
python3 bench/http/run.py remote \
  --host loadbox --session session:GENERATOR_SESSION \
  --directory /srv/gqlift -- \
  --url http://server-name.your-tailnet.ts.net:3000/graphql \
  --label gqlift-remote --workload bench/http/workloads/dynamic.json \
  --server-metadata 'target revision abc123; 4 workers; Tailscale direct' \
  --output target/http-bench/remote-dynamic
```

The launcher verifies that Rex resolves to another machine, then opens a
background tab in the explicit remote session and prints its IDs. It changes
directory explicitly and runs the same harness there. It does not deploy source,
copy files, install tools, configure Tailscale, or create sessions. Paths and
tools must exist on that machine. Add `--dry-run` before `--` to inspect the
command without contacting Rex.

Artifacts remain on the generator. Inspect the pane with:

```sh
rex -S loadbox capture -s session:GENERATOR_SESSION -b block:RETURNED_BLOCK --trim
rex -S loadbox block call -s session:GENERATOR_SESSION -b block:RETURNED_BLOCK process
```

Run `report` on that machine to read its artifacts, or copy the batch directories
back using your preferred file-transfer tool. To interrupt a remote run, send
Ctrl-C to its pane; disconnecting the local launcher does not stop the remote
job. Rex carries control traffic only; the HTTP workload travels directly from
generator to target. Tailscale encryption and direct/relay routing affect the
measurement, so record the path and keep it consistent. Compare against local
runs separately, and monitor generator/server CPU to identify the limiting host.

## Harness checks

```sh
python3 -m unittest discover -s bench/http -p 'test_*.py'
```

Historical results and investigation notes are kept in the sibling
[development archive](../../../gqlift-development-notes/bench/http/README.md).
Run its reproduction commands from the Gqlift checkout and use the
recorded source revisions when required.
