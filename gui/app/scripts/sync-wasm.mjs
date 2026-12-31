// [OPUS-4.8] sq-ixc3.8 — copy the lean sparq wasm bundle into public/wasm/ for the in-tab
// engine the operational workbench runs. Source of truth is the wasm-pack `--target web`
// output `js/`'s `build:wasm` produces (crates/sparq-wasm → js/wasm). Run after that build.
//
// The workbench loads these as plain static assets from /public at runtime (via the
// @sparq/client loader, which keys its asset URLs off NEXT_PUBLIC_BASE_PATH), so they must live
// in public/. The core SPARQL + SHACL engine is REQUIRED; the tier-b W-reason bundle (below) is
// OPTIONAL (the Inference tool degrades honestly without it).
//
// [SONNET-4.6] sq-b66fc — content-hashing added: every .js/.wasm runtime file gets
// a hashed copy written alongside the unhashed original, and a wasm-manifest.json is
// emitted to public/wasm/ so the @sparq/client resolveWasmAsset() loader can request
// content-addressed URLs (defeating GitHub Pages' ~10 min max-age after redeployment).
import { mkdir, copyFile, access, rm, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  hashFile,
  hashedName,
} from "../../../packages/sparq-client/scripts/hash-asset.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const src = join(here, "..", "..", "..", "js", "wasm");
const dest = join(here, "..", "public", "wasm");
// [FABLE-5] sq-qgkwy.2 — RUNTIME files only (glue + wasm). The wasm-pack `.d.ts` files are
// build-time TypeScript declarations nothing fetches at runtime; everything under public/ is
// copied verbatim into out/ and then into the Tauri bundle + the hosted web deploy, so copying
// them here shipped ~46 KiB of dead bytes per build. Type-checking reads js/wasm/ directly.
const files = ["sparq_wasm.js", "sparq_wasm_bg.wasm"];

/** Remove a stale non-runtime file an OLDER sync may have left in public/wasm/. */
async function rmStale(...paths) {
  for (const p of paths) {
    await rm(p, { force: true });
  }
}

try {
  await access(join(src, "sparq_wasm_bg.wasm"));
} catch {
  console.error(
    `[sync-wasm] ${src}/sparq_wasm_bg.wasm not found.\n` +
      `Build it first:  (cd ../../js && npm ci && npm run build:wasm)`,
  );
  process.exit(1);
}

await mkdir(dest, { recursive: true });
for (const f of files) {
  await copyFile(join(src, f), join(dest, f));
}
await rmStale(join(dest, "sparq_wasm.d.ts"));
console.log(`[sync-wasm] copied ${files.length} files → public/wasm/`);

// [SONNET-4.6] sq-b66fc — accumulate manifest entries: logicalName → hashed filename.
/** @type {Record<string, string>} */
const manifest = {};

// Hash core runtime files and write hashed copies alongside the originals.
for (const f of files) {
  const destPath = join(dest, f);
  const hash = await hashFile(destPath);
  const hashed = hashedName(f, hash);
  await copyFile(destPath, join(dest, hashed));
  manifest[f] = hashed;
}

// Each optional tool loads its own bundle on demand. Ship just the runtime files.
for (const [dir, tool] of [
  ["reason", "Inference"],
  ["text", "Full-text"],
  ["forms", "Forms"],
  ["rsp", "Streaming"],
  ["geo", "GeoSPARQL"],
  ["vectors", "Vector"],
  ["policy", "Policies"],
  ["prov", "Lineage"],
  ["fedclient", "Federated plan"],
  ["zk-exact", "ZK proofs"],
  ["mpc", "MPC"],
]) {
  const pkg = join(here, "..", "..", "..", "crates", `sparq-${dir}-wasm`, "pkg");
  const stem = `sparq_${dir.replaceAll("-", "_")}_wasm`;
  const out = join(dest, dir);
  // Never serve a previous build when this one lacks an optional bundle.
  await rm(out, { recursive: true, force: true });
  try {
    await access(join(pkg, `${stem}_bg.wasm`));
  } catch {
    console.warn(
      `[sync-wasm] ${tool} unavailable. Build it with (cd ../../js && npm run build:${dir}-wasm)`,
    );
    if (process.env.SPARQ_REQUIRE_ALL_BUNDLES === "1") process.exit(1);
    continue;
  }
  await mkdir(out, { recursive: true });
  for (const f of [`${stem}.js`, `${stem}_bg.wasm`]) {
    const file = join(out, f);
    await copyFile(join(pkg, f), file);
    const hashed = hashedName(f, await hashFile(file));
    await copyFile(file, join(out, hashed));
    manifest[`${dir}/${f}`] = hashed;
  }
  console.log(`[sync-wasm] copied ${tool} → public/wasm/${dir}/`);
}

// [SONNET-4.6] sq-b66fc — write the manifest. Same contract as the site sync: maps
// each logical runtime filename (relative to public/wasm/) to its content-hashed copy.
// The @sparq/client resolveWasmAsset() loader reads this once and caches it; falls back
// to the unhashed name when absent (Tauri local disk / dev mode).
const manifestPath = join(dest, "wasm-manifest.json");
await writeFile(manifestPath, JSON.stringify(manifest, null, 2) + "\n", "utf8");
console.log(
  `[sync-wasm] wrote wasm-manifest.json with ${Object.keys(manifest).length} entries → public/wasm/`,
);
