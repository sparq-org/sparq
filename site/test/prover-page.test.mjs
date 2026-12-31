// Only the prover page may load the service worker that isolates a page (src/lib/prover-page.ts):
// a page that loads it has to load twice.
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";

const { PROVER_PAGE, isProverPage, isolationScopes } = await import("../src/lib/prover-page.ts");

const SRC = new URL("../src/", import.meta.url).pathname;
const sources = readdirSync(SRC, { recursive: true })
  .filter((file) => /\.tsx?$/.test(file))
  .map((file) => ({ file, text: readFileSync(join(SRC, file), "utf8") }));

test("the prover page is recognised in every form a link can have", () => {
  for (const href of [PROVER_PAGE, `${PROVER_PAGE}/`, `${PROVER_PAGE}/#proof`, `${PROVER_PAGE}?a=b`]) {
    assert.equal(isProverPage(href), true, href);
  }
  for (const href of ["/", "/showcase/mpc-100k", `${PROVER_PAGE}-2`, "/examples#/showcase/zk-car-hire"]) {
    assert.equal(isProverPage(href), false, href);
  }
});

test("the worker covers the prover page, the scripts, and no other page", () => {
  assert.deepEqual(isolationScopes(), [`/sparq${PROVER_PAGE}/`, "/sparq/_next/static/"]);
});

test("only the prover page puts the worker's script on the page", () => {
  const loaders = sources.filter(({ text }) => /src=\{isolationWorkerUrl\(\)\}/.test(text));
  assert.deepEqual(loaders.map(({ file }) => file), ["app/showcase/zk-car-hire/page.tsx"]);
  const named = sources.filter(({ text }) => /["'`][^"'`\n]*coi-serviceworker\.js/.test(text));
  assert.deepEqual(named.map(({ file }) => file), ["lib/prover-page.ts"]);
});
