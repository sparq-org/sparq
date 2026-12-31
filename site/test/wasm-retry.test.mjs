// A browser may remember a failed import for the life of the page. Trying again then only helps
// with a new address, so every demo that loads a bundle of its own has to ask for one.
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { test } from "node:test";

import { loadReasoner } from "../src/lib/reason-wasm.ts";
import { loadPlanner } from "../src/lib/sparq-fedplan-wasm.ts";
import { loadPolicyEngine } from "../src/lib/sparq-policy-wasm.ts";
import { loadRsp } from "../src/lib/sparq-rsp-wasm.ts";
import { loadTextSearch } from "../src/lib/sparq-text-wasm.ts";

const LOADERS = {
  "fedplan/sparq_fedplan_wasm": loadPlanner,
  "policy/sparq_policy_wasm": loadPolicyEngine,
  "reason/sparq_reason_wasm": loadReasoner,
  "rsp/sparq_rsp_wasm": loadRsp,
  "text/sparq_text_wasm": loadTextSearch,
};

test("a demo whose bundle failed to load asks for a new address the next time", async (t) => {
  const asked = [];
  const hooks = registerHooks({
    resolve(specifier, context, next) {
      if (!specifier.startsWith("/sparq/wasm/")) return next(specifier, context);
      asked.push(specifier);
      return { url: new URL(specifier, "glue://site").href, format: "module", shortCircuit: true };
    },
    load(url, context, next) {
      if (!url.startsWith("glue:")) return next(url, context);
      if (!url.includes("?")) throw new Error("not reachable");
      // Only the address counts here, so one module stands in for every bundle.
      const source = `
        export const Reasoner = {}, Rsp = {}, TextSearch = {};
        export default async () => {};`;
      return { format: "module", source, shortCircuit: true };
    },
  });
  globalThis.window = { location: { origin: "https://example.org" } };
  t.after(() => {
    hooks.deregister();
    delete globalThis.window;
  });

  for (const [stem, load] of Object.entries(LOADERS)) {
    await assert.rejects(load(), stem);
    const bundle = await load();
    assert.equal(await load(), bundle, `${stem} is loaded once`);
    assert.deepEqual(asked.splice(0), [`/sparq/wasm/${stem}.js`, `/sparq/wasm/${stem}.js?retry=1`]);
  }
});
