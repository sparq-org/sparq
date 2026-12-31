// [OPUS-4.8] sq-rvgr2.1 — unit tests for the spec factory.
//   1. The registry (src/data/specs.ts) round-trips: unique slugs, every source .typ exists,
//      every status has a human label. This mirrors the guarantee build-specs.mjs relies on.
//   2. The HTML post-processor (injectTocAndIds in scripts/build-specs.mjs) turns bare Typst
//      HTML into ReSpec/TR conventions: numbered headings get stable ids, a linked Table of
//      Contents is built from them, and unnumbered headings (Abstract / SOTD) are excluded.
// Run via `npm run test:unit`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

import { SPECS, specBySlug, STATUS_LABEL } from "../src/data/specs.ts";
import { injectTocAndIds, mergeHeadingAnchors } from "../scripts/build-specs.mjs";
import { makeScrollersFocusable } from "../scripts/scrollable-html.mjs";

const SITE = dirname(fileURLToPath(import.meta.url)).replace(/\/test$/, "");

test("the specs registry round-trips: unique slugs, existing sources, labelled statuses", () => {
  assert.ok(SPECS.length >= 1, "at least one spec must be registered");
  const slugs = new Set();
  for (const s of SPECS) {
    assert.ok(!slugs.has(s.slug), `duplicate slug: ${s.slug}`);
    slugs.add(s.slug);
    assert.ok(
      existsSync(join(SITE, "specs", s.source)),
      `spec source missing: specs/${s.source}`,
    );
    assert.ok(STATUS_LABEL[s.status], `spec ${s.slug} has an unlabelled status: ${s.status}`);
    assert.equal(specBySlug(s.slug), s, "specBySlug must resolve every registered slug");
  }
});

test("specBySlug returns undefined for an unknown slug", () => {
  assert.equal(specBySlug("does-not-exist"), undefined);
});

// [FABLE-5] sq-q4jdu — the trust-graph-authz draft's honesty caveats are LOAD-BEARING
// (the bead's acceptance gate): the source must (a) resolve from the registry, (b) carry
// the explicit no-ZK/privacy/unlinkability disclaimer and the sq-qhy4 external-audit-pending
// caveat, and (c) hard-code no timing/perf figure (the spec factory's perf gate enforces the
// number class; this pins the unit-level regression for the phrases).
test("trust-graph-authz: registered, and its honesty caveats are present in the source", () => {
  const spec = specBySlug("trust-graph-authz");
  assert.ok(spec, "specBySlug('trust-graph-authz') must resolve");
  const src = readFileSync(join(SITE, "specs", spec.source), "utf8");
  assert.match(
    src,
    /no ZK, privacy, or unlinkability claim/,
    "the explicit 'no ZK, privacy, or unlinkability claim' disclaimer must be present",
  );
  assert.match(
    src,
    /sq-qhy4/,
    "the sq-qhy4 external-audit-pending caveat must be present",
  );
  assert.match(src, /clear-path/i, "the clear-path-only framing must be present");
  // No hard-coded timing figures (ms/µs/ns latencies or throughput-per-second numbers).
  assert.doesNotMatch(
    src,
    /\d+(?:\.\d+)?\s*(?:ns|µs|us|ms)\b|\d+\s*(?:ops|queries|req|triples)\/s/i,
    "a spec is a design surface, not a benchmark — no hard-coded timing figures",
  );
});

// The examples and the grammar of this specification run in crates/sparq-shaclc
// (tests/spec_examples.rs), which finds them by the tag of their code block.
test("shacl-compact-extended: registered as a proposal, with every tagged example kind", () => {
  const spec = specBySlug("shacl-compact-extended");
  assert.ok(spec, "specBySlug('shacl-compact-extended') must resolve");
  assert.equal(spec.status, "unofficial");
  const src = readFileSync(join(SITE, "specs", spec.source), "utf8");
  for (const tag of [
    "shaclc",
    "shaclc-extended",
    "shaclc-invalid",
    "turtle",
    "turtle-extended",
    "turtle-refused",
    "residual",
    "ebnf",
    "datatypes",
  ]) {
    assert.ok(src.includes("\n```" + tag + "\n"), `a ${tag} block must remain`);
  }
  const ids = [...src.matchAll(/#req\("(SCE-[A-Z0-9-]+)"\)/g)].map((m) => m[1]);
  assert.equal(new Set(ids).size, ids.length, "requirement identifiers must be unique");
  assert.match(src, /a strict parser rejects a document that uses any extension/);
  assert.match(src, /MUST NOT return part of a\s+document/);
});

// [GPT-5.6] sq-tag1q.4 — pin the acceptance-critical SPARQL-CRDT design boundaries. These
// assertions are deliberately exact enough that weakening the convergence claim, omitting
// skolemisation, or moving WHERE evaluation to receivers makes the test fail.
test("sparql-crdt: registered with the required convergence and origin-evaluation boundaries", () => {
  const spec = specBySlug("sparql-crdt");
  assert.ok(spec, "specBySlug('sparql-crdt') must resolve");
  const src = readFileSync(join(SITE, "specs", spec.source), "utf8");
  const compact = src.replace(/\s+/g, " ");

  assert.match(compact, /SU-Set and Live Linked Data/, "the SU-Set prior-art section must remain");
  assert.match(compact, /== m-ld/, "the m-ld prior-art section must remain");
  assert.match(compact, /== NextGraph/, "the NextGraph prior-art section must remain");
  assert.match(
    compact,
    /Every blank node entering the replicated dataset.*MUST.*replaced at the origin boundary.*Skolem IRI/,
    "blank-node identity must be resolved through mandatory origin skolemisation",
  );
  assert.match(
    compact,
    /WHERE` group graph pattern.*MUST.*evaluated exactly once at the origin/,
    "pattern updates must use evaluate-at-origin semantics",
  );
  assert.match(
    compact,
    /strong eventual consistency:.*same set of valid deltas.*same materialised quad set/,
    "the precise dataset-level SEC claim must remain",
  );
  assert.match(
    compact,
    /MUST NOT.*preservation of the source.*pattern-based update/,
    "the draft must not overclaim intention preservation",
  );
  assert.match(
    compact,
    /#dfn\[replica\].*#dfn\[delta-relay\].*#dfn\[origin-evaluator\]/,
    "all three conformance classes must remain",
  );
  assert.match(
    compact,
    /Version-1 CRDT metadata.*MUST.*stored and exchanged out of band/,
    "the out-of-band journal/sidecar decision must remain explicit",
  );
});

// The requirement ids of solid-vector-api are its conformance surface: each is defined once,
// every reference resolves (in this document and in the vector extension it builds on), and each
// group of ids has a row in the implementation-status table.
test("solid-vector-api: requirement ids are unique, resolvable and covered by the status table", () => {
  const read = (slug) => readFileSync(join(SITE, "specs", specBySlug(slug).source), "utf8");
  const src = read("solid-vector-api");
  const ids = (text, fn) => [...text.matchAll(new RegExp(`#${fn}\\("([^"]+)"\\)`, "g"))].map((m) => m[1]);

  // Typst reads a line that starts with "400." or "2022." as a numbered-list item.
  assert.deepEqual(src.match(/^\s*\d{3,}\. .*$/gm), null, "a wrapped number became a list item");

  const defined = ids(src, "rid");
  assert.ok(defined.length > 0);
  assert.deepEqual(defined, [...new Set(defined)], "a requirement id is defined twice");
  for (const id of ids(src, "rref")) assert.ok(defined.includes(id), `dangling reference: ${id}`);

  const inherited = ids(read("sparql-vector-genai"), "rid");
  for (const id of ids(src, "vg")) assert.ok(inherited.includes(id), `no such requirement: ${id}`);

  const status = src.slice(src.indexOf("= Implementation status"), src.indexOf("= Open questions"));
  const groups = new Set([...status.matchAll(/`(SV-[A-Z]+)`/g)].map((m) => m[1]));
  assert.deepEqual([...groups].sort(), [...new Set(defined.map((id) => id.replace(/-\d+$/, "")))].sort());
});

test("injectTocAndIds slugs numbered headings and builds a linked ToC", () => {
  const body =
    '<section class="introductory" id="abstract"><h2>Abstract</h2><p>a</p></section>' +
    "<h2>1. Introduction</h2><p>x</p>" +
    "<h2>2. Terminology</h2><p>y</p>" +
    "<h3>2.1. Sub term</h3><p>z</p>" +
    "<h2>3. References</h2><p>r</p>";
  const out = injectTocAndIds(body);

  // Numbered headings get slug ids derived from their text (number stripped).
  assert.match(out, /<h2 id="introduction">1\. Introduction<\/h2>/);
  assert.match(out, /<h2 id="terminology">2\. Terminology<\/h2>/);
  assert.match(out, /<h3 id="sub-term">2\.1\. Sub term<\/h3>/);
  assert.match(out, /<h2 id="references">3\. References<\/h2>/);

  // A ToC nav is emitted, with anchors to those ids and the section numbers.
  assert.match(out, /<nav id="toc"[^>]*>/);
  assert.match(out, /<a href="#introduction">/);
  assert.match(out, /<a href="#terminology">/);
  assert.match(out, /<a href="#sub-term">/);
  assert.match(out, /<a href="#references">/);

  // The Abstract heading is unnumbered → it must NOT get an id and NOT appear in the ToC.
  assert.match(out, /<section class="introductory" id="abstract"><h2>Abstract<\/h2>/);
  const toc = out.match(/<nav id="toc"[\s\S]*?<\/nav>/)[0];
  assert.doesNotMatch(toc, /Abstract/);

  // The ToC is inserted BEFORE the first numbered heading (after the Abstract section).
  assert.ok(out.indexOf('<nav id="toc"') < out.indexOf('id="introduction"'));
  assert.ok(out.indexOf("</section>") < out.indexOf('<nav id="toc"'));

  // The nested h3 is nested under an <ol> inside its parent h2 list item (a sub-list opened
  // right after the parent's anchor, before the parent <li> closes).
  assert.match(toc, /Terminology<\/a><ol><li><a href="#sub-term">/);
});

test("injectTocAndIds leaves an all-unnumbered fragment untouched", () => {
  const body = "<h2>Abstract</h2><p>only intro material, nothing numbered</p>";
  assert.equal(injectTocAndIds(body), body);
});

test("injectTocAndIds preserves a pre-existing id on a numbered heading", () => {
  const body = '<h2 id="custom">1. Kept</h2>';
  const out = injectTocAndIds(body);
  assert.match(out, /<h2 id="custom">1\. Kept<\/h2>/);
  assert.match(out, /<a href="#custom">/);
});

test("injectTocAndIds never lets an auto-slug collide with a pre-existing custom id", () => {
  // First heading claims the id "intro" explicitly; a LATER heading titled "Intro" would slugify
  // to the same "intro" unless the pre-existing id is recorded. The auto-slug must be disambiguated.
  const body = '<h2 id="intro">1. Preface</h2>' + "<h2>2. Intro</h2>";
  const out = injectTocAndIds(body);
  assert.match(out, /<h2 id="intro">1\. Preface<\/h2>/);
  assert.match(out, /<h2 id="intro-2">2\. Intro<\/h2>/);
  // Both anchors are distinct in the ToC.
  assert.match(out, /<a href="#intro">/);
  assert.match(out, /<a href="#intro-2">/);
});

test("mergeHeadingAnchors moves a heading-anchor id onto its heading", () => {
  const body =
    '<p>Intro.</p><p><span id="sec-a" class="heading-anchor"></span></p><h2>1. Alpha</h2>' +
    '<p id="sec-b"><span id="sec-b" class="heading-anchor"></span></p><h3 id="sec-b">1.1. Beta</h3>' +
    '<p><span id="sec-c" class="heading-anchor"></span></p><h3 id="other">1.2. Gamma</h3>' +
    '<pre><code>id="sec-a"</code></pre>';
  const out = mergeHeadingAnchors(body);
  assert.match(out, /<h2 id="sec-a">1\. Alpha<\/h2>/);
  assert.match(out, /<\/h2><h3 id="sec-b">1\.1\. Beta/);
  assert.equal(out.split('id="sec-b"').length - 1, 1, "duplicate id dropped");
  assert.match(out, /<h3 id="other"><span id="sec-c" class="heading-anchor"><\/span>1\.2\. Gamma/);
  assert.ok(out.includes('<code>id="sec-a"</code>'), "code text untouched");
  // The ToC goes before the heading that now carries the anchor id, and keeps that id.
  const withToc = injectTocAndIds(out);
  assert.ok(withToc.indexOf('<nav id="toc"') < withToc.indexOf('<h2 id="sec-a">'));
  assert.match(withToc, /href="#sec-a"/);
});

test("injectTocAndIds never generates a slug that an existing id already uses", () => {
  const out = injectTocAndIds('<h2>1. Intro</h2><h3 id="intro">1.1. Later</h3>');
  assert.equal(out.split('id="intro"').length - 1, 1);
  assert.match(out, /<h2 id="intro-2">1\. Intro<\/h2>/);
});

test("code blocks and tables take the keyboard focus under unique names from their section", () => {
  const out = makeScrollersFocusable(
    "<pre>before any heading</pre>" +
      '<h2 id="x">1. Requests &amp; "answers"</h2><pre><code>a</code></pre>' +
      '<ol><li><pre class="wide">b</pre></li></ol>' +
      "<table><tr><td><table></table></td></tr></table>" +
      "<h4>1.1. <code>ASK</code>\n form</h4><table class=\"t\"></table>",
  );
  assert.equal(
    out,
    '<pre tabindex="0" role="group" aria-label="Code">before any heading</pre>' +
      '<h2 id="x">1. Requests &amp; "answers"</h2>' +
      '<pre tabindex="0" role="group" aria-label="Code in 1. Requests &amp; &quot;answers&quot;"><code>a</code></pre>' +
      '<ol><li><pre class="wide" tabindex="0" role="group" aria-label="Code in 1. Requests &amp; &quot;answers&quot; (2)">b</pre></li></ol>' +
      '<div class="table-scroll" tabindex="0" role="group" aria-label="Table in 1. Requests &amp; &quot;answers&quot;">' +
      "<table><tr><td><table></table></td></tr></table></div>" +
      "<h4>1.1. <code>ASK</code>\n form</h4>" +
      '<div class="table-scroll" tabindex="0" role="group" aria-label="Table in 1.1. ASK form"><table class="t"></table></div>',
  );
});

test("a formula that a phone cannot show whole scrolls in a box of its own", () => {
  const short = "<math><mi>a</mi><mo>&lt;</mo><mi>b</mi></math>";
  const long = `<math>${"<mi>a</mi><mo>&lt;</mo>".repeat(8)}</math>`;
  const block = '<math display="block"><mi>a</mi></math>';
  const attributes = (n) => `tabindex="0" role="group" aria-label="Formula${n}"`;
  assert.equal(
    makeScrollersFocusable(`<p>${short} ${long}</p>${block}<table><td>${long}</td></table>`),
    `<p>${short} <span class="math-scroll" ${attributes("")}>${long}</span></p>` +
      `<div class="math-scroll" ${attributes(" (2)")}>${block}</div>` +
      `<div class="table-scroll" tabindex="0" role="group" aria-label="Table"><table><td>${long}</td></table></div>`,
  );
});
