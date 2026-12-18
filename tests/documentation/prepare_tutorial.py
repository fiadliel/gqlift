#!/usr/bin/env python3
"""Assemble a tutorial with its own dependency features."""

import argparse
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    lessons = parser.add_mutually_exclusive_group()
    lessons.add_argument(
        "--http", nargs="?", const="http-quickstart",
        choices=["http-quickstart", "extend-http-server", "search", "rename-person"],
        help="prepare an Axum lesson (defaults to the quickstart)",
    )
    lessons.add_argument("--extend-http", dest="http", action="store_const",
                         const="extend-http-server", help="prepare the extended Axum server")
    lessons.add_argument("--rest", action="store_true", help="prepare the REST quickstart")
    args = parser.parse_args()
    http = args.http
    if args.rest:
        page, prefix, project = "rest-quickstart", "rest", "people-rest"
    elif http:
        page, prefix, project = "http-quickstart", "http", "people-api"
    else:
        page, prefix, project = "getting-started", "cli", "first-query"
    tutorial = ROOT / "docs/tutorials" / f"{page}.md"
    manifest = snippet(tutorial, f"{prefix}-manifest")
    manifest, replacements = re.subn(
        r'^([\w-]+) = \{ git = "https://github\.com/fiadliel/gqlift\.git", '
        r'branch = "main"',
        local_dependency,
        manifest,
        flags=re.M,
    )
    if not replacements:
        raise ValueError("Expected Gqlift Git dependencies in the tutorial manifest")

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
    # The GraphQL HTTP lessons share a package and target directory.
    # Update one source tree so Cargo sees changes when switching lessons.
    directory = ROOT / "target/documentation" / project
    source = tutorial.with_name(f"{http}.md") if http else tutorial
    files = {
        "Cargo.toml": manifest,
        "schema.graphql": snippet(source, "schema"),
        "build.rs": snippet(tutorial, f"{prefix}-build"),
    }
    if args.rest:
        files["operations.graphql"] = snippet(source, "rest-operations")
        files["src/main.rs"] = snippet(source, "rest-main")
    elif http:
        files["src/main.rs"] = snippet(source, "http-main")
    else:
        files["src/lib.rs"] = snippet(tutorial, "library")
        files["examples/cli.rs"] = snippet(tutorial, "cli-main")
    for name, contents in files.items():
        path = directory / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if not path.exists() or path.read_text() != contents:
            path.write_text(contents)
    shutil.copyfile(ROOT / "Cargo.lock", directory / "Cargo.lock")
    print(f"Prepared isolated application in {directory}")


if __name__ == "__main__":
    main()
