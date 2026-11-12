#!/usr/bin/env python3
"""Compare shared typed field adapters using frozen before/after release builds."""

import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import time

import throughput

ROOT = Path(__file__).resolve().parents[2]
PACKAGE = 'gqlift-shared-field-throughput-fixture'
FILES = ['crates/gqlift-build/src/codegen.rs', 'crates/gqlift-build/src/codegen/flat.rs',
         'crates/gqlift-build/src/codegen/inputs.rs', 'crates/gqlift-build/src/codegen/mutations.rs',
         'crates/gqlift-build/src/codegen/leaf.rs']


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n')


def select(base, state, phase):
    for name, expected in state['source_sha256'][phase].items():
        path = Path(state['source']) / name
        if expected is None:
            if path.exists():
                path.unlink()
        else:
            archived = base / (phase + '-source') / name
            assert digest(archived) == expected
            path.write_bytes(archived.read_bytes())
    state['selected'] = phase
    state['selected_at_ns'] = time.time_ns()
    write_json(base / 'state.json', state)
    print('Selected:', phase)
    print('Build separately:', ' '.join(state['cargo']))


def prepare(base, args):
    assert not (base / 'state.json').exists(), 'choose an unused experiment directory'
    source, fixture = base / 'source', base / 'fixture'
    source.mkdir()
    for name in ['Cargo.toml', 'Cargo.lock', 'README.md']:
        shutil.copyfile(ROOT / name, source / name)
    shutil.copytree(ROOT / "crates", source / "crates",
                    ignore=shutil.ignore_patterns('target', '__pycache__'))
    manifest = source / 'Cargo.toml'
    manifest.write_text(re.sub(r'(?m)^members = \[.*?\]',
        'members = ["crates/gqlift", "crates/gqlift-loader", "crates/gqlift-build", "crates/gqlift-frontend"]',
        manifest.read_text()))
    hashes = {}
    for phase in ['before', 'after']:
        hashes[phase] = {}
        for name in FILES:
            path = base / (phase + '-source') / name
            path.parent.mkdir(parents=True, exist_ok=True)
            revision = args.baseline if phase == 'before' else args.candidate_revision
            if revision:
                content = subprocess.run(['jj', '--ignore-working-copy', 'file', 'show',
                    '-r', revision, name], cwd=ROOT, capture_output=True, check=False)
                if content.returncode:
                    assert phase == 'before' and name.endswith('/leaf.rs') and b'No such path' in content.stderr, content.stderr
                    hashes[phase][name] = None
                    continue
                path.write_bytes(content.stdout)
            else:
                shutil.copyfile(source / name, path)
            hashes[phase][name] = digest(path)
    (fixture / 'src').mkdir(parents=True)
    (fixture / 'schema.graphql').write_text('type Query { node: Node! }\n'
        'type Node { value(text: String!): String! next: Node! }\n')
    wide = ' '.join(f'field{i}: value(text: $text)' for i in range(48))
    conditional = ' '.join(f'field{i}: value(text: $text) @include(if: ${"even" if i % 2 == 0 else "odd"})' for i in range(48))
    deep = 'value(text: $text)'
    for _ in range(31):
        deep = 'value(text: $text) next { ' + deep + ' }'
    (fixture / 'operations.graphql').write_text(
        'query Control { node { value(text: "control") } }\n'
        f'query Wide($text: String!) {{ node {{ {wide} }} }}\n'
        f'query Conditional($text: String!, $even: Boolean!, $odd: Boolean!) {{ node {{ {conditional} }} }}\n'
        f'query Deep($text: String!) {{ node {{ {deep} }} }}\n')
    shutil.copyfile(Path(__file__).with_name('shared-field.rs.in'), fixture / 'src/main.rs')
    (fixture / 'Cargo.toml').write_text(f'''[package]
name = "{PACKAGE}"
version = "0.0.0"
edition = "2024"
[workspace]
[dependencies]
gqlift = {{ path = "../source/crates/gqlift" }}
futures = "0.3"
serde_json = "1"
[build-dependencies]
gqlift-build = {{ path = "../source/crates/gqlift-build" }}
''')
    shutil.copyfile(ROOT / 'Cargo.lock', fixture / 'Cargo.lock')
    (fixture / 'build.rs').write_text('''fn main() {
    println!("cargo:rerun-if-changed=schema.graphql");
    println!("cargo:rerun-if-changed=operations.graphql");
    gqlift_build::Compiler::builder().schema("schema.graphql")
        .operations("operations.graphql").runtime_dispatch(false).introspection(false)
        .split_files(true).build().compile().unwrap();
}
''')
    state = {'output': str(base), 'source': str(source), 'fixture': str(fixture),
        'fields': 48, 'depth': 32, 'baseline_commit': args.baseline,
        'candidate_revision': args.candidate_revision or 'working tree',
        'cargo': ['cargo', 'build', '--manifest-path', str(fixture / 'Cargo.toml'),
                  '--bin', PACKAGE, '--release', '--offline', '--target-dir', str(ROOT / 'target'),
                  '--message-format=json-render-diagnostics'],
        'features': [], 'runtime_dispatch': False, 'introspection': False,
        'profile': 'Cargo release defaults: opt-level=3, debug=false, lto=false, codegen-units=16, incremental=false',
        'platform': platform.platform(),
        'rustc': subprocess.check_output(['rustc', '-Vv'], text=True).strip(),
        'environment': {name: os.environ.get(name) for name in
            ['RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'RUSTUP_TOOLCHAIN', 'CARGO_BUILD_TARGET']},
        'source_sha256': hashes, 'binaries': {},
        'fixture_sha256': {str(p.relative_to(fixture)): digest(p) for p in fixture.rglob('*')
                           if p.is_file() and p.name != 'Cargo.lock'},
        'harness_sha256': {name: digest(Path(__file__).with_name(name)) for name in
            ['shared-field-throughput.py', 'shared-field.rs.in', 'throughput.py']},
        'frozen_common_sha256': {str(p.relative_to(source)): digest(p) for p in source.rglob('*')
            if p.is_file() and str(p.relative_to(source)) not in FILES}}
    select(base, state, 'before')


def capture(base, state, phase):
    assert state['selected'] == phase
    for name, expected in state['source_sha256'][phase].items():
        path = Path(state['source']) / name
        assert not path.exists() if expected is None else digest(path) == expected, name
    for name, expected in state['frozen_common_sha256'].items():
        assert digest(Path(state['source']) / name) == expected, name
    for name, expected in state['fixture_sha256'].items():
        assert digest(Path(state['fixture']) / name) == expected, name
    messages = [json.loads(line) for line in (base / (phase + '-build.stdout')).read_text().splitlines() if line.startswith('{')]
    assert messages[-1] == {'reason': 'build-finished', 'success': True}
    artifacts = [m for m in messages if m['reason'] == 'compiler-artifact' and m.get('executable') and m['target']['name'] == PACKAGE]
    assert len(artifacts) == 1
    artifact = artifacts[0]
    binary = Path(artifact['executable'])
    assert binary.stat().st_mtime_ns >= state['selected_at_ns']
    destination = base / (phase + '.bin')
    shutil.copyfile(binary, destination)
    destination.chmod(0o755)
    outputs = [Path(m['out_dir']) for m in messages if m['reason'] == 'build-script-executed' and PACKAGE in m['package_id']]
    assert len(outputs) == 1
    generated = base / (phase + '-generated')
    shutil.copytree(outputs[0], generated)
    rust = list(generated.rglob('*.rs'))
    code = '\n'.join(p.read_text() for p in rust)
    shared = len(re.findall(r'fn __gqlift_leaf_[a-f0-9]+', code))
    local = len(re.findall(r'fn __gqlift_field_\d+', code))
    expected = state.get('expected_tasks', {}).get(phase,
        {'shared': 0, 'local': 162} if phase == 'before' else {'shared': 2, 'local': 34})
    assert shared == expected['shared'], shared
    assert local == expected['local'], local
    control = [p for p in rust if re.fullmatch(r'control_[a-f0-9]+\.rs', p.name)]
    assert len(control) == 1, [str(p) for p in rust]
    state['binaries'][phase] = {'path': str(destination), 'sha256': digest(destination),
        'build_profile': artifact['profile'], 'fixture_lock_sha256': digest(Path(state['fixture']) / 'Cargo.lock'),
        'generated_sha256': {str(p.relative_to(generated)): digest(p) for p in rust},
        'generated_tasks': {'shared': shared, 'local': local}, 'control_sha256': digest(control[0])}
    if phase != 'before':
        before = state['binaries']['before']
        assert before['control_sha256'] == state['binaries'][phase]['control_sha256']
        assert before['build_profile'] == artifact['profile']
        assert before['fixture_lock_sha256'] == state['binaries'][phase]['fixture_lock_sha256']
    write_json(base / 'state.json', state)
    print('Captured:', destination, 'tasks:', local, 'local,', shared, 'shared')


def variant(base, state, args):
    assert re.fullmatch(r'[a-z][a-z0-9-]*', args.name)
    assert args.name not in state['source_sha256']
    state['source_sha256'][args.name] = {}
    state.setdefault('expected_tasks', {})[args.name] = {'shared': args.shared_tasks, 'local': args.local_tasks}
    for name in FILES:
        destination = base / (args.name + '-source') / name
        destination.parent.mkdir(parents=True, exist_ok=True)
        archived = base / 'after-source' / name
        if name.endswith('/leaf.rs'):
            archived = args.leaf
        elif args.flat and name.endswith('/flat.rs'):
            archived = args.flat
        shutil.copyfile(archived, destination)
        state['source_sha256'][args.name][name] = digest(destination)
    state['harness_sha256']['shared-field-throughput.py'] = digest(Path(__file__))
    select(base, state, args.name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--experiment-root', type=Path, default=ROOT / 'target/shared-field-throughput')
    sub = parser.add_subparsers(dest='command', required=True)
    preparation = sub.add_parser('prepare')
    preparation.add_argument('--baseline', required=True)
    preparation.add_argument('--candidate-revision', help='freeze historical candidate generator files instead of the working tree')
    for command in ['select', 'capture']:
        sub.add_parser(command).add_argument('phase')
    alternative = sub.add_parser('variant')
    alternative.add_argument('--name', required=True)
    alternative.add_argument('--leaf', type=Path, required=True)
    alternative.add_argument('--flat', type=Path)
    alternative.add_argument('--shared-tasks', type=int, default=2)
    alternative.add_argument('--local-tasks', type=int, default=34)
    timing = sub.add_parser('measure')
    timing.add_argument('--baseline', default='before')
    timing.add_argument('--candidate', default='after')
    timing.add_argument('--queries', nargs='+', choices=['control', 'wide', 'conditional', 'deep'],
                        default=['control', 'wide', 'conditional', 'deep'])
    timing.add_argument('--modes', nargs='+', choices=['ready', 'yield'], default=['ready', 'yield'])
    timing.add_argument('--rounds', type=int, default=9)
    timing.add_argument('--warmup-ms', type=int, default=100)
    timing.add_argument('--sample-ms', type=int, default=500)
    args = parser.parse_args()
    if args.command == 'measure' and (args.rounds < 3 or args.warmup_ms < 1 or args.sample_ms < 1):
        parser.error('at least three rounds and positive timing durations are required')
    base = args.experiment_root.resolve()
    base.mkdir(parents=True, exist_ok=True)
    with (base / 'run.lock').open('w') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args.command == 'prepare':
            prepare(base, args)
        else:
            state = json.loads((base / 'state.json').read_text())
            if args.command == 'select':
                select(base, state, args.phase)
            elif args.command == 'capture':
                capture(base, state, args.phase)
            elif args.command == 'variant':
                variant(base, state, args)
            else:
                args.cases = [('registered', query, 1, mode)
                    for query in args.queries for mode in args.modes]
                args.boundary = 'Single-threaded sequential registered execute/encode/drop with warm typed storage and output. Inputs bound once before timing; system allocator; audit counters disabled during timing. Every resolver yields once in yield mode.'
                throughput.measure(state, args)


if __name__ == '__main__':
    main()
