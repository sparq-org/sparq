// One synthetic exchange. The wallet and verifier share a process so
// the example can register a random loopback port without discovery.
import { createServer } from 'node:http';
import { once } from 'node:events';
import { randomBytes } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { start, readRequest, directPost, readPresentation } from './profile.mjs';

const domain = 'local-shop';
const now = () => Math.floor(Date.now() / 1000);
const clock = {
  now,
  waitUntil(second) {
    const cell = new Int32Array(new SharedArrayBuffer(4));
    while (Date.now() < second * 1000) Atomics.wait(cell, 0, 0, second * 1000 - Date.now());
  },
};

// One synthetic issuer and four registry members retain the same wallet
// floor as the cross fixtures. Only the first two enter this presentation.
function pair(api, base) {
  const documents = [5, 7, 11, 13].map(amount => {
    const root = `<urn:licence:${amount}>`;
    const driver = `<urn:driver:${amount}>`;
    return `${root} <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
${root} <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://licensing.example/vocab#DrivingLicence> .
${root} <https://www.w3.org/2018/credentials#issuer> <urn:authority:pair> .
${root} <https://www.w3.org/2018/credentials#credentialSubject> ${driver} .
${driver} <urn:payments:amount> "${amount}"^^<http://www.w3.org/2001/XMLSchema#integer> .
`;
  });
  const { issuers, credentials } = JSON.parse(
    api.issueCredentials('LICENCE3', 'urn:key:pair', randomBytes(32), documents));
  return {
    issuers, credentials: credentials.slice(0, 2),
    template: {
      ...base, issuers: JSON.parse(issuers), minCredentials: 2, maxCredentials: 2,
      query: 'SELECT ?amount WHERE { ?driver <urn:payments:amount> ?amount }', maxResults: 2,
    },
  };
}

function present(api, input, fields, uri, consent) {
  const carrier = readRequest(fields, domain, uri);
  const qr = JSON.parse(carrier);
  const holder = api.HolderRequest.read(carrier, input.issuers);
  const wallet = new api.Wallet();
  try {
    if (JSON.parse(holder.explain()).firstFailure !== null) throw Error('request does not fit');
    const indices = (input.credentials ?? [input]).map(({ credential, registration }) =>
      wallet.importCredential(credential, registration));
    if (input.seed) wallet.addHolderSecret(new Uint8Array(input.seed));
    if (input.status) {
      const { url, purposes, list, bits } = input.status;
      wallet.addStatusSnapshot(url, purposes, new Uint8Array(list), bits);
    }
    const at = now() + (input.template.maxCredentials === 2 ? 40 : 20);
    const bytes = holder.present(domain, wallet, new Uint32Array(indices), 4, at, clock,
      answer => consent({
        query: qr.query, issuers: qr.trustedIssuers, credentialCount: indices.length,
        holderBinding: Object.hasOwn(qr, 'holderBinding'), ...JSON.parse(answer),
      }));
    return directPost(bytes, fields.get('state'));
  } finally {
    wallet.free();
    holder.free();
  }
}

async function form(req, limit) {
  if (req.headers['content-type']?.split(';')[0] !== 'application/x-www-form-urlencoded') {
    throw Error('expected form');
  }
  const chunks = [];
  let size = 0;
  for await (const chunk of req) {
    size += chunk.length;
    if (size > limit) throw Error('form exceeds budget');
    chunks.push(chunk);
  }
  return new URLSearchParams(Buffer.concat(chunks).toString());
}

export async function exchange(dir, consent, flow = 'ask') {
  const module = pathToFileURL(resolve(dir, 'pkg/sparq_zk_exact_wasm.js'));
  const { default: api } = await import(module.href);
  if (!['ask', 'bound-select', 'pair-select'].includes(flow)) throw Error('expected ask, bound-select or pair-select');
  const cases = JSON.parse(await readFile(join(dir, 'cases.json'), 'utf8'));
  const input = flow === 'pair-select' ? pair(api, cases[0].template) : cases[flow === 'ask' ? 0 : 1];
  const template = { ...input.template, domain, from: now() - 1, until: now() + 600 };
  if (flow === 'bound-select') {
    const { url, purposes, list, bits } = input.status;
    template.checks.status.accepted = [
      api.statusSnapshotDigest(url, purposes, new Uint8Array(list), bits),
    ];
    template.query = 'SELECT ?v WHERE { { ?s <https://schema.org/birthDate> ?v } UNION { ?s <urn:payments:amount> ?v } }';
    template.maxResults = 2;
  }
  const state = randomBytes(32).toString('base64url');
  const session = randomBytes(32);
  const verifier = api.VerifierRequest.create(JSON.stringify(template), session);
  const seen = new Set();
  const acceptOnce = async (challenge, from, until) => {
    if (now() < from || now() > until) return 'window';
    const key = Buffer.from(challenge).toString('hex');
    if (seen.has(key)) return 'replay';
    seen.add(key);
    return 'accepted';
  };

  const server = createServer();
  try {
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    const base = 'http://127.0.0.1:' + server.address().port;
    const uri = base + '/answer';
    const carrier = verifier.carrier();
    const fields = start(carrier, uri, state);
    const { maxPresentationBytes } = JSON.parse(Buffer.from(carrier));
    let accepted;
    server.on('request', async (req, res) => {
      res.setHeader('Cache-Control', 'no-store');
      try {
        if (req.method === 'GET' && req.url === '/request') {
          res.setHeader('Content-Type', 'application/x-www-form-urlencoded');
          return res.end(fields.toString());
        }
        if (req.method !== 'POST' || req.url !== '/answer') return res.writeHead(404).end();
        // Percent encoding expands a byte to at most three bytes, plus the wrapper.
        const post = await form(req, 3 * maxPresentationBytes + 1024);
        const bytes = readPresentation(post, state, maxPresentationBytes);
        accepted = JSON.parse(await verifier.verify(bytes, domain, acceptOnce));
        res.setHeader('Content-Type', 'application/json');
        res.end('{}');
      } catch {
        res.writeHead(400).end();
      }
    });

    const request = await fetch(base + '/request', { redirect: 'error' });
    if (!request.ok) throw Error('request failed');
    const body = present(api, input, new URLSearchParams(await request.text()), uri, consent);
    const response = await fetch(uri, { method: 'POST', body, redirect: 'error' });
    if (!response.ok) throw Error('answer refused');
    await response.json();
    if (accepted.session !== 'u' + session.toString('base64url')) throw Error('wrong session');
    const result = flow === 'ask' ? { answer: accepted.answer } : { select: accepted.select };
    return { ...result, acceptedChallenges: seen.size };
  } finally {
    server.close();
    server.closeAllConnections();
    verifier.free();
  }
}

if (import.meta.main) {
  const flow = process.argv[3] ?? 'ask';
  console.dir(await exchange(process.argv[2], ({ query, issuers, answer, select, holderBinding, credentialCount }) => {
    console.dir({ query, issuers: issuers.map(entry => entry.issuer), holderBinding, credentialCount,
      result: select ?? answer }, { depth: null });
    if (flow === 'pair-select') return credentialCount === 2 && Boolean(select);
    return flow === 'ask' ? answer === true : holderBinding && Boolean(select);
  }, flow), { depth: null });
}
