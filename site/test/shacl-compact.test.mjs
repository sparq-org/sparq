// [OPUS-4.8] sq-pvg2 (#796) — unit tests for the SHACL Compact Syntax (SCS) serializer
// (src/lib/shacl-compact.ts). These cover the pure, framework-free shapes-graph -> SCS
// rendering against hand-built triples (no React, no wasm): golden output for a node +
// property shape, path expression rendering, the bare-literal numeric/boolean rules,
// prefix emission, and the HONEST "not expressible in compact syntax" reporting for
// logical constraints (sh:or). Run via `npm run test:unit`.
import { test } from "node:test";
import assert from "node:assert/strict";

import { shapesToCompact } from "../src/lib/shacl-compact.ts";

const SH = "http://www.w3.org/ns/shacl#";
const RDF = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XSD = "http://www.w3.org/2001/XMLSchema#";
const EX = "http://example.org/";

const iri = (v) => ({ termType: "NamedNode", value: v });
const bnode = (v) => ({ termType: "BlankNode", value: v });
const lit = (value, datatype) => ({ termType: "Literal", value, datatype });
const t = (s, p, o) => ({ subject: s, predicate: p, object: o });

const PREFIXES = [{ prefix: "ex", iri: EX }];

test("renders a node shape with targetClass and a property shape with count + datatype", () => {
  // ex:PersonShape -> ex:Person { ex:name [1..1] xsd:string . }
  const triples = [
    t(iri(`${EX}PersonShape`), iri(`${RDF}type`), iri(`${SH}NodeShape`)),
    t(iri(`${EX}PersonShape`), iri(`${SH}targetClass`), iri(`${EX}Person`)),
    t(iri(`${EX}PersonShape`), iri(`${SH}property`), bnode("p1")),
    t(bnode("p1"), iri(`${SH}path`), iri(`${EX}name`)),
    t(bnode("p1"), iri(`${SH}minCount`), lit("1", `${XSD}integer`)),
    t(bnode("p1"), iri(`${SH}maxCount`), lit("1", `${XSD}integer`)),
    t(bnode("p1"), iri(`${SH}datatype`), iri(`${XSD}string`)),
  ];

  const { text, unsupported } = shapesToCompact(triples, PREFIXES);

  assert.equal(unsupported.length, 0, "fully expressible in SCS");
  // prefix block emitted for the prefixes actually used
  assert.match(text, /^PREFIX ex: <http:\/\/example\.org\/>$/m);
  assert.match(text, /^PREFIX xsd: <http:\/\/www\.w3\.org\/2001\/XMLSchema#>$/m);
  // node-shape header with target arrow
  assert.match(text, /shape ex:PersonShape -> ex:Person \{/);
  // property line: path, count, datatype as inline param, terminated by " ."
  assert.match(text, /ex:name \[1\.\.1\] datatype=xsd:string \./);
});

test("renders inverse / sequence / alternative / star path expressions", () => {
  const seqHead = bnode("seqHead");
  const triples = [
    t(iri(`${EX}S`), iri(`${RDF}type`), iri(`${SH}NodeShape`)),
    // inverse path: ^ex:parent
    t(iri(`${EX}S`), iri(`${SH}property`), bnode("inv")),
    t(bnode("inv"), iri(`${SH}path`), bnode("invNode")),
    t(bnode("invNode"), iri(`${SH}inversePath`), iri(`${EX}parent`)),
    t(bnode("inv"), iri(`${SH}minCount`), lit("0", `${XSD}integer`)),
    // sequence path: ex:a / ex:b
    t(iri(`${EX}S`), iri(`${SH}property`), bnode("seq")),
    t(bnode("seq"), iri(`${SH}path`), seqHead),
    t(seqHead, iri(`${RDF}first`), iri(`${EX}a`)),
    t(seqHead, iri(`${RDF}rest`), bnode("seq2")),
    t(bnode("seq2"), iri(`${RDF}first`), iri(`${EX}b`)),
    t(bnode("seq2"), iri(`${RDF}rest`), iri(`${RDF}nil`)),
  ];

  const { text } = shapesToCompact(triples, PREFIXES);
  assert.match(text, /\^ex:parent \[0\.\.\*\]/);
  assert.match(text, /ex:a \/ ex:b/);
});

test("numeric/boolean literals render bare; closed=true is emitted", () => {
  const triples = [
    t(iri(`${EX}S`), iri(`${RDF}type`), iri(`${SH}NodeShape`)),
    t(iri(`${EX}S`), iri(`${SH}closed`), lit("true", `${XSD}boolean`)),
    t(iri(`${EX}S`), iri(`${SH}property`), bnode("age")),
    t(bnode("age"), iri(`${SH}path`), iri(`${EX}age`)),
    t(bnode("age"), iri(`${SH}minInclusive`), lit("0", `${XSD}integer`)),
  ];
  const { text } = shapesToCompact(triples, PREFIXES);
  assert.match(text, /closed=true \./);
  assert.match(text, /minInclusive=0/);
  // a bare integer, NOT a quoted/typed literal
  assert.doesNotMatch(text, /minInclusive="0"/);
});

test("logical constraints (sh:or) are reported as unsupported, never silently dropped", () => {
  const triples = [
    t(iri(`${EX}S`), iri(`${RDF}type`), iri(`${SH}NodeShape`)),
    t(iri(`${EX}S`), iri(`${SH}targetClass`), iri(`${EX}Thing`)),
    t(iri(`${EX}S`), iri(`${SH}or`), bnode("orlist")),
  ];
  const { unsupported } = shapesToCompact(triples, PREFIXES);
  assert.equal(unsupported.length, 1);
  assert.match(unsupported[0], /sh:or/);
  assert.match(unsupported[0], /compact syntax/i);
});

test("an empty / non-shape graph yields empty SCS, no crash", () => {
  const { text, unsupported } = shapesToCompact([], PREFIXES);
  assert.equal(text, "");
  assert.equal(unsupported.length, 0);
});

test("a full IRI is emitted in <> when no prefix covers it", () => {
  const triples = [
    t(iri("urn:shape:1"), iri(`${RDF}type`), iri(`${SH}NodeShape`)),
    t(iri("urn:shape:1"), iri(`${SH}targetClass`), iri("urn:class:Foo")),
  ];
  const { text } = shapesToCompact(triples, PREFIXES);
  assert.match(text, /shape <urn:shape:1> -> <urn:class:Foo> \{/);
});

test("constraints identify implicit shapes and preserve the triple term node kind", () => {
  const s = iri(EX + "S");
  const { text, unsupported } = shapesToCompact([
    t(s, iri(SH + "datatype"), iri(XSD + "integer")),
    t(iri(EX + "Other"), iri(SH + "property"), bnode("p")),
    t(bnode("p"), iri(SH + "path"), iri(EX + "claim")),
    t(bnode("p"), iri(SH + "nodeKind"), iri(SH + "TripleTerm")),
  ], PREFIXES);
  assert.match(text, /shape ex:S \{\s+datatype=xsd:integer \./);
  assert.match(text, /ex:claim TripleTerm \./);
  assert.deepEqual(unsupported, []);
});

test("omitted shapes, missing paths and unsupported constraints are reported", () => {
  const s = iri(EX + "S");
  for (const [triples, reason] of [
    [[t(bnode("root"), iri(SH + "targetNode"), iri(EX + "a"))], /blank/i],
    [[t(s, iri(SH + "path"), iri(EX + "name"))], /property/i],
    [[t(s, iri(SH + "property"), bnode("missing"))], /path/i],
    [[t(s, iri(SH + "nodeKind"), iri(EX + "Unknown"))], /nodeKind/],
    [[t(s, iri(RDF + "type"), iri(SH + "NodeShape")), t(s, iri(SH + "sparql"), bnode("q"))], /sparql/],
  ]) {
    assert.match(shapesToCompact(triples, PREFIXES).unsupported.join(" "), reason);
  }
});

test("broken lists never become partial constraints or paths", () => {
  const s = iri(EX + "S"), list = bnode("list");
  for (const tail of [[], [t(list, iri(RDF + "rest"), list)]]) {
    const { text, unsupported } = shapesToCompact([
      t(s, iri(SH + "targetNode"), iri(EX + "a")),
      t(s, iri(SH + "in"), list),
      t(list, iri(RDF + "first"), iri(EX + "first")),
      ...tail,
    ], PREFIXES);
    assert.doesNotMatch(text, /in=/);
    assert.match(unsupported.join(" "), /sh:in/);
  }
});

test("recursive paths are reported, while a shared path can be used twice", () => {
  const s = iri(EX + "S"), p = bnode("p"), path = bnode("path");
  const triples = [t(s, iri(SH + "property"), p), t(p, iri(SH + "path"), path)];
  const cyclic = shapesToCompact([...triples, t(path, iri(SH + "inversePath"), path)], PREFIXES);
  assert.match(cyclic.unsupported.join(" "), /path/);
  assert.doesNotMatch(cyclic.text, /\^/);
  const shared = bnode("shared"), tail = bnode("tail");
  const valid = shapesToCompact([
    ...triples,
    t(path, iri(RDF + "first"), shared), t(path, iri(RDF + "rest"), tail),
    t(tail, iri(RDF + "first"), shared), t(tail, iri(RDF + "rest"), iri(RDF + "nil")),
    t(shared, iri(SH + "oneOrMorePath"), iri(EX + "parent")),
  ], PREFIXES);
  assert.match(valid.text, /\(ex:parent\+\) \/ \(ex:parent\+\)/);
  assert.deepEqual(valid.unsupported, []);
});

test("node constraints parse back as constraints on the shape itself", async () => {
  const { parse } = await import("shaclc-parse");
  const s = iri(EX + "Shape");
  const { text } = shapesToCompact([
    t(s, iri(SH + "nodeKind"), iri(SH + "IRI")),
    t(s, iri(SH + "targetClass"), iri(EX + "Item")),
  ], PREFIXES);
  const quads = parse(text);
  assert.ok(quads.some((q) => q.subject.value === s.value &&
    q.predicate.value === SH + "nodeKind" && q.object.value === SH + "IRI"));
});

test("a valid list retains all members, their order and literal types", () => {
  const s = iri(EX + "S"), head = bnode("head"), tail = bnode("tail");
  const { text, unsupported } = shapesToCompact([
    t(s, iri(SH + "targetClass"), iri(EX + "Item")), t(s, iri(SH + "in"), head),
    t(head, iri(RDF + "first"), { ...lit("hi"), language: "en-GB" }),
    t(head, iri(RDF + "rest"), tail),
    t(tail, iri(RDF + "first"), lit("1.50", XSD + "decimal")),
    t(tail, iri(RDF + "rest"), iri(RDF + "nil")),
  ], PREFIXES);
  assert.ok(text.includes('in=[ "hi"@en-GB 1.50 ]'));
  assert.deepEqual(unsupported, []);
});

test("an incomplete path list is never shortened to a direct path", () => {
  const s = iri(EX + "S"), p = bnode("p"), path = bnode("path");
  const result = shapesToCompact([
    t(s, iri(SH + "property"), p), t(p, iri(SH + "path"), path),
    t(path, iri(RDF + "first"), iri(EX + "name")),
  ], PREFIXES);
  assert.match(result.unsupported.join(" "), /path/);
  assert.doesNotMatch(result.text, /ex:name/);
});

test("a property cannot silently lose a nested constraint or coerce a count", () => {
  const s = iri(EX + "S"), p = bnode("p");
  const base = [t(s, iri(SH + "property"), p), t(p, iri(SH + "path"), iri(EX + "name"))];
  const nested = shapesToCompact([...base, t(p, iri(SH + "property"), bnode("q"))], PREFIXES);
  assert.match(nested.unsupported.join(" "), /sh:property/);
  const count = shapesToCompact([...base, t(p, iri(SH + "minCount"), lit("1", XSD + "string"))], PREFIXES);
  assert.match(count.unsupported.join(" "), /minCount/);
  assert.doesNotMatch(count.text, /\[1\.\./);
});

test("ambiguous paths and counts are not reduced to their first value", () => {
  const s = iri(EX + "S"), p = bnode("p");
  const base = [
    t(s, iri(SH + "property"), p),
    t(p, iri(SH + "path"), iri(EX + "name")),
    t(p, iri(SH + "minCount"), lit("1", XSD + "integer")),
  ];
  for (const extra of [t(p, iri(SH + "path"), iri(EX + "other")),
    t(p, iri(SH + "minCount"), lit("2", XSD + "integer"))]) {
    const { text, unsupported } = shapesToCompact([...base, extra], PREFIXES);
    assert.doesNotMatch(text, /ex:name/);
    assert.match(unsupported.join(" "), /path|minCount/);
  }
});

test("an unsupported property target is reported and an alternative path stays grouped", () => {
  const s = iri(EX + "S"), p = bnode("p"), alt = bnode("alt");
  const head = bnode("a"), tail = bnode("b"), star = bnode("star");
  const { text, unsupported } = shapesToCompact([
    t(s, iri(SH + "property"), p), t(p, iri(SH + "path"), star),
    t(p, iri(SH + "targetNode"), iri(EX + "bob")),
    t(star, iri(SH + "zeroOrMorePath"), alt),
    t(alt, iri(SH + "alternativePath"), head),
    t(head, iri(RDF + "first"), iri(EX + "a")), t(head, iri(RDF + "rest"), tail),
    t(tail, iri(RDF + "first"), iri(EX + "b")), t(tail, iri(RDF + "rest"), iri(RDF + "nil")),
  ], PREFIXES);
  assert.ok(text.includes("(ex:a | ex:b)* ."));
  assert.match(unsupported.join(" "), /targetNode/);
});

test("a base direction is written after the language tag", () => {
  const render = (direction) =>
    shapesToCompact(
      [
        t(iri(`${EX}S`), iri(`${RDF}type`), iri(`${SH}NodeShape`)),
        t(iri(`${EX}S`), iri(`${SH}property`), bnode("p")),
        t(bnode("p"), iri(`${SH}path`), iri(`${EX}title`)),
        t(bnode("p"), iri(`${SH}hasValue`), { ...lit("مرحبا"), language: "ar", direction }),
      ],
      PREFIXES,
    ).text;
  assert.match(render("rtl"), /hasValue="مرحبا"@ar--rtl/);
  assert.match(render(undefined), /hasValue="مرحبا"@ar(?!-)/);
  assert.throws(() => render("up"), /base direction/);
});
