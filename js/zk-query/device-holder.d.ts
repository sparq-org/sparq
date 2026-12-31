/** Research grade and not externally audited. No remote evidence of device custody. */
import type { webcrypto } from 'node:crypto';
import type { Request, Presentation } from './index.js';

/**
 * Use a trusted local key and device-backed ECDSA/SHA-256 provider.
 * Sign the supplied bytes and return a 64-byte IEEE P1363 signature.
 * The returned function resolves to the unchanged presentation JSON on local approval.
 */
export function deviceHolder(
  publicKey: webcrypto.CryptoKey,
  sign: (message: Uint8Array) => Promise<Uint8Array>,
): (request: Request, presentation: Presentation) => Promise<string>;
