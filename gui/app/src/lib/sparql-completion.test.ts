// Unit tests for the SPARQL editor's completion logic.
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import {
  completionContext,
  datasetPrefix,
  localCompletions,
  opensWhileTyping,
  termCompletions,
  writeIri,
} from "./sparql-completion.js";

/** Splits `text` at its `|`, which marks the caret. */
function at(marked: string): { text: string; caret: number } {
  const caret = marked.indexOf("|");
  assert.notEqual(caret, -1);
  return { text: marked.slice(0, caret) + marked.slice(caret + 1), caret };
}

/** The context at the marked caret as `kind:replaced text:typed`, or null. */
function contextAt(marked: string): string | null {
  const { text, caret } = at(marked);
  const context = completionContext(text, caret);
  return context && `${context.kind} ${text.slice(context.start, context.end)} ${context.typed}`;
}

function local(marked: string): string[] {
  const { text, caret } = at(marked);
  const context = completionContext(text, caret);
  assert.ok(context);
  return localCompletions(text, context).map((item) => item.insert);
}

function terms(marked: string, iris: string[]): string[] {
  const { text, caret } = at(marked);
  const context = completionContext(text, caret);
  assert.ok(context);
  return termCompletions(
    text,
    context,
    iris.map((iri) => ({ iri, kind: "iri", edits: 0 })),
  ).map((item) => item.insert);
}

test("finds the token at the caret and what accepting would replace", () => {
  assert.equal(contextAt("SELECT ?na|me WHERE"), "variable ?name na");
  assert.equal(contextAt("FILTER(?na|-1 > 0)"), "variable ?na na");
  assert.equal(contextAt("SELECT $|"), "variable $ ");
  assert.equal(contextAt("{ ?s foaf:na| }"), "prefixed foaf:na foaf:na");
  assert.equal(contextAt("{ ?s foaf:na|me. }"), "prefixed foaf:name foaf:na");
  assert.equal(contextAt("{ ?s :|x }"), "prefixed :x :");
  assert.equal(contextAt("{ ?s ex:caf%C3| }"), "prefixed ex:caf%C3 ex:caf%C3");
  assert.equal(contextAt("{ ?s <http://ex/a#b| }"), "iri <http://ex/a#b http://ex/a#b");
  assert.equal(contextAt("{ ?s <http://ex/|a> ?o }"), "iri <http://ex/a> http://ex/");
  assert.equal(contextAt("{ ?s ali| }"), "word ali ali");
  assert.equal(contextAt("{ ?s \u00e9t\u00e9| }"), "word \u00e9t\u00e9 \u00e9t\u00e9");
  assert.equal(contextAt("{ ?s | }"), "word  ");
  assert.equal(contextAt("PREFIX fo|"), "prefix-declaration fo fo");
});

test("offers nothing in strings, comments, numbers, tags, blank nodes and path operators", () => {
  for (const marked of [
    '{ ?s ?p "ali| }',
    '{ ?s ?p "a ?x| }',
    "{ ?s ?p '''a\nfoaf:na| ''' }",
    "# see <http://ex|",
    "SELECT * # foaf:na|",
    "LIMIT 10|",
    '{ ?s ?p "x"@en| }',
    "{ ?s ?p _:b| }",
    "{ ?s foaf:knows?| ?o }",
    "{ ?s (foaf:knows)?| ?o }",
  ]) {
    assert.equal(contextAt(marked), null, marked);
  }
  // The string and the comment have ended.
  assert.equal(contextAt('{ ?s ?p "x" ; foaf:na| }'), "prefixed foaf:na foaf:na");
  assert.equal(contextAt("# note\nfoaf:na|"), "prefixed foaf:na foaf:na");
});

test("opens by itself only at the end of a token with something to go on", () => {
  const opens = (marked: string): boolean => {
    const { text, caret } = at(marked);
    const context = completionContext(text, caret);
    return context !== null && opensWhileTyping(context, text, caret);
  };
  for (const marked of ["?|", "?na|", "foaf:|", "<ht|", "<ht|>", "fo|", "PREFIX |"]) {
    assert.equal(opens(marked), true, marked);
  }
  for (const marked of ["?n|ame", "foaf:|name", "<h|", "?x <|", "f|", "SELECT |"]) {
    assert.equal(opens(marked), false, marked);
  }
});

test("offers the query's other variables once, in order, with the typed sigil", () => {
  const query = 'SELECT ?name WHERE { ?person ?p ?name . # ?noise\n ?s ?q "?nope" . FILTER(';
  assert.deepEqual(local(`${query}?n|`), ["?name"]);
  assert.deepEqual(local(`${query}$P|`), ["$person", "$p"]);
  assert.deepEqual(local(`${query}?|`), ["?name", "?person", "?p", "?s", "?q"]);
  // A dot or a minus right behind a variable is not part of its name.
  assert.deepEqual(local("SELECT ?na| { ?s foaf:name ?name. ?s ?p ?nab-1 }"), ["?name", "?nab"]);
  // Editing the only use of a variable must not offer the variable itself.
  assert.deepEqual(local("SELECT ?na|me"), []);
  assert.deepEqual(local("SELECT ?name| WHERE { ?s ?p ?name }"), []);
});

test("offers declared prefixes first and hides a common one the query rebinds", () => {
  const query = "PREFIX foo: <http://foo/> PREFIX foaf: <http://mine/> SELECT * { ?s ";
  const { text, caret } = at(`${query}fo|`);
  const context = completionContext(text, caret);
  assert.ok(context);
  assert.deepEqual(localCompletions(text, context), [
    { kind: "prefix", insert: "foo:", detail: "http://foo/" },
    { kind: "prefix", insert: "foaf:", detail: "http://mine/" },
  ]);
  assert.deepEqual(local("PREFIX foa|"), ["foaf: <http://xmlns.com/foaf/0.1/>"]);
  // With nothing typed, variables come before prefixes.
  assert.deepEqual(local("SELECT ?s { | }").slice(0, 2), ["?s", "rdf:"]);
});

test("looks prefixed names up by their expanded IRI", () => {
  const lookup = (marked: string): string | null => {
    const { text, caret } = at(marked);
    const context = completionContext(text, caret);
    assert.ok(context);
    return datasetPrefix(text, context);
  };
  assert.equal(lookup("foaf:na|"), "http://xmlns.com/foaf/0.1/na");
  assert.equal(lookup("PREFIX foaf: <http://mine/> foaf:na|"), "http://mine/na");
  assert.equal(lookup("PREFIX : <http://mine/> :na|"), "http://mine/na");
  assert.equal(lookup("nosuch:na|"), null);
  assert.equal(lookup("<ali|"), "ali");
  assert.equal(lookup("ali|"), "ali");
  assert.equal(lookup("?ali|"), null);
});

test("writes an IRI with the longest fitting prefix, and in full when a name would not do", () => {
  const query = "PREFIX a: <http://ex/> PREFIX b: <http://ex/people/> SELECT * {}";
  assert.equal(writeIri(query, "http://ex/people/alice"), "b:alice");
  assert.equal(writeIri(query, "http://ex/people/caf%C3%A9"), "b:caf%C3%A9");
  assert.equal(writeIri(query, "http://ex/people/a/b"), "<http://ex/people/a/b>");
  assert.equal(writeIri(query, "http://ex/people/"), "<http://ex/people/>");
  assert.equal(writeIri(query, "http://ex/a.b"), "<http://ex/a.b>");
  assert.equal(writeIri(query, "http://ex/100%"), "<http://ex/100%>");
  assert.equal(writeIri(query, "http://ex/a> . DROP ALL #"), null);
});

test("keeps the notation being typed", () => {
  const title = "http://purl.org/dc/terms/title";
  assert.deepEqual(terms("dcterms:ti|", [title]), ["dcterms:title"]);
  assert.deepEqual(terms("dc:ti|", [title]), ["dc:title"]);
  assert.deepEqual(terms("<ti|", [title, "http://bad iri"]), [`<${title}>`]);
  // What is already there is not a completion.
  assert.deepEqual(terms("dc:title|", [title]), []);
});

test("accepting a completion never consumes the statement dot", () => {
  assert.equal(contextAt("{ ?s ?p ex:alice.| }"), "word  ");
  assert.equal(contextAt("{ ?s ?p ex:al|ice. }"), "prefixed ex:alice ex:al");
  assert.equal(contextAt("{ ?s ?p ex:a.b| }"), "prefixed ex:a.b ex:a.b");
});

test("prefix suggestions keep the declared case", () => {
  assert.deepEqual(local("PREFIX Cat: <urn:cat:> SELECT * { ca|"), ["Cat:"]);
});

test("prefix suggestions ignore examples in comments and strings", () => {
  const query = '# PREFIX ex: <urn:old:>\nPREFIX ex: <urn:new:> SELECT * { ?s ?p " PREFIX fake: <urn:fake:> " }';
  assert.equal(writeIri(query, "urn:new:item"), "ex:item");
  assert.equal(writeIri(query, "urn:fake:item"), "<urn:fake:item>");
});

test("a long label is shortened only between characters", () => {
  const context = completionContext("ali", 3)!;
  const label = "a".repeat(199) + "😀tail";
  const [item] = termCompletions("ali", context, [{ iri: "urn:a", kind: "label", label, edits: 0 }]);
  assert.equal(item.detail, "a".repeat(199) + "😀");
});

test("an interior dot stays in the token on either side of the caret", () => {
  assert.equal(contextAt("ex:a.|b."), "prefixed ex:a.b ex:a.");
  assert.equal(contextAt("ex:a|..b."), "prefixed ex:a..b ex:a");
});

test("escaped punctuation in a local name belongs to the replacement", () => {
  const { text, caret } = at("ex:a\\#b|c.");
  const context = completionContext(text, caret);
  assert.ok(context);
  assert.equal(datasetPrefix(text, context), "http://example.org/a#b");
  assert.equal(text.slice(context.start, context.end), "ex:a\\#bc");
  assert.equal(contextAt("ex:a|\\/b."), "prefixed ex:a\\/b ex:a");
});

test("completion replaces a whole variable when it contains a supplementary character", () => {
  assert.equal(contextAt("SELECT ?ab|😀c WHERE"), "variable ?ab😀c ab");
  assert.equal(contextAt("SELECT ?😀|c WHERE"), "variable ?😀c 😀");
});

test("an IRI can contain a nonbreaking space on either side of the caret", () => {
  assert.equal(contextAt("<urn:a\u00a0b|>"), "iri <urn:a\u00a0b> urn:a\u00a0b");
  assert.equal(contextAt("<urn:a|\u00a0b>"), "iri <urn:a\u00a0b> urn:a");
});
