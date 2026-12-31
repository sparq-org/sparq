import { test } from "node:test";
import assert from "node:assert/strict";

import type { WasmStoreCtor } from "@sparq/client";

import { podServer, type Resource } from "../../../test-support/pod.js";
import { wasm } from "../../../test-support/wasm.js";
import { graphOf, graphOfLine, replaceGraphs } from "./graphs.js";
import {
  MAX_DOCUMENTS,
  nameOf,
  openAddress,
  parentOf,
  parseAddress,
  PodError,
  readAll,
  readFolder,
  type PodDocument,
  type PodReader,
} from "./pod.js";

const { Store } = await wasm<{ Store: WasmStoreCtor }>("core");

const POD = "https://alice.example/";
const ME = `${POD}profile/card#me`;
const STORAGE = { link: '<http://www.w3.org/ns/pim/space#Storage>; rel="type"' };

function reader(resources: Record<string, Resource>, signal?: AbortSignal) {
  const server = podServer(resources);
  return { ...server, reader: { Store, fetch: server.fetch, signal } satisfies PodReader };
}

const urls = (entries: { url: string }[]) => entries.map(({ url }) => url);

test("an address may lack its scheme, but has to be one", () => {
  assert.equal(parseAddress(" alice.example/profile/card#me "), "https://alice.example/profile/card#me");
  assert.equal(parseAddress("http://alice.example"), "http://alice.example/");
  assert.equal(parseAddress("localhost:3000/a/"), "http://localhost:3000/a/");
  assert.equal(parseAddress("http://localhost:3000/"), "http://localhost:3000/");
  for (const wrong of ["", "  ", "alice", "https://", "a b.example", "ftp://alice.example/", "javascript:a.b"]) {
    assert.throws(() => parseAddress(wrong), /Enter an address/, wrong);
  }
});

test("folders and names of addresses", () => {
  assert.equal(parentOf(`${POD}a/b?x#y`), `${POD}a/`);
  assert.equal(parentOf(`${POD}a/b/`), `${POD}a/`);
  assert.equal(parentOf(`${POD}a`), POD);
  assert.equal(parentOf(POD), null);
  assert.equal(nameOf(`${POD}a/two%20words/`), "two words");
  assert.equal(nameOf(`${POD}100%`), "100%");
  assert.equal(nameOf(POD), "alice.example");
});

test("a folder lists what is directly in it, folders first", async () => {
  const { reader: pod } = reader({
    [POD]: {
      body: `@prefix ldp: <http://www.w3.org/ns/ldp#> .
        @prefix media: <http://www.w3.org/ns/iana/media-types/> .
        <> ldp:contains <z/>, <b.ttl>, <a.png>, <unknown>, <z/deep>, <https://evil.example/x>, <.>, "text" .
        <b.ttl> a ldp:Resource, <http://www.w3.org/ns/iana/media-types/text/turtle#Resource> .
        <a.png> a <http://www.w3.org/ns/iana/media-types/image/png#Resource> .`,
    },
  });
  const folder = await readFolder(pod, POD);
  assert.deepEqual(folder.entries, [
    { url: `${POD}z/`, folder: true, rdf: true },
    { url: `${POD}a.png`, folder: false, rdf: false },
    { url: `${POD}b.ttl`, folder: false, rdf: true },
    { url: `${POD}unknown`, folder: false, rdf: true },
  ]);
});

test("a WebID opens the pod that its profile names", async () => {
  const profile = {
    body: `@prefix space: <http://www.w3.org/ns/pim/space#> .
      <#me> space:storage <${POD}pod/>, <mailto:me@alice.example> ; <http://www.w3.org/ns/solid/terms#oidcIssuer> <https://id.example/> .
      <https://bob.example/#me> space:storage <https://bob.example/pod/> .`,
  };
  const { reader: pod } = reader({ [`${POD}profile/card`]: profile, [`${POD}pod/`]: {}, [`${POD}pod/x`]: {} });
  for (const address of [ME, `${POD}profile/card`]) {
    const opened = await openAddress(pod, address);
    assert.ok(opened.kind === "folder");
    assert.deepEqual(urls(opened.folder.entries), [`${POD}pod/x`]);
    assert.deepEqual(opened.profile, { webId: ME, providers: ["https://id.example/"], pods: [`${POD}pod/`] });
  }
});

test("a WebID whose profile names no pod opens the one it is in", async () => {
  const { reader: pod } = reader({
    [`${POD}alice/profile/card`]: { body: `<#me> <http://www.w3.org/ns/solid/terms#oidcIssuer> <https://id.example/> .` },
    [`${POD}alice/profile/`]: { status: 401, headers: { link: `<${"http://www.w3.org/ns/pim/space#Storage"}>; rel="about", <x>; rel="type"` } },
    [`${POD}alice/`]: { status: 401, headers: STORAGE },
    [POD]: { headers: STORAGE },
  });
  const opened = await openAddress(pod, `${POD}alice/profile/card#me`);
  assert.ok(opened.kind === "locked");
  assert.deepEqual(opened.profile?.pods, [`${POD}alice/`], "the nearest one");
  assert.deepEqual(opened.providers, ["https://id.example/"]);
});

test("a folder that is not public asks to sign in, at its own server if that is possible", async () => {
  const locked = { [`${POD}private/`]: { status: 401 } };
  const own = { [`${POD}.well-known/openid-configuration`]: { type: "application/json", body: `{"issuer":"${POD}"}` } };
  assert.deepEqual(await openAddress(reader({ ...locked, ...own }).reader, `${POD}private/`), {
    kind: "locked", providers: [POD], profile: null,
  });
  for (const status of [401, 403]) {
    assert.deepEqual(await openAddress(reader({ [`${POD}private/`]: { status } }).reader, `${POD}private/`), {
      kind: "locked", providers: [], profile: null,
    });
  }
  for (const start of [{ type: "text/html", body: "<html>" }, { body: `<> <https://v.example/p> 1 .` }]) {
    assert.deepEqual(await openAddress(reader({ ...own, [POD]: start }).reader, POD), {
      kind: "provider", providers: [POD], profile: null,
    });
  }
});

test("a single document opens as the only entry of its folder", async () => {
  const { reader: pod } = reader({
    [`${POD}a/b.ttl`]: { body: "<> <https://v.example/p> 1 ." },
    [`${POD}old`]: { moved: `${POD}a/b.ttl` },
  });
  for (const address of [`${POD}a/b.ttl#x`, `${POD}old`]) {
    assert.deepEqual(await openAddress(pod, address), {
      kind: "folder",
      folder: { url: `${POD}a/`, entries: [{ url: `${POD}a/b.ttl`, folder: false, rdf: true }] },
      profile: null,
    });
  }
});

test("what is no pod says so", async () => {
  const { reader: pod } = reader({ [`${POD}page`]: { type: "text/html" }, [`${POD}broken`]: { status: 500 } });
  await assert.rejects(openAddress(pod, `${POD}page`), /no RDF/);
  await assert.rejects(openAddress(pod, `${POD}missing`), (error) => error instanceof PodError && error.status === 404);
  await assert.rejects(openAddress(pod, `${POD}broken`), /500/);
  const silent = () => Promise.reject(new TypeError("Failed to fetch"));
  await assert.rejects(openAddress({ Store, fetch: silent }, POD), /No answer from alice\.example\./);
});

async function read(pod: PodReader, selection: string[]) {
  const documents: string[] = [];
  const steps: [number, number | null][] = [];
  const contents = await readAll(
    pod,
    selection,
    async ({ url }) => void documents.push(url),
    (done, total) => steps.push([done, total]),
  );
  return { documents: documents.sort(), contents, steps };
}

test("a selection is read with everything below its folders, each document once", async () => {
  const { reader: pod, requests } = reader({
    [`${POD}a/`]: { types: { "photo.jpg": "image/jpeg" } },
    [`${POD}a/one`]: {},
    [`${POD}a/photo.jpg`]: { type: "image/jpeg" },
    [`${POD}a/page`]: { type: "text/html" },
    [`${POD}a/sub/`]: {},
    [`${POD}a/sub/two`]: {},
    [`${POD}a/sub/secret`]: { status: 403 },
    [`${POD}a/closed/`]: { status: 401 },
    [`${POD}elsewhere`]: {},
  });
  const { documents, contents, steps } = await read(pod, [`${POD}a/`, `${POD}a/one`]);
  assert.deepEqual(documents, [`${POD}a/one`, `${POD}a/sub/two`]);
  assert.equal(contents.documents, 2);
  assert.equal(contents.others, 2, "a picture and a web page");
  assert.deepEqual(contents.failed.sort((a, b) => a.url.localeCompare(b.url)), [
    { url: `${POD}a/closed/`, reason: "Sign in to read this." },
    { url: `${POD}a/sub/secret`, reason: "You may not read this." },
  ]);
  assert.ok(!requests.includes(`${POD}a/photo.jpg`), "the listing says that it is a picture");
  assert.equal(requests.length, new Set(requests).size);
  assert.deepEqual(steps.at(-1), [4, 4]);
  assert.ok(steps.some(([, total]) => total === null), "no total while a folder is unread");
});

test("too many documents are refused before most of them are read", async () => {
  const many = Array.from({ length: MAX_DOCUMENTS + 1 }, (_, n) => `<> <http://www.w3.org/ns/ldp#contains> <d${n}> .`);
  const { reader: pod, requests } = reader({ [`${POD}big/`]: { body: many.join("\n") } });
  await assert.rejects(read(pod, [`${POD}big/`]), /more than 2,000 documents/);
  assert.equal(requests.length, 1);
});

test("stopping ends the reading at once", async () => {
  const stop = new AbortController();
  const { reader: pod, requests } = reader(
    { [`${POD}a/`]: {}, ...Object.fromEntries(Array.from({ length: 50 }, (_, n) => [`${POD}a/${n}`, {}])) },
    stop.signal,
  );
  await assert.rejects(
    readAll(pod, [`${POD}a/`], async () => stop.abort(new Error("stopped"))),
    /stopped/,
  );
  assert.ok(requests.length < 20);
});

const document = (text: string, format = "turtle", url = `${POD}a/doc`): PodDocument => ({ url, text, format });

test("a document becomes the graph with its address as name", async () => {
  const lines = await graphOf(Store, document(`<#x> <https://v.example/p> <other>, "é \\"q\\" <a> .\\n"@en, 1.50 .`));
  assert.deepEqual(lines.sort(), [
    `<${POD}a/doc#x> <https://v.example/p> "1.50"^^<http://www.w3.org/2001/XMLSchema#decimal> <${POD}a/doc> .`,
    `<${POD}a/doc#x> <https://v.example/p> "é \\"q\\" <a> .\\n"@en <${POD}a/doc> .`,
    `<${POD}a/doc#x> <https://v.example/p> <${POD}a/other> <${POD}a/doc> .`,
  ]);
  const json = await graphOf(Store, document(`{"@id":"#x","https://v.example/p":{"@id":"other"}}`, "jsonld"));
  assert.deepEqual(json, [`<${POD}a/doc#x> <https://v.example/p> <${POD}a/other> <${POD}a/doc> .`]);
});

test("a document with graphs in it stays one graph", async () => {
  const value = '"1"^^<http://www.w3.org/2001/XMLSchema#integer>';
  const expected = [
    `<${POD}a/doc> <https://v.example/p> ${value} <${POD}a/doc> .`,
    `<${POD}a/doc#x> <https://v.example/p> ${value} <${POD}a/doc> .`,
  ];
  const trig = `<> <https://v.example/p> 1 . <https://evil.example/g> { <#x> <https://v.example/p> 1 }`;
  assert.deepEqual((await graphOf(Store, document(trig, "trig"))).sort(), expected.sort());
});

test("a JSON-LD document gives the same lines every time", async () => {
  const people = Array.from({ length: 12 }, (_, n) => ({ "https://v.example/n": n, "https://v.example/k": {} }));
  const read = () => graphOf(Store, document(JSON.stringify(people), "jsonld"));
  const first = await read();
  assert.equal(first.length, 24);
  for (let i = 0; i < 5; i++) assert.deepEqual(await read(), first);
});

test("blank nodes with the same name in two documents stay two, and keep their names", async () => {
  const text = `_:b0 <https://v.example/p> _:b0, [ <https://v.example/q> <<( _:b0 <https://v.example/p> _:b0 )>> ] .`;
  const nodes = (lines: string[]) => new Set(lines.join(" ").match(/_:\S+/g));
  const one = await graphOf(Store, document(text));
  const again = await graphOf(Store, document(text));
  const two = await graphOf(Store, document(text, "turtle", `${POD}a/two`));
  assert.equal(nodes(one).size, 2);
  assert.deepEqual(one, again);
  for (const node of nodes(two)) assert.ok(!nodes(one).has(node));
  // The engine reads them back as they are.
  const store = Store.loadDataset([...one, ...two].join("\n"), "nquads");
  assert.equal(JSON.parse(store.query("SELECT (COUNT(*) AS ?n) { GRAPH ?g { ?s ?p ?o } }")).results.bindings[0].n.value, "6");
  store.free();
});

test("the graph of a line of N-Quads", () => {
  const g = "https://g.example/";
  for (const [line, graph] of [
    [`<a:s> <a:p> <${g}> .`, null],
    [`_:b <a:p> <${g}> .`, null],
    [`<a:s> <a:p> _:b .`, null],
    [`<a:s> <a:p> "x <${g}> ." .`, null],
    [`<a:s> <a:p> "x"^^<${g}> .`, null],
    [`<a:s> <a:p> "a <b> c"^^<${g}> .`, null],
    [`<a:s> <a:p> <<( <a:s> <a:p> <${g}> )>> .`, null],
    [`<a:s> <a:p> <a:o> <${g}> .`, g],
    [`_:b <a:p> _:c <${g}> .`, g],
    [`<a:s> <a:p> "x"@en <${g}> .`, g],
    [`<a:s> <a:p> "a <b> c"^^<a:t> <${g}> .`, g],
    [`<a:s> <a:p> <<( <a:s> <a:p> <a:o> )>> <${g}> .`, g],
    [`<a:s> <a:p> <a:o> _:g .`, null],
    ["", null],
  ] as const) {
    assert.equal(graphOfLine(line), graph, line);
  }
});

test("reading again replaces the graphs of the selection and nothing else", () => {
  const line = (graph: string) => `<a:s> <a:p> <a:o> <${graph}> .`;
  const others = [`<a:s> <a:p> <${POD}a/x> .`, line(`${POD}ab`), line(`${POD}b`), line(`${POD}cd`)];
  const current = [...others, line(`${POD}a/x`), line(`${POD}a/gone`), line(`${POD}a/s/kept`), line(`${POD}c`)];
  const { store, removed } = replaceGraphs(
    current.join("\n"),
    line(`${POD}a/new`),
    [`${POD}a/`, `${POD}c`],
    [`${POD}a/s/`],
  );
  assert.deepEqual(store.split("\n"), [...others, line(`${POD}a/s/kept`), line(`${POD}a/new`)]);
  assert.equal(removed, 3);
  assert.equal(replaceGraphs("", "", [POD], []).store, "");
});
