// [OPUS-4.8] sq-8thu — copy the lean sparq wasm bundle into public/wasm/ for the
// live REPL. Source of truth is the wasm-pack `--target web` output that `js/`'s
// `build:wasm` produces (crates/sparq-wasm → js/wasm). Run after that build.
//
// Kept out of the bundler: the REPL loads these as plain static assets from
// /public at runtime (see src/lib/sparq-wasm.ts), so they must live in public/.
//
// [SONNET-4.6] sq-b66fc — content-hashing added: every .js/.wasm runtime file gets
// a hashed copy written alongside the unhashed original, and a wasm-manifest.json is
// emitted to public/wasm/ so the @sparq/client resolveWasmAsset() loader can request
// content-addressed URLs (defeating GitHub Pages' ~10 min max-age after redeployment).
import { mkdir, copyFile, access, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  hashFile,
  hashedName,
} from "../../packages/sparq-client/scripts/hash-asset.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const src = join(here, "..", "..", "js", "wasm");
const dest = join(here, "..", "public", "wasm");
// Runtime files (.js + .wasm) are content-hashed; .d.ts files are dev-only declarations
// that nothing fetches at runtime — do NOT hash them.
const runtimeFiles = ["sparq_wasm.js", "sparq_wasm_bg.wasm"];
const devFiles = ["sparq_wasm.d.ts"];
const files = [...runtimeFiles, ...devFiles];

try {
  await access(join(src, "sparq_wasm_bg.wasm"));
} catch {
  console.error(
    `[sync-wasm] ${src}/sparq_wasm_bg.wasm not found.\n` +
      `Build it first:  (cd ../js && npm ci && npm run build:wasm)`,
  );
  process.exit(1);
}

await mkdir(dest, { recursive: true });
for (const f of files) {
  await copyFile(join(src, f), join(dest, f));
}
console.log(`[sync-wasm] copied ${files.length} files → public/wasm/`);

// [SONNET-4.6] sq-b66fc — accumulate manifest entries: logicalName → hashed filename.
// The logical name is the subdirectory-relative path (e.g. "sparq_wasm.js" for the
// core bundle, "reason/sparq_reason_wasm.js" for the W-reason tier-b bundle).
/** @type {Record<string, string>} */
const manifest = {};

// Hash core runtime files and write hashed copies alongside the originals.
for (const f of runtimeFiles) {
  const destPath = join(dest, f);
  const hash = await hashFile(destPath);
  const hashed = hashedName(f, hash);
  await copyFile(destPath, join(dest, hashed));
  manifest[f] = hashed;
}

// #7031 — also sync the OWL 2 DL bundle behind `checkOwlDl` (crates/sparq-dl-wasm, built
// into js/wasm-dl by `js/`'s `build:wasm:dl`). The self-hosted ESM entry /wasm/sparq.js
// (scripts/bundle-wasm-esm.mjs) imports it dynamically as the sibling `./sparq_dl_wasm.js`, and
// that glue fetches `sparq_dl_wasm_bg.wasm` next to itself, so both are copied into public/wasm/
// unhashed, like the main glue the entry imports. OPTIONAL: when it has not been built, WARN
// and skip; `checkOwlDl` from the hosted entry then rejects with a load error.
const dlSrc = join(here, "..", "..", "js", "wasm-dl");
const dlFiles = ["sparq_dl_wasm.js", "sparq_dl_wasm_bg.wasm"];
try {
  await access(join(dlSrc, "sparq_dl_wasm_bg.wasm"));
  for (const f of dlFiles) {
    await copyFile(join(dlSrc, f), join(dest, f));
  }
  console.log(`[sync-wasm] copied ${dlFiles.length} files → public/wasm/ (OWL 2 DL)`);
} catch {
  console.warn(
    `[sync-wasm] OWL 2 DL bundle not found at ${dlSrc}; checkOwlDl from /wasm/sparq.js will\n` +
      `            not load. Build it:  (cd ../js && npm run build:wasm:dl)`,
  );
}

// The lazy-loaded demo bundles. Each lives in its own crate and is NOT part of the published
// @sparq-org/sparq package, so its wasm-pack output is copied from the crate's own pkg/ into
// public/wasm/<dir>/. All are OPTIONAL: when one has not been built (a quick `next dev`),
// WARN and skip; the demo that needs it then shows its own load-failure or fallback state.
const demoBundles = [
  {
    // Forward-chaining inference with proof trees (sq-0po6).
    label: "W-reason",
    crate: "sparq-reason-wasm",
    dir: "reason",
    page: "/surface/inference",
    build: "build:reason-wasm",
  },
  {
    // The windowed RSP-QL stream processor (sq-11zy).
    label: "W-rsp",
    crate: "sparq-rsp-wasm",
    dir: "rsp",
    page: "/surface/streaming-rsp",
    build: "build:rsp-wasm",
  },
  {
    // The BM25 inverted index + `text:` magic predicates (sq-xoxu).
    label: "W-text",
    crate: "sparq-text-wasm",
    dir: "text",
    page: "/surface/full-text",
    build: "build:text-wasm",
  },
  {
    // The federated source-selection and join planner.
    label: "federation planner",
    crate: "sparq-fedplan-wasm",
    dir: "fedplan",
    page: "/surface/federation",
    build: "build:fedplan-wasm",
  },
  {
    label: "GeoSPARQL",
    crate: "sparq-geo-wasm",
    dir: "geo",
    page: "/surface/geosparql",
    build: "build:geo-wasm",
  },
  {
    label: "Vector search",
    crate: "sparq-vectors-wasm",
    dir: "vectors",
    page: "/surface/vector",
    build: "build:vectors-wasm",
  },
];

for (const { label, crate, dir, page, build } of demoBundles) {
  const pkg = join(here, "..", "..", "crates", crate, "pkg");
  const stem = crate.replaceAll("-", "_");
  const runtime = [`${stem}.js`, `${stem}_bg.wasm`];
  const bundleFiles = [...runtime, `${stem}.d.ts`];
  try {
    await access(join(pkg, `${stem}_bg.wasm`));
  } catch {
    console.warn(
      `[sync-wasm] ${label} bundle not found at ${pkg}; ${page} will not\n` +
        `            run live. Build it:  (cd ../js && npm run ${build})`,
    );
    continue;
  }
  const bundleDest = join(dest, dir);
  await mkdir(bundleDest, { recursive: true });
  for (const f of bundleFiles) {
    await copyFile(join(pkg, f), join(bundleDest, f));
  }
  console.log(
    `[sync-wasm] copied ${bundleFiles.length} files → public/wasm/${dir}/ (${label})`,
  );
  for (const f of runtime) {
    const destPath = join(bundleDest, f);
    const hashed = hashedName(f, await hashFile(destPath));
    await copyFile(destPath, join(bundleDest, hashed));
    manifest[`${dir}/${f}`] = hashed;
  }
}

// The ODRL evaluator behind the usage-control demo on /capabilities (crates/sparq-policy-wasm,
// built by `js/`'s `build:policy-wasm`) → public/wasm/policy/, from where `openOdrlPolicy` of the
// self-hosted ESM entry /wasm/sparq.js loads it too. Optional like the two above: without
// it the demo shows its captured decisions.
const policySrc = join(here, "..", "..", "crates", "sparq-policy-wasm", "pkg");
const policyDest = join(dest, "policy");
const policyRuntime = ["sparq_policy_wasm.js", "sparq_policy_wasm_bg.wasm"];

try {
  await access(join(policySrc, "sparq_policy_wasm_bg.wasm"));
  await mkdir(policyDest, { recursive: true });
  for (const f of policyRuntime) {
    const destPath = join(policyDest, f);
    await copyFile(join(policySrc, f), destPath);
    const hashed = hashedName(f, await hashFile(destPath));
    await copyFile(destPath, join(policyDest, hashed));
    manifest[`policy/${f}`] = hashed;
  }
  console.log(`[sync-wasm] copied ${policyRuntime.length} files → public/wasm/policy/ (policy)`);
} catch {
  console.warn(
    `[sync-wasm] policy bundle not found at ${policySrc}; the usage-control demo will not\n` +
      `            run live. Build it:  (cd ../js && npm run build:policy-wasm)`,
  );
}

// [SONNET-4.6] sq-b66fc — write the manifest. The manifest maps each logical runtime
// filename (relative to public/wasm/, e.g. "sparq_wasm.js") to its content-hashed copy
// (just the filename, not the full path). The @sparq/client resolveWasmAsset() loader
// reads this once and caches it to resolve content-addressed URLs, falling back to the
// unhashed name when the manifest is absent (dev mode / Tauri / local disk).
const manifestPath = join(dest, "wasm-manifest.json");
await writeFile(manifestPath, JSON.stringify(manifest, null, 2) + "\n", "utf8");
console.log(
  `[sync-wasm] wrote wasm-manifest.json with ${Object.keys(manifest).length} entries → public/wasm/`,
);
