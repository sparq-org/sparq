/**
 * Runs the W3C tests for SPARQL 1.0, 1.1 and 1.2 against this package, with the runner that
 * Comunica uses too. `scripts/fetch-conformance.sh` in the root of the repository gets the tests.
 *
 *     npm run build && npm ci --prefix suite && node suite/w3c.mjs [filter for test IRIs]
 */
import { existsSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const tests = process.env.W3C_TESTS ??= path.join(here, '../../../tests/w3c/rdf-tests');
if (!existsSync(tests)) {
  console.error(`There are no tests in ${tests}. Run scripts/fetch-conformance.sh first.`);
  process.exit(1);
}
const require = createRequire(import.meta.url);
const { TestSuiteRunner } = require('rdf-test-suite');
const engine = require('./w3c-engine.cjs');

const { skipped, failures } = JSON.parse(readFileSync(path.join(here, 'w3c-expected-failures.json'), 'utf8'));
const known = new Set(failures.flatMap(({ tests: ids }) => ids));
const [, , filter] = process.argv;

const suites = ['https://w3c.github.io/rdf-tests/sparql/sparql10/manifest.ttl', 'http://w3c.github.io/rdf-tests/sparql/sparql11/manifest-all.ttl', 'https://w3c.github.io/rdf-tests/sparql/sparql12/manifest.ttl'];
const results = await Promise.all(suites.map((manifest) => new TestSuiteRunner().runManifest(manifest, engine, {
  urlToFileMapping: `${manifest.slice(0, manifest.indexOf('sparql/'))}~${tests}/`,
  skipRegex: new RegExp(Object.keys(skipped).map((name) => `/${name}/manifest#`).join('|')),
  ...(filter ? { testRegex: new RegExp(filter) } : {}),
  timeOutDuration: 10_000,
  customEngingeOptions: {},
})));

let passed = 0;
let expected = 0;
const problems = [];
const seen = new Set();
for (const { test, ok, skipped: left, error } of results.flat()) {
  if (left) continue;
  seen.add(test.uri);
  if (ok && known.has(test.uri)) problems.push(`Passes now, take it off the list of expected failures: ${test.uri}`);
  if (ok) passed++;
  else if (known.has(test.uri)) expected++;
  else problems.push(`Failed: ${test.uri}\n${String(error?.stack ?? error).split('\n').slice(0, filter ? undefined : 12).join('\n')}`);
}
if (passed === 0) problems.push('No test passed.');
if (!filter) for (const uri of known) if (!seen.has(uri)) problems.push(`Expected to fail, but there is no such test: ${uri}`);
for (const problem of problems) console.error(`${problem}\n`);
console.log(`${passed} tests of the W3C pass, ${expected} fail for a known reason, ${problems.length} problems. Not run: ${Object.keys(skipped).join(', ')}.`);
process.exitCode = problems.length > 0 ? 1 : 0;
