import assert from "node:assert/strict";
import { test } from "node:test";
import { fetchPlanningDescriptors } from "../src/index.ts";

test("only the descriptor GETs are made, with no credentials or redirects", async () => {
  const calls = [];
  const result = await fetchPlanningDescriptors("https://catalogue.example:8443/rdf/sparql", undefined,
    async (url, init) => {
      calls.push(url);
      assert.equal(init.method, "GET");
      assert.equal(init.credentials, "omit");
      assert.equal(init.redirect, "error");
      assert.equal(init.referrerPolicy, "no-referrer");
      assert.match(init.headers.Accept, /application\/n-triples/);
      assert.equal(init.headers.Authorization, undefined);
      return url.endsWith("void") ? new Response("<urn:d> <urn:p> 1 .") : new Response(null, { status: 400 });
    });
  assert.deepEqual(calls.sort(), [
    "https://catalogue.example:8443/.well-known/void", "https://catalogue.example:8443/rdf/sparql",
  ]);
  assert.deepEqual(result.serviceDescription, { status: "not-exposed" });
  assert.deepEqual(result.void, { status: "ok", data: "<urn:d> <urn:p> 1 ." });
});

test("invalid and mixed-content URLs, credentials and URL queries stop before fetch", async (t) => {
  globalThis.window = { location: new URL("https://workbench.example/") };
  t.after(() => { delete globalThis.window; });
  let calls = 0;
  const fetcher = () => { calls++; throw new Error("unexpected request"); };
  for (const url of ["file:///tmp/x", "urn:x", "http://catalogue.example", "https://a:b@catalogue.example",
    "https://catalogue.example/?query=ASK%20%7B%7D", "https://catalogue.example/#fragment"]) {
    await assert.rejects(fetchPlanningDescriptors(url, undefined, fetcher));
  }
  assert.equal(calls, 0);
});

test("an oversized response is refused without losing the other outcome", async () => {
  const result = await fetchPlanningDescriptors("https://example.org/sparql", undefined, async (url) =>
    url.endsWith("void") ? new Response("x".repeat(128 * 1024 + 1)) : new Response("", { status: 401 }));
  assert.equal(result.serviceDescription.status, "unauthorized");
  assert.equal(result.void.status, "error");
  assert.match(result.void.message, /exceeds/);
});

test("a successful HTML landing page is refused as a descriptor", async () => {
  const result = await fetchPlanningDescriptors("HTTPS://A.example/s", undefined, async (url) =>
    url.endsWith("/void")
      ? new Response("<urn:s> <urn:p> 1 .", { headers: { "Content-Type": "text/turtle" } })
      : new Response("<html>Welcome</html>", { headers: { "Content-Type": "Text/HTML; charset=utf-8" } }));
  assert.equal(result.serviceDescription.status, "error");
  assert.match(result.serviceDescription.message, /HTML.*Turtle/);
  assert.equal(result.void.status, "ok");
});
