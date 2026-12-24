// Research grade and not externally audited. Compiler agreement for one part of the
// corpus programs, with the case evidence format of tests/support/case_part.rs.
// Usage: SPARQ_QUERY_CASE_PART=[representative:]i/n SPARQ_QUERY_CASE_EVIDENCE=<new file>
//        node compiler-agreement-part.mjs <evidence directory>
import assert from 'node:assert/strict';
import { mkdirSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { agreement } from './compiler-agreement.mjs';

const { SPARQ_NARGO: nargo, SPARQ_BB: bb, SPARQ_QUERY_CASE_PART: part, SPARQ_QUERY_CASE_EVIDENCE: evidence } = process.env;
const [directory] = process.argv.slice(2);
assert(directory && nargo && bb && part && evidence, 'compiler agreement part arguments');
const root = fileURLToPath(new URL('../../../', import.meta.url));
mkdirSync(directory, { recursive: true });
const { results, scope, selected } = await agreement({ root, directory, nargo, bb, part });
assert(results.length > 0, 'no program was compared');
const lines = [`part ${part}`, ...scope.map(item => `scope ${item}`), ...selected.map(item => `passed ${item}`)];
writeFileSync(evidence, lines.join('\n') + '\n', { flag: 'wx' });
console.log(`Compiler agreement part ${part}: ${selected.length} of ${scope.length} programs.`);
