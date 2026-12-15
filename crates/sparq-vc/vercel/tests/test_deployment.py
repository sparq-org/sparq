"""Check local suite registration and deployment routes without external services."""
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[2]
CONTEXTS = Path('crates/sparq-vc/tests/api-fixtures/contexts')
SUITES = ('vc-data-model-2.0-test-suite', 'vc-di-eddsa-test-suite')
REGISTRY = 'vc-test-suite-implementations'
RUNNER = Path('crates/sparq-vc/vercel/run-w3c-suites.sh')
FIXTURE_MOCHA = '''#!/usr/bin/env node
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const registry = 'vc-test-suite-implementations';
assert(fs.lstatSync(`node_modules/${registry}`).isSymbolicLink());
const lock = JSON.parse(fs.readFileSync('package-lock.json', 'utf8'));
assert(!Object.hasOwn(lock.packages, `node_modules/${registry}`));
assert(!Object.hasOwn(lock.packages, `node_modules/${registry}/node_modules/registry-helper`));
for (const fixture of ['tests/fixture.js', require.resolve(registry)]) {
  console.log(fs.readFileSync(fixture, 'utf8').trim());
  for (const extra of ['extra.js', 'ignored.js']) {
    assert(!fs.existsSync(path.join(path.dirname(fixture), extra)));
  }
}
const output = process.argv.find(arg => arg.startsWith('output=')).slice('output='.length);
fs.writeFileSync(output, JSON.stringify({stats: {tests: 1, passes: 1, failures: 0, pending: 0}}));
'''


def runner_python(marker):
    script = (ROOT / 'run-w3c-suites.sh').read_text()
    return script.split(marker + " <<'PY'\n", 1)[1].split('\nPY\n', 1)[0]


def git(repo, *args):
    return subprocess.check_output(['git', '-C', str(repo), *args], text=True).strip()


def make_fixture_revision(repo, *paths):
    git(repo, 'init', '--quiet', '--template=')
    git(repo, 'add', '--', *map(str, paths))
    tree = git(repo, 'write-tree')
    revision = git(repo, '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid',
                   'commit-tree', tree, '-m', 'Runner test fixture')
    git(repo, 'update-ref', 'HEAD', revision)
    return revision


def write_fixture_packages(checkout, name):
    manifest = {'name': name, 'version': '1.0.0'}
    packages = {'': manifest}
    if name == REGISTRY:
        manifest['main'] = 'tests/fixture.js'
    else:
        # Mirror the pinned suites' branch spec and lockfile's Git commit spec.
        remote = f'github:w3c/{REGISTRY}'
        dependencies = {'mocha': 'file:tests', REGISTRY: f'{remote}#main'}
        manifest['dependencies'] = dependencies
        packages[''] = {**manifest, 'dependencies': {**dependencies, REGISTRY: remote}}
        packages[f'node_modules/{REGISTRY}'] = {
            'version': '1.0.0',
            'resolved': f'git+ssh://git@github.com/w3c/{REGISTRY}.git#' + 'a' * 40,
            'dependencies': {'registry-helper': '1.0.0'},
        }
        packages[f'node_modules/{REGISTRY}/node_modules/registry-helper'] = {'version': '1.0.0'}
        mocha = {'name': 'mocha', 'version': '1.0.0', 'bin': {'mocha': 'mocha.cjs'}}
        (checkout / 'tests' / 'package.json').write_text(json.dumps(mocha))
        executable = checkout / 'tests' / 'mocha.cjs'
        executable.write_text(FIXTURE_MOCHA)
        executable.chmod(0o755)
        packages['tests'] = {'version': mocha['version'], 'bin': mocha['bin']}
        packages['node_modules/mocha'] = {'resolved': 'tests', 'link': True}
    (checkout / 'package.json').write_text(json.dumps(manifest))
    lock = {'name': name, 'version': '1.0.0', 'lockfileVersion': 3, 'packages': packages}
    (checkout / 'package-lock.json').write_text(json.dumps(lock))


def prepare_runner(directory, *, corrupt_context=False):
    repo = directory / 'repo'
    shutil.copytree(REPO / CONTEXTS, repo / CONTEXTS)
    if corrupt_context:
        with (repo / CONTEXTS / 'credentials-v2.jsonld').open('ab') as snapshot:
            snapshot.write(b'\n')

    script = (REPO / RUNNER).read_text()
    upstream_pins = dict(re.findall(r'([\w.-]+):([a-f0-9]{40})', script))
    for name in (*SUITES, REGISTRY):
        checkout = directory / 'suites' / name
        (checkout / 'tests').mkdir(parents=True)
        (checkout / 'tests' / 'fixture.js').write_text(f'// pinned {name}\n')
        (checkout / '.gitignore').write_text('tests/ignored.js\n')
        write_fixture_packages(checkout, name)
        pin = make_fixture_revision(checkout, '.gitignore', 'package.json', 'package-lock.json', 'tests')
        script = script.replace(upstream_pins[name], pin)

    (repo / RUNNER).parent.mkdir(parents=True)
    (repo / RUNNER).write_text(script)
    make_fixture_revision(repo, RUNNER, CONTEXTS)
    return repo


def run_runner(directory, repo, *, install_suites=False):
    suites, reports = directory / 'suites', directory / 'reports'
    if install_suites:
        service = directory / 'target' / 'debug' / 'sparq-vc-api'
        service.parent.mkdir(parents=True)
        service.write_text('#!/bin/sh\nexec sleep 10\n')
        service.chmod(0o755)
    return subprocess.run(['bash', '-c', r'''
fixture_repo=$4
fixture_contexts="$fixture_repo/$5"
install_suites=$6
curl() {
  [[ $1 == --fail && $install_suites == yes ]] || return 7
  printf '%s\n' '{"id":"did:key:test-issuer"}'
}
# Inspect the service input before the runner cleans it up.
cargo() {
  if [[ $1 == metadata ]]; then
    printf '{"target_directory":"%s/target"}\n' "$TMPDIR"
    return
  fi
  diff -r -x manifest.json -x 'LICENSE-*' "$fixture_contexts" "$SPARQ_VC_CONTEXT_DIR" || exit 78
  printf '%s\n' "$SPARQ_VC_CONTEXT_DIR"
  [[ $install_suites == yes ]] || exit 17
}
export VC_SUITE_ROOT="$2" VC_REPORT_DIR="$3" SPARQ_VC_TEST_SEED=unused
export SPARQ_VC_CONTEXT_DIR="$3/live-contexts" TMPDIR="$PWD"
export GIT_ALLOW_PROTOCOL=file
export npm_config_offline=true npm_config_audit=false npm_config_cache="$PWD/npm-cache"
source "$1"
''', 'test-runner', str(repo / RUNNER), str(suites), str(reports), str(repo), str(CONTEXTS),
        'yes' if install_suites else 'no'],
        cwd=directory, text=True, capture_output=True, timeout=30)


class DeploymentTests(unittest.TestCase):
    def test_pinned_runner_stages_checked_in_contexts_for_service(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            repo = prepare_runner(directory)
            result = run_runner(directory, repo)
            self.assertEqual(result.returncode, 17, result.stdout + result.stderr)
            staged = Path(result.stdout.splitlines()[0])
            self.assertTrue(staged.is_relative_to(directory))
            self.assertFalse(staged.exists())
            self.assertEqual((directory / 'reports' / 'sparq.revision').read_text(),
                             git(repo, 'rev-parse', 'HEAD') + '\n')
            manifest = (directory / 'reports' / 'contexts.json').read_bytes()
            self.assertEqual(manifest, (REPO / CONTEXTS / 'manifest.json').read_bytes())
            for filename, entry in json.loads(manifest).items():
                self.assertEqual(hashlib.sha256((REPO / CONTEXTS / filename).read_bytes()).hexdigest(),
                                 entry['sha256'])

    def test_pinned_runner_rejects_whitespace_change_before_build(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            repo = prepare_runner(directory, corrupt_context=True)
            result = run_runner(directory, repo)
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn('SHA-256 mismatch for credentials-v2.jsonld', result.stderr)
            self.assertEqual(result.stdout, '')
            self.assertFalse((directory / 'reports' / 'contexts.json').exists())

    def test_pinned_runner_installs_committed_exports_without_registry_lookup(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            repo = prepare_runner(directory)
            revisions = {}
            for name in (*SUITES, REGISTRY):
                checkout = directory / 'suites' / name
                revisions[name] = git(checkout, 'rev-parse', 'HEAD')
                (checkout / 'tests' / 'fixture.js').write_text('// edited after pinning\n')
                (checkout / 'tests' / 'extra.js').touch()
                (checkout / 'tests' / 'ignored.js').touch()

            result = run_runner(directory, repo, install_suites=True)
            reports = directory / 'reports'
            suite_logs = {suite: (reports / f'{suite}.log').read_text() for suite in SUITES}
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr + str(suite_logs))
            self.assertFalse(Path(result.stdout.splitlines()[0]).parent.exists())
            for suite in SUITES:
                self.assertEqual(suite_logs[suite].splitlines()[-2:],
                                 [f'// pinned {suite}', f'// pinned {REGISTRY}'])
            for name, pin in revisions.items():
                self.assertEqual((reports / f'{name}.revision').read_text().strip(), pin)
                checkout = directory / 'suites' / name
                self.assertEqual(git(checkout, 'rev-parse', 'HEAD'), pin)
                self.assertEqual((checkout / 'tests' / 'fixture.js').read_text(), '// edited after pinning\n')
                self.assertEqual(git(checkout, 'diff', '--', 'package.json', 'package-lock.json'), '')
                self.assertFalse((checkout / 'localConfig.cjs').exists())

    def test_pinned_runner_refuses_dirty_sparq_revision(self):
        for change in ('tracked', 'untracked'):
            with self.subTest(change=change), tempfile.TemporaryDirectory() as directory:
                directory = Path(directory)
                repo = prepare_runner(directory)
                if change == 'tracked':
                    with (repo / RUNNER).open('a') as runner:
                        runner.write('\n# local change\n')
                else:
                    (repo / 'local.rs').touch()

                result = run_runner(directory, repo)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn('clean sparq checkout', result.stderr)
                self.assertFalse((directory / 'reports' / 'sparq.revision').exists())

    def test_runner_generates_presentation_verifier_for_both_suites(self):
        generator = runner_python('python3 - "$vc_report_dir/did.json" "$vc_run_dir"')
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            did = directory / 'did.json'
            did.write_text(json.dumps({'id': 'did:key:test-issuer'}))
            for suite in SUITES:
                (directory / suite).mkdir()
            subprocess.run([sys.executable, '-', str(did), str(directory)],
                           input=generator, text=True, check=True)
            for suite in SUITES:
                text = (directory / suite / 'localConfig.cjs').read_text()
                config = json.loads(text.removeprefix('module.exports = ').rstrip(';\n'))
                implementation = config['implementations'][0]
                for key, route in [('issuers', '/credentials/issue'),
                                   ('verifiers', '/credentials/verify'),
                                   ('vpVerifiers', '/presentations/verify')]:
                    entry, = implementation[key]
                    self.assertEqual(entry['endpoint'], 'http://127.0.0.1:3000' + route)
                    self.assertEqual(entry['tags'], ['vc2.0', 'eddsa-rdfc-2022'])

    def test_missing_report_still_writes_available_counts_and_fails(self):
        summarize = runner_python('python3 - "$vc_report_dir"')
        first, second = SUITES
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            counts_path = directory / 'counts.json'
            first_stats = {'tests': 3, 'passes': 1, 'failures': 1, 'pending': 1}
            second_stats = {'tests': 1, 'passes': 1, 'failures': 0, 'pending': 0}
            (directory / f'{first}.json').write_text(json.dumps({'stats': first_stats}))
            command = [sys.executable, '-', str(directory)]
            partial = subprocess.run(command, input=summarize, text=True, capture_output=True)
            self.assertNotEqual(partial.returncode, 0)
            self.assertIn(second, partial.stderr)
            self.assertEqual(json.loads(counts_path.read_text()), {first: first_stats})

            (directory / f'{second}.json').write_text(json.dumps({'stats': second_stats}))
            subprocess.run(command, input=summarize, text=True, capture_output=True, check=True)
            self.assertEqual(json.loads(counts_path.read_text()),
                             {first: first_stats, second: second_stats})

    def test_vercel_presentation_rewrite_bin_and_forwarded_route_agree(self):
        config = json.loads((ROOT / 'vercel.json').read_text())
        route, = [r for r in config['rewrites'] if r['source'] == '/presentations/verify']
        self.assertEqual(route['destination'], '/api/verify-presentation')
        manifest = tomllib.loads((ROOT / 'Cargo.toml').read_text())
        binary, = [b for b in manifest['bin'] if b['name'] == 'verify-presentation']
        source = (ROOT / binary['path']).read_text()
        self.assertEqual(re.findall(r'const ROUTE: &str = "([^"]+)";', source),
                         ['/presentations/verify'])
        self.assertIn('include!("../adapter.rs");', source)

    def test_each_vercel_bin_uses_the_runtime_handler_entry_point(self):
        manifest = tomllib.loads((ROOT / 'Cargo.toml').read_text())
        for binary in manifest['bin']:
            with self.subTest(binary=binary['name']):
                source = (ROOT / binary['path']).read_text()
                body, = re.findall(
                    r'async fn main\(\) -> Result<\(\), vercel_runtime::Error> \{\s*(.*?)\s*\}',
                    source, re.DOTALL)
                self.assertEqual(body, 'vercel_runtime::run(handler).await')
