#!/usr/bin/env node
// Copy the `--target web` wasm-pack output of a bundle that the package loads lazily,
// `crates/<crate>/pkg/`, into the package's own directory for it. The module named here imports
// it dynamically on the first call that needs it, so the main entry never loads it.
//
//     node scripts/copy-wasm-lazy.mjs dl|policy
//
// Node, not shell, for the same reason as scripts/copy-wasm.mjs (issue #5414): `npm run
// build` runs from the `prepare` lifecycle, which also runs on Windows.
//
// Nothing is written to stdout: this runs inside `npm pack --dry-run --json`, whose stdout
// guardrails/check-package.mjs parses as JSON.
import { cpSync, existsSync, mkdirSync, rmSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

// name: [crate, the npm script that builds it]
const BUNDLES = {
  dl: ['sparq-dl-wasm', 'build:wasm:dl'], // src/owl-dl.ts
  policy: ['sparq-policy-wasm', 'build:policy-wasm'], // src/odrl-policy.ts
};

const name = process.argv[2];
if (!Object.hasOwn(BUNDLES, name ?? '')) {
  console.error(`copy-wasm-lazy: name a bundle: ${Object.keys(BUNDLES).join(' or ')}`);
  process.exit(1);
}
const [crate, script] = BUNDLES[name];
const pkgDir = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const src = resolve(pkgDir, '..', 'crates', crate, 'pkg');
const dst = resolve(pkgDir, `wasm-${name}`);

const stem = crate.replaceAll('-', '_');
const FILES = [`${stem}.js`, `${stem}.d.ts`, `${stem}_bg.wasm`, `${stem}_bg.wasm.d.ts`];

const missing = FILES.filter((f) => !existsSync(resolve(src, f)));
if (missing.length) {
  console.error(`copy-wasm-lazy: ${src} is missing ${missing.join(', ')} — run \`npm run ${script}\` first.`);
  process.exit(1);
}
rmSync(dst, { recursive: true, force: true });
mkdirSync(dst);
for (const f of FILES) cpSync(resolve(src, f), resolve(dst, f));
