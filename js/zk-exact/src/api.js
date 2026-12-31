// The public functions, the same for Node and browsers. `spawn` starts the platform's worker.
import { Engine, ZkExactError } from './engine.js';
import { encode } from './text.js';

/** The one credential type that the engine supports. */
const LICENCE = 'https://licensing.example/vocab#DrivingLicence';
const MAX_PRESENTATION = 1 << 20;

/** Whole UTC seconds. */
export const now = () => Math.floor(Date.now() / 1000);

async function sleepUntil(second) {
  for (let left; (left = second * 1000 - Date.now()) > 0; ) {
    await new Promise((resolve) => setTimeout(resolve, Math.min(left, 2 ** 31 - 1)));
  }
}

const sha256 = async (text) =>
  encode(new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text))));

/** Names a credential by its claims, so signing the same claims again changes nothing. */
export const credentialKey = ({ credential }) => sha256(JSON.parse(credential).document);

/**
 * What the record of queries compares. Two requests are the same query only if they agree in
 * everything that can change the answer or lead to a refusal, for the same credentials.
 */
async function recorded({ query, document }, credentials, maxQueries) {
  const { challenge, domain, validFrom, validUntil, ...asked } = document;
  const keys = [...new Set(await Promise.all(credentials.map(credentialKey)))].sort();
  return { credentials: keys, id: await sha256(JSON.stringify([asked, keys])), query, maxQueries };
}

const withDefaults = (template) => ({
  from: now(),
  maxBytes: MAX_PRESENTATION,
  minCredentials: 1,
  maxCredentials: 1,
  allowedTypes: [LICENCE],
  ...template,
});

function verifier(engine, { store } = {}) {
  if (typeof store?.accept !== 'function') throw new TypeError('store.accept is missing');
  return {
    explain: (template) => engine.call('explain', withDefaults(template)),
    async request(template) {
      const full = withDefaults(template);
      const { domain, issuers, trustList } = full;
      const carrier = await engine.call('request', full);
      return { carrier, domain, ...(trustList ? { trustList } : { issuers }) };
    },
    verify: ({ carrier, domain, issuers, trustList }, presentation) =>
      engine.call('verify', { carrier, domain, issuers, trustList, presentation }, (entry) =>
        store.accept(entry),
      ),
    pinIssuers: async (url, issuers) => ({
      url,
      content: encode(await engine.call('pinIssuers', { url, issuers })),
    }),
    statusDigest: (list) => engine.call('statusDigest', list),
    close: () => engine.close(),
  };
}

const holder = (engine, { record } = {}) => ({
  commitment: (seed) => engine.call('commitment', seed),
  read: (carrier, { issuers, trustList }) => engine.call('read', { carrier, issuers, trustList }),
  async present(carrier, { releaseAt, consent, maxQueries, ...input }) {
    // Mistakes in the caller's own code. Nothing here depends on the request or the wallet.
    if (!Number.isSafeInteger(releaseAt)) throw new TypeError('releaseAt is not a whole second');
    if (!(Number.isSafeInteger(input.minRegistry) && input.minRegistry > 0)) {
      throw new TypeError('minRegistry is not a positive whole number');
    }
    if (typeof consent !== 'function') throw new TypeError('consent is not a function');
    if (record && !(Number.isSafeInteger(maxQueries) && maxQueries > 0)) {
      throw new TypeError('maxQueries is not a positive whole number');
    }

    const admit = async (request) =>
      !record || record.admit(await recorded(request, input.credentials, maxQueries));
    const start = now();
    const candidate = (async () => {
      // This also checks that both seconds are in order and inside the request's window.
      const { request, answer, presentation } = await engine.call(
        'prepare',
        { ...input, carrier, releaseAt, now: start },
        admit,
      );
      return (await consent({ request, answer })) === true ? presentation : undefined;
    })().catch(() => undefined);
    // Success and every refusal leave in the same second. A decision that comes later is a refusal.
    const presentation = await Promise.race([candidate, sleepUntil(releaseAt)]);
    await sleepUntil(releaseAt);
    if (presentation === undefined || now() !== releaseAt) throw new ZkExactError('Refused');
    return presentation;
  },
  close: () => engine.close(),
});

export function parties(spawn) {
  const open = async (role, options, maxPending) => {
    const engine = new Engine(spawn, maxPending);
    const party = role(engine, options);
    try {
      await engine.call('ready');
      return party;
    } catch (error) {
      engine.close();
      throw error;
    }
  };
  const once = (op) => async (input) => {
    const engine = new Engine(spawn);
    try {
      return await engine.call(op, input);
    } finally {
      engine.close();
    }
  };
  return {
    openVerifier: (options) => open(verifier, options, options?.maxPending),
    openHolder: (options) => open(holder, options),
    issue: once('issue'),
    signStatusList: once('signStatusList'),
  };
}
