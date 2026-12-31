import assert from "node:assert/strict";
import { test } from "node:test";
import { demoAnswer } from "../src/lib/dataset-demo.ts";
import { GEO_QUERIES } from "../src/lib/geosparql.ts";
import { VEC_QUERIES } from "../src/lib/vector.ts";

test("only the original text can be replayed and a failed query never falls back", () => {
  for (const query of [...GEO_QUERIES, ...VEC_QUERIES]) {
    assert.deepEqual(demoAnswer(query, query.sparql).rows, query.rows);
    assert.throws(() => demoAnswer(query, "ASK {}"), /captured/);
    assert.throws(() => demoAnswer(query, query.sparql, () => { throw Error("no"); }), /no/);
  }
});

test("live answers use the edited text, selected topology mode and actual ASK value", () => {
  for (const query of GEO_QUERIES) {
    assert.equal(demoAnswer(query, "ASK {}", (text, rewrite) => {
      assert.equal(text, "ASK {}");
      assert.equal(rewrite, query.id === "rewrite-sfwithin");
      return '{"boolean":false,"head":{}}';
    }).boolean, false);
  }
});

test("live cells preserve datatypes, escaping, unbound variables and total rows", () => {
  const bindings = Array(105).fill({
    x: { type: "uri", value: "urn:x" },
    y: { type: "literal", value: '"', datatype: "urn:type" },
  });
  const answer = demoAnswer(VEC_QUERIES[0], "SELECT * {}", () => JSON.stringify({
    head: { vars: ["z", "y", "x", "constructor"] }, results: { bindings },
  }));
  assert.equal(answer.boolean, null);
  assert.equal(answer.count, 105);
  assert.equal(answer.rows.length, 100);
  assert.deepEqual(answer.rows[0], ["", '"\\""^^<urn:type>', "<urn:x>", ""]);
});

test("a malformed live response is not a successful empty query", () => {
  for (const response of [{ error: "failed" }, { head: { vars: ["x"] } }, { head: {}, boolean: "false" }]) {
    assert.throws(() => demoAnswer(VEC_QUERIES[0], "SELECT * {}", () => JSON.stringify(response)), /result/i);
  }
  const empty = demoAnswer(VEC_QUERIES[0], "SELECT * {}", () =>
    '{"head":{"vars":["x"]},"results":{"bindings":[]}}');
  assert.deepEqual(empty, { vars: ["x"], rows: [], count: 0, boolean: null });
});
