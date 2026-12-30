import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  accessSync, closeSync, constants, existsSync, fsyncSync, lstatSync, mkdtempSync,
  openSync, readFileSync, realpathSync, rmSync, truncateSync, writeSync,
} from 'node:fs';
import { basename, delimiter, dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = realpathSync(fileURLToPath(new URL('../../../', import.meta.url)));
const assets = fileURLToPath(new URL('../assets/', import.meta.url));
const child = fileURLToPath(new URL('./paper-bench-case.mjs', import.meta.url));
const schema = 'sparq.noir-paper-bench-node.v1';
const sha256 = value => createHash('sha256').update(value).digest('hex');

function options(args) {
  const result = { backend: 'native', runId: new Date().toISOString() };
  for (let i = 0; i < args.length; i++) {
    const flag = args[i];
    if (flag === '--resume') { result.resume = true; continue; }
    const keys = { '--backend': 'backend', '--out': 'out', '--only': 'only', '--reps': 'reps', '--run-id': 'runId' };
    if (!Object.hasOwn(keys, flag) || i + 1 === args.length) throw new Error(`invalid option ${flag}`);
    result[keys[flag]] = args[++i];
  }
  if (!['native', 'wasm'].includes(result.backend) || !result.out) throw new Error('--out and a native or wasm backend are required');
  result.reps = Number(result.reps ?? (result.backend === 'native' ? 5 : 3));
  if (!Number.isSafeInteger(result.reps) || result.reps < 1) throw new Error('--reps requires a positive integer');
  return result;
}

function tool(name) {
  const configured = process.env[`SPARQ_${name.toUpperCase()}`];
  if (configured) return realpathSync(configured);
  for (const path of (process.env.PATH ?? '').split(delimiter)) {
    const file = resolve(path, name);
    try {
      accessSync(file, constants.X_OK);
      if (lstatSync(realpathSync(file)).isFile()) return realpathSync(file);
    } catch (error) {
      if (!['ENOENT', 'ENOTDIR', 'EACCES'].includes(error.code)) throw error;
    }
  }
  throw new Error(`${name} is missing from PATH`);
}

function externalOutput(path) {
  const absolute = resolve(path);
  let output;
  try {
    output = realpathSync(absolute);
  } catch (error) {
    if (error.code !== 'ENOENT') throw error;
    if (lstatSync(absolute, { throwIfNoEntry: false })?.isSymbolicLink()) throw new Error('output has a dangling symbolic link');
    output = join(realpathSync(dirname(absolute)), basename(absolute));
  }
  const fromRoot = relative(root, output);
  if (!fromRoot || (!fromRoot.startsWith('..' + sep) && fromRoot !== '..' && !isAbsolute(fromRoot))) {
    throw new Error('measurement output must be outside the repository');
  }
  return output;
}

function command(exe, args) {
  try { return execFileSync(exe, args, { cwd: root, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim(); }
  catch { return null; }
}

function procValues(path, field) {
  return readFileSync(path, 'utf8').split('\n').flatMap(line => {
    const end = line.indexOf(':');
    return end >= 0 && line.slice(0, end).trim() === field ? [line.slice(end + 1).trim()] : [];
  });
}

function environment(nargo, bb) {
  const dirty = command('git', ['status', '--porcelain']);
  return {
    git_commit: command('git', ['rev-parse', 'HEAD']), git_dirty: dirty === null ? null : Boolean(dirty),
    nargo_version: command(nargo, ['--version']), bb_version: command(bb, ['--version']),
    node_version: process.version, rustc_version: command('rustc', ['-V']),
    kernel: command('uname', ['-r']), cpu_model: procValues('/proc/cpuinfo', 'model name')[0] ?? null,
    logical_cpu_count: procValues('/proc/cpuinfo', 'processor').length,
    mem_total_kib: Number(procValues('/proc/meminfo', 'MemTotal')[0]?.split(/\s+/)[0]),
    hostname: command('hostname', []), machine_note: process.env.SPARQ_BENCH_MACHINE_NOTE ?? null,
    rayon_num_threads: process.env.RAYON_NUM_THREADS ?? '1',
    hardware_concurrency: process.env.HARDWARE_CONCURRENCY ?? '1',
  };
}

const load = () => Number(readFileSync('/proc/loadavg', 'utf8').split(' ')[0]);
const key = (name, type, backend, rep) => JSON.stringify([name, type, backend, rep]);

function timed(dir, executable, args, env) {
  const time = join(dir, 'time');
  rmSync(time, { force: true });
  const output = spawnSync('/usr/bin/time', ['-q', '-o', time, '-f', '%e %M', executable, ...args], {
    cwd: root, env: { ...env, LC_ALL: 'C' }, encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe', 'pipe'], maxBuffer: 16 * 1024 * 1024,
  });
  const [wall, rss] = existsSync(time) ? readFileSync(time, 'utf8').trim().split(/\s+/).map(Number) : [];
  return { ...output, wall: wall ?? null, rss: rss ?? null };
}

function checkProcess(output) {
  if (output.error) throw output.error;
  if (output.status !== 0) throw new Error(`child failed (${output.signal ?? output.status}): ${output.stderr}${output.stdout}`);
}

function collectGates(record, entry, bb, directory, env) {
  const artifact = join(assets, entry.acir);
  if (sha256(readFileSync(artifact)) !== entry.acirSha256) throw new Error('catalogue ACIR digest mismatch');
  const output = timed(directory, bb, ['gates', '-v', '-t', 'noir-recursive', '-b', artifact], env);
  record.gates_s = output.wall;
  record.gates_max_rss_kib = output.rss;
  checkProcess(output);
  const { functions } = JSON.parse(output.stdout);
  if (!Array.isArray(functions) || !functions.length ||
    functions.some(f => !Number.isSafeInteger(f.circuit_size) || !Number.isSafeInteger(f.acir_opcodes))) {
    throw new Error('invalid bb gates output');
  }
  record.gates_functions = functions;
  record.gates_circuit_size = functions.reduce((total, f) => total + f.circuit_size, 0);
  record.gates_acir_opcodes = functions.reduce((total, f) => total + f.acir_opcodes, 0);
  record.status = 'ok';
}

function complete(record) {
  if (record.status !== 'ok' || record.error || record.skip_reason || record.refusal) return false;
  if (record.record_type === 'gates') return record.gates_circuit_size > 0;
  return record.record_type === 'proof' && record.verified === true && record.proof_bytes > 0 &&
    record.answer_matches === true && record.engine_answer_matches === true;
}

function collectProof(record, type, rep, directory, env) {
  const output = timed(directory, process.execPath, [child, record.case_id, type, String(rep)], env);
  record.node_wall_s = output.wall;
  record.node_max_rss_kib = output.rss;
  checkProcess(output);
  Object.assign(record, JSON.parse(output.output[3]));
}

function readPrior(path) {
  const bytes = existsSync(path) ? readFileSync(path) : Buffer.alloc(0);
  const boundary = bytes.lastIndexOf(10) + 1;
  const records = bytes.subarray(0, boundary).toString('utf8').split('\n')
    .filter(line => line.trim()).map(line => JSON.parse(line));
  const last = bytes.subarray(boundary).toString('utf8');
  if (!last.trim()) return { trailingNewline: !last, records };
  try {
    records.push(JSON.parse(last));
    return { trailingNewline: false, records };
  } catch (error) {
    if (!(error instanceof SyntaxError)) throw error;
    // Keep every complete record after an interrupted append.
    truncateSync(path, boundary);
    return { trailingNewline: true, records };
  }
}

function main() {
  if (process.argv.includes('--help')) {
    console.log('node paper-bench.mjs --out FILE [--backend native|wasm] [--reps N] [--only NAME,...] [--resume] [--run-id ID]');
    return;
  }
  const config = options(process.argv.slice(2));
  const output = externalOutput(config.out);
  const table = JSON.parse(readFileSync(join(assets, 'catalogue.json')));
  const only = config.only === undefined ? null : new Set(config.only.split(','));
  // These later examples are outside the paper fixture set.
  const later = ['released-bindings', 'bgp-poseidon2'];
  const entries = table.entries.filter(({ example }) => !later.includes(example.name) && (!only || only.has(example.name)));
  if (!entries.length || (only && entries.length !== only.size)) throw new Error('--only contains an unknown catalogue entry');
  const bb = tool('bb'), nargo = tool('nargo');
  const env = {
    ...process.env, SPARQ_BB: bb, SPARQ_NARGO: nargo,
    RAYON_NUM_THREADS: process.env.RAYON_NUM_THREADS ?? '1',
    HARDWARE_CONCURRENCY: process.env.HARDWARE_CONCURRENCY ?? '1',
  };
  const machine = environment(nargo, bb);
  const prior = readPrior(output);
  const completed = new Set();
  for (const record of prior.records) {
    if (record.schema === schema && record.schema_revision === 3 && complete(record)) {
      if (record.record_type === 'gates' || config.resume) {
        completed.add(key(record.case_id, record.record_type, record.backend, record.rep));
      }
    }
  }
  const fd = openSync(output, 'a', 0o600);
  const directory = mkdtempSync('/tmp/sparq-paper-node-');
  try {
    if (!prior.trailingNewline) writeSync(fd, '\n');
    for (const entry of entries) {
      const example = entry.example;
      const record = (record_type, backend, rep, measure) => {
        const id = key(example.name, record_type, backend, rep);
        if (completed.has(id)) return;
        const value = {
          schema, schema_revision: 3, run_id: config.runId, suite: `catalogue-node-${backend ?? 'gates'}`,
          case_id: example.name, query_id: example.name, query: example.query,
          query_sha256: sha256(example.query), plan_hash: entry.planHash,
          program_sha256: entry.acirSha256, vk_sha256: entry.vkSha256,
          driver: backend === 'native' ? 'Node catalogue API with native nargo+bb'
            : backend === 'wasm' ? 'Node catalogue API with bb.js' : 'native bb gates',
          peak_rss_scope: 'GNU time maximum RSS for the measured child process, not summed',
          credentials: example.bounds.credentials, quads_per_credential: example.bounds.quadsPerCredential,
          rows_per_table: example.bounds.rowsPerTable, credential_quad_bounds: example.credentialQuadBounds ??
            Array(example.bounds.credentials).fill(example.bounds.quadsPerCredential),
          table_row_bounds: example.envelope?.tableRowBounds ?? null,
          opening_profile: example.envelope?.openingProfile ?? 'solid',
          envelope: Object.fromEntries(['holder', 'status', 'validity', 'freshness'].map(feature => [feature, Boolean(example.envelope?.[feature])])),
          wasm_proving: entry.wasmProving, variant: 'honest', record_type, backend, rep, status: 'failed',
          environment: { ...machine, timestamp_utc: new Date().toISOString(), load_1m_start: load() },
        };
        try {
          measure(value);
          if (!complete(value) && !(value.status === 'skipped' && value.skip_reason)) {
            throw new Error(value.error || 'incomplete benchmark measurement');
          }
        }
        catch (error) { value.status = 'failed'; value.error = error.stack || String(error); }
        value.environment.load_1m_end = load();
        writeSync(fd, JSON.stringify(value) + '\n');
        fsyncSync(fd);
        console.error(example.name, record_type, rep ?? '', value.status);
        if (value.status === 'failed') process.exitCode = 1;
        if (value.status === 'ok') completed.add(id);
      };
      record('gates', null, null, value => collectGates(value, entry, bb, directory, env));
      for (let rep = 0; rep < config.reps; rep++) {
        record('proof', config.backend, rep, value => collectProof(value, config.backend, rep, directory, env));
      }
    }
  } finally {
    closeSync(fd);
    rmSync(directory, { recursive: true, force: true });
  }
}

main();
