// @ts-check
// The package as an application uses it, through the generated bindings only:
// a verifier and a holder that share nothing but the carriers. `cases` is the
// issuer's output that `examples/cross.rs` writes to `cases.json`.

/** @typedef {typeof import('./pkg/sparq_zk_exact_wasm.js')} Api */
/**
 * @typedef {{
 *   template: Record<string, any>, issuers: string,
 *   credential: string, registration: string, seed: number[] | null,
 *   status: { url: string, purposes: string[], list: number[], bits: number } | null,
 * }} Case
 */

/** @param {boolean} ok @param {string} what */
function check(ok, what) {
  if (!ok) throw new Error(`failed: ${what}`);
}

/** @param {() => unknown} f @returns {Promise<string>} */
async function refusal(f) {
  try {
    await f();
  } catch (e) {
    if (e instanceof Error) return e.message;
  }
  return 'no error';
}

const now = () => Math.floor(Date.now() / 1000);

/** Whether this thread may sleep. Otherwise the clock below spins. */
function sleeps() {
  try {
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 1);
    return true;
  } catch {
    return false;
  }
}

/**
 * Run one case against the real clock. `margin` is the time in seconds left
 * for compiling the query and proving.
 * @param {Api} api @param {Case} input @param {number} margin
 * @returns {Promise<Record<string, number | boolean>>}
 */
export async function run(api, input, margin) {
  /** @type {Record<string, number | boolean>} */
  const report = { sleeps: sleeps() };
  /** @template T @param {string} name @param {() => T} f @returns {T} */
  const time = (name, f) => {
    const start = performance.now();
    const value = f();
    report[name] = performance.now() - start;
    return value;
  };
  const { status, seed } = input;
  const list = status && new Uint8Array(status.list);

  // Verifier. It keeps the carrier, the issuers and the session.
  const template = structuredClone(input.template);
  template.from = now() - 1;
  template.until = now() + 600;
  if (status && list) {
    template.checks.status.accepted = [
      api.statusSnapshotDigest(status.url, status.purposes, list, status.bits),
    ];
  }
  const session = crypto.getRandomValues(new Uint8Array(32));
  const created = time('create', () => api.VerifierRequest.create(JSON.stringify(template), session));
  const carrier = created.carrier();
  created.free();
  api.forgetKeys();

  // Holder.
  const request = time('read', () => api.HolderRequest.read(carrier, input.issuers));
  check(JSON.parse(request.explain()).firstFailure === null, 'the request fits');
  const wallet = new api.Wallet();
  const index = wallet.importCredential(input.credential, input.registration);
  if (seed) wallet.addHolderSecret(new Uint8Array(seed));
  if (status && list) wallet.addStatusSnapshot(status.url, status.purposes, list, status.bits);
  /** @type {string[]} */
  const shown = [];
  let started = 0;
  /** @type {import('./pkg/sparq_zk_exact_wasm.js').HolderClock} */
  const clock = {
    now,
    waitUntil(second) {
      report.prove = performance.now() - started;
      const wait = () => second * 1000 - Date.now();
      if (report.sleeps) {
        const cell = new Int32Array(new SharedArrayBuffer(4));
        while (wait() > 0) Atomics.wait(cell, 0, 0, wait());
      } else {
        while (wait() > 0);
      }
    },
  };
  /** @param {number} floor @param {number} at */
  const present = (floor, at) => {
    started = performance.now();
    return request.present(template.domain, wallet, new Uint32Array([index]), floor, at, clock, (answer) => {
      shown.push(answer);
      return true;
    });
  };
  check((await refusal(() => present(5, now() + 1))) === 'Refused', 'the floor refuses');
  const at = now() + margin;
  const presentation = present(4, at);
  check(now() === at, 'released in the agreed second');
  check(shown.length === 1 && JSON.parse(shown[0]).answer === true, 'consent saw the answer');
  report.bytes = presentation.length;
  wallet.free();
  request.free();
  api.forgetKeys();

  // Verifier again, with a store that answers later.
  /** @type {Set<string>} */
  const seen = new Set();
  /** @type {import('./pkg/sparq_zk_exact_wasm.js').AcceptOnce} */
  const store = async (challenge, from, until) => {
    await null;
    if (now() < from || now() > until) return 'window';
    const name = challenge.join();
    if (seen.has(name)) return 'replay';
    seen.add(name);
    return 'accepted';
  };
  const verifier = time('restore', () => api.VerifierRequest.restore(carrier, input.issuers, session));
  const verify = (/** @type {Uint8Array} */ bytes) => verifier.verify(bytes, template.domain, store);
  const changed = presentation.slice();
  // A character in the middle of the encoded proof.
  const middle = changed.length >> 1;
  changed[middle] = changed[middle] === 65 ? 66 : 65;
  check((await refusal(() => verify(changed))) === 'Proof', 'a changed proof is refused');
  check(seen.size === 0, 'a refused proof spends no challenge');
  const start = performance.now();
  const accepted = JSON.parse(await verify(presentation));
  report.verify = performance.now() - start;
  check(accepted.answer === true, 'accepted');
  check((await refusal(() => verify(presentation))) === 'Replay', 'a second use is refused');
  return report;
}
