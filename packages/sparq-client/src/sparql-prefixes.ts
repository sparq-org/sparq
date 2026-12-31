// [OPUS-4.8] sq-n5aw — framework-agnostic common-prefix support for the SPARQL editor.
//
// The editor uplift (`research/gui-design.md` §2, MVP item 1) calls for "prefix awareness".
// This module is the dependency-free, DOM-free core of that: a curated registry of well-known
// RDF vocabulary prefixes, plus pure helpers to (a) find which well-known prefixes a query
// USES but does not DECLARE, and (b) render the PREFIX lines to prepend. No React, no DOM — so
// the same logic serves the Next.js site and the Tauri 2 webview, and is unit-testable in
// `node:test`. It takes no opinion on UI; a component decides how to surface the suggestion.

import { isWritablePrefixBinding } from "./rdf-syntax.js";
import { tokenizeSparql } from "./sparql-highlight.js";

/** A well-known prefix → namespace IRI binding. */
export interface PrefixBinding {
  prefix: string;
  iri: string;
}

/**
 * The curated registry of common RDF vocabulary prefixes the editor can offer. These are the
 * widely-used, stable namespaces (the same families the site's built-in datasets and example
 * queries use: `ex:`/`foaf:`/`rdf:`/`rdfs:`/`xsd:`/`dc:`). Ordered roughly by ubiquity so a
 * "insert all common prefixes" affordance produces a sensible block. Not exhaustive by design
 * — it is a STARTER set for the playground, not a vocabulary directory.
 */
export const COMMON_PREFIXES: readonly PrefixBinding[] = [
  { prefix: "rdf", iri: "http://www.w3.org/1999/02/22-rdf-syntax-ns#" },
  { prefix: "rdfs", iri: "http://www.w3.org/2000/01/rdf-schema#" },
  { prefix: "owl", iri: "http://www.w3.org/2002/07/owl#" },
  { prefix: "xsd", iri: "http://www.w3.org/2001/XMLSchema#" },
  { prefix: "foaf", iri: "http://xmlns.com/foaf/0.1/" },
  { prefix: "dc", iri: "http://purl.org/dc/terms/" },
  { prefix: "dcterms", iri: "http://purl.org/dc/terms/" },
  { prefix: "skos", iri: "http://www.w3.org/2004/02/skos/core#" },
  { prefix: "schema", iri: "https://schema.org/" },
  { prefix: "sh", iri: "http://www.w3.org/ns/shacl#" },
  { prefix: "prov", iri: "http://www.w3.org/ns/prov#" },
  { prefix: "geo", iri: "http://www.opengis.net/ont/geosparql#" },
  { prefix: "void", iri: "http://rdfs.org/ns/void#" },
  { prefix: "ex", iri: "http://example.org/" },
];

/**
 * Which prefixes a query declares and which it uses, read from the highlighter's tokens, so that
 * comments, strings and IRIs don't count. The empty prefix `:` has the label `""`.
 */
function readPrefixes(query: string): { declared: PrefixBinding[]; used: Set<string> } {
  const declared: PrefixBinding[] = [];
  const used = new Set<string>();
  const tokens = tokenizeSparql(query).filter((t) => t.type !== "comment" && t.text.trim() !== "");
  tokens.forEach((token, i) => {
    if (token.type !== "prefixed") return;
    const colon = token.text.indexOf(":");
    const prefix = token.text.slice(0, colon);
    // `@prefix` declares a prefix in Turtle, not in SPARQL.
    if (/^prefix$/i.test(tokens[i - 1]?.text) && tokens[i - 2]?.text !== "@") {
      const iri = tokens[i + 1];
      if (colon === token.text.length - 1 && iri?.type === "iri") {
        declared.push({ prefix, iri: iri.text.slice(1, -1) });
      }
    } else if (prefix !== "_") {
      used.add(prefix);
    }
  });
  return { declared, used };
}

/** The set of prefix labels a query DECLARES (via `PREFIX foo: <…>`). The empty prefix `:`
 * is represented as the empty string. */
export function declaredPrefixes(query: string): Set<string> {
  return new Set(readPrefixes(query).declared.map((b) => b.prefix));
}

/**
 * The full `prefix -> namespace-IRI` bindings a query DECLARES (via `PREFIX foo: <…>`). The
 * empty prefix `:` is represented by the empty-string label. First declaration of a label wins.
 * Best-effort over the highlight grammar (not a full parse) — intended for re-using the user's
 * own prefixes when abbreviating result IRIs (see `prettyTurtle`). [OPUS-4.8] sq-gb4o (#805)
 *
 * A declaration whose label is not a `PN_PREFIX` or whose IRI holds a character IRIREF forbids
 * is skipped, so every returned binding can be written back as a declaration unchanged (#6719).
 */
export function declaredPrefixBindings(query: string): PrefixBinding[] {
  const out = new Map<string, PrefixBinding>();
  for (const binding of readPrefixes(query).declared) {
    if (!out.has(binding.prefix) && isWritablePrefixBinding(binding)) out.set(binding.prefix, binding);
  }
  return [...out.values()];
}

/** The set of prefix labels a query USES (a prefixed name `foo:bar`), wherever it stands: also
 * in a path (`^foo:bar`, `foo:a/foo:b`) or after `^^`. Best-effort over the highlight grammar,
 * not a full parse; intended for the "you used `foaf:` but didn't declare it" hint. */
export function usedPrefixes(query: string): Set<string> {
  return readPrefixes(query).used;
}

/**
 * The well-known prefixes a query USES but has not DECLARED — i.e. the {@link COMMON_PREFIXES}
 * the editor can offer to insert. Returns them in {@link COMMON_PREFIXES} order. A prefix the
 * query uses but that is NOT in the common registry is omitted (the editor has no IRI to
 * suggest for it).
 */
export function missingCommonPrefixes(query: string): PrefixBinding[] {
  const { declared, used } = readPrefixes(query);
  const labels = new Set(declared.map((b) => b.prefix));
  return COMMON_PREFIXES.filter((b) => used.has(b.prefix) && !labels.has(b.prefix));
}

/** Render `PREFIX foo: <iri>` lines for the given bindings (one per line, no trailing
 * newline). Throws when a label is not a `PN_PREFIX` or an IRI holds a character IRIREF
 * forbids, rather than emit a declaration that ends early (#6719). */
export function renderPrefixLines(bindings: readonly PrefixBinding[]): string {
  return bindings
    .map((b) => {
      if (!isWritablePrefixBinding(b)) {
        throw new Error(
          `renderPrefixLines: ${JSON.stringify(b.prefix)} -> ${JSON.stringify(b.iri)} is not a writable PREFIX declaration`,
        );
      }
      return `PREFIX ${b.prefix}: <${b.iri}>`;
    })
    .join("\n");
}

/**
 * Prepend the given prefix declarations to a query, skipping any the query already declares,
 * and separating the inserted block from the body with a blank line. Returns the query
 * unchanged when there is nothing new to add. Pure — does not mutate its input. Throws as
 * {@link renderPrefixLines} does for a binding that cannot be declared as written.
 */
export function withPrefixes(query: string, bindings: readonly PrefixBinding[]): string {
  const declared = declaredPrefixes(query);
  const toAdd = bindings.filter((b) => !declared.has(b.prefix));
  if (toAdd.length === 0) return query;
  const block = renderPrefixLines(toAdd);
  const body = query.replace(/^\s+/, ""); // trim leading whitespace so the block sits flush
  return body.length > 0 ? `${block}\n\n${body}` : block;
}
