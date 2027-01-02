// The site no longer has a service worker. Browsers that were here before still run the old ones until
// the inline script of every page removes them (src/lib/retired-service-workers.ts).
import assert from "node:assert/strict";
import { test } from "node:test";

const { retireServiceWorkersScript, retiredWorkerScopes } = await import(
  "../src/lib/retired-service-workers.ts"
);

/** Run the inline script in a browser that has workers for these scopes; the ones it removed. */
async function removedScopes(scopes) {
  const removed = [];
  const registrations = scopes.map((path) => ({
    scope: `https://example.org${path}`,
    unregister: () => removed.push(path),
  }));
  const navigator = { serviceWorker: { getRegistrations: async () => registrations } };
  await new Function("navigator", `return ${retireServiceWorkersScript()}`)(navigator);
  return removed;
}

test("every worker that the site ever registered goes, and no other", async () => {
  const old = retiredWorkerScopes();
  assert.deepEqual(old, ["/sparq/", "/sparq/showcase/zk-car-hire/", "/sparq/_next/static/"]);
  assert.deepEqual(await removedScopes([...old, "/", "/sparq/app/"]), old);
});

test("a browser without service workers is left alone", () => {
  assert.doesNotThrow(() => new Function("navigator", retireServiceWorkersScript())({}));
});
