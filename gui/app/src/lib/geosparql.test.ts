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
