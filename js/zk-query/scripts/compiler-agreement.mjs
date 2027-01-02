// Research grade and not externally audited. Every manifest claim is visited.
import assert from 'node:assert/strict';
import { hash, randomUUID } from 'node:crypto';
import { readFileSync, readdirSync, writeFileSync, mkdirSync, mkdtempSync, renameSync, rmSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { execFile as execFileCallback, execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { isDeepStrictEqual, promisify } from 'node:util';

const execFile = promisify(execFileCallback);

// Compare the whole artifact, but keep the assertion payload bounded.
// Node's diagnostic diff can otherwise expand every byte of both programs.
export function equalArtifacts(wasm, native) {
  assert(isDeepStrictEqual(wasm.abi, native.abi), 'compiler ABI differs');
  assert(Buffer.from(wasm.bytecode, 'base64').equals(Buffer.from(native.bytecode, 'base64')), 'compiler bytecode differs');
}
export function equalKeys(wasm, native) {
  assert(Buffer.from(wasm).equals(Buffer.from(native)), 'compiler verification key differs');
}

// The optional cache holds completed evidence only. A stale or damaged entry
// falls through to the same checks as a cold run.
export function agreementCache(directory, inputs, expectedStatus) {
  if (!directory) return;
  const keyFor = sourceHash => hash('sha256', JSON.stringify([sourceHash, ...inputs]));
  const resultDigest = (key, result) => hash('sha256', JSON.stringify([key, result]));
  const valid = result => Number.isSafeInteger(result?.circuitSize) && result.circuitSize > 0
    && result.status === expectedStatus(result.circuitSize);
  return {
    read(sourceHash) {
      const key = keyFor(sourceHash);
      try {
        const entry = JSON.parse(readFileSync(join(directory, key + '.json')));
        if (entry?.key === key && entry.result?.sourceHash === sourceHash && valid(entry.result)
          && entry.resultDigest === resultDigest(key, entry.result)) {
          const { status, circuitSize } = entry.result;
          return { status, sourceHash, circuitSize, cached: true };
        }
      } catch (error) {
        if (!(error instanceof SyntaxError) && error.code !== 'ENOENT') throw error;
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
  const files = ['./compiler-agreement.mjs', './compiler-agreement-case.mjs', './compiler-fixtures.mjs', '../package-lock.json', '../assets/toolchain.pins.json', '../internal/runtime.mjs', '../wasm-prover.mjs'];
  return [process.platform, process.arch, ...versions, hash('sha256', crsPins),
    ...files.map(name => hash('sha256', readFileSync(new URL(name, import.meta.url))))];
}

export async function checkPrograms(claims, { directory, prepare, check, cache, jobs = 1 }) {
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
    const cached = await step('read agreement cache', () => cache?.read(sourceHash));
    const work = await step('prepare evidence directory', () => {
      mkdirSync(directory, { recursive: true });
      return mkdtempSync(join(directory, '.compiler-agreement-'));
    });
    try {
      const result = cached ?? await check(work, generated, sourceHash, step);
      await step('write agreement evidence', () => {
        writeFileSync(join(work, 'agreement-result.json'), JSON.stringify(result));
        const evidence = join(directory, generated.name);
        rmSync(evidence, { recursive: true, force: true });
        renameSync(work, evidence);
      });
      if (!cached) await step('write agreement cache', () => cache?.write(result));
      return result;
    } finally {
      await step('clean evidence directory', () => rmSync(work, { recursive: true, force: true }));
    }
  };
  // Programs are independent of each other: each has its own directory and processes.
  const queue = programs.values();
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

export function corpusPrograms(root) {
  const host = createRequire(import.meta.url)('../wasm/sparq_zk_query_wasm.cjs');
  const manifest = JSON.parse(readFileSync(join(root, 'zk/noir-query/coverage.json')));
  const corpus = JSON.parse(readFileSync(join(root, 'zk/sparql-evaluator/fixtures/conformance/cases.json')));
  corpus.cases.push(...JSON.parse(readFileSync(join(root, 'zk/noir-query', manifest.evidence.compiler_fixtures))));
  const replaced = new Set();
  for (const name of readdirSync(join(root, 'zk/noir-query/coverage.d')).sort()) if (name.endsWith('.json')) {
    const fragment = JSON.parse(readFileSync(join(root, 'zk/noir-query/coverage.d', name)));
    corpus.cases.push(...(fragment.fixtures ?? []));
    for (const row of fragment.cases ?? []) {
      assert(!replaced.has(row.id), 'conflicting coverage fragment');
      replaced.add(row.id);
      const index = manifest.cases.findIndex(c => c.id === row.id);
      if (index >= 0) {
        if (row.fixture) assert.equal(row.fixture.query, undefined, 'cannot replace shared query');
        manifest.cases[index] = row;
      } else {
        assert.equal(row.fixture?.expected?.kind, 'result', 'missing local fixture');
        corpus.cases.push({ ...row.fixture, id: row.id });
        manifest.cases.push(row);
      }
    }
  }
  const fixtures = new Map();
  for (const fixture of corpus.cases) {
    assert(!fixtures.has(fixture.id), `duplicate coverage fixture: ${fixture.id}`);
    fixtures.set(fixture.id, fixture);
  }
  return {
    claims: manifest.cases.filter(c => c.status === 'passing'),
    prepare(claim) {
      const fixture = fixtures.get(claim.id);
      assert(fixture, 'manifest fixture absent');
      const { id, query, rows, quads, rows_per_table, signed_profile } = fixture;
      const descriptor = { id, query, rows, quads, rows_per_table, signed_profile };
      const generated = JSON.parse(host.hostCall('testCorpusFixture', JSON.stringify(descriptor)));
      assert.equal(generated.name, `query_${generated.planHash}`, 'fixture plan and program identity');
      return { descriptor, generated };
    },
  };
}

// Keep every n-th program in plan hash order, with all of its claims. The scope
// lists every program, so an aggregate can check that the parts add up to it.
// A `representative:i/n` part divides the bounded selection of the runs after merges.
// That scope lists only those programs and is never evidence for the full sweep.
export function selectPrograms(claims, planHash, part, representative) {
  const [, bounded, index, parts] = /^(representative:)?([1-9]\d*)\/([1-9]\d*)$/.exec(part) ?? [];
  const inScope = bounded ? claims.filter(claim => representative(claim.id)) : claims;
  const programs = Map.groupBy(inScope, claim => planHash(claim.id));
  const hashes = [...programs.keys()].sort();
  assert(Number(index) <= Number(parts) && Number(parts) <= hashes.length, `invalid program part: ${part}`);
  const item = key => `${key}=${programs.get(key).map(claim => claim.id).sort().join(',')}`;
  const selected = hashes.filter((_, n) => n % parts === index - 1);
  return { claims: selected.flatMap(key => programs.get(key)), scope: hashes.map(item), selected: selected.map(item) };
}

export async function agreement({ root, directory, nargo, bb, part, jobs }) {
  const summaryPath = join(directory, 'compiler-agreement.json');
  rmSync(summaryPath, { force: true });
  const { compilerControl } = await import('./compiler-control.mjs');
  const { wasmProverFits } = await import('../wasm-prover.mjs');
  await compilerControl({ directory, nargo, bb, equalArtifacts, equalKeys });
  const table = JSON.parse(readFileSync(new URL('../assets/catalogue.json', import.meta.url)));
  const { claims: every, prepare } = corpusPrograms(root);
  // Rust and JavaScript enumerate the fixtures independently. Compare
  // both the native plan and the exact source before using cached evidence.
  const { compilerCases } = await import('./compiler-fixtures.mjs');
  const native = new Map(compilerCases(root).map(c => [c.id, c]));
  assert.deepEqual([...native.keys()].sort(), every.map(c => c.id).sort(), 'native and WebAssembly fixture inventories differ');
  const selection = part && selectPrograms(every, id => native.get(id).planHash, part, id => native.get(id).representative);
  const claims = selection ? selection.claims : every;
  const sources = JSON.parse(readFileSync(new URL('../assets/sources.json', import.meta.url))).files;
  const crsPins = readFileSync(new URL('../assets/crs.pins.json', import.meta.url));
  const crsPoints = JSON.parse(crsPins)['bn254_g1.dat'].bytes / 64 - 1;
  const expectedStatus = circuitSize => {
    const dyadicSize = 2 ** Math.ceil(Math.log2(circuitSize));
    if (dyadicSize > crsPoints) return 'exceeds-package-crs';
    return wasmProverFits(dyadicSize) ? 'agreement' : 'bytecode-agreement-native-key';
  };
  const cacheDir = process.env.SPARQ_QUERY_AGREEMENT_CACHE;
  const cache = cacheDir ? agreementCache(cacheDir, agreementCacheInputs(nargo, bb, crsPins), expectedStatus) : undefined;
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
    await step('native compile', () => execFile(nargo, ['compile'], { cwd: work, env: { ...process.env, RAYON_NUM_THREADS: '1' } }));
    const circuitSize = await step('native gate count', async () => { const { stdout: out } = await execFile(bb, ['gates', '-b', artifactPath, '-s', 'ultra_honk', '-t', 'noir-recursive']); return JSON.parse(out.slice(out.indexOf('{'))).functions[0].circuit_size; });
    const status = expectedStatus(circuitSize);
    const result = status => ({ status, sourceHash, circuitSize });
    // A program larger than the bundled CRS is beyond this package's capacity: the
    // prover refuses it, so no agreement is claimed and the summary counts it.
    if (status === 'exceeds-package-crs') return result(status);
    await step('native verification key', () => execFile(bb, ['write_vk', '-b', artifactPath, '-o', work, '-t', 'noir-recursive', '--crs_path', crs], { env: { ...process.env, HARDWARE_CONCURRENCY: '1' } }));
    // Key agreement is claimed up to the WebAssembly prover bound; larger programs
    // (which that backend refuses) need ABI and bytecode agreement and a native key.
    const keyed = status === 'agreement';
    const compile = () => execFile(process.execPath, [new URL('./compiler-agreement-case.mjs', import.meta.url).pathname, work, generated.name, join(work, 'vk'), work, ...(keyed ? [] : ['compile-only'])]);
    if (keyed) await step('WebAssembly compile and key', compile);
    else {
      // Above the prover bound the WebAssembly compiler can run out of its 32-bit
      // memory. Only that trap is tolerated, and the program keeps its native key
      // with no agreement claim; any other failure still fails the ratchet.
      let trapped = false;
      await step('WebAssembly compile', async () => { try { await compile(); } catch (error) { if (/^WebAssembly compile: RuntimeError: (unreachable|memory access out of bounds|Out of memory)/m.test(String(error.stderr || ''))) trapped = true; else throw error; } });
      if (trapped) return result('native-key-wasm-compiler-trap');
    }
    await step('bytecode and ABI agreement', () => equalArtifacts(JSON.parse(readFileSync(join(work, 'wasm-program.json'))), JSON.parse(readFileSync(artifactPath))));
    if (keyed) await step('key agreement', () => equalKeys(readFileSync(join(work, 'wasm.vk')), readFileSync(join(work, 'vk'))));
    return result(status);
  };
  const results = await checkPrograms(claims, {
    directory,
    prepare(claim) {
      const { generated } = prepare(claim);
      const record = native.get(claim.id);
      assert.equal(generated.planHash, record.planHash, 'native and WebAssembly operator plans differ');
      assert.equal(hash('sha256', JSON.stringify(generated.files)), record.digest, 'native and WebAssembly sources differ');
      return { name: generated.name, files: { ...sources, ...generated.files } };
    },
    check,
    cache,
    jobs,
  });
  assert.equal(results.length, claims.length);
  const count = status => new Set(results.filter(r => r.status === status).map(r => r.sourceHash)).size;
  const summary = { programs: { agreement: count('agreement'), bytecodeAgreementNativeKey: count('bytecode-agreement-native-key'), nativeKeyWasmCompilerTrap: count('native-key-wasm-compiler-trap'), exceedsPackageCrs: count('exceeds-package-crs') }, keyAgreementBound: 'dyadic circuit size at most the WebAssembly prover bound (2^21)', agreementBound: `dyadic circuit size at most the bundled CRS (${crsPoints} points)` };
  writeFileSync(summaryPath, JSON.stringify({ ...(part && { part }), authenticated: table.compilerAgreement.authenticated, summary, cases: results }, null, 2));
  return selection ? { results, ...selection } : results;
}
