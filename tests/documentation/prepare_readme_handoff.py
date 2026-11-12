#!/usr/bin/env python3
"""Assemble the runtime README followed by its linked CLI lesson, in isolation."""

import json
from pathlib import Path
import re
import shutil
import textwrap


ROOT = Path(__file__).resolve().parents[2]


def snippet(page, name):
    """Read a tagged code block verbatim, as a Markdown reader would copy it."""
    marker = f"<!-- snippet: {name} -->"
    rest = page.read_text().split(marker, 1)[1]
    block = re.search(r"```[^\n]*\n(.*?)\n[ \t]*```", rest, re.S)
    if block is None:
        raise ValueError(f"Missing code block after {marker} in {page}")
    return textwrap.dedent(block.group(1)) + "\n"


def local_dependency(match):
    """Replace only the dependency origin, preserving the published features."""
    name = match.group(1)
    crate = ROOT / "crates" / name
    if not (crate / "Cargo.toml").is_file():
        raise ValueError(f"No workspace source for {name}")
    return f"{name} = {{ path = {json.dumps(str(crate))}"


def check_axum_examples():
    readme = ROOT / "crates/gqlift-axum/README.md"
    tutorial = ROOT / "docs/tutorials/serve-graphql.md"
    for name in ("axum-dependencies", "server-main", "http-query"):
        if snippet(readme, name) != snippet(tutorial, name):
            raise AssertionError(f"Axum README differs from the HTTP lesson: {name}")


def main():
    check_axum_examples()
    readme = ROOT / "crates/gqlift/README.md"
    handoff = re.search(
        r"\[first-query lesson\]\(([^)#]+)#5-run-a-query-from-a-cli\)",
        readme.read_text(),
    )
    if handoff is None:
        raise ValueError("The runtime README must identify its CLI lesson")
    tutorial = (readme.parent / handoff.group(1)).resolve()

    manifest = snippet(readme, "runtime-manifest")
    manifest, replacements = re.subn(
        r'^([\w-]+) = \{ git = "https://github\.com/fiadliel/gqlift\.git", '
        r'branch = "main"',
        local_dependency,
        manifest,
        flags=re.M,
    )
    if not replacements:
        raise ValueError("Expected Gqlift Git dependencies in the README manifest")

    # Keep feature resolution separate from the documentation test package.
    # Reuse the workspace's dev profile and target directory to retain its cache.
    profile = re.search(
        r"^\[profile\.dev\]\n.*?(?=^\[|\Z)",
        (ROOT / "Cargo.toml").read_text(),
        re.M | re.S,
    )
    if profile is None:
        raise ValueError("Missing workspace dev profile")
    manifest += "\n[workspace]\n\n" + profile.group(0)
    directory = ROOT / "target/documentation/readme-handoff"
    files = {
        "Cargo.toml": manifest,
        "schema.graphql": snippet(readme, "runtime-schema"),
        "build.rs": snippet(readme, "runtime-build"),
        "src/lib.rs": snippet(readme, "runtime-library"),
        "examples/cli.rs": snippet(tutorial, "cli-main"),
    }
    for name, contents in files.items():
        path = directory / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if not path.exists() or path.read_text() != contents:
            path.write_text(contents)
    shutil.copyfile(ROOT / "Cargo.lock", directory / "Cargo.lock")
    print("Axum README matches the HTTP lesson.")
    print(f"Prepared isolated README-to-CLI application in {directory}")


if __name__ == "__main__":
    main()
