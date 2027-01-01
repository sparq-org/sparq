import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

import { initSync, Store } from "../../../../js/wasm/sparq_wasm.js";
import { withDocumentBase } from "./document-base.js";
import { fetchRdfDocument } from "./file-decompress.js";

initSync({ module: readFileSync(new URL("../../../../js/wasm/sparq_wasm_bg.wasm", import.meta.url)) });

const URL_ = "https://pod.example/people/card";
const P = "https://vocab.example/p";

/** The subjects that `text`, found at `url`, speaks about. */
function subjects(text: string, format: string, url = URL_): string[] {
  const store = Store.loadDataset(withDocumentBase(text, format, url), format);
  const { results } = JSON.parse(
    store.query("SELECT DISTINCT ?s { { ?s ?p ?o } UNION { GRAPH ?g { ?s ?p ?o } } } ORDER BY ?s"),
  ) as { results: { bindings: { s: { value: string } }[] } };
  store.free();
  return results.bindings.map(({ s }) => s.value);
}

test("Turtle and TriG: relative IRIs resolve against the document's address", () => {
  const turtle = `<#me> <${P}> 1 . <> <${P}> 1 . <../x> <${P}> 1 .`;
  const expected = ["https://pod.example/people/card", "https://pod.example/people/card#me", "https://pod.example/x"];
  assert.deepEqual(subjects(turtle, "turtle").sort(), expected.sort());
  assert.deepEqual(subjects(`GRAPH <g> { <#me> <${P}> 1 }`, "trig"), [`${URL_}#me`]);
});

test("the fragment of the address is not part of the base", () => {
  assert.deepEqual(subjects(`<> <${P}> 1 .`, "turtle", `${URL_}#me`), [URL_]);
});

test("characters that no IRI may contain are encoded", () => {
  const url = "https://pod.example/a?q={x}|^`";
  assert.deepEqual(subjects(`<#me> <${P}> 1 .`, "turtle", url), [
    "https://pod.example/a?q=%7Bx%7D%7C%5E%60#me",
  ]);
});

test("a base in the document wins", () => {
  const own = "https://own.example/";
  assert.deepEqual(subjects(`@base <${own}> . <#me> <${P}> 1 .`, "turtle"), [`${own}#me`]);
  const context = JSON.stringify({ "@context": { "@base": own }, "@id": "#me", [P]: 1 });
  assert.deepEqual(subjects(context, "jsonld"), [`${own}#me`]);
});

test("the lines in messages about Turtle stay the same", () => {
  const broken = `<#a> <${P}> 1 .\n<#b> oops`;
  assert.equal(withDocumentBase(broken, "turtle", URL_).split("\n").length, 2);
});

test("JSON-LD: relative IRIs resolve against the document's address", () => {
  const node = `"@id": "#me", "${P}": 1`;
  const shapes = {
    "without a context": `{ ${node} }`,
    "with one": `{ "@context": { "p": "${P}" }, "@id": "#me", "p": 1 }`,
    "with one at the end": `{ "@id": "#me", "p": "x", "@context" : {"p": "${P}"} }`,
    "with a list": `{ "@context": [ { "q": "${P}" }, { "p": "${P}" } ], "@id": "#me", "p": 1 }`,
    "with an empty list": `{ "@context": [ ], ${node} }`,
    "that forgets earlier contexts": `{ "@context": null, ${node} }`,
    "that forgets them in a list": `{"@context":[{"@base":"https://no.example/"},null,{"p":"${P}"}],"@id":"#me","p":1}`,
    "that ends by forgetting them": `{ "@context": [{ "p": "${P}" }, null], ${node} }`,
    "with its name escaped": `{ "\\u0040context": { "p": "${P}" }, "@id": "#me", "p": 1 }`,
    "with a name like it in a value": `{ "${P}": "\\"@context\\": {", "@id": "#me" }`,
    "with one twice": `{ "@context": { "p": "https://no.example/" }, "@context": { "p": "${P}" }, "@id": "#me", "p": 1 }`,
    "in a graph": `{ "@graph": [ { ${node} } ] }`,
    "in an array": `[ { ${node} } ]`,
  };
  for (const [name, text] of Object.entries(shapes)) {
    assert.deepEqual(subjects(text, "jsonld"), [`${URL_}#me`], name);
  }
});

test("JSON-LD: every object of an array gets the base, and each keeps its context", () => {
  const text = `[{"@id":"a","${P}":1}, {"@context":{"p":"${P}"},"@id":"b","p":[1,{"@id":"c"}]}, {}]`;
  assert.deepEqual(subjects(text, "jsonld"), [
    "https://pod.example/people/a",
    "https://pod.example/people/b",
  ]);
});

test("JSON-LD: everything else stays as it was written", () => {
  const number = `{"@id":"#me","${P}":12345678901234567890123}`;
  assert.ok(withDocumentBase(number, "jsonld", URL_).endsWith(number.slice(1)));
  for (const other of ["not json {", '"text"', "3", "null", "[]", "[1]"]) {
    assert.equal(withDocumentBase(other, "jsonld", URL_), other);
  }
});

test("formats without relative IRIs, and addresses that are no base, change nothing", () => {
  const line = "<https://a.example/s> <https://a.example/p> <https://a.example/o> .";
  assert.equal(withDocumentBase(line, "ntriples", URL_), line);
  assert.equal(withDocumentBase("<a> <b> <c> .", "turtle", "data:text/turtle,x"), "<a> <b> <c> .");
});

test("a fetch asks for RDF, without a header that a server has to permit, and says where it ended", async (t) => {
  const accepted: string[] = [];
  t.mock.method(globalThis, "fetch", async (_url: string, init: RequestInit) => {
    accepted.push(new Headers(init.headers).get("accept") ?? "");
    const response = new Response("", { headers: { "content-type": "text/turtle" } });
    return Object.defineProperty(response, "url", { value: "https://moved.example/d" });
  });
  const document = await fetchRdfDocument("https://pod.example/d");
  assert.equal(document.url, "https://moved.example/d");
  assert.match(accepted[0], /^text\/turtle,.*\*\/\*;q=0\.1$/);
  assert.ok(accepted[0].length <= 128 && !/["():<>?@[\\\]{}]/.test(accepted[0]));
});
