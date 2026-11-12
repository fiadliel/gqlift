#!/usr/bin/env python3
"""Inspect release future sizes using archived shared-field benchmark sources."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
from types import SimpleNamespace

import throughput


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--experiment-root', type=Path, required=True)
    parser.add_argument('--phases', nargs='+', required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--measure-patterns', action='store_true',
                        help='compare exactly two phases with all/none conditional selections')
    args = parser.parse_args()
    if args.measure_patterns and len(args.phases) != 2:
        parser.error('--measure-patterns requires exactly two phases')
    base, output = args.experiment_root.resolve(), args.output.resolve()
    state = json.loads((base / 'state.json').read_text())
    output.mkdir(exist_ok=False)
    generated = output / 'generated'
    generated.mkdir()
    compiled = output / 'compiled'
    compiled.mkdir()
    source = Path(state['fixture']) / 'src/main.rs'
    assert digest(source) == state['fixture_sha256']['src/main.rs']
    original = '''                let response = futures::executor::block_on(
                    schema::operations::$operation::execute(api, &context, &inputs, &mut storage),
                );'''
    replacement = '''                let future = schema::operations::$operation::execute(api, &context, &inputs, &mut storage);
                eprintln!("{{\\"query\\":\\"{}\\",\\"future_bytes\\":{}}}", query, std::mem::size_of_val(&future));
                let response = futures::executor::block_on(future);'''
    rust = source.read_text()
    assert rust.count(original) == 1
    if args.measure_patterns:
        rust += '''
fn selected(index: usize) -> bool {
    match std::env::var("GQLIFT_BENCH_SELECTION").unwrap_or_default().as_str() {
        "all" => true,
        "none" => false,
        _ => index % 2 == 0,
    }
}
'''
        old = '    let variables = json!({"text": "borrowed", "even": true, "odd": false});'
        assert rust.count(old) == 1
        rust = rust.replace(old, '''    let pattern = std::env::var("GQLIFT_BENCH_SELECTION").unwrap_or_default();
    let variables = json!({"text": "borrowed", "even": pattern != "none", "odd": pattern == "all"});''')
        assert rust.count('=> WIDTH / 2,') == 1 and rust.count('index % 2 == 0)') == 1
        rust = rust.replace('=> WIDTH / 2,', '=> (0..WIDTH).filter(|&index| selected(index)).count(),')
        rust = rust.replace('query == "wide" || index % 2 == 0)', 'query == "wide" || selected(*index))')
    probe = output / 'main.rs'
    probe.write_text(rust.replace(original, replacement))
    messages = [json.loads(line) for line in (base / (args.phases[0] + '-build.stdout')).read_text().splitlines() if line.startswith('{')]
    artifacts = [m for m in messages if m['reason'] == 'compiler-artifact' and m['profile']['opt_level'] == '3']
    libraries = {}
    command = ['rustc', '--edition=2024', '--crate-name', 'shared_field_layout', str(probe),
               '--emit=dep-info,link', '-C', 'opt-level=3', '-C', 'codegen-units=16',
               '--out-dir', str(compiled)]
    for name in ['gqlift', 'futures', 'serde_json']:
        matches = [m for m in artifacts if m['target']['name'] == name]
        assert len(matches) == 1
        library = next(Path(p) for p in matches[0]['filenames'] if p.endswith('.rlib'))
        libraries[name] = {'path': str(library), 'sha256': digest(library)}
        command += ['--extern', name + '=' + str(library)]
    directories = sorted({str(Path(p).parent) for m in messages if m['reason'] == 'compiler-artifact' for p in m['filenames']})
    for directory in directories:
        command += ['-L', 'dependency=' + directory]
    env = dict(os.environ, OUT_DIR=str(generated))
    result = {'command': command, 'libraries': libraries, 'source_sha256': digest(probe),
              'harness_sha256': digest(Path(__file__)), 'variants': {},
              'notes': ['Static future size measured before polling the audited execution.',
                        'Compile and smoke execution times are not throughput measurements.']}
    for phase in args.phases:
        assert all(digest(Path(v['path'])) == v['sha256'] for v in libraries.values())
        archived = base / (phase + '-generated')
        messages = [json.loads(line) for line in (base / (phase + '-build.stdout')).read_text().splitlines() if line.startswith('{')]
        original_out = [m['out_dir'] for m in messages if m['reason'] == 'build-script-executed' and 'gqlift-shared-field-throughput-fixture' in m['package_id']]
        assert len(original_out) == 1
        files = state['binaries'][phase]['generated_sha256']
        for name, expected in files.items():
            path = archived / name
            assert digest(path) == expected
            destination = generated / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_text(path.read_text().replace(original_out[0] + '/', str(generated) + '/'))
        build = subprocess.run(command, env=env, text=True, capture_output=True, timeout=120)
        (output / (phase + '-compile.stderr')).write_text(build.stderr)
        assert build.returncode == 0, build.stderr
        dependencies = (compiled / 'shared_field_layout.d').read_text()
        assert original_out[0] not in dependencies
        assert all(str(generated / name) in dependencies for name in files)
        sizes = []
        for query in ['control', 'wide', 'conditional', 'deep']:
            run = subprocess.run([str(compiled / 'shared_field_layout'), 'registered', query, '1', 'ready', '1', '1'],
                                 capture_output=True, text=True, timeout=10, check=True)
            assert json.loads(run.stdout)['verified']
            sizes.append(json.loads(run.stderr))
        binary = output / (phase + '.bin')
        binary.write_bytes((compiled / 'shared_field_layout').read_bytes())
        binary.chmod(0o755)
        result['variants'][phase] = {'generated_inputs_verified': len(files), 'futures': sizes,
                                    'binary': {'path': str(binary), 'sha256': digest(binary)}}
        (output / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
        print(phase, sizes, flush=True)
    if args.measure_patterns:
        measured = {'output': str(output), 'fields': 48,
                    'binaries': {phase: value['binary'] for phase, value in result['variants'].items()},
                    'compiler': result, 'original_manifest': state}
        options = SimpleNamespace(baseline=args.phases[0], candidate=args.phases[1], rounds=7,
            warmup_ms=100, sample_ms=500,
            cases=[('registered', query, 1, mode) for query in ['control', 'conditional'] for mode in ['ready', 'yield']],
            boundary='Registered execute/encode/drop with reused storage/output and pre-bound inputs. Identical selection-pattern and future-size instrumentation in both binaries; instrumentation runs outside timed regions.')
        result['pattern_measurements'] = {}
        for pattern in ['all', 'none']:
            measured['selection_pattern'] = pattern
            before = set(output.glob('throughput-*.json'))
            old = os.environ.get('GQLIFT_BENCH_SELECTION')
            os.environ['GQLIFT_BENCH_SELECTION'] = pattern
            try:
                throughput.measure(measured, options)
            finally:
                if old is None:
                    del os.environ['GQLIFT_BENCH_SELECTION']
                else:
                    os.environ['GQLIFT_BENCH_SELECTION'] = old
            logs = set(output.glob('throughput-*.json')) - before
            assert len(logs) == 1
            log = logs.pop()
            result['pattern_measurements'][pattern] = {'path': str(log), 'sha256': digest(log)}
            (output / 'result.json').write_text(json.dumps(result, indent=2) + '\n')


if __name__ == '__main__':
    main()
