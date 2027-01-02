// Research grade and not externally audited. Every manifest claim is visited.
import assert from 'node:assert/strict';
import { hash, randomUUID } from 'node:crypto';
import { appendFileSync, readFileSync, writeFileSync, mkdirSync, mkdtempSync, readdirSync, renameSync, rmSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { execFile as execFileCallback, execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { promisify } from 'node:util';

const execFile = promisify(execFileCallback);

export function equalArtifacts(wasm, native) {
  assert.deepEqual(wasm.abi, native.abi, 'compiler ABI differs');
  assert.deepEqual(Buffer.from(wasm.bytecode, 'base64'), Buffer.from(native.bytecode, 'base64'), 'compiler bytecode differs');
}
export function equalKeys(wasm, native) { assert.deepEqual(Buffer.from(wasm), Buffer.from(native), 'compiler key differs'); }

// The optional cache holds completed evidence only. A stale or damaged entry
// falls through to the same checks as a cold run.
export function agreementCache(directory, inputs, expectedStatus, imports = []) {
  if (!directory) return;
  const keyFor = sourceHash => hash('sha256', JSON.stringify([sourceHash, ...inputs]));
  const resultDigest = (key, result) => hash('sha256', JSON.stringify([key, result]));
  const valid = result => Number.isSafeInteger(result?.circuitSize) && result.circuitSize > 0
    && result.status === expectedStatus(result.circuitSize);
  function readAt(path, sourceHash) {
    const key = keyFor(sourceHash);
    try {
      const entry = JSON.parse(readFileSync(join(path, key + '.json')));
      if (entry?.key === key && entry.result?.sourceHash === sourceHash && valid(entry.result)
        && entry.resultDigest === resultDigest(key, entry.result)) {
        const { status, circuitSize } = entry.result;
        return { status, sourceHash, circuitSize, cached: true };
      }
    } catch (error) {
      if (!(error instanceof SyntaxError) && error.code !== 'ENOENT') throw error;
    }
  }
  return {
    read(sourceHash) {
      const local = readAt(directory, sourceHash);
      if (local) return local;
      for (const path of imports) {
        const hit = readAt(path, sourceHash);
        if (hit) {
          const { status, circuitSize } = hit;
          this.write({ status, circuitSize, sourceHash });
          return { ...hit, imported: true };
        }
      }
    },
    write(result) {
      if (!valid(result)) return;
      const key = keyFor(result.sourceHash);
      mkdirSync(directory, { recursive: true, mode: 0o700 });
      const temporary = join(directory, key + '.' + randomUUID() + '.tmp');
      try {
        writeFileSync(temporary, JSON.stringify({ key, result, resultDigest: resultDigest(key, result) }), { flag: 'wx', mode: 0o600 });
        renameSync(temporary, join(directory, key + '.json'));
      } finally {
        rmSync(temporary, { force: true });
      }
    },
  };
}

export function agreementCacheInputs(nargo, bb, crsPins) {
  const versions = [nargo, bb].map(tool => execFileSync(tool, ['--version'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim());
  assert(versions.every(Boolean), 'native tool version is missing');
  const files = ['./compiler-agreement.mjs', './compiler-agreement-case.mjs', '../package-lock.json', '../assets/toolchain.pins.json', '../internal/runtime.mjs', '../wasm-prover.mjs'];
  return [process.platform, process.arch, process.version, ...versions, hash('sha256', crsPins),
    ...files.map(name => hash('sha256', readFileSync(new URL(name, import.meta.url))))];
}

// Only this comparison may cross runners without a persistent agreement.
// The collector exposes its receipt only after the exact helper job succeeds.
export const liveProgram = 'query_7434756280a6f4c6b9c14d6c2912a89e9bfd2bc17871381ae35911d724291f16';
const trapStatus = 'native-key-wasm-compiler-trap';
const trapPattern = /^WebAssembly compile: RuntimeError: (unreachable|memory access out of bounds|Out of memory)/m;

export function liveReceipt(inputs, expectedStatus, env = process.env) {
  const identity = [env.GITHUB_RUN_ID, env.GITHUB_RUN_ATTEMPT, env.GITHUB_SHA];
  if (!identity.every(Boolean)) return;
  const digest = record => hash('sha256', JSON.stringify([identity, liveProgram, inputs, record]));
  return {
    seal(result, nativeKey, diagnostic) {
      assert(nativeKey.length && trapPattern.test(diagnostic));
      const record = { result, keyHash: hash('sha256', nativeKey), diagnostic };
      return { record, digest: digest(record) };
    },
    verify(receipt, sourceHash) {
      const record = receipt?.record;
      const r = record?.result;
      if (r?.sourceHash !== sourceHash || r.status !== trapStatus ||
          !Number.isSafeInteger(r.circuitSize) || r.circuitSize <= 0 ||
          expectedStatus(r.circuitSize) !== 'bytecode-agreement-native-key' ||
          !/^[a-f0-9]{64}$/.test(record.keyHash) || !trapPattern.test(record.diagnostic) ||
          receipt.digest !== digest(record)) return;
      return { sourceHash, circuitSize: r.circuitSize, status: trapStatus, liveHelper: true };
    },
  };
}

export async function receiveLive(path, receipt, sourceHash, deadline) {
  if (!receipt || !path) return;
  for (;;) {
    try {
      const data = JSON.parse(readFileSync(join(path, 'live', 'receipt.json')));
      return receipt.verify(data, sourceHash);
    } catch (error) {
      if (error.code !== 'ENOENT' || !(Date.now() < deadline)) return;
      await new Promise(resolve => setTimeout(resolve, 5000));
    }
  }
}

export async function checkPrograms(claims, { directory, prepare, check, cache, receive, jobs = 1, localFirst = false }) {
  const programs = new Map(), outcomes = [];
  for (const claim of claims) {
    let generated;
    const step = async (name, fn) => {
      try { return await fn(); } catch (error) {
        const tail = String(error?.stderr || '').trim().split('\n').slice(-3).join(' | ');
        const message = tail || (error?.message ?? String(error));
        throw new Error(`compiler agreement ${claim.id} (${generated?.name ?? 'unknown program'}): ${name}: ${message}`, { cause: error });
      }
    };
    try {
      const sourceHash = await step('generate program', () => {
        generated = prepare(claim);
        return hash('sha256', JSON.stringify(generated.files));
      });
      const previous = programs.get(generated.name);
      if (previous) {
        await step('plan source identity', () => assert.equal(previous.sourceHash, sourceHash, 'one plan hash generated different programs'));
        outcomes.push({ claim, program: previous });
        continue;
      }
      const program = { sourceHash, generated, step };
      programs.set(generated.name, program);
      outcomes.push({ claim, program, owner: true });
    } catch (error) {
      outcomes.push({ failure: error.message });
    }
  }
  const run = async ({ sourceHash, generated, step }) => {
    const start = performance.now();
    const cached = generated.name === liveProgram ? undefined : await step('read agreement cache', () => cache?.read(sourceHash));
    const work = await step('prepare evidence directory', () => {
      mkdirSync(directory, { recursive: true });
      return mkdtempSync(join(directory, '.compiler-agreement-'));
    });
    try {
      const fresh = generated.name === liveProgram && receive ? await receive(sourceHash) : undefined;
      const result = fresh ?? cached ?? await check(work, generated, sourceHash, step);
      await step('write agreement evidence', () => {
        writeFileSync(join(work, 'agreement-result.json'), JSON.stringify(result));
        const evidence = join(directory, generated.name);
        rmSync(evidence, { recursive: true, force: true });
        renameSync(work, evidence);
      });
      if (!cached && !fresh && generated.name !== liveProgram) await step('write agreement cache', () => cache?.write(result));
      if (process.env.SPARQ_QUERY_TIMINGS) {
        appendFileSync(process.env.SPARQ_QUERY_TIMINGS, JSON.stringify({
          program: generated.name, status: result.status, liveHelper: Boolean(fresh), cached: !fresh && Boolean(cached), imported: Boolean(cached?.imported), ms: performance.now() - start,
        }) + '\n');
      }
      return result;
    } finally {
      await step('clean evidence directory', () => rmSync(work, { recursive: true, force: true }));
    }
  };
  // Programs are independent of each other: each has its own directory and processes.
  // Only change execution order, never the inventory or result order. Start
  // with our own share, then work backwards from the end of the helpers'
  // queues to minimize duplication if an artifact is late.
  const all = [...programs.values()];
  const [left, right, own] = localFirst ? schedulePrograms(all, item => item.generated.name) : [[], [], all];
  // Use any remaining local work before waiting for the helper's conclusion.
  const ordered = [...own, ...left.reverse(), ...right.reverse()];
  if (receive) ordered.sort((a, b) => Number(a.generated.name === liveProgram) - Number(b.generated.name === liveProgram));
  const queue = ordered.values();
  await Promise.all(Array.from({ length: jobs }, async () => {
    for (const program of queue) {
      try { program.result = await run(program); } catch (error) { program.failure = error.message; }
    }
  }));
  const results = [], failures = [];
  for (const { claim, program, owner, failure } of outcomes) {
    if (program?.result) results.push({ case: claim.id, ...program.result });
    else if (failure || owner) failures.push(failure ?? program.failure);
  }
  if (failures.length) throw new Error(`compiler agreement failures:\n${failures.join('\n')}`);
  return results;
}

// A cold run can prepare the next native program during WebAssembly compilation.
// Each stage has a single slot. A rejected task fails its own claim, but does
// not prevent the next independent claim from running and reporting its result.
export function serialStage() {
  let ready = Promise.resolve();
  return work => {
    const result = ready.then(work);
    ready = result.then(() => {}, () => {});
    return result;
  };
}

async function context({ root, directory, nargo, bb, jobs }) {
  const pipeline = process.env.SPARQ_QUERY_PIPELINE === '1' && jobs === 1;
  const direct = work => work();
  const native = pipeline ? serialStage() : direct;
  const portable = pipeline ? serialStage() : direct;
  const summaryPath = join(directory, 'compiler-agreement.json');
  rmSync(summaryPath, { force: true });
  const { compilerControl } = await import('./compiler-control.mjs');
  const { wasmProverFits } = await import('../wasm-prover.mjs');
  const host = createRequire(import.meta.url)('../wasm/sparq_zk_query_wasm.cjs');
  await compilerControl({ directory, nargo, bb, equalArtifacts, equalKeys });
  const table = JSON.parse(readFileSync(new URL('../assets/catalogue.json', import.meta.url)));
  const manifest = JSON.parse(readFileSync(join(root, 'zk/noir-query/coverage.json')));
  const replaced = new Set();
  for (const name of readdirSync(join(root, 'zk/noir-query/coverage.d')).sort()) if (name.endsWith('.json')) {
    const fragment = JSON.parse(readFileSync(join(root, 'zk/noir-query/coverage.d', name)));
    for (const row of fragment.cases || []) { assert(!replaced.has(row.id), 'conflicting coverage fragment'); replaced.add(row.id); const index = manifest.cases.findIndex(c => c.id === row.id); assert(index >= 0); manifest.cases[index] = row; }
  }
  const corpus = JSON.parse(readFileSync(join(root, 'zk/sparql-evaluator/fixtures/conformance/cases.json')));
  corpus.cases.push(...JSON.parse(readFileSync(join(root, 'zk/noir-query', manifest.evidence.compiler_fixtures))));
  const sources = JSON.parse(readFileSync(new URL('../assets/sources.json', import.meta.url))).files;
  const crsPins = readFileSync(new URL('../assets/crs.pins.json', import.meta.url));
  const crsPoints = JSON.parse(crsPins)['bn254_g1.dat'].bytes / 64 - 1;
  const expectedStatus = circuitSize => {
    const dyadicSize = 2 ** Math.ceil(Math.log2(circuitSize));
    if (dyadicSize > crsPoints) return 'exceeds-package-crs';
    return wasmProverFits(dyadicSize) ? 'agreement' : 'bytecode-agreement-native-key';
  };
  const cacheDir = process.env.SPARQ_QUERY_AGREEMENT_CACHE;
  const incoming = process.env.SPARQ_QUERY_IMPORT_DIR;
  const imports = incoming ? ['0', '1'].map(id => join(incoming, id)) : [];
  const inputs = cacheDir && agreementCacheInputs(nargo, bb, crsPins);
  const cache = cacheDir ? agreementCache(cacheDir, inputs, expectedStatus, imports) : undefined;
  const receipt = inputs && liveReceipt(inputs, expectedStatus);
  const liveDir = process.env.SPARQ_QUERY_LIVE_OUTPUT;
  const deadline = Number(process.env.SPARQ_QUERY_LIVE_UNTIL);
  const receive = incoming && deadline ? source => receiveLive(incoming, receipt, source, deadline) : undefined;
  const check = async (work, generated, sourceHash, step) => {
    await step('stage sources', () => {
      for (const [name, text] of Object.entries(generated.files)) {
        const path = join(work, name);
        mkdirSync(dirname(path), { recursive: true });
        writeFileSync(path, text);
      }
    });
    const artifactPath = join(work, 'target', generated.name + '.json');
    const crs = new URL('../assets/crs/', import.meta.url).pathname;
    const circuitSize = await native(async () => {
      await step('native compile', () => execFile(nargo, ['compile'], { cwd: work, env: { ...process.env, RAYON_NUM_THREADS: '1' } }));
      const circuitSize = await step('native gate count', async () => { const { stdout: out } = await execFile(bb, ['gates', '-b', artifactPath, '-s', 'ultra_honk', '-t', 'noir-recursive']); return JSON.parse(out.slice(out.indexOf('{'))).functions[0].circuit_size; });
      // A program larger than the bundled CRS is beyond this package's capacity: the
      // prover refuses it, so no agreement is claimed and the summary counts it.
      if (expectedStatus(circuitSize) === 'exceeds-package-crs') return circuitSize;
      await step('native verification key', () => execFile(bb, ['write_vk', '-b', artifactPath, '-o', work, '-t', 'noir-recursive', '--crs_path', crs], { env: { ...process.env, HARDWARE_CONCURRENCY: '1' } }));
      return circuitSize;
    });
    const status = expectedStatus(circuitSize);
    const result = status => ({ status, sourceHash, circuitSize });
    if (status === 'exceeds-package-crs') return result(status);
    // Key agreement is claimed up to the WebAssembly prover bound; larger programs
    // (which that backend refuses) need ABI and bytecode agreement and a native key.
    const keyed = status === 'agreement';
    const compile = () => portable(() => execFile(process.execPath, [new URL('./compiler-agreement-case.mjs', import.meta.url).pathname, work, generated.name, join(work, 'vk'), work, ...(keyed ? [] : ['compile-only'])]));
    if (keyed) await step('WebAssembly compile and key', compile);
    else {
      // Above the prover bound the WebAssembly compiler can run out of its 32-bit
      // memory. Only that trap is tolerated, and the program keeps its native key
      // with no agreement claim; any other failure still fails the ratchet.
      let diagnostic;
      await step('WebAssembly compile', async () => {
        try { await compile(); } catch (error) {
          const match = trapPattern.exec(String(error.stderr || ''));
          if (!match || error.code !== 1 || error.signal) throw error;
          diagnostic = match[0];
        }
      });
      if (diagnostic) {
        const outcome = result(trapStatus);
        if (liveDir && generated.name === liveProgram) {
          const data = receipt.seal(outcome, readFileSync(join(work, 'vk')), diagnostic);
          mkdirSync(liveDir, { recursive: true });
          writeFileSync(join(liveDir, 'receipt.json'), JSON.stringify(data), { flag: 'wx' });
        }
        return outcome;
      }
    }
    await step('bytecode and ABI agreement', () => equalArtifacts(JSON.parse(readFileSync(join(work, 'wasm-program.json'))), JSON.parse(readFileSync(artifactPath))));
    if (keyed) await step('key agreement', () => equalKeys(readFileSync(join(work, 'wasm.vk')), readFileSync(join(work, 'vk'))));
    return result(status);
  };
  const claims = manifest.cases.filter(c => c.status === 'passing');
  const options = {
    directory,
    prepare(claim) {
      const fixture = corpus.cases.find(c => c.id === claim.id); assert(fixture, 'manifest fixture absent');
      const generated = JSON.parse(host.hostCall('testOperatorFixture', JSON.stringify({ query: fixture.query, bounds: { credentials: 1, quadsPerCredential: 16, rowsPerTable: 16 }, generateOnly: true })));
      return { name: generated.name, files: { ...sources, ...generated.files } };
    },
    check,
    receive,
    cache,
    jobs: pipeline ? 2 : jobs,
    localFirst: Boolean(incoming),
  };
  return { claims, options, summaryPath, table, crsPoints };
}

// Scheduling estimates only, never used as evidence or to select cache hits.
// Job 164779917063: the eight slowest plans, seconds including queueing;
// the other 69 averaged 77 seconds. Two slots overlap, so the coordinator's
// 38 minutes of build + proofs give each helper about 4560 slot-seconds.
const estimates = new Map([
  [liveProgram, 1800],
  ['query_03bc47154cae90f2635973fc584079e3e19b6eb6fe921055d1f4622533c0dc52', 1442],
  ['query_46436d20b1524003e3938c428923f883d3a090c395abc42d16000afa05e73436', 1199],
  ['query_560599cb4c1ca8b0ae2e46985dec5148d2af9138b4c26c568678ce007fc5b224', 1138],
  ['query_530ddb94a07f1142fa8c098862508b16ddf2b5733788e241bf1db9367a78e75b', 1103],
  ['query_5ebb86264e8ff951345bdef61044435a98c40caaf5e5af5a99b2587a3c280bda', 903],
  ['query_dfa57f9e3baa0830f40c5e311a679b1e7f4cab53d7ee3b3594126eab47b73566', 613],
  ['query_cf37e1822937a3a4389ac8b78f4b844db27b37f9c12678ec19b7548de68a85cf', 593],
]);

export function schedulePrograms(items, nameOf) {
  const buckets = [[], [], []], load = [0, 0, 4560];
  const cost = item => estimates.get(nameOf(item)) ?? 77;
  for (const item of [...items].sort((a, b) => cost(b) - cost(a))) {
    const index = load.indexOf(Math.min(...load));
    buckets[index].push(item);
    load[index] += cost(item);
  }
  return buckets;
}

export function stripePrograms(claims, prepare, stripe) {
  assert(stripe === 0 || stripe === 1, 'invalid compiler stripe');
  const unique = new Map();
  for (const claim of claims) {
    const { name } = prepare(claim);
    if (!unique.has(name)) unique.set(name, claim);
  }
  return schedulePrograms([...unique.keys()], name => name)[stripe].map(name => unique.get(name));
}

// A helper has no ledger and never writes the suite summary. Stop assigning
// work at the deadline, but finish and propagate every started comparison.
export async function precompute(inputs, stripe, deadline) {
  assert(Number.isSafeInteger(deadline), 'missing compiler deadline');
  const { claims, options } = await context(inputs);
  assert(options.cache, 'precomputation needs a cache');
  if (stripe === 'live') {
    const claim = claims.find(c => options.prepare(c).name === liveProgram);
    if (claim) {
      const [result] = await checkPrograms([claim], { ...options, cache: undefined, jobs: 1 });
      console.log('Fresh comparison', liveProgram, result.status);
    }
    return;
  }
  const selected = stripePrograms(claims, options.prepare, stripe)
    .filter(c => options.prepare(c).name !== liveProgram);
  const queue = selected.values();
  let checked = 0;
  const workers = await Promise.allSettled(Array.from({ length: options.jobs }, async () => {
    while (Date.now() < deadline) {
      const next = queue.next();
      if (next.done) return;
      const [result] = await checkPrograms([next.value], { ...options, jobs: 1 });
      if (!result.cached) checked++;
    }
  }));
  const failures = workers.filter(result => result.status === 'rejected');
  if (failures.length) throw new AggregateError(failures.map(result => result.reason), 'compiler helper failed');
  console.log(`Compiler stripe ${stripe}: ${checked} new comparisons across ${selected.length} plans`);
}

export async function agreement(inputs) {
  const { claims, options, summaryPath, table, crsPoints } = await context(inputs);
  const results = await checkPrograms(claims, options);
  assert.equal(results.length, claims.length);
  const count = status => new Set(results.filter(r => r.status === status).map(r => r.sourceHash)).size;
  const summary = { programs: { agreement: count('agreement'), bytecodeAgreementNativeKey: count('bytecode-agreement-native-key'), nativeKeyWasmCompilerTrap: count('native-key-wasm-compiler-trap'), exceedsPackageCrs: count('exceeds-package-crs') }, keyAgreementBound: 'dyadic circuit size at most the WebAssembly prover bound (2^21)', agreementBound: `dyadic circuit size at most the bundled CRS (${crsPoints} points)` };
  writeFileSync(summaryPath, JSON.stringify({ authenticated: table.compilerAgreement.authenticated, summary, cases: results }, null, 2));
  return results;
}
