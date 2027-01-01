// [OPUS-4.8] sq-0po6 — unit tests for the pure inference helpers that back the live
// /surface/inference page: the output-triple reader, the materializeStats / why() JSON
// parsers, the CURIE shortening, and the proof-tree flattening. The wasm `Reasoner`
// bindings themselves are proven by the Rust tests in crates/sparq-reason-wasm; here we
// only test the framework-free JS shaping of their string outputs. Run via
// `npm run test:unit`.
import { test } from "node:test";
import assert from "node:assert/strict";

import {
  outputTriples,
  parseStats,
  parseProof,
  shortenTerm,
  formatTriple,
  proofRows,
  ruleLabel,
} from "../src/lib/inference.ts";

const P = "<http://ex/p>";
/** The object of `<a> <p> OBJECT .`, or null when the line is dropped. */
const objectOf = (object) => outputTriples(`<http://ex/a> ${P} ${object} .`)[0]?.object ?? null;

test("outputTriples: subject, predicate and object of an IRI triple", () => {
  assert.deepEqual(
    outputTriples(
      "<http://ex/Socrates> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://ex/Mortal> .",
    ),
    [
      {
        subject: "<http://ex/Socrates>",
        predicate: "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>",
        object: "<http://ex/Mortal>",
      },
    ],
  );
});

// `Reasoner.why` takes the terms back, so every escape must survive undecoded.
test("outputTriples: terms keep their verbatim spelling", () => {
  for (const term of [
    '"30"^^<http://www.w3.org/2001/XMLSchema#integer>',
    '"hi"@en-GB',
    '"hi"@ar--rtl',
    '"a \\"b\\" c"',
    '"line\\nbreak \\u00E9 \\\\"',
    '"ends in a dot ."',
    "<http://ex/caf\\u00E9>",
    "_:b1",
    "_:b.1",
    '<<( <http://ex/s> <http://ex/p> "o . >"@en )>>',
  ]) {
    assert.equal(objectOf(term), term);
  }
  assert.equal(outputTriples(`_:b0 ${P} _:b1 .`)[0].subject, "_:b0");
});

test("outputTriples: drops lines that are not a default-graph triple", () => {
  for (const line of [
    "",
    "   ",
    "# a comment",
    "<a> <b> <c>", // missing terminator
    "<a> <b> .", // only two terms
    "<a> <b> <c> <d> .", // four terms
    '<a> <b> "unterminated .',
  ]) {
    assert.deepEqual(outputTriples(line), [], line);
  }
});

test("outputTriples: parses a document, skipping blanks and comments", () => {
  const doc = [
    "<http://ex/Socrates> <http://ex/p> <http://ex/Human> .",
    "",
    "# comment",
    "<http://ex/Socrates> <http://ex/p> <http://ex/Mortal> .",
    "",
  ].join("\n");
  assert.deepEqual(
    outputTriples(doc).map((t) => t.object),
    ["<http://ex/Human>", "<http://ex/Mortal>"],
  );
});

test("parseStats: valid and invalid", () => {
  const s = parseStats(
    '{"profile":"rdfs","baseTriples":2,"closureTriples":5,"entailed":3}',
  );
  assert.deepEqual(s, {
    profile: "rdfs",
    baseTriples: 2,
    closureTriples: 5,
    entailed: 3,
  });
  assert.throws(() => parseStats('{"profile":"rdfs"}'));
  assert.throws(() => parseStats("null"));
});

test("parseProof: a tree, the null literal, and a malformed doc", () => {
  const json =
    '{"root":2,"nodes":[' +
    '{"id":0,"conclusion":["<a>","<sco>","<b>"],"rule":"asserted","premises":[]},' +
    '{"id":1,"conclusion":["<s>","<type>","<a>"],"rule":"asserted","premises":[]},' +
    '{"id":2,"conclusion":["<s>","<type>","<b>"],"rule":"rdfs9","premises":[0,1]}]}';
  const tree = parseProof(json);
  assert.equal(tree?.root, 2);
  assert.equal(tree?.nodes.length, 3);

  assert.equal(parseProof("null"), null);
  assert.throws(() => parseProof('{"nodes":[]}')); // no root
});

test("shortenTerm: well-known prefixes, leaves the rest alone", () => {
  assert.equal(shortenTerm("<http://ex/Socrates>"), "ex:Socrates");
  assert.equal(
    shortenTerm("<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>"),
    "rdf:type",
  );
  assert.equal(
    shortenTerm("<http://www.w3.org/2002/07/owl#sameAs>"),
    "owl:sameAs",
  );
  assert.equal(shortenTerm("<http://other/X>"), "<http://other/X>");
  assert.equal(shortenTerm('"a literal"'), '"a literal"'); // untouched
});

test("formatTriple: CURIE-compacts all three positions", () => {
  assert.equal(
    formatTriple({
      subject: "<http://ex/Socrates>",
      predicate: "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>",
      object: "<http://ex/Mortal>",
    }),
    "ex:Socrates rdf:type ex:Mortal",
  );
});

test("proofRows: indents premises and back-references shared sub-proofs", () => {
  // node 0 is a shared premise of both node 1 and node 2 (the root).
  const tree = {
    root: 2,
    nodes: [
      { id: 0, conclusion: ["<a>", "<p>", "<b>"], rule: "asserted", premises: [] },
      { id: 1, conclusion: ["<c>", "<p>", "<d>"], rule: "rdfsX", premises: [0] },
      { id: 2, conclusion: ["<e>", "<p>", "<f>"], rule: "rdfsY", premises: [1, 0] },
    ],
  };
  const rows = proofRows(tree);
  // Root first (depth 0), then its first premise (depth 1) and ITS premise (depth 2),
  // then the root's second premise — node 0 again — as a repeated back-ref (depth 1).
  assert.equal(rows[0].node.id, 2);
  assert.equal(rows[0].depth, 0);
  assert.equal(rows.at(-1).node.id, 0);
  assert.equal(rows.at(-1).repeated, true);
  // node 0 appears exactly twice: once expanded, once as a back-ref.
  const zero = rows.filter((r) => r.node.id === 0);
  assert.equal(zero.length, 2);
  assert.equal(zero.filter((r) => r.repeated).length, 1);
});

test("proofRows: tolerates an out-of-range premise index", () => {
  const tree = {
    root: 1,
    nodes: [
      { id: 0, conclusion: ["<a>", "<p>", "<b>"], rule: "asserted", premises: [] },
      { id: 1, conclusion: ["<c>", "<p>", "<d>"], rule: "rdfsX", premises: [0, 99] },
    ],
  };
  // The bogus premise 99 is skipped, not a crash.
  const rows = proofRows(tree);
  assert.equal(rows.length, 2);
});

test("ruleLabel: leaf vs derived", () => {
  assert.equal(ruleLabel("asserted"), "asserted");
  assert.equal(ruleLabel("rdfs9"), "rdfs9");
});

test("stats require a profile and whole triple counts", () => {
  const counts = { baseTriples: 1, closureTriples: 2, entailed: 1 };
  for (const patch of [{}, { profile: "rdfs", baseTriples: -1 }, { profile: "owl-rl", entailed: 0.5 }]) {
    assert.throws(() => parseStats(JSON.stringify({ ...counts, ...patch })), /materializeStats/);
  }
});

test("invalid proof nodes fail before rendering", () => {
  const node = { id: 0, conclusion: ["<a>", "<p>", "<b>"], rule: "asserted", premises: [] };
  for (const tree of [
    { root: 1, nodes: [node] },
    { root: 0, nodes: [null] },
    { root: 0, nodes: [{ ...node, conclusion: ["<a>"] }] },
    { root: 0, nodes: [{ ...node, premises: ["0"] }] },
  ]) assert.throws(() => parseProof(JSON.stringify(tree)), /why/);
});

test("shared derived premises are expanded once in proof order", () => {
  const nodes = [[], [0], [1, 1]].map((premises, id) => ({ id, premises }));
  assert.deepEqual(proofRows({ root: 2, nodes }).map(({ node, depth, repeated }) =>
    [node.id, depth, repeated]), [[2, 0, false], [1, 1, false], [0, 2, false], [1, 1, true]]);
});
