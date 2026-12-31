import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { termToNTriples, type SparqlBinding } from "@sparq/client";
import { initSync, Store } from "../../../../js/wasm/sparq_wasm.js";
import { contexts } from "./contexts/index.js";
import { loadWithContexts } from "./credential-import.js";
import { credentialQuery, period, readCredentials, readDate, samples } from "./credentials.js";

const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
const fixture = (name: string) => read("../../test-support/credentials/" + name);
initSync({ module: readFileSync(new URL("../../../../js/wasm/sparq_wasm_bg.wasm", import.meta.url)) });

const select = (store: Store, query: string): SparqlBinding[] =>
  JSON.parse(store.query(query)).results.bindings;

function list(store: Store) {
  return readCredentials({
    epoch: 1,
    select: async (query) => {
      assert.match(query, /LIMIT \d+$/);
      return select(store, query);
    },
  }, new AbortController().signal);
}

function load(text: string) {
  const store = loadWithContexts(Store, text);
  assert.ok(store);
  return store;
}

const VC = "https://www.w3.org/2018/credentials#";
const V2 = "https://www.w3.org/ns/credentials/v2";
const type = `<${VC}VerifiableCredential>`;

test("each context matches its source byte for byte and resolves in wasm", () => {
  const base = "../../../../crates/sparq-vc/tests/api-fixtures/contexts/";
  const manifest = JSON.parse(read(base + "manifest.json"));
  assert.equal(contexts.size, 6);
  for (const file of Object.keys(manifest).filter((f) => f !== "examples-v2.jsonld")) {
    const url = manifest[file].url;
    const source = read(base + file);
    assert.equal(read("./contexts/" + file.replace(".jsonld", ".json")), source);
    assert.deepEqual(contexts.get(url), JSON.parse(source)["@context"]);
    const text = JSON.stringify({ "@context": url, id: "urn:s", "urn:p": "here" });
    assert.equal(select(load(text), 'SELECT * WHERE { <urn:s> <urn:p> ?o }')[0].o.value, "here");
  }
});

test("unknown contexts are refused by URL, including nested and scoped references", () => {
  const url = "https://missing.example/vocab";
  for (const value of [
    { "@context": url },
    { "@context": "https://missing.example/vocab>" },
    { "@context": [V2, url] },
    { "@context": { "@import": url } },
    { "@graph": [{ "@context": url }] },
    { "@context": { term: { "@id": "urn:p", "@context": url } } },
  ]) {
    assert.throws(() => loadWithContexts(Store, JSON.stringify(value)), /missing\.example\/vocab.*in the document.*Turtle or N-Quads/);
  }
  assert.equal(loadWithContexts(Store, '{"@context":{"term":"https://missing.example/vocab"}}'), null);
  assert.equal(loadWithContexts(Store, "{"), null);
});

test("a credential inside a JSON literal keeps its context URL as data", () => {
  for (const url of [V2, "https://missing.example/context"]) {
    const embedded = { "@context": url, type: "VerifiableCredential" };
    const text = JSON.stringify({
      "@context": { schema: { "@id": "urn:schema", "@type": "@json" } },
      "@id": "urn:pass",
      schema: embedded,
    });
    const [row] = select(load(text), "SELECT ?o WHERE { <urn:pass> <urn:schema> ?o }");
    assert.equal(row.o.value, JSON.stringify(embedded));
  }
});

test("nested, scoped and array contexts preserve other strings and number tokens", () => {
  for (const value of [
    { "urn:child": { "@context": V2, id: "urn:s", name: V2 } },
    { "@context": { child: { "@id": "urn:child", "@context": V2 } }, child: { id: "urn:s", name: V2 } },
    { "@context": [V2, { "age": "urn:age" }], id: "urn:s", name: V2, age: 8 },
  ]) {
    const text = JSON.stringify(value).replace('"age":8', '"age":9007199254740993');
    const store = load(text);
    assert.equal(select(store, "SELECT * WHERE { <urn:s> <https://schema.org/name> ?o }")[0].o.value, V2);
    if ("age" in value) {
      assert.equal(select(store, "SELECT * WHERE { <urn:s> <urn:age> ?o }")[0].o.value, "9007199254740993");
    }
  }
});

test("JWT, SD-JWT and enveloped credentials get the import message", () => {
  for (const text of [
    " eyJabc.def.ghi\n", "eyJabc.def.ghi~jkl~", "eyJabc.def.ghi~jkl~eyJabc.def.ghi",
    JSON.stringify({ "@context": V2, type: "EnvelopedVerifiableCredential", id: "data:application/vc+jwt,eyJabc.def.ghi" }),
    JSON.stringify([{ "@type": [VC + "EnvelopedVerifiableCredential"], "@id": "data:application/vc+sd-jwt,eyJabc.def.ghi~" }]),
  ]) assert.throws(() => loadWithContexts(Store, text, "turtle"), /Signed JWT credentials cannot be imported yet/);
});

test("web and desktop share expected v1 and v2 N-Quads, including the proof graph", () => {
  for (const version of ["v1", "v2"]) {
    const store = load(fixture(version + ".jsonld"));
    const rows = select(store, "SELECT * WHERE { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } }");
    const graph = rows.find((row) => row.g)?.g;
    const lines = rows.map(({ s, p, o, g }) => [s, p, o, g].filter(Boolean).map((t) =>
      t.type === "bnode" ? (t.value === graph?.value ? "_:graph" : "_:proof") : termToNTriples(t)
    ).join(" ") + " .");
    assert.equal(lines.sort().join("\n"), fixture(version + ".nq").trim());
  }
});

test("v1 and v2 fields and named proof details survive the workspace merge", async () => {
  const store = Store.loadDataset(fixture("v1.nq") + fixture("v2.nq"), "nquads");
  const { rows, truncated } = await list(store);
  assert.equal(truncated, false);
  assert.equal(rows.length, 2);
  const [pass, garden] = rows;
  assert.equal(pass.name, "Night archive pass");
  assert.deepEqual(pass.types, ["https://archive.example/ReaderPass"]);
  assert.deepEqual(pass.issuers, ["Night Archive (https://archive.example/)"]);
  assert.deepEqual(pass.kinds, ["example-suite"]);
  assert.ok(pass.status && pass.proof);
  assert.deepEqual(pass.dates.map((d) => d.field), ["validFrom", "validUntil"]);
  assert.equal(garden.name, garden.id);
  assert.deepEqual(garden.subjects.sort(), ["urn:a", "urn:b"]);
  assert.deepEqual(garden.dates.map((d) => d.field), ["issuanceDate", "expirationDate"]);
  assert.equal(garden.proof, false);
});

test("a credential in several graphs is one row with all its claims", async () => {
  const store = Store.loadDataset(`
    @prefix vc: <${VC}> .
    <urn:pass> a vc:VerifiableCredential ; vc:issuer <urn:a> ; vc:validFrom "2026-01-01T00:00:00" .
    <urn:g> { <urn:pass> a vc:VerifiableCredential, <https://club.example/Ticket> ;
      vc:issuer <urn:b> ; vc:issuanceDate "2025-01-01T00:00:00Z" ;
      vc:credentialSubject [ <https://schema.org/name> "Reader" ] ;
      <https://w3id.org/security#proof> [ a <https://club.example/ExampleProof> ] . }
  `, "trig");
  const { rows } = await list(store);
  assert.equal(rows.length, 1);
  assert.equal(rows[0].name, "Ticket");
  assert.deepEqual(rows[0].issuers.sort(), ["urn:a", "urn:b"]);
  assert.deepEqual(rows[0].subjects, ["Reader (No id)"]);
  assert.deepEqual(rows[0].kinds, ["ExampleProof"]);
  assert.equal(rows[0].dates.length, 2);
  assert.equal(select(store, credentialQuery(rows[0].id)).length, 8);
});

test("a declared subclass supplies the name ahead of its parent", async () => {
  const result = await list(Store.loadDataset(`
    <urn:pass> a ${type}, <https://club.example/Badge>, <https://club.example/ReaderBadge> .
    <urn:g> { <https://club.example/ReaderBadge> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <https://club.example/Badge> . }
  `, "trig"));
  assert.equal(result.rows[0].name, "ReaderBadge");
});

test("skip presentations even with both types, keep their blank credentials", async () => {
  const store = Store.loadDataset(`
    <urn:vp> a ${type} ; <${VC}verifiableCredential> <urn:bundle> .
    <urn:bundle> { <urn:vp> a <${VC}VerifiablePresentation> .
      _:inside a ${type} ; <http://www.w3.org/2000/01/rdf-schema#label> "Inside" . }
  `, "trig");
  const { rows } = await list(store);
  assert.equal(rows.length, 1);
  assert.equal(rows[0].name, "Inside");
  assert.equal(rows[0].iri, null);
});

test("compare instants across offsets and device clock boundaries, assume UTC only without a zone", () => {
  const dates = [
    readDate("validFrom", "2026-01-01T02:00:00+02:00"),
    readDate("expirationDate", "2025-12-31T20:00:00-05:00"),
  ];
  const zero = Date.UTC(2026, 0, 1);
  assert.equal(period(dates, zero - 1), "Not yet in its validity period");
  assert.equal(period(dates, zero), "In its validity period");
  assert.equal(period(dates, zero + 3600000), "Validity period over");
  const unzoned = readDate("issuanceDate", "2026-01-01T00:00:00");
  assert.ok(unzoned.assumedUTC && !dates[0].assumedUTC);
  assert.equal(unzoned.instant, zero);
  assert.equal(period([], zero), "No dates given");
  assert.equal(period([unzoned, readDate("validUntil", "2025-12-31T23:59:59Z")], zero), "Dates contradict each other");
  for (const end of ["2025-02-29T00:00:00Z", "bad", "2026-01-01T00:00:00+15:00"]) {
    assert.equal(period([unzoned, readDate("validUntil", end)], zero), "Dates not readable");
  }
});

test("the extra credential is only a signal that the list was cut", async () => {
  const data = Array.from({ length: 201 }, (_, i) => `<urn:c${i}> a ${type} .`);
  for (const n of [200, 201]) {
    const result = await list(Store.load(data.slice(0, n).join("\n"), "turtle"));
    assert.equal(result.rows.length, 200);
    assert.equal(result.truncated, n === 201);
  }
});

test("both sample files give a credential", async () => {
  assert.equal((await list(load(samples[0].text))).rows[0].name, "Observatory pass");
  assert.equal((await list(Store.load(samples[1].text, "turtle"))).rows[0].name, "Fern garden entry");
});

test("unchecking Preserve named graphs folds the proof into the default graph", () => {
  const store = loadWithContexts(Store, fixture("v2.jsonld"), "jsonld", false);
  assert.ok(store);
  assert.equal(store.ask("ASK { GRAPH ?g { ?s ?p ?o } }"), false);
  assert.equal(store.ask("ASK { ?s <https://w3id.org/security#cryptosuite> ?o }"), true);
});

const envelopes = JSON.parse(fixture("envelopes.json"));
test("an envelope in a JSON literal is data", () => {
  const store = load(JSON.stringify(envelopes.literal));
  const [row] = select(store, "SELECT ?o WHERE { <urn:pass> <urn:schema> ?o }");
  assert.equal(row.o.type, "literal");
  assert.deepEqual(JSON.parse(row.o.value), envelopes.literal.schema);
});

test("an import in a JSON literal is data", () => {
  const [row] = select(load(JSON.stringify(envelopes.literalImport)), "SELECT ?o WHERE { <urn:pass> <urn:schema> ?o }");
  assert.equal(row.o.type, "literal");
  assert.deepEqual(JSON.parse(row.o.value), envelopes.literalImport.schema);
});

test("contexts that define the same protected terms can be used together", () => {
  const text = JSON.stringify({ "@context": [V2, "https://w3id.org/security/data-integrity/v2"], id: "urn:c", type: "VerifiableCredential" });
  assert.equal(load(text).ask("ASK { <urn:c> a <https://www.w3.org/2018/credentials#VerifiableCredential> }"), true);
});

test("a byte order mark in a paste changes nothing", () => {
  assert.ok(loadWithContexts(Store, "\uFEFF" + fixture("v2.jsonld")));
  assert.throws(() => loadWithContexts(Store, "\uFEFF" + JSON.stringify(envelopes.bare)), /Signed JWT credentials/);
});

test("a known context can be imported", () => {
  const text = JSON.stringify({ "@context": { "@version": 1.1, "@import": "https://www.w3.org/2018/credentials/v1" }, id: "urn:c", type: "VerifiableCredential" });
  assert.equal(load(text).ask("ASK { <urn:c> a <https://www.w3.org/2018/credentials#VerifiableCredential> }"), true);
});

for (const key of ["presentation", "bare", "aliased", "bareInArray", "bareInGraph", "withoutOwnContext", "underVersion1"]) {
  test(`refuse an envelope (${key})`, () => {
    assert.throws(() => loadWithContexts(Store, JSON.stringify(envelopes[key])), /Signed JWT credentials/);
  });
}

test("a page among thousands of proof graphs excludes presentations in one pass", async () => {
  const data = Array.from({ length: 3000 }, (_, i) => `
    <urn:c${i}> a ${type} ; <https://w3id.org/security#proof> <urn:g${i}> .
    <urn:g${i}> { <urn:p${i}> <https://w3id.org/security#cryptosuite> "suite-${i}" }`);
  const store = Store.loadDataset(data.join("\n") + `<urn:g0> { <urn:c0> a <${VC}VerifiablePresentation> }`, "trig");
  const queries: string[] = [];
  const { rows, truncated } = await readCredentials({
    epoch: 1,
    select: async (query) => {
      queries.push(query);
      assert.doesNotMatch(query, /NOT EXISTS/);
      return select(store, query);
    },
  }, new AbortController().signal);
  assert.ok(truncated);
  assert.equal(queries.filter((q) => q.includes("VerifiablePresentation")).length, 1);
  assert.equal(rows.length, 200);
  assert.equal(rows[0].id, "urn:c1");
  for (const row of rows) assert.deepEqual(row.kinds, ["suite-" + row.id.slice(5)]);
});

test("a cut within one credential leaves every id visible without incomplete claims", async () => {
  const subjects = Array.from({ length: 10001 }, (_, i) => `<urn:s${i}>`);
  const store = Store.load(`
    <urn:a> a ${type} ; <${VC}credentialSubject> ${subjects.join(",")} .
    <urn:b> a ${type} .`, "turtle");
  const result = await list(store);
  assert.ok(result.partial);
  assert.deepEqual(result.rows.map((r) => r.id), ["urn:a", "urn:b"]);
  assert.ok(result.rows.every((r) => !r.detailsRead));
});

test("a validity boundary between clock ticks does not take effect early", () => {
  const now = Date.UTC(2026, 0, 1);
  const start = readDate("validFrom", "2026-01-01T00:00:00.0001Z");
  const end = readDate("validUntil", "2026-01-01T01:00:00.0002+01:00");
  assert.equal(period([start], now), "Not yet in its validity period");
  assert.equal(period([end], now), "In its validity period");
  assert.equal(period([end], now + 1), "Validity period over");
  assert.equal(period([start, end], now), "Not yet in its validity period");
  assert.equal(period([{ ...end, field: "validFrom" }, { ...start, field: "validUntil" }], now),
    "Dates contradict each other");
});

const uri = (value: string) => ({ type: "uri" as const, value });
const literal = (value: string) => ({ type: "literal" as const, value });
const c = uri("urn:c");
const rdfType = uri("http://www.w3.org/1999/02/22-rdf-syntax-ns#type");

async function readRows(direct: SparqlBinding[], related: SparqlBinding[]) {
  const pages = [[{ c }], direct, related];
  return readCredentials({ epoch: 1, select: async () => pages.shift()! }, new AbortController().signal);
}

test("a literal spelling a class IRI does not make that class a parent", async () => {
  const a = uri("https://example.org/Badge");
  const b = uri("https://example.org/Ticket");
  const result = await readRows([{ s: c, p: rdfType, o: a }, { s: c, p: rdfType, o: b }], [
    { s: b, p: uri("http://www.w3.org/2000/01/rdf-schema#subClassOf"), o: literal(a.value) },
  ]);
  assert.equal(result.rows[0].name, "Badge");
});

test("a truncated list of related details keeps the credential and flags the missing details", async () => {
  const proof = { type: "bnode" as const, value: "proof" };
  const result = await readRows([{ s: c, p: uri("https://w3id.org/security#proof"), o: proof }],
    Array.from({ length: 10001 }, (_, i) => ({
      s: proof, p: uri("https://w3id.org/security#cryptosuite"), o: literal(String(i)),
    })));
  assert.equal(result.rows[0].proof, true);
  assert.equal(result.rows[0].detailsRead, true);
  assert.equal(result.rows[0].kinds.length, 10000);
  assert.equal(result.partial, true);
  assert.equal(result.truncated, false);
});
