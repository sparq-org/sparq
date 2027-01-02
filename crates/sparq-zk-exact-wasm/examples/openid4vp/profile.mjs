// Closed local subset of site/specs/zksparql-answers-oid4vp.typ.
// Transport only. HolderRequest.read and VerifierRequest.verify remain mandatory.
import { isDeepStrictEqual } from 'node:util';

const method = 'urn:sparq:vcq:method:exact-whir:v1';
const format = 'sparql_answer';
const id = 'answer';
const decode = bytes => JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes));

// Exact's closed carriers use ASCII member names and safe integer numbers.
// Sort recursively as JCS does. Refuse any input outside this subset.
function canonical(value) {
  if (Array.isArray(value)) return '[' + value.map(canonical).join(',') + ']';
  if (value && typeof value === 'object') {
    return '{' + Object.keys(value).sort().map(key => {
      if (/[^ -~]/.test(key)) throw Error('unsupported member name');
      return JSON.stringify(key) + ':' + canonical(value[key]);
    }).join(',') + '}';
  }
  if (typeof value === 'number' && !Number.isSafeInteger(value)) throw Error('unsupported number');
  if (typeof value === 'string' && !value.isWellFormed()) throw Error('invalid Unicode');
  return JSON.stringify(value);
}

function parameters(fields) {
  return new URLSearchParams(Object.entries(fields).map(([key, value]) =>
    [key, typeof value === 'string' ? value : JSON.stringify(value)]));
}

function checkFields(actual, expected) {
  if (actual.size !== expected.size) throw Error('unexpected field count');
  for (const [key, value] of expected) {
    if (actual.get(key) !== value) throw Error('unexpected ' + key);
  }
}

function authorization(qr, responseUri, state) {
  const { challenge, domain, ...request } = qr;
  if (!challenge || !domain || !state || qr.proofMethod.length !== 1 ||
      qr.proofMethod[0].method !== method) throw Error('unsupported request');
  return parameters({
    response_type: 'vp_token', response_mode: 'direct_post', response_uri: responseUri,
    client_id: domain, nonce: challenge, state,
    client_metadata: { vp_formats_supported: { [format]: { proofMethods: [method] } } },
    dcql_query: { credentials: [{
      id, format, multiple: false, meta: { request },
      require_cryptographic_holder_binding: Object.hasOwn(request, 'holderBinding'),
    }] },
  });
}

export function start(bytes, responseUri, state) {
  const qr = decode(bytes);
  const fields = authorization(qr, responseUri, state);
  if (!Buffer.from(bytes).equals(readRequest(fields, qr.domain, responseUri))) {
    throw Error('request bytes changed');
  }
  return fields;
}

export function readRequest(fields, domain, responseUri) {
  const query = JSON.parse(fields.get('dcql_query'));
  const qr = { ...query.credentials[0].meta.request, domain, challenge: fields.get('nonce') };
  // Require the complete shape emitted by this local verifier, including
  // its pre-registered callback. Never follow a wallet-supplied URL.
  checkFields(fields, authorization(qr, responseUri, fields.get('state')));
  return Buffer.from(canonical(qr));
}

export function directPost(bytes, state) {
  const ap = decode(bytes);
  if (!Buffer.from(bytes).equals(Buffer.from(canonical(ap)))) throw Error('presentation bytes changed');
  return parameters({ state, vp_token: { [id]: [ap] } });
}

export function readPresentation(fields, state, maxBytes) {
  const token = JSON.parse(fields.get('vp_token'));
  const ap = token[id][0];
  if (!isDeepStrictEqual(token, { [id]: [ap] })) throw Error('expected one answer');
  checkFields(fields, parameters({ state, vp_token: token }));
  const bytes = Buffer.from(canonical(ap));
  if (bytes.length > maxBytes) throw Error('presentation exceeds request budget');
  return bytes;
}
