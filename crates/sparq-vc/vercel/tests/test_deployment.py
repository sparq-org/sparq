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


def runner_python(marker):
    script = (ROOT / 'run-w3c-suites.sh').read_text()
    return script.split(marker + " <<'PY'\n", 1)[1].split('\nPY\n', 1)[0]


def run_runner_to_build(directory, repo):
    runner = ROOT / 'run-w3c-suites.sh'
    suites, reports = directory / 'suites', directory / 'reports'
    # Provide the requested revisions without cloning remote repositories.
    for name, revision in re.findall(r'([\w.-]+):([a-f0-9]{40})', runner.read_text()):
        (suites / name / '.git').mkdir(parents=True)
        (suites / name / 'revision').write_text(revision + '\n')
    return subprocess.run(['bash', '-c', r'''
fixture_repo=$4
fixture_contexts="$fixture_repo/$5"
git() {
  if [[ $1 != -C || $3 != rev-parse ]]; then
    echo "Unexpected git command" >&2
    return 78
  fi
  if [[ $4 == --show-toplevel ]]; then
    printf '%s\n' "$fixture_repo"
  elif [[ -f "$2/revision" ]]; then
    cat "$2/revision"
  else
    printf '%040d\n' 0
  fi
}
curl() { return 7; }
node() { return 0; }
# Inspect the service input before the runner cleans it up.
cargo() {
  printf '%s\n' "$SPARQ_VC_CONTEXT_DIR"
  diff -r -x manifest.json -x 'LICENSE-*' "$fixture_contexts" "$SPARQ_VC_CONTEXT_DIR" || exit 78
  exit 17
}
export VC_SUITE_ROOT="$2" VC_REPORT_DIR="$3" SPARQ_VC_TEST_SEED=unused
export SPARQ_VC_CONTEXT_DIR="$3/live-contexts" TMPDIR="$PWD"
source "$1"
''', 'test-runner', str(runner), str(suites), str(reports), str(repo), str(CONTEXTS)],
        cwd=directory, text=True, capture_output=True, timeout=10)


class DeploymentTests(unittest.TestCase):
    def test_pinned_runner_stages_checked_in_contexts_for_service(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            result = run_runner_to_build(directory, REPO)
            self.assertEqual(result.returncode, 17, result.stdout + result.stderr)
            staged = Path(result.stdout.strip())
            self.assertEqual(staged.parent, directory)
            self.assertFalse(staged.exists())
            manifest = (directory / 'reports' / 'contexts.json').read_bytes()
            self.assertEqual(manifest, (REPO / CONTEXTS / 'manifest.json').read_bytes())
            for filename, entry in json.loads(manifest).items():
                self.assertEqual(hashlib.sha256((REPO / CONTEXTS / filename).read_bytes()).hexdigest(),
                                 entry['sha256'])

    def test_pinned_runner_rejects_whitespace_change_before_build(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            repo = directory / 'repo'
            contexts = repo / CONTEXTS
            shutil.copytree(REPO / CONTEXTS, contexts)
            context = contexts / 'credentials-v2.jsonld'
            with context.open('ab') as snapshot:
                snapshot.write(b'\n')

            result = run_runner_to_build(directory, repo)
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn('SHA-256 mismatch for credentials-v2.jsonld', result.stderr)
            self.assertEqual(result.stdout, '')
            self.assertFalse((directory / 'reports' / 'contexts.json').exists())

    def test_runner_generates_presentation_verifier_for_both_suites(self):
        generator = runner_python('python3 - "$vc_report_dir/did.json" "$vc_suite_root"')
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
