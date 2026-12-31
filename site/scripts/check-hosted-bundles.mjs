#!/usr/bin/env node
// #7031, #1974 — guard the lazy bundles of the self-hosted ESM entry. `/wasm/sparq.js` (from
// scripts/bundle-wasm-esm.mjs) exports `checkOwlDl` and `openOdrlPolicy`, which import the glue
// of their bundle dynamically; that glue then fetches its `.wasm` next to itself. All of it must
// be deployed with the entry (scripts/sync-wasm.mjs copies it), or the first call fails.
//
// Usage: node scripts/check-hosted-bundles.mjs [dir]   (default: public/wasm; Pages passes out/wasm)
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const dir = resolve(process.argv[2] ?? join(here, "..", "public", "wasm"));
const entry = join(dir, "sparq.js");
// The two bundles, as the entry imports them, without the extension.
const bundles = ["./sparq_dl_wasm", "./policy/sparq_policy_wasm"];

const files = bundles.flatMap((b) => [join(dir, `${b}.js`), join(dir, `${b}_bg.wasm`)]);
const failures = [entry, ...files].filter((f) => !existsSync(f)).map((f) => `missing ${f}`);
if (failures.length === 0) {
  const imports = readFileSync(entry, "utf8").matchAll(/import\(\s*["']([^"']+)["']\s*\)/g);
  const imported = new Set([...imports].map(([, specifier]) => specifier));
  for (const bundle of bundles) {
    if (!imported.has(`${bundle}.js`)) {
      failures.push(`${entry} does not dynamically import "${bundle}.js"`);
    }
    const wasm = `${bundle.split("/").at(-1)}_bg.wasm`;
    if (!readFileSync(join(dir, `${bundle}.js`), "utf8").includes(wasm)) {
      failures.push(`${bundle}.js does not load "${wasm}" relative to itself`);
    }
  }
}
if (failures.length) {
  console.error(`[check-hosted-bundles] ${failures.join("\n[check-hosted-bundles] ")}`);
  process.exit(1);
}
console.log(`[check-hosted-bundles] ${dir}: sparq.js lazily imports the bundles deployed with it`);
