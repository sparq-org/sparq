import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createBackend, verifyProofSync } from '../internal/runtime.mjs';

const [keyPath, proofPath, inputsPath] = process.argv.slice(2);
if (process.argv.length !== 5) throw new Error('expected VK, proof and public-input paths');
const verificationKey = readFileSync(keyPath);
const proof = readFileSync(proofPath);
const bytes = readFileSync(inputsPath);
if (bytes.length % 32) throw new Error('public inputs must contain complete field words');
const publicInputs = Array.from({ length: bytes.length / 32 }, (_, i) =>
  '0x' + bytes.subarray(i * 32, (i + 1) * 32).toString('hex'));
const pins = JSON.parse(readFileSync(new URL('../assets/crs.pins.json', import.meta.url)));
const start = performance.now();
const api = await createBackend(new URL('../assets/crs/', import.meta.url), pins, 'verify');
const node_backend_init_ms = performance.now() - start;
try {
  const verifyStart = performance.now();
  const node_verified = verifyProofSync(api, { proof, publicInputs, verificationKey });
  const node_verify_ms = performance.now() - verifyStart;
  console.log(JSON.stringify({ node_backend_init_ms, node_verify_ms, node_verified }));
  assert.equal(node_verified, true, 'bb.js rejected the native proof');
} finally {
  api.destroy();
}
