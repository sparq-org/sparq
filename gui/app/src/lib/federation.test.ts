// [FABLE-5] sq-ixc3.14 — unit tests for federation.ts pure helpers.
//
// Covers: queryUsesService (the SERVICE routing detector), describeServiceRefusal (the
// fail-closed refusal classifier), parseServiceResults (the native-result parse + row cap),
// parseServiceAnswer (solutions or graph), untilAborted (Stop).
// The IPC round-trip itself is exercised by the Playwright mocked-IPC spec
// (e2e-playwright/specs/federation.spec.ts) and, against the REAL engine + a live loopback
// endpoint, by gui/src-tauri/src/federation.rs's native-lane tests.
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import {
  queryUsesService,
  describeServiceRefusal,
  parseServiceAnswer,
  parseServiceResults,
  untilAborted,
  SERVICE_EGRESS_REFUSED_MARKER,
} from "./federation.js";

// ---------------------------------------------------------------------------
// queryUsesService
// ---------------------------------------------------------------------------

test("queryUsesService – detects a plain SERVICE clause (any case)", () => {
  assert.equal(
    queryUsesService(
      "SELECT * WHERE { ?s ?p ?o . SERVICE <http://example.org/sparql> { ?s ?p2 ?o2 } }",
    ),
    true,
  );
  assert.equal(queryUsesService("select * where { service <http://e/> { ?s ?p ?o } }"), true);
  assert.equal(queryUsesService("SELECT * WHERE { SERVICE SILENT ?ep { ?s ?p ?o } }"), true);
});

test("queryUsesService – a variable or prefixed name called service is not a clause", () => {
  for (const name of ["?service", "$service", "ex:service", "service:a", "ex:my-service"]) {
    assert.equal(queryUsesService(`SELECT * { ?s ?p ${name} }`), false, name);
  }
  assert.equal(queryUsesService("SELECT * { ?s ?p ?o .SERVICE:ep { ?s ?p ?o } }"), false);
  assert.equal(queryUsesService("SELECT * { ?s ?p ?o .SERVICE :ep { ?s ?p ?o } }"), true);
  assert.equal(queryUsesService("SELECT * {SERVICE<urn:e>{ ?s ?p ?o }}"), true);
});

test("queryUsesService – an IRI with an escape hides its words, and nothing else", () => {
  const local = "PREFIX e: <http://ex/\\u00e9/service/> SELECT * { ?s <http://ex/\\U0001F600/service> ?o";
  assert.equal(queryUsesService(`${local} }`), false);
  assert.equal(queryUsesService(`${local} SERVICE <http://ex/\\u00e9> { ?s ?p ?o } }`), true);
});

test("queryUsesService – a plain local query does not route", () => {
  assert.equal(queryUsesService("SELECT * WHERE { ?s ?p ?o }"), false);
});

test("queryUsesService – SERVICE inside a string literal / comment / IRI is NOT a clause", () => {
  assert.equal(
    queryUsesService('SELECT * WHERE { ?s ?p "the SERVICE desk" }'),
    false,
    "double-quoted literal",
  );
  assert.equal(
    queryUsesService("SELECT * WHERE { ?s ?p '''SERVICE\nmulti''' }"),
    false,
    "long literal",
  );
  assert.equal(
    queryUsesService("# SERVICE is only mentioned here\nSELECT * WHERE { ?s ?p ?o }"),
    false,
    "comment",
  );
  assert.equal(
    queryUsesService("SELECT * WHERE { ?s <http://example.org/service> ?o }"),
    false,
    "IRI containing /service",
  );
});

test("queryUsesService – names that look like a declaration do not hide a SERVICE", () => {
  const service = "SERVICE <http://e/sparql> { ?s ?q ?y }";
  for (const start of [
    "SELECT * { ?s ?p ?base FILTER(?base < 5)",
    "BASE <http://b/> SELECT * { ?s ?p ?base FILTER(?base<5)",
    "PREFIX ex: <http://ex/> SELECT * { ?s ?p ?x FILTER(ex:base < ?x)",
    "PREFIX ex: <http://ex/> SELECT * { ?s ?prefix ex:a FILTER(?prefix < 5)",
  ]) {
    assert.equal(queryUsesService(`${start} ${service} }`), true, start);
    assert.equal(queryUsesService(`${start} }`), false, start);
  }
});

test("queryUsesService – a FILTER comparison before a real SERVICE does not swallow it", () => {
  // The `<` of `?x < 5` must NOT be treated as an IRI opener that eats the SERVICE keyword.
  assert.equal(
    queryUsesService(
      "SELECT * WHERE { ?s ?p ?x . FILTER(?x < 5) SERVICE <http://e/sparql> { ?s ?q ?y } }",
    ),
    true,
  );
});

test("queryUsesService – an escaped quote inside a literal does not desync the scanner", () => {
  assert.equal(queryUsesService('SELECT * WHERE { ?s ?p "a \\" SERVICE b" }'), false);
});

// ---------------------------------------------------------------------------
// describeServiceRefusal
// ---------------------------------------------------------------------------

test("describeServiceRefusal – classifies the engine's stable egress marker", () => {
  const msg = describeServiceRefusal(
    `${SERVICE_EGRESS_REFUSED_MARKER}: host "example.org" is not allowlisted`,
  );
  assert.ok(msg, "a marker-bearing error must classify as a refusal");
  assert.match(msg, /fail-closed/i);
  assert.match(msg, /allowlist/i);
  // The engine's own message is preserved for honesty (no detail is swallowed).
  assert.ok(msg.includes(SERVICE_EGRESS_REFUSED_MARKER));
});

test("describeServiceRefusal – any other error passes through as null", () => {
  assert.equal(describeServiceRefusal("parse error: unexpected token"), null);
});

// ---------------------------------------------------------------------------
// parseServiceResults
// ---------------------------------------------------------------------------

const SELECT_JSON = JSON.stringify({
  head: { vars: ["name", "age"] },
  results: {
    bindings: [
      { name: { type: "literal", value: "Alice" }, age: { type: "literal", value: "30" } },
      { name: { type: "literal", value: "Bob" }, age: { type: "literal", value: "31" } },
    ],
  },
});

test("parseServiceResults – SELECT rows parse into the table outcome", () => {
  const out = parseServiceResults(SELECT_JSON, 100);
  assert.equal(out.kind, "select");
  if (out.kind !== "select") return;
  assert.equal(out.rowCount, 2);
  assert.equal(out.totalRows, 2);
  assert.equal(out.truncated, false);
  assert.deepEqual(out.results.head.vars, ["name", "age"]);
  assert.equal(out.results.results.bindings[0]?.name?.value, "Alice");
});

test("parseServiceResults – rows beyond the cap are counted but dropped (truncated)", () => {
  const out = parseServiceResults(SELECT_JSON, 1);
  assert.equal(out.kind, "select");
  if (out.kind !== "select") return;
  assert.equal(out.rowCount, 1);
  assert.equal(out.totalRows, 2);
  assert.equal(out.truncated, true);
});

test("parseServiceResults – an ASK document parses into the boolean outcome", () => {
  const out = parseServiceResults('{"head":{},"boolean":true}', 100);
  assert.equal(out.kind, "ask");
  if (out.kind !== "ask") return;
  assert.equal(out.value, true);
});

test("parseServiceResults – garbage is an error outcome, never a crash", () => {
  const out = parseServiceResults("not json at all", 100);
  assert.equal(out.kind, "error");
});

// ---------------------------------------------------------------------------
// parseServiceAnswer / untilAborted
// ---------------------------------------------------------------------------

test("parseServiceAnswer – the native engine's tag decides the shape, not the text", () => {
  // A graph body that happens to be valid JSON-looking text stays N-Triples.
  const nt = '<http://e/s> <http://e/p> "{}" .\n<http://e/s> <http://e/p> "x" .\n';
  assert.deepEqual(parseServiceAnswer({ kind: "graph", body: nt }, 1), {
    kind: "graph",
    ntriples: nt,
    tripleCount: 2,
  });
  assert.equal(parseServiceAnswer({ kind: "solutions", body: SELECT_JSON }, 1).kind, "select");
});

test("untilAborted – passes a result or a failure through, and never cancels then", async () => {
  const signal = new AbortController().signal;
  const onAbort = () => assert.fail("nothing was aborted");
  assert.deepEqual(await untilAborted(Promise.resolve(7), signal, onAbort), {
    aborted: false,
    value: 7,
  });
  assert.deepEqual(await untilAborted(Promise.resolve(7), undefined, onAbort), {
    aborted: false,
    value: 7,
  });
  await assert.rejects(untilAborted(Promise.reject(new Error("no")), signal, onAbort), /no/);
});

test("untilAborted – an abort returns while the work is pending, and drops its failure", async () => {
  const controller = new AbortController();
  let fail: (error: Error) => void = () => {};
  const work = new Promise<never>((_, reject) => {
    fail = reject;
  });
  let cancels = 0;
  const settled = untilAborted(work, controller.signal, () => cancels++);
  controller.abort();
  assert.deepEqual(await settled, { aborted: true });
  // An unhandled rejection here would fail the test run.
  fail(new Error("late"));
  await assert.rejects(work);
  assert.equal(cancels, 1);
});

test("untilAborted – a signal that already fired cancels at once", async () => {
  let cancels = 0;
  const settled = untilAborted(new Promise(() => {}), AbortSignal.abort(), () => cancels++);
  assert.deepEqual(await settled, { aborted: true });
  assert.equal(cancels, 1);
});

test("untilAborted – an abort after the work settled does not cancel anything", async () => {
  const controller = new AbortController();
  await untilAborted(Promise.resolve(1), controller.signal, () => assert.fail("too late"));
  controller.abort();
});

test("local names and language tags containing SERVICE stay local", () => {
  for (const term of ["?éservice", "$service日", "ex:a.service", "ex:service.b", '"x"@service']) {
    assert.equal(queryUsesService(`PREFIX ex: <urn:> SELECT * { ?s ?p ${term} }`), false, term);
  }
  assert.ok(queryUsesService("SELECT * { ?s ?p ?o.SERVICE <urn:e> { ?s ?p ?o } }"));
});

test("malformed result envelopes cannot masquerade as empty answers", () => {
  for (const json of ["{}", "null", '{"boolean":"false"}', '{"head":{"vars":[]},"results":{"bindings":{}}}',
    '{"head":{"vars":["s"]},"results":{"bindings":[null]}}']) {
    assert.equal(parseServiceResults(json, 10).kind, "error", json);
  }
  const ask = parseServiceResults('{"head":{},"boolean":false}', 1);
  assert.ok(ask.kind === "ask" && !ask.value);
});

test("a capped answer keeps only the visible rows in the raw document", () => {
  const capped = parseServiceResults(SELECT_JSON, 1);
  assert.ok(capped.kind === "select");
  assert.deepEqual(JSON.parse(capped.rawJson), capped.results);
  assert.deepEqual(capped.results.results.bindings.map((r) => r.name.value), ["Alice"]);
  const empty = parseServiceResults(SELECT_JSON, 0);
  assert.ok(empty.kind === "select" && empty.truncated);
  assert.equal(empty.rowCount, 0);
  assert.equal(empty.totalRows, 2);
});
