import { test } from "node:test";
import assert from "node:assert/strict";
import { GEO_EXAMPLES, inspectGeo } from "./geosparql.js";

test("sample eligibility checks both default and named graphs for WKT or GML", () => {
  for (const found of [true, false]) {
    const info = inspectGeo({
      query: (sparql, rewrite) => {
        assert.match(sparql, /ASK/);
        assert.match(sparql, /UNION \{ GRAPH \?graph0/);
        assert.match(sparql, /geo:wktLiteral, geo:gmlLiteral/);
        assert.equal(rewrite, false);
        return JSON.stringify({ boolean: found });
      },
      free() {},
      shape() { throw new Error("should not parse on load"); },
    });
    assert.equal(info.hasGeometry, found);
  }
  assert.deepEqual(GEO_EXAMPLES.filter((q) => q.topology).map((q) => q.label), ["Topology property"]);
});

test("the spatial join can match a geometry and an area in different named graphs", () => {
  const join = GEO_EXAMPLES.find((q) => q.label === "Spatial join")!.sparql;
  const graphs = [...join.matchAll(/GRAPH (\?\w+) \{/g)].map((m) => m[1]);
  assert.equal(new Set(graphs).size, 2);
  assert.match(join, /geof:sfWithin\(\?geometry, \?area\)/);
});

test("an invalid geometry check does not tell the user the dataset is empty", () => {
  assert.throws(() => inspectGeo({
    query: () => '{"results":{"bindings":[]}}',
    free() {},
    shape() { throw new Error("unexpected shape"); },
  }), /ASK/);
});
