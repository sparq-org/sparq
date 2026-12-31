import { test } from "node:test";
import assert from "node:assert/strict";
import type { SparqlBinding, VectorDataset } from "@sparq/client";
import {
  activateVectors, inspectVectors, matches, parseK, predicateQuery, predicateVectors,
  scoreBar, searchChoice, vectorQuery, vectorSummary,
} from "./vector.js";

const iri = (value: string) => ({ type: "uri" as const, value });
const literal = (value: string) => ({ type: "literal" as const, value });
const label = (value: string) => ({
  s: iri("urn:a"), lp: iri("http://www.w3.org/2000/01/rdf-schema#label"), l: literal(value),
});
const vector = (s: string, v: string) => ({ s: iri(s), v: literal(v) });
const json = (bindings: SparqlBinding[]) => JSON.stringify({ results: { bindings } });

function dataset(query: VectorDataset["query"]): VectorDataset {
  return {
    query,
    embedLabels(dim) { assert.equal(dim, 64); return 1; },
    loadVectors() { throw Error("unexpected load"); },
    nearest() { throw Error("unexpected search"); },
    free() {},
  };
}

test("sample is offered only without labels or possible vector values", () => {
  for (const data of ["empty", "names", "vectors"]) {
    const info = inspectVectors(dataset((q) => {
      if (q.includes("SELECT ?v")) return json(data === "vectors" ? [{ v: literal("[1,0]") }] : []);
      if (q.includes("?lp")) {
        assert.match(q, /http:\/\/xmlns.com\/foaf\/0.1\/name/);
        assert.match(q, /isIRI\(\?s\)/);
        return json(data === "names" ? [label("Ada")] : []);
      }
      return json([{ p: iri("urn:embedding") }]);
    }));
    assert.equal(info.hasData, data !== "empty");
    assert.deepEqual(info.predicates, ["urn:embedding"]);
    if (data === "names") {
      const active = activateVectors(info, { kind: "labels" });
      assert.deepEqual(active.choices, [{ iri: "urn:a", label: "Ada" }]);
      assert.deepEqual(active.stats, { dimension: 64, loaded: 1, notInData: 0 });
    }
  }
});

test("seed labels use the embedding predicate order and the first value of that predicate", () => {
  const rows = [
    { ...label("A park"), lp: iri("http://www.w3.org/2004/02/skos/core#prefLabel") },
    { ...label("Zeltplatz"), l: { ...literal("Zeltplatz"), "xml:lang": "de" } },
    label("Campground"),
  ];
  const info = inspectVectors(dataset((q) => json(q.includes("?lp") ? rows : [])));
  assert.equal(info.names.get("urn:a"), "Zeltplatz");
});

test("ordinary text with commas, malformed arrays and zeroes leave the sample available", () => {
  for (const [text, valid] of [["park, lake", false], ["[0,0]", false], ["[1,]", false], ["+.5", true]] as const) {
    const info = inspectVectors(dataset((q) => json(q.includes("SELECT ?v") ? [{ v: literal(text) }] : [])));
    assert.equal(info.hasData, valid);
  }
  const full = inspectVectors(dataset((q) => json(q.includes("SELECT ?v") ? Array(5001).fill({ v: literal("") }) : [])));
  assert.ok(full.hasData && full.valuesTruncated);
});

test("the predicate source accepts comma-separated and array literals and reads the graph", () => {
  assert.deepEqual(JSON.parse(predicateVectors([vector("urn:c", ".25, 2., +1.5e-3")])),
    { "urn:c": [0.25, 2, 0.0015] });
  const rows = [vector("urn:a", "1, 2.5, -3e-1"), vector("urn:b", " [0, 2, 3] ")];
  const expected = { "urn:a": [1, 2.5, -0.3], "urn:b": [0, 2, 3] };
  assert.deepEqual(JSON.parse(predicateVectors(rows)), expected);
  const ds = dataset((q) => {
    if (q === predicateQuery("urn:coords")) return json(rows);
    return json(q.includes("?lp") ? [label("Ada")] : []);
  });
  ds.loadVectors = (text) => {
    assert.deepEqual(JSON.parse(text), expected);
    return { dimension: 3, loaded: 2, notInData: 0 };
  };
  const { choices } = activateVectors(inspectVectors(ds), { kind: "predicate", iri: "urn:coords" });
  assert.deepEqual(choices.map((c) => c.iri), ["urn:a", "urn:b"]);
});

test("predicate parsing rejects incomplete or ambiguous inputs with the affected IRI", () => {
  for (const value of ["", " ", "[1,]", "1,,3", "[true]", "[[1]]", '["2"]', "1,NaN", "[1e400]", "[]",
    "0x12", "+", "Infinity", "2.3.4", "1".repeat(512), "1, ,2", "[.25]"]) {
    assert.throws(() => predicateVectors([vector("urn:bad", value)]), /urn:bad/);
  }
  assert.throws(() => predicateVectors([{ s: iri("urn:a"), v: iri("urn:b") }]), /urn:a/);
  assert.throws(() => predicateVectors([vector("urn:a", "1,2"), vector("urn:a", "[1,3]")]), /urn:a/);
  assert.throws(() => predicateVectors([]), /No IRI/);
  assert.throws(() => predicateVectors(Array(50001).fill(vector("urn:x", "1,2"))), /smaller/);
  assert.throws(() => predicateVectors([vector("urn:a", ",".repeat(4 * 1024 * 1024))]), /urn:a.*components/);
  assert.match(predicateQuery("urn:p"), /<urn:p> \?v . FILTER\(isIRI\(\?s\)\)[\s\S]*LIMIT 50001/);
  assert.throws(() => predicateQuery("urn:p> ?x . <urn:q"));
});

test("file text reaches the bundle unchanged, and IRIs absent from the data cannot become choices", () => {
  const ds = dataset((q) => json(q.includes("?lp") ? [label("Ana")] : []));
  const info = inspectVectors(ds);
  const duplicate = '{"urn:a":[2],"urn:a":[1]}';
  ds.loadVectors = (text) => {
    assert.equal(text, duplicate);
    throw Error("Duplicate urn:a");
  };
  assert.throws(() => activateVectors(info, { kind: "json", text: duplicate }), /Duplicate urn:a/);
  ds.loadVectors = () => ({ dimension: 1, loaded: 1, notInData: 1 });
  ds.nearest = (seed, k) => {
    assert.equal(k, 0);
    if (seed === "urn:absent") throw Error("absent");
    return [];
  };
  const active = activateVectors(info, { kind: "json", text: '{"urn:absent":[1], "urn:a":[2]}' });
  assert.deepEqual(active.choices, [{ iri: "urn:a", label: "Ana" }]);
  assert.equal(active.stats.notInData, 1);
});

test("search matches labels and IRIs, caps the list and signals truncation", () => {
  const choices = [{ iri: "urn:a", label: "Smith" }, { iri: "urn:b" }];
  assert.deepEqual(matches(choices, " MIT ").rows, [choices[0]]);
  assert.deepEqual(matches(choices, "N:b").rows, [choices[1]]);
  assert.equal(matches(Array(50).fill(choices[0]), "").truncated, false);
  const more = matches(Array(51).fill(choices[0]), "");
  assert.equal(more.truncated, true);
  assert.equal(more.rows.length, 50);
  const many = [...Array(60).fill({ iri: "urn:abc" }), choices[0]];
  assert.equal(searchChoice(many, " urn:a ", false), choices[0]);
  assert.deepEqual(searchChoice([{ iri: "urn:abc" }], "urn:a", true), { iri: "urn:a" });
  assert.equal(searchChoice(choices, " smi ", true), choices[0]);
  assert.equal(searchChoice(choices, "urn:missing", false), undefined);
});

test("the summary counts loaded vectors and reports unmatched file entries", () => {
  assert.equal(vectorSummary({ loaded: 1, dimension: 64, notInData: 0 }, true), "1 vector · 64 dimensions");
  assert.equal(vectorSummary({ loaded: 2, dimension: 1, notInData: 1 }, false),
    "2 vectors · 1 dimension · 1 IRI not in the data");
  assert.equal(vectorSummary({ loaded: 0, dimension: 3, notInData: 2 }, false),
    "0 vectors · 3 dimensions · 2 IRIs not in the data");
});

test("the advanced query uses an escaped seed and a valid k", () => {
  assert.match(vectorQuery("urn:r", 4), /vec:search \(<urn:r> 4\)[\s\S]*ORDER BY DESC\(\?score\)/);
  assert.equal(parseK("1"), 1);
  assert.equal(parseK("100"), 100);
  for (const k of ["", "0", "-1", "1.1", "101", "NaN", "Infinity"]) assert.throws(() => parseK(k));
  assert.throws(() => vectorQuery("urn:bad> <urn:s", 1));
  assert.throws(() => vectorQuery("urn:a", Infinity));
});

test("cosine bars keep the zero line centered for positive and negative scores", () => {
  assert.deepEqual(scoreBar(-0.5), { left: "25%", width: "25%" });
  assert.deepEqual(scoreBar(0), { left: "50%", width: "0%" });
  assert.deepEqual(scoreBar(0.5), { left: "50%", width: "25%" });
  assert.deepEqual(scoreBar(-1.00001), { left: "0%", width: "50%" });
});

test("membership errors cannot silently leave loaded vectors out of the picker", () => {
  const ds = dataset(() => json([]));
  ds.loadVectors = () => ({ dimension: 1, loaded: 1, notInData: 1 });
  ds.nearest = () => { throw new Error("lookup failed"); };
  assert.throws(() => activateVectors(inspectVectors(ds), {
    kind: "json", text: '{"urn:a":[1],"urn:b":[2]}',
  }), /lookup failed/);
});

test("a neighbour count is written in digits, so no fraction is rounded away", () => {
  for (const k of ["1.00000000000000001", "1e1"]) assert.throws(() => parseK(k), /whole number/, k);
  assert.equal(parseK(" 10 "), 10);
});
