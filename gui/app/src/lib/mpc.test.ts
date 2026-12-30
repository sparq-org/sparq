import assert from "node:assert/strict";
import { test } from "node:test";
import type { WasmModule } from "@sparq/client";
import { wasm } from "../../test-support/wasm.js";
import {
  graphQuery, inGraph, jointAnswer, MPC_QUESTIONS, MPC_SAMPLE, SAMPLE_GRAPHS, type MpcModule,
} from "./mpc.js";

const [{ Store }, api] = await Promise.all([wasm<WasmModule>("core"), wasm<MpcModule>("mpc")]);

function graphs(trig: string, names: string[]) {
  const store = Store.loadDataset(trig, "trig");
  try {
    return names.map((name): [string, string] => [name, inGraph(store.queryQuads(graphQuery(name)), name)]);
  } finally {
    store.free();
  }
}
const sample = graphs(MPC_SAMPLE, SAMPLE_GRAPHS);

test("the example questions about the sample have the right answers", () => {
  const results = MPC_QUESTIONS.map(({ sparql }) => jointAnswer(api, sparql, sample));
  assert.deepEqual(results.map(({ rows }) => rows), [
    [['"true"^^xsd:boolean']],
    [['"108000"^^xsd:integer']],
    [['"4"^^xsd:integer']],
    [['"Food"', '"58000"^^xsd:integer'], ['"Health"', '"50000"^^xsd:integer']],
  ]);
  assert.ok(results.every(({ sameAsPlain }) => sameAsPlain));
  assert.deepEqual(results[3].columns, ["?sector", "?total"]);
  assert.deepEqual(results.map(({ maxValue }) => maxValue), [100_000, 100_000, null, 100_000]);
  assert.deepEqual(results[3].groups, ['"Food"', '"Health"']);
});

test("a result names the holders and hides nothing that is public", () => {
  const { holders, parties } = jointAnswer(api, MPC_QUESTIONS[0].sparql, sample);
  assert.deepEqual(holders, [
    { graph: SAMPLE_GRAPHS[0], rows: { facts: 3, matches: 0 }, limits: { facts: 8, matches: 0 } },
    { graph: SAMPLE_GRAPHS[1], rows: { facts: 3, matches: 0 }, limits: { facts: 8, matches: 0 } },
    { graph: SAMPLE_GRAPHS[2], rows: { facts: 0, matches: 3 }, limits: { facts: 0, matches: 8 } },
  ]);
  assert.equal(parties.length, 3);
  const again = jointAnswer(api, MPC_QUESTIONS[0].sparql, sample).parties;
  parties.forEach((party, p) => party.seen.forEach((words, h) => {
    assert.ok(words.length > 0 && words.every((word) => /^[0-9a-f]{16}$/.test(word)));
    assert.notDeepEqual(words, again[p].seen[h]);
  }));
});

test("rows of two lists to match are added up", () => {
  const names = ["urn:pay", "urn:lists"];
  const { rows, holders } = jointAnswer(api, `SELECT (SUM(?n) AS ?total) WHERE {
    GRAPH ?a { ?who <urn:earns> ?n } GRAPH ?b { ?who <urn:in> <urn:x> } GRAPH ?c { ?who <urn:is> <urn:y> } }`,
  graphs(`GRAPH <urn:pay> { <urn:1> <urn:earns> 5 . <urn:2> <urn:earns> 7 . <urn:3> <urn:earns> 9 }
    GRAPH <urn:lists> { <urn:1> <urn:in> <urn:x> . <urn:2> <urn:in> <urn:x> . <urn:2> <urn:is> <urn:y> }`, names));
  assert.deepEqual(rows, [['"7"^^xsd:integer']]);
  assert.deepEqual(holders.map((holder) => holder.rows), [{ facts: 3, matches: 0 }, { facts: 0, matches: 3 }]);
  assert.equal(holders[1].limits.matches, 16);
});

test("every kind of term survives the way to a holder", () => {
  const names = ["urn:g", "urn:h"];
  const [data, wanted] = graphs(`PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
    GRAPH <urn:g> { _:b <urn:p> "a . b \\n <x> ."@en ; <urn:q> 7 . << _:b <urn:p> 1 >> <urn:r> "é" }
    GRAPH <urn:h> { <urn:x> <urn:wants> <urn:p>, <urn:q>, <urn:r>, rdf:reifies }`, names);
  const lines = data[1].trimEnd().split("\n");
  assert.equal(lines.length, 4);
  assert.ok(lines.every((line) => line.endsWith(" <urn:g> .")));
  const { rows, sameAsPlain } = jointAnswer(api, `SELECT (COUNT(*) AS ?n) WHERE {
    GRAPH ?a { ?s ?p ?o } GRAPH ?b { ?x <urn:wants> ?p } }`, [data, wanted]);
  assert.deepEqual([rows, sameAsPlain], [[['"4"^^xsd:integer']], true]);
  assert.equal(inGraph("", "urn:g"), "");
});

test("questions that the method cannot answer say why", () => {
  assert.throws(() => jointAnswer(api, "SELECT ?s WHERE { ?s ?p ?o }", sample), /not one sum or count/);
  assert.throws(() => jointAnswer(api, MPC_QUESTIONS[0].sparql, []), /1 to 16 holders/);
});
