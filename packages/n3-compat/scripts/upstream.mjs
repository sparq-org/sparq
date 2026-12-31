#!/usr/bin/env node
// Run the test suite of N3.js against this package.
//
// The tests import the modules in `src/` and the bundle in `browser/`, so both folders are replaced
// with those of this package. A few tests call or watch private functions that this package doesn't
// have. They have to fail, and every other test has to pass.
//
//     npm run build && npm run test:upstream
import { spawn } from 'node:child_process'
import { cpSync, existsSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { basename, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { checkout } from '../../../scripts/js_upstream.mjs'

const here = path => fileURLToPath(new URL(`../${path}`, import.meta.url))
const suite = here('upstream')
if (!existsSync(here('lib/index.js'))) throw new Error('build the package first: npm run build')

const spied = 'The lexer and the parser are in WebAssembly, so the test sees no call of '
const expectedToFail = {
  'N3Lexer-test.js': {
    'leaves non-escape text intact when unescaping plain': 'calls the private function _unescape',
    'leaves non-escape text intact when unescaping trailing\\': 'calls the private function _unescape',
    'leaves non-escape text intact when unescaping \\ntrailing\\': 'calls the private function _unescape',
    'does not tokenize a long unfinished token again for every chunk': `${spied}_tokenizeToEnd`,
    'throws a syntax error when tokenizing synchronously': 'puts a regular expression that throws into the lexer',
    'reports a syntax error through the callback for a string': 'puts a regular expression that throws into the lexer',
    'reports a syntax error when the parser parses a string synchronously': 'puts a regular expression that throws into the lexer',
    'reports a syntax error through the callback for a stream': 'puts a regular expression that throws into the lexer',
    'rethrows other errors': 'puts a regular expression that throws into the lexer'
  },
  'N3Parser-test.js': {
    'should not rescan a long base path for relative IRIs without dot segments': `${spied}_removeDotSegments`,
    'should still remove dot segments when the base path has them': `${spied}_removeDotSegments`,
    'lexes and parses together again after a parse with onComment': `${spied}_tokenizeString`
  }
}

checkout({
  repository: 'https://github.com/rdfjs/N3.js.git',
  commit: '72c58cf92531b48f5c28a9c95b03bc1d0d2add7f', // v2.13.12, the version the package is built from
  into: suite
})
for (const [from, to] of [['lib', 'src'], ['lib', 'src-browser'], ['browser', 'browser']]) {
  rmSync(join(suite, to), { recursive: true, force: true })
  cpSync(here(from), join(suite, to), { recursive: true })
}

// In bundles for browsers, the same modules get their streams from another file
for (const file of readdirSync(join(suite, 'src-browser'))) {
  const path = join(suite, 'src-browser', file)
  writeFileSync(path, readFileSync(path, 'utf8').replaceAll('require("readable-stream")', 'require("./streams.js")'))
}

// The name of a run, the options of Jest, and how many tests it has
await Promise.all([
  run('all', [], 7818),
  run('streams for browsers', [
    '--moduleNameMapper', JSON.stringify({ '^\\.\\./src(/.*)?$': '<rootDir>/src-browser$1' }),
    '--testPathPatterns', 'N3Store-test|N3Stream|N3ParserDirectives'
  ], 888)
])

async function run (name, options, tests) {
  const file = join(suite, `results-${name.replaceAll(' ', '-')}.json`)
  rmSync(file, { force: true })
  const output = await new Promise(resolve => {
    const jest = spawn('npx', ['jest', '--coverage=false', '--maxWorkers=50%', '--json', `--outputFile=${file}`, ...options], { cwd: suite })
    let text = ''
    for (const stream of [jest.stdout, jest.stderr]) stream.on('data', data => { text += data })
    jest.on('close', () => resolve(text))
  })
  if (!existsSync(file)) throw new Error(`${name}: jest did not finish:\n${output}`)

  const problems = []
  let count = 0
  let known = 0
  for (const { name, message, assertionResults } of JSON.parse(readFileSync(file, 'utf8')).testResults) {
    if (assertionResults.length === 0) problems.push(`${name} did not run: ${message}`)
    count += assertionResults.length
    const expected = new Map(Object.entries(expectedToFail[basename(name)] ?? {}))
    known += expected.size
    for (const { title, fullName, status, failureMessages } of assertionResults) {
      if (status === 'failed' && expected.delete(title)) continue
      if (status !== 'passed') problems.push(`${status}: ${fullName}\n${failureMessages.join('\n')}`)
    }
    for (const [title, reason] of expected) problems.push(`has to fail, but didn't (${reason}): ${title}`)
  }
  if (count !== tests) problems.push(`found ${count} tests, not ${tests}`)
  if (problems.length > 0) {
    console.error(`${name}:\n${problems.join('\n\n')}`)
    process.exitCode = 1
  } else {
    const others = known > 0 ? ` The other ${known} are about private functions.` : ''
    console.log(`${name}: ${count - known} of ${count} tests of N3.js pass.${others}`)
  }
}
