// The operations that run in the worker, over the bindings of `sparq-zk-exact-wasm`.
import { bytes, decode } from './text.js';

const text = (value) => new TextDecoder().decode(value);

/** Call `use` and free the binding objects that it opened, also after an error. */
function scoped(use) {
  const open = [];
  const keep = (object) => (open.push(object), object);
  const free = () => open.splice(0).forEach((object) => object.free());
  try {
    const result = use(keep);
    if (typeof result?.then === 'function') return result.finally(free);
    free();
    return result;
  } catch (error) {
    // A trapped instance cannot free anything, and its worker ends.
    if (!crashed(error)) free();
    throw error;
  }
}

/** The bindings report errors as plain `Error`. A trap or a wrong argument type is something else. */
const crashed = (error) => Object.getPrototypeOf(error) !== Error.prototype;

/**
 * The bindings return the name of the session that an answer counts for. Here the caller keeps each
 * request in that session itself and passes it to `verify`, so the name is always the same.
 */
const SESSION = new Uint8Array(32);

const list = ({ url, purposes, list, bits }) => [url, purposes, list, bits];

function received(api, { carrier, issuers, trustList }) {
  return trustList
    ? api.HolderRequest.readPinned(bytes(carrier), decode(trustList.content))
    : api.HolderRequest.read(bytes(carrier), JSON.stringify(issuers));
}

/** The members of a checked request that a person decides on, and the whole document. */
function describe(request) {
  const document = JSON.parse(text(request.carrier()));
  const { dataConditions = [], pseudonym } = document.proofMethod[0].parameters;
  return {
    query: document.query,
    domain: document.domain,
    from: Date.parse(document.validFrom) / 1000,
    until: Date.parse(document.validUntil) / 1000,
    conditions: dataConditions,
    ...(pseudonym && { pseudonym }),
    document,
  };
}

const operations = {
  ready() {},

  issue: (api, { schema, method, seed, documents }) => {
    const { issuers, credentials } = JSON.parse(api.issueCredentials(schema, method, seed, documents));
    return { issuers: JSON.parse(issuers), credentials };
  },
  signStatusList: (api, { issuers, seed, asOf, expires, ...status }) =>
    api.signStatusList(JSON.stringify(issuers), seed, ...list(status), asOf, expires),
  commitment: (api, seed) => api.holderMultikey(seed),
  statusDigest: (api, status) => api.statusSnapshotDigest(...list(status)),
  pinIssuers: (api, { url, issuers }) => api.pinIssuers(url, JSON.stringify(issuers)),
  explain: (api, template) => JSON.parse(api.explainTemplate(JSON.stringify(template))),

  request: (api, template) =>
    scoped((keep) => {
      const request = keep(api.VerifierRequest.create(JSON.stringify(template), SESSION));
      return text(request.carrier());
    }),

  verify: (api, { carrier, issuers, trustList, domain, presentation }, ask) =>
    scoped(async (keep) => {
      const store = (challenge, from, until, pseudonym) =>
        ask({ challenge, from, until, ...(pseudonym && { pseudonym }) });
      const { VerifierRequest } = api;
      const request = keep(
        trustList
          ? VerifierRequest.restorePinned(bytes(carrier), decode(trustList.content), SESSION)
          : VerifierRequest.restore(bytes(carrier), JSON.stringify(issuers), SESSION),
      );
      const { session, ...accepted } = JSON.parse(
        await request.verify(bytes(presentation), domain, store, store),
      );
      return accepted;
    }),

  read(api, input) {
    try {
      return scoped((keep) => describe(keep(received(api, input))));
    } finally {
      api.forgetKeys();
    }
  },

  /**
   * Prove without waiting and without releasing anything. The clock given to the bindings stands
   * still at `now` and then jumps to `releaseAt`, so they check the request's window and return as
   * soon as the proof is made. The holder's side waits for the decision and the real second.
   *
   * `ask` admits the query before anything depends on the wallet, because a refusal can answer
   * something too. A request that came from another origin does not count as a query.
   */
  async prepare(api, input, ask) {
    try {
      return await scoped(async (keep) => {
        const request = keep(received(api, input));
        const shown = describe(request);
        if (shown.domain !== input.origin || (await ask(shown)) !== true) throw new Error('Refused');
        const wallet = keep(new api.Wallet());
        const { credentials, holderSecrets = [], statusLists = [], pseudonymUse } = input;
        const selection = credentials.map((c) => wallet.importCredential(c.credential, c.registration));
        for (const seed of holderSecrets) wallet.addHolderSecret(seed);
        for (const status of statusLists) wallet.addStatusSnapshot(...list(status));
        let second = input.now;
        let answer;
        const presentation = request.present(
          input.origin,
          wallet,
          new Uint32Array(selection),
          input.minRegistry,
          input.releaseAt,
          { now: () => second, waitUntil: (at) => void (second = at) },
          (evidence) => ((answer = JSON.parse(evidence)), true),
          {
            allowConditions: input.allowConditions === true,
            ...(pseudonymUse !== undefined && { chooseUse: () => pseudonymUse }),
          },
        );
        return { request: shown, answer, presentation: text(presentation) };
      });
    } finally {
      api.forgetKeys();
    }
  },
};

/** The worker's side of `Engine`. `started` resolves to the bindings once they are loaded. */
export function serve(started, post) {
  const answers = new Map();
  return async ({ id, op, input, answer }) => {
    if (op === undefined) {
      answers.get(id)(answer);
      answers.delete(id);
      return;
    }
    const ask = (question) =>
      new Promise((resolve) => {
        answers.set(id, resolve);
        post({ id, question });
      });
    try {
      post({ id, value: await operations[op](await started, input, ask) });
    } catch (error) {
      post(crashed(error) ? { fatal: true, error: String(error) } : { id, error: error.message });
    }
  };
}
