// Research grade and not externally audited. Local approval only.
import { createHash, randomBytes, webcrypto } from 'node:crypto';
import { isCryptoKey } from 'node:util/types';

const domain = Buffer.from('sparq/zk-query/device-holder/v1\0');
const algorithm = { name: 'ECDSA', hash: 'SHA-256' };

/** Bind a trusted local verification key to a device's raw P-256 signing operation. */
export function deviceHolder(publicKey, sign) {
  if (!isCryptoKey(publicKey) || publicKey.type !== 'public' ||
      publicKey.algorithm.name !== 'ECDSA' || publicKey.algorithm.namedCurve !== 'P-256' ||
      !publicKey.usages.includes('verify') || typeof sign !== 'function') {
    throw new TypeError('expected a P-256 verification key and signing callback');
  }
  return async function approve(request, presentation) {
    const digest = request.digest;
    const json = JSON.stringify(presentation);
    if (typeof digest !== 'string' || !/^[0-9a-f]{64}$/.test(digest) ||
        JSON.parse(json)?.requestDigest !== digest) {
      throw new TypeError('expected presentation for the stored request');
    }
    // Give the device only fixed-width fields. Keep a private copy
    // through the prompt so the verified input is independent of provider buffers.
    const bodyHash = createHash('sha256').update(json, 'utf8').digest();
    const message = Buffer.concat([domain, randomBytes(32), Buffer.from(digest, 'hex'), bodyHash]);
    try {
      const signature = await sign(new Uint8Array(message));
      if (signature instanceof Uint8Array && signature.length === 64 &&
          await webcrypto.subtle.verify(algorithm, publicKey, signature, message)) {
        return json;
      }
    } catch {
      // Device errors may contain local account or key identifiers.
    }
    throw new Error('device approval unavailable');
  };
}
