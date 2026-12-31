// Unit tests for the federation demo's data and request building (src/lib/federation.ts).
//
// The captured sample the page falls back to must be real planner output. The fixture in
// crates/sparq-fedplan-wasm/tests/fixtures/ is checked against the live planner by that crate's
// tests; here the page's copy is checked against the fixture, so neither can drift alone.
// Run via `npm run test:unit`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

import {
  DEFAULT_OPTIONS,
  FED_QUERY,
  PATTERNS,
  PREFIXES,
  SCENARIOS,
  SELECTION,
  SOURCES,
  inputProblem,
  missingPredicates,
  patternPredicate,
  planRequest,
  pruneReason,
  scenarioFor,
  withoutPredicate,
} from "../src/lib/federation.ts";

const fixture = JSON.parse(
  await readFile(
    new URL(
      "../../crates/sparq-fedplan-wasm/tests/fixtures/surface-federation.json",
      import.meta.url,
    ),
    "utf8",
  ),
);

test("the page's sample is the request the planner's captured answers belong to", () => {
  const { sources, patterns } = planRequest(SOURCES, DEFAULT_OPTIONS);
  assert.deepEqual({ sources: sources.map(withoutEmptySets), patterns }, {
    ...fixture.request,
    sources: fixture.request.sources.map(withoutEmptySets),
  });
});

function withoutEmptySets({ characteristicSets = [], ...source }) {
  return characteristicSets.length ? { characteristicSets, ...source } : source;
}

test("the page's captured answers are the planner's, preset by preset", () => {
  assert.deepEqual(
    SCENARIOS.map(({ id, options, plan }) => ({
      id,
      options,
      response: { selection: SELECTION, plan },
    })),
    fixture.scenarios.map(({ id, options, response }) => ({
      id,
      options: { ...DEFAULT_OPTIONS, ...options },
      response,
    })),
  );
});

test("the displayed query spells out the patterns that are planned", () => {
  const where = FED_QUERY.slice(FED_QUERY.indexOf("{") + 1, FED_QUERY.indexOf("}"));
  assert.deepEqual(
    where.split(" .\n").map((l) => l.trim().replace(/\s+/g, " ")).filter(Boolean),
    [...PATTERNS],
  );
  for (const i of PATTERNS.keys()) {
    const prefix = patternPredicate(i).split(":")[0];
    assert.match(FED_QUERY, new RegExp(`PREFIX ${prefix}:\\s+<${PREFIXES[prefix]}>`));
  }
});

test("options match a preset only when all three are equal", () => {
  for (const sc of SCENARIOS) assert.equal(scenarioFor({ ...sc.options }), sc);
  for (const change of [
    { requestCost: 3 },
    { streamThreshold: 1 },
    { usePredicateSelectivity: false },
  ]) {
    assert.equal(scenarioFor({ ...DEFAULT_OPTIONS, ...change }), undefined);
  }
});

test("removing a predicate removes the characteristic sets that mention it", () => {
  const [social, pubs] = SOURCES;
  const edited = withoutPredicate(social, "foaf:knows");
  assert.deepEqual(edited.partitions.map((p) => p.predicate), ["foaf:name"]);
  assert.deepEqual(edited.charSets, [social.charSets[1]]);
  assert.equal(social.partitions.length, 2, "the sample itself is unchanged");
  assert.deepEqual(missingPredicates(edited), ["dcterms:creator", "foaf:knows"]);
  assert.deepEqual(missingPredicates(pubs), ["foaf:knows"]);
  assert.match(pruneReason(2, edited), /social declares no foaf:knows partition/);
});

test("a value the planner cannot take is reported by field name", () => {
  assert.equal(inputProblem(SOURCES, DEFAULT_OPTIONS), null);
  const [social, ...rest] = SOURCES;
  const partition = (patch) => [
    { ...social, partitions: [{ ...social.partitions[0], ...patch }] },
    ...rest,
  ];
  for (const bad of [Number.NaN, -1, 1.5, 2 ** 53]) {
    assert.match(
      inputProblem(partition({ triples: bad }), DEFAULT_OPTIONS),
      /^social: foaf:name triples must be a whole number/,
    );
  }
  assert.match(
    inputProblem(partition({ distinctObjects: -1 }), DEFAULT_OPTIONS),
    /^social: foaf:name objects/,
  );
  const charSet = (patch) => [
    { ...social, charSets: [{ ...social.charSets[0], ...patch }] },
    ...rest,
  ];
  assert.match(
    inputProblem(charSet({ subjects: 0.5 }), DEFAULT_OPTIONS),
    /^social: \{foaf:name, foaf:knows\} subjects must be a whole number/,
  );
  assert.match(
    inputProblem(charSet({ avgMultiplicity: [1, Number.NaN] }), DEFAULT_OPTIONS),
    /foaf:knows per subject must be a number/,
  );
  assert.equal(inputProblem(charSet({ avgMultiplicity: [1, 2.5] }), DEFAULT_OPTIONS), null);
  for (const [key, name] of [
    ["requestCost", "Request cost"],
    ["streamThreshold", "Streaming threshold"],
  ]) {
    for (const bad of [Number.NaN, -1]) {
      const problem = inputProblem(SOURCES, { ...DEFAULT_OPTIONS, [key]: bad });
      assert.ok(problem.startsWith(`${name} must be a number`), problem);
    }
  }
});
