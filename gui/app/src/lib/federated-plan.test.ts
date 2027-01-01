import assert from "node:assert/strict";
import { test } from "node:test";
import type { FedClientModule } from "@sparq/client";
import { wasm } from "../../test-support/wasm.js";
import {
  type AskStep, EMPTY_SOURCE, joinTree, mergeDescriptors, operations, planFederation, requestGroups, SAMPLE_QUERY,
  SAMPLE_SOURCES, type SourceDraft,
} from "./federated-plan.js";

const api = await wasm<FedClientModule>("fedclient");
const JOIN = SAMPLE_QUERY.replace(/OPTIONAL { (.*) }/, "$1");

function firstStep(query: string, sources: SourceDraft[]) {
  return planFederation(api, query, sources).steps[0] as AskStep;
}

test("the editable three-interface example plans offline with real discovery and pushdown", (t) => {
  const network = t.mock.method(globalThis, "fetch", () => { throw new Error("unexpected request"); });
  const { sources, steps } = planFederation(api, JOIN, SAMPLE_SOURCES);
  assert.equal(network.mock.callCount(), 0);
  const result = steps[0] as AskStep;
  assert.ok(result.plan);
  assert.deepEqual(result.selection.map((p) => p.kept.map((c) => c.source)), [[0], [0], [1], [2]]);
  assert.deepEqual(result.selection[0].pruned, [1, 2]);
  const [endpoint, bindings, triples] = result.requests;
  assert.deepEqual(endpoint.patterns, [0, 1]);
  assert.deepEqual(endpoint.pushedFilters, [0]);
  assert.deepEqual(endpoint.localFilters, [1]);
  assert.match(endpoint.query, /<urn:title>.*<urn:year>.*FILTER/);
  assert.doesNotMatch(endpoint.query, /LIMIT|ORDER BY/);
  assert.equal(sources[1].bindBlockSize, 12);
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

test("a source with everything gets the whole query, others are asked in steps", () => {
  const sources = [SAMPLE_SOURCES[0]];
  const query = `SELECT ?title (COUNT(?year) AS ?n) {
    ?s <urn:title> ?title OPTIONAL { ?s <urn:year> ?year } } GROUP BY ?title LIMIT 3`;
  const { steps } = planFederation(api, query, sources);
  assert.equal(steps.length, 1);
  const [whole] = steps as AskStep[];
  assert.equal(whole.plan, null);
  assert.equal(whole.requests.length, 1);
  assert.match(whole.requests[0].query, /OPTIONAL .* GROUP BY \?title LIMIT 3$/);
  const noStats = { ...EMPTY_SOURCE, url: "https://example.org/sparql" };
  const multiple = planFederation(api, query, [...sources, noStats]).steps;
  assert.equal(multiple.length, 3);
  const [titles, years, rest] = multiple;
  assert.ok("requests" in titles && "requests" in years && "local" in rest);
  assert.deepEqual([titles.requests.length, titles.values], [2, []]);
  assert.deepEqual([years.requests.length, years.values], [2, ["s"]]);
  assert.deepEqual(requestGroups(titles.requests).map((r) => r.sources), [[0, 1]]);
  const local = operations(rest.local);
  assert.deepEqual(local[0], { operator: "OPTIONAL", inputs: [0, 1] });
  assert.match(local[1].operator, /^GROUP BY \?title: \(COUNT/);
  assert.equal(local.at(-1)?.operator, "LIMIT 3");
  assert.throws(() => planFederation(api, "INSERT DATA { <urn:a> <urn:b> 1 }", sources), /SPARQL Update/);
});

test("operators run from the inside out, and only branches are nested", () => {
  const filter = { operator: "FILTER", parts: [{ step: 1 }] };
  const union = { operator: "UNION", parts: [{ step: 0 }, { operator: "DISTINCT", parts: [filter] }] };
  assert.deepEqual(operations({ operator: "LIMIT", parts: [union] }), [
    { operator: "UNION", inputs: [0, [{ operator: "FILTER", inputs: [1] }, { operator: "DISTINCT", inputs: [] }]] },
    { operator: "LIMIT", inputs: [] },
  ]);
  assert.deepEqual(operations({ operator: "VALUES", parts: [] }), [{ operator: "VALUES", inputs: [] }]);
});

test("brTPF binding limits must be positive integers", () => {
  for (const maxBindings of ["0", "-1", "1.2", "NaN", "4294967296"]) {
    assert.throws(() => planFederation(api, SAMPLE_QUERY, [{ ...SAMPLE_SOURCES[1], maxBindings }]), /binding count/);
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
  const result = firstStep(JOIN, sources);
  assert.ok(result.plan);
  assert.deepEqual(result.selection[0].kept.map((c) => c.estimatedRows), [1, null]);
  const tree = joinTree(result.plan.root);
  assert.equal(tree.estimated, null);
  assert.match(tree.operator, /No statistics/);
  assert.doesNotMatch(tree.operator, /estimated cost/);
  assert.equal(result.plan.estimatedCost, null);
});

test("planner normalizes the scheme and host before discovery", () => {
  const source = { ...EMPTY_SOURCE, url: "HTTPS://A.example/s" };
  const result = planFederation(api, SAMPLE_QUERY, [source]);
  assert.equal(result.sources[0].url, "https://a.example/s");
});
