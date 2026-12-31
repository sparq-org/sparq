// One synthetic ASK exchange. The wallet and verifier share a process so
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

function present(api, input, fields, uri, consent) {
  const carrier = readRequest(fields, domain, uri);
  const qr = JSON.parse(carrier);
  const holder = api.HolderRequest.read(carrier, input.issuers);
  const wallet = new api.Wallet();
  try {
    if (JSON.parse(holder.explain()).firstFailure !== null) throw Error('request does not fit');
    const index = wallet.importCredential(input.credential, input.registration);
    const at = now() + 15;
    const bytes = holder.present(domain, wallet, new Uint32Array([index]), 4, at, clock,
      answer => consent({ query: qr.query, issuers: qr.trustedIssuers, ...JSON.parse(answer) }));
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

export async function exchange(dir, consent) {
  const module = pathToFileURL(resolve(dir, 'pkg/sparq_zk_exact_wasm.js'));
  const { default: api } = await import(module.href);
  // Only the unbound synthetic ASK case produced by the sibling cross example.
  const [input] = JSON.parse(await readFile(join(dir, 'cases.json'), 'utf8'));
  const template = { ...input.template, domain, from: now() - 1, until: now() + 600 };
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
    return { answer: accepted.answer, acceptedChallenges: seen.size };
  } finally {
    server.close();
    server.closeAllConnections();
    verifier.free();
  }
}

if (import.meta.main) {
  console.log(await exchange(process.argv[2], ({ query, issuers, answer }) => {
    console.log({ query, issuers: issuers.map(entry => entry.issuer), answer });
    return answer === true;
  }));
}
