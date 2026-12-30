import assert from "node:assert/strict";
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { pathToFileURL } from "node:url";
import { loadGeoDataset, loadVectorDataset, loadPolicyModule, loadProvModule, loadFedClientModule } from "../src/index.ts";

test("dataset loaders resolve both assets, retry failures and share only initialization", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "datasets-"));
  const base = pathToFileURL(dir).href;
  const manifest = {};
  t.after(async () => {
    delete globalThis.window;
    await rm(dir, { recursive: true, force: true });
  });
  globalThis.window = { location: new URL("tauri://localhost/") };
  t.mock.method(globalThis, "fetch", async (url) => {
    assert.equal(url, `${base}/wasm/wasm-manifest.json`);
    return { ok: true, json: async () => manifest };
  });
  await mkdir(join(dir, "wasm"));
  await writeFile(join(dir, "package.json"), '{"type":"module"}');
  for (const [name, key, load] of [
    ["geo", "GeoDataset", loadGeoDataset],
    ["vectors", "VectorDataset", loadVectorDataset],
    ["policy", "Policy", loadPolicyModule],
    ["prov", "derive", loadProvModule],
    ["fedclient", "plan", loadFedClientModule],
  ]) {
    const stem = `${name}/sparq_${name}_wasm`;
    manifest[`${stem}.js`] = `${name}-test.js`;
    manifest[`${stem}_bg.wasm`] = `${name}-test.wasm`;
    await mkdir(join(dir, "wasm", name));
    await writeFile(join(dir, "wasm", name, `${name}-test.js`), `
      window.${name} ??= 0;
      export class ${key} {
        constructor() { this.calls = window.${name}; this.url = import.meta.url; }
        query(text) {
          if (text === "trap") throw new WebAssembly.RuntimeError();
          throw new Error("invalid query");
        }
        free() { throw Error("called broken instance"); }
      }
      export default ({ module_or_path }) => {
        if (module_or_path.href !== "${base}/wasm/${name}/${name}-test.wasm") throw Error("wrong URL");
        if (++window.${name} === 1) throw Error("unavailable");
      };
    `);
    await assert.rejects(load(base), /unavailable/);
    const [first, second] = await Promise.all([load(base), load(base)]);
    assert.equal(first, second);
    const Constructor = (name === "geo" || name === "vectors") ? first : first[key];
    assert.equal(Constructor.name, key);
    assert.notEqual(new Constructor(), new Constructor());
    assert.equal(new Constructor().calls, 2);
    const dataset = new Constructor();
    assert.equal(dataset.url, `${base}/wasm/${name}/${name}-test.js?retry=1`);
    assert.throws(() => dataset.query("bad"), /invalid query/);
    assert.equal(await load(base), first);
    assert.throws(() => dataset.query("trap"), /reload the page/i);
    dataset.free();
    const fresh = await load(base);
    assert.notEqual(fresh, first);
    const Fresh = (name === "geo" || name === "vectors") ? fresh : fresh[key];
    assert.equal(new Fresh().url, `${base}/wasm/${name}/${name}-test.js?retry=2`);
  }
});

test("a failed glue evaluation is retried with a fresh URL and the original wasm", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "glue-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const path = join(dir, "hashed-abc123.mjs");
  const url = pathToFileURL(path).href;
  await writeFile(path, `
    if (!import.meta.url.includes("?retry=")) throw Error("404");
    export let wasm;
    export default ({ module_or_path }) => { wasm = module_or_path; };
    export const source = import.meta.url;
  `);
  const { initWasm } = await import("../src/index.ts");
  await assert.rejects(initWasm(url, "fixed.wasm"), /404/);
  const mod = await initWasm(url, "fixed.wasm");
  assert.equal(mod.source, url + "?retry=1");
  assert.equal(mod.wasm, "fixed.wasm");
});
