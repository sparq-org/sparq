import { ZkExactError } from './engine.js';
import { encode } from './text.js';

// Match TrustList::resolve in sparq-zk-exact/src/admission.rs.
const MAX_LIST_BYTES = 1 << 17;

async function download(url, digest, maxBytes, signal) {
  const response = await fetch(url, {
    signal,
    credentials: 'omit',
    redirect: 'error',
    referrerPolicy: 'no-referrer',
    cache: 'no-store',
  });
  if (response.status !== 200 || !response.body) {
    await response.body?.cancel();
    throw new Error('Expected a complete issuer list');
  }
  // Count decoded bytes, including when Content-Length is absent or describes compressed data.
  const buffer = new Uint8Array(maxBytes);
  let used = 0;
  const reader = response.body.getReader();
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (value.byteLength > maxBytes - used) {
        await reader.cancel();
        throw new RangeError('Issuer list exceeds maxBytes');
      }
      buffer.set(value, used);
      used += value.byteLength;
    }
  } finally {
    reader.releaseLock();
  }
  const bytes = buffer.subarray(0, used);
  const actual = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
  if (encode(actual) !== digest) throw new Error('Issuer list digest mismatch');
  return bytes;
}

/** A single private copy of public issuer keys. The application supplies both trusted pins. */
export function openTrustListCache({ maxBytes }) {
  if (!Number.isSafeInteger(maxBytes) || maxBytes <= 0 || maxBytes > MAX_LIST_BYTES) {
    throw new RangeError('Invalid issuer list byte budget');
  }
  let entry;
  let loading = false;
  return {
    async load(url, digest, signal) {
      if (typeof url !== 'string' || new URL(url).protocol !== 'https:') {
        throw new TypeError('Expected a trusted HTTPS issuer list URL');
      }
      if (typeof digest !== 'string' || !/^u[A-Za-z0-9_-]{43}$/.test(digest)) {
        throw new TypeError('Expected a multibase u SHA-256 digest');
      }
      signal?.throwIfAborted();
      if (entry?.url !== url || entry.digest !== digest) {
        if (loading) throw new ZkExactError('Busy');
        loading = true;
        try {
          const bytes = await download(url, digest, maxBytes, signal);
          signal?.throwIfAborted();
          entry = { url, digest, bytes };
        } finally {
          loading = false;
        }
      }
      return { url, content: encode(entry.bytes) };
    },
  };
}
