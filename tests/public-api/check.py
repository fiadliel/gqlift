"""Compare the exported Rust APIs of the library crates with reviewed snapshots."""

import argparse
import difflib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[2]
SNAPSHOTS = ROOT / "tests/public-api/snapshots"
TARGET = ROOT / "target/public-api"


def snapshot_source(source, directory):
    """Keep anonymous imports identifiable without inlining duplicate trait bodies."""
    doc = json.loads(source.read_bytes())
    index = doc["index"]
    root = index[str(doc["root"])]["inner"]["module"]["items"]
    exports = {
        item["id"]: item["name"]
        for key in root
        if (item := index[str(key)]["inner"].get("use"))
        and item["id"] is not None and item["name"] != "_"
    }
    changed = False
    for item in index.values():
        use = item["inner"].get("use")
        if use and use["name"] == "_" and use["id"] in exports:
            # The root export already captures the definition. An unresolved
            # ID makes cargo-public-api print just the re-export at this path.
            use["name"] = exports[use["id"]] + " as _"
            use["id"] = None
            changed = True
    if not changed:
        return source
    output = Path(directory) / source.name
    output.write_text(json.dumps(doc))
    return output


def public_apis():
    packages = sorted(path.parent.name for path in (ROOT / "crates").glob("*/Cargo.toml"))
    if not packages:
        sys.exit("No library manifests found under crates/.")
    # Build all libraries together so Cargo can share dependencies and feature resolution.
    subprocess.run(
        [
            "cargo", "+nightly", "doc", "--locked", "--lib", "--no-deps",
            "--all-features", "--target-dir", TARGET,
            *[arg for package in packages for arg in ("-p", package)],
        ],
        cwd=ROOT,
        env={**os.environ, "RUSTDOCFLAGS": "-Z unstable-options --output-format json"},
        check=True,
    )
    snapshots = {}
    for package in packages:
        source = TARGET / "doc" / (package.replace("-", "_") + ".json")
        # Exclude blanket and auto-trait impls, keeping explicit and derived impls.
        with tempfile.TemporaryDirectory() as directory:
            snapshot = snapshot_source(source, directory)
            api = subprocess.check_output(
                ["cargo-public-api", "--color=never", "-ss", "--rustdoc-json", snapshot],
                text=True,
            )
        if not api.strip():
            sys.exit(f"No API generated for {package}.")
        snapshots[SNAPSHOTS / f"{package}.txt"] = api
    return snapshots


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--update", action="store_true", help="write the new snapshots")
    args = parser.parse_args()
    current = public_apis()
    changed = False
    for path in sorted(current.keys() | set(SNAPSHOTS.glob("*.txt"))):
        before = path.read_text() if path.exists() else None
        after = current.get(path)
        if before == after:
            continue
        changed = True
        name = str(path.relative_to(ROOT))
        if args.update:
            if after is None:
                path.unlink()
            else:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(after)
            print(f"Updated {name}")
        else:
            sys.stdout.writelines(difflib.unified_diff(
                (before or "").splitlines(True), (after or "").splitlines(True),
                fromfile=f"reviewed/{name}", tofile=f"current/{name}",
            ))
    if changed and not args.update:
        sys.exit("Public API changed. For intentional changes, run mise run api:update and review the diff.")
    print(f"Checked {len(current)} public APIs.")


if __name__ == "__main__":
    main()
