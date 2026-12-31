// Run the test suite of a JavaScript library against the package here that has its API.
//
// The suite is fetched at a pinned commit and not kept in this repository. Each package has a
// small script that says where the suite is, puts the package in the library's place, and names
// the commands (see packages/rdflib-compat/scripts/upstream.mjs).
import { execFileSync, spawn } from 'node:child_process'
import { existsSync, mkdirSync, rmSync } from 'node:fs'
import { join } from 'node:path'

/**
 * Get `repository` at `commit` into the folder `into`, with its dependencies.
 *
 * Nothing of the library runs here: its install scripts don't, only its tests do later.
 */
export function checkout ({ repository, commit, into }) {
  const git = (...args) => execFileSync('git', ['-C', into, ...args], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] }).trim()
  if (!existsSync(join(into, '.git'))) {
    rmSync(into, { recursive: true, force: true })
    mkdirSync(into, { recursive: true })
    git('init', '--quiet')
  }
  const has = () => {
    try {
      return git('rev-parse', '--verify', '--quiet', 'HEAD') === commit
    } catch {
      return false
    }
  }
  if (!has()) git('fetch', '--quiet', '--depth', '1', repository, commit)
  // Also undoes what an earlier run put in the library's place.
  git('checkout', '--quiet', '--force', commit)
  git('clean', '--quiet', '-fd')
  if (!has()) throw new Error(`${into} is not at ${commit}`)
  if (!existsSync(join(into, 'node_modules'))) {
    execFileSync('npm', ['ci', '--ignore-scripts', '--no-audit', '--no-fund'], { cwd: into, stdio: 'inherit' })
  }
}

/**
 * Run the suites next to each other, and end the process with 1 unless each of them passes with
 * the number of tests that it is known to have. A suite that finds fewer tests than before proves
 * less than it seems to.
 *
 * @param {Array<{name: string, command: string, passing?: number}>} suites - `passing` is compared
 *   with the number before the word "passing" in the output.
 */
export async function run (suites, cwd) {
  const results = await Promise.all(suites.map(suite => new Promise(resolve => {
    const child = spawn(suite.command, { cwd, shell: true, stdio: ['ignore', 'pipe', 'pipe'] })
    let output = ''
    child.stdout.on('data', data => { output += data })
    child.stderr.on('data', data => { output += data })
    child.on('close', code => {
      const found = Number(/(\d+) passing/.exec(output)?.[1] ?? NaN)
      const counted = suite.passing === undefined || found === suite.passing
      resolve({ ...suite, output, ok: code === 0 && counted, found, code })
    })
  })))
  for (const { name, ok, found, passing, output, code } of results) {
    const count = passing === undefined ? '' : `: ${found} of ${passing} tests pass`
    console.log(`${ok ? 'ok' : 'FAILED'}  ${name}${count}`)
    if (!ok) console.log(`${output}\n(exit code ${code})`)
  }
  if (results.some(({ ok }) => !ok)) process.exit(1)
}
