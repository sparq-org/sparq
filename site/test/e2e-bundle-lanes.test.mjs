// A spec gated on an optional wasm bundle skips wherever that bundle is not built. This keeps the
// nightly a11y-sweep job, which runs the whole e2e suite, building every bundle a spec asks for.
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";

const BUILD_SCRIPT = {
  "sparq_wasm_bg.wasm": "build:wasm",
  "fedplan/sparq_fedplan_wasm_bg.wasm": "build:fedplan-wasm",
  "geo/sparq_geo_wasm_bg.wasm": "build:geo-wasm",
  "vectors/sparq_vectors_wasm_bg.wasm": "build:vectors-wasm",
  "reason/sparq_reason_wasm_bg.wasm": "build:reason-wasm",
  "rsp/sparq_rsp_wasm_bg.wasm": "build:rsp-wasm",
  "text/sparq_text_wasm_bg.wasm": "build:text-wasm",
};

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");

test("the nightly e2e job builds every bundle a spec is gated on", () => {
  const job = read("../../.github/workflows/nightly-full-sweep.yml")
    .split(/^ {2}(?=[\w-]+:$)/m)
    .find((section) => section.startsWith("a11y-sweep:"));
  assert.match(job, /^ +run: npm run test:e2e$/m);

  const required = new Set(
    readdirSync(new URL("../e2e/", import.meta.url))
      .filter((name) => name.endsWith(".spec.ts"))
      .flatMap((name) => [...read(`../e2e/${name}`).matchAll(/requiresBundle\("([^"]+)"\)/g)])
      .map((match) => match[1]),
  );
  assert.deepEqual([...required].sort(), Object.keys(BUILD_SCRIPT).sort());
  for (const bundle of required) {
    const script = BUILD_SCRIPT[bundle];
    assert.match(job, new RegExp(`npm run ${script}$`, "m"), `${bundle} needs ${script}`);
  }
  // python-notebook.spec.ts looks for its files outside public/wasm/.
  assert.match(job, /^ +bundle: python$[^]*^ +npm run sync-python$/m);
});
