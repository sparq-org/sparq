import { readFile } from "node:fs/promises";

/** Use the same wasm-pack release files the web build copies into public/wasm. */
export async function wasm<T>(name: "core" | "policy" | "prov" | "fedclient" | "reason" | "zk-exact"): Promise<T> {
  const path = name === "core"
    ? "js/wasm/sparq_wasm"
    : `crates/sparq-${name}-wasm/pkg/sparq_${name.replace("-", "_")}_wasm`;
  const stem = new URL(`../../../${path}`, import.meta.url);
  const module = await import(`${stem.href}.js`);
  await module.default({ module_or_path: await readFile(new URL(`${stem.href}_bg.wasm`)) });
  return module;
}
