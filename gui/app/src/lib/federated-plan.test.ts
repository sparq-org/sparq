import assert from "node:assert/strict";
import { test } from "node:test";
import type { FedClientModule } from "@sparq/client";
import { wasm } from "../../test-support/wasm.js";
import {
  EMPTY_SOURCE, joinTree, mergeDescriptors, planFederation, SAMPLE_SELECT, SAMPLE_SOURCES,
} from "./federated-plan.js";

const api = await wasm<FedClientModule>("fedclient");

test("the editable three-interface example plans offline with real discovery and pushdown", (t) => {
  const network = t.mock.method(globalThis, "fetch", () => { throw new Error("unexpected request"); });
  const result = planFederation(api, SAMPLE_SELECT, SAMPLE_SOURCES);
  assert.equal(network.mock.callCount(), 0);
  assert.deepEqual(result.selection.map((p) => p.kept.map((c) => c.source)), [[0], [0], [1], [2]]);
  assert.deepEqual(result.selection[0].pruned, [1, 2]);
  const [endpoint, bindings, triples] = result.requests;
  assert.deepEqual(endpoint.patterns, [0, 1]);
  assert.deepEqual(endpoint.pushedFilters, [0]);
  assert.deepEqual(endpoint.localFilters, [1]);
  assert.match(endpoint.query, /<urn:title>.*<urn:year>.*FILTER/);
  assert.doesNotMatch(endpoint.query, /LIMIT|ORDER BY/);
  assert.equal(result.sources[1].bindBlockSize, 12);
  for (const request of [bindings, triples]) {
    assert.equal(request.fragment, true);
    assert.equal(request.patterns.length, 1);
    assert.deepEqual(request.pushedFilters, []);
  }
  const tree = joinTree(result.plan.root);
  assert.match(tree.operator, /join · estimated cost/);
  assert.equal(tree.actual, null);
  assert.equal(tree.nanos, null);
  assert.equal(tree.qError, null);
  assert.equal(tree.estimated, result.plan.root.estimatedRows);
  assert.equal(tree.children.length, 2);
  assert.match(tree.children[1].operator, /^Pattern \d+$/);
});

test("a pushed exclusive query uses the declared language, other constructs are named", () => {
  const sources = [SAMPLE_SOURCES[0]];
  const select = "SELECT ?title { ?s <urn:title> ?title } ORDER BY ?title LIMIT 3";
  const result = planFederation(api, select, sources);
  assert.match(result.requests[0].query, /ORDER BY \?title LIMIT 3$/);
  const noStats = { ...EMPTY_SOURCE, url: "https://example.org/sparql" };
  const multiple = planFederation(api, select, [...sources, noStats]);
  assert.equal(multiple.requests.length, 2);
  assert.ok(multiple.requests.every((r) => !r.exclusive && !r.query.includes("LIMIT")));
  assert.throws(() => planFederation(api, "SELECT * { ?s ?p ?o OPTIONAL { ?s ?q ?b } }", sources),
    /OPTIONAL is not supported/);
});

test("brTPF binding limits must be positive integers", () => {
  for (const maxBindings of ["0", "-1", "1.2", "NaN", "4294967296"]) {
    assert.throws(() => planFederation(api, SAMPLE_SELECT, [{ ...SAMPLE_SOURCES[1], maxBindings }]), /binding count/);
  }
});

test("descriptor reads keep pasted text and surface partial results", () => {
  const draft = { ...EMPTY_SOURCE, void: "my input" };
  const outcome = mergeDescriptors(draft, {
    serviceDescription: { status: "ok", data: "read once" },
    void: { status: "ok", data: "do not replace" },
  });
  assert.equal(outcome.source.void, draft.void);
  assert.equal(outcome.source.serviceDescription, "read once");
  assert.equal(draft.serviceDescription, "");
  assert.match(outcome.notice, /kept/);
  const failed = mergeDescriptors(draft, {
    serviceDescription: { status: "not-exposed" }, void: { status: "error", message: "offline" },
  });
  assert.match(failed.notice, /not exposed/);
  assert.match(failed.notice, /offline/);
  assert.deepEqual(failed.source, draft);
});

test("missing statistics stay visible through a join without hiding a real estimate of one", () => {
  const sources = [
    { ...SAMPLE_SOURCES[0], void: SAMPLE_SOURCES[0].void.replace("900", "1") },
    { ...EMPTY_SOURCE, url: "https://unknown.example/s" },
  ];
  const result = planFederation(api, SAMPLE_SELECT, sources);
  assert.deepEqual(result.selection[0].kept.map((c) => c.estimatedRows), [1, null]);
  const tree = joinTree(result.plan.root);
  assert.equal(tree.estimated, null);
  assert.match(tree.operator, /No statistics/);
  assert.doesNotMatch(tree.operator, /estimated cost/);
  assert.equal(result.plan.estimatedCost, null);
});

test("planner normalizes the scheme and host before discovery", () => {
  const source = { ...EMPTY_SOURCE, url: "HTTPS://A.example/s" };
  const result = planFederation(api, SAMPLE_SELECT, [source]);
  assert.equal(result.sources[0].url, "https://a.example/s");
});
