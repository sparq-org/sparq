/**
 * Runs Comunica's own tests against this package. The tests are not part of this repository: they
 * come from Comunica's repository at a fixed commit, together with the HTTP responses that they
 * need. `COMUNICA_DIR` can name a clone that is there already.
 *
 *     npm run build && npm ci --prefix suite && node suite/run.mjs [filter for test names]
 */
import { execFileSync, spawnSync } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const REPOSITORY = 'https://github.com/comunica/comunica.git';
const COMMIT = '876562a11cd4a7082dded617bc41f60a33d52cc5';

const here = path.dirname(fileURLToPath(import.meta.url));
const cache = path.join(here, '.cache');
const work = path.join(cache, 'work');

function fetchComunica() {
  const target = path.join(cache, `comunica-${COMMIT}`);
  if (existsSync(path.join(target, 'engines'))) return target;
  rmSync(target, { recursive: true, force: true });
  mkdirSync(target, { recursive: true });
  const git = (...args) => execFileSync('git', ['-C', target, ...args], { stdio: 'inherit' });
  git('init', '--quiet');
  git('sparse-checkout', 'set', '--no-cone', '/engines/query-sparql/test/', '/engines/query-sparql-file/test/');
  git('fetch', '--quiet', '--depth=1', '--filter=blob:none', REPOSITORY, COMMIT);
  git('checkout', '--quiet', 'FETCH_HEAD');
  return target;
}

/** Copies the tests, without the line that asks for another test environment. */
function prepare(source) {
  rmSync(work, { recursive: true, force: true });
  for (const engine of ['query-sparql', 'query-sparql-file']) {
    const directory = path.join(work, 'engines', engine, 'test');
    cpSync(path.join(source, 'engines', engine, 'test'), directory, { recursive: true });
    for (const name of readdirSync(directory).filter((file) => file.endsWith('-test.ts'))) {
      const file = path.join(directory, name);
      writeFileSync(file, readFileSync(file, 'utf8').replace(/^\/\*\* @jest-environment .*\*\/$/m, ''));
    }
  }
}

prepare(process.env.COMUNICA_DIR ?? fetchComunica());

const { skippedFiles, failures } = JSON.parse(readFileSync(path.join(here, 'expected-failures.json'), 'utf8'));
const known = new Set(failures.flatMap(({ tests }) => tests));
const report = path.join(cache, 'report.json');
rmSync(report, { force: true });
const filter = process.argv[2];
spawnSync(process.execPath, [
  '--experimental-vm-modules', path.join(here, 'node_modules/jest/bin/jest.js'),
  '--config', path.join(here, 'jest.config.cjs'), '--json', `--outputFile=${report}`, '--silent',
  ...(filter ? ['--testNamePattern', filter] : []),
], { stdio: ['ignore', 'ignore', filter ? 'inherit' : 'ignore'], env: { ...process.env, COMUNICA_WORK: work } });

const { testResults } = JSON.parse(readFileSync(report, 'utf8'));
const problems = [];
let passed = 0;
let expected = 0;
const seen = new Set();
for (const { name, message, assertionResults } of testResults) {
  const file = path.basename(name);
  if (assertionResults.length === 0) problems.push(`${file} did not run:\n${message}`);
  for (const { fullName, status, failureMessages } of assertionResults) {
    if (status === 'pending') continue;
    const id = `${file}: ${fullName}`;
    seen.add(id);
    if (status === 'passed') {
      passed++;
      if (known.has(id)) problems.push(`Passes now, take it off the list of expected failures: ${id}`);
    } else if (known.has(id)) expected++;
    else problems.push(`Failed: ${id}\n${failureMessages.join('\n').split('\n').slice(0, 12).join('\n')}`);
  }
}
if (!filter) for (const id of known) if (!seen.has(id)) problems.push(`Expected to fail, but there is no such test: ${id}`);

for (const problem of problems) console.error(`${problem}\n`);
console.log(`${passed} tests of Comunica pass, ${expected} fail for a known reason, ${problems.length} problems. Not run: ${Object.keys(skippedFiles).join(', ')}.`);
process.exitCode = problems.length > 0 ? 1 : 0;
