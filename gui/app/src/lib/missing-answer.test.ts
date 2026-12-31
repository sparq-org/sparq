import assert from "node:assert/strict";
import { test } from "node:test";
import type { ProvModule } from "@sparq/client";
import { wasm } from "../../test-support/wasm.js";
import { expectedValues, explainMissing, MISSING_QUERY } from "./missing-answer.js";

const api = await wasm<ProvModule>("prov");

test("each line names a variable and its value", () => {
  assert.deepEqual(expectedValues('?name = "a = b"\n\n  $age=17 \r\nex = ex:a'), {
    name: '"a = b"', age: "17", ex: "ex:a",
  });
  assert.deepEqual(expectedValues(" \n"), {});
  assert.throws(() => expectedValues('?a = 1\n"Alice"'), /line 2/);
  assert.throws(() => expectedValues("?a = "), /line 1/);
  assert.throws(() => expectedValues("?a = 1\na = 2"), /\?a a second value/);
  // A name such as this one is no special property.
  assert.equal(JSON.stringify(expectedValues("__proto__ = 1")), '{"__proto__":"1"}');
});

test("the reason names what keeps the answer out", () => {
  const data = '<urn:a> <urn:age> "17"^^<http://www.w3.org/2001/XMLSchema#integer> <urn:g> .\n' +
    '<urn:b> <urn:age> "40"^^<http://www.w3.org/2001/XMLSchema#integer> <urn:g> .';
  const query = "PREFIX ex: <urn:> SELECT ?s { GRAPH ?g { ?s ex:age ?age } FILTER(?age >= 18) }";
  const ask = (text: string) => explainMissing(api, data, query, expectedValues(text));
  assert.equal(ask("?s = ex:b"), "The query returns this answer.");
  assert.match(ask(""), /returns answers/);
  assert.equal(
    ask("?s = ex:a"),
    "FILTER (?age >= 18) rejects every solution that reaches it, for example ?age = 17",
  );
  assert.throws(() => ask("?s = nonsense"), /not one term/);
  assert.throws(() => explainMissing(api, data, "SELECT", { s: "1" }), /expected/);
  assert.match(explainMissing(api, "", MISSING_QUERY, {}), /nothing matches/);
  assert.match(explainMissing(api, "", MISSING_QUERY, { o: "1" }), /nothing matches/);
});
