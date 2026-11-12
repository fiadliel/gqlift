#!/usr/bin/env python3
"""Build pinned comparison servers using mise; caches stay under target/."""

import argparse
import os
from pathlib import Path
import subprocess

from config import JVM_SERVERS, SERVERS, family

ROOT = Path(__file__).resolve().parents[3]
HERE = Path(__file__).resolve().parent
CACHE = ROOT / "target/http-servers"


def go_env():
    return dict(os.environ, GOMODCACHE=str(CACHE / "go-mod"),
                GOCACHE=str(CACHE / "go-build"), GOTOOLCHAIN="local")


def dotnet_env():
    return dict(os.environ, DOTNET_CLI_HOME=str(CACHE / "dotnet-home"),
                NUGET_PACKAGES=str(CACHE / "nuget"), DOTNET_CLI_TELEMETRY_OPTOUT="1",
                DOTNET_SKIP_FIRST_TIME_EXPERIENCE="1", DOTNET_GENERATE_ASPNET_CERTIFICATE="false")


def build(server):
    CACHE.mkdir(parents=True, exist_ok=True)
    if server == "gqlgen":
        subprocess.run(["mise", "exec", "--", "go", "build", "-mod=readonly", "-trimpath",
                        "-o", str(CACHE / "gqlgen-server"), "."],
                       cwd=HERE / "gqlgen", env=go_env(), check=True)
    elif server == "hotchocolate":
        common = [str(HERE / "hotchocolate/Bench.csproj"), "--artifacts-path", str(CACHE / "dotnet-artifacts")]
        subprocess.run(["mise", "exec", "--", "dotnet", "restore", *common, "--locked-mode"],
                       cwd=ROOT, env=dotnet_env(), check=True)
        subprocess.run(["mise", "exec", "--", "dotnet", "publish", *common, "-c", "Release",
                        "--no-restore", "--no-self-contained", "-p:UseSharedCompilation=false",
                        "-o", str(CACHE / "hotchocolate")], cwd=ROOT, env=dotnet_env(), check=True)
    elif server in JVM_SERVERS:
        source = "caliban/Main.scala" if server == "caliban" else "graphql-java/Main.java"
        options = [] if server == "caliban" else ["--resource-dir", str(HERE / "rust/users-posts")]
        subprocess.run(["mise", "exec", "--", "scala-cli", "--power", "package", str(HERE / source),
                        "--assembly", "--server=false", "--jvm", "system", "--workspace",
                        str(CACHE / ("scala" if server == "caliban" else "java")),
                        *options, "--force", "-o", str(CACHE / (server + ".jar"))], cwd=ROOT,
                       env=dict(os.environ, COURSIER_CACHE=str(CACHE / "coursier"),
                                SCALA_CLI_HOME=str(CACHE / "scala-cli")), check=True)
    else:
        subprocess.run(["mise", "exec", "--", "npm", "ci", "--no-audit", "--no-fund",
                        "--cache", str(CACHE / "npm-cache")], cwd=HERE / "node", check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", choices=SERVERS)
    args = parser.parse_args()
    if args.server:
        build(args.server)
    else:
        for server in dict.fromkeys(family(engine) for engine in SERVERS):
            build(server)
