import assert from "node:assert/strict";
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { pathToFileURL } from "node:url";
import { loadGeoDataset, loadVectorDataset } from "../src/index.ts";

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
  ]) {
    const stem = `${name}/sparq_${name}_wasm`;
    manifest[`${stem}.js`] = `${name}-test.js`;
    manifest[`${stem}_bg.wasm`] = `${name}-test.wasm`;
    await mkdir(join(dir, "wasm", name));
    await writeFile(join(dir, "wasm", name, `${name}-test.js`), `
      let calls = 0;
      export class ${key} {
        constructor() { this.calls = calls; }
      }
      export default ({ module_or_path }) => {
        if (module_or_path.href !== "${base}/wasm/${name}/${name}-test.wasm") throw Error("wrong URL");
        if (++calls === 1) throw Error("unavailable");
      };
    `);
    await assert.rejects(load(base), /unavailable/);
    const [first, second] = await Promise.all([load(base), load(base)]);
    assert.equal(first, second);
    assert.equal(first.name, key);
    assert.notEqual(new first(), new second());
    assert.equal(new first().calls, 2);
  }
});
