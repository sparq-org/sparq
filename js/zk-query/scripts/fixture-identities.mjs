// Compare the exact programs used by compiler agreement with the native runner.
import { hash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { corpusPrograms } from './compiler-agreement.mjs';

const { claims, prepare } = corpusPrograms(fileURLToPath(new URL('../../../', import.meta.url)));
for (const claim of claims) {
  const { descriptor, generated } = prepare(claim);
  const digest = hash('sha256', JSON.stringify(generated.files));
  console.log(JSON.stringify({ descriptor, name: generated.name, planHash: generated.planHash, digest }));
}
