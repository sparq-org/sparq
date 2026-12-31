// Documents of a pod in the store: each is a graph with the address of the document as its name.
// So a query can say which document a statement comes from, and reading a document again replaces
// exactly what it said before.

import { termToNTriples, type SparqlBinding, type SparqlTerm, type WasmStoreCtor } from "@sparq/client";

import { loadWithContexts } from "../credential-import.js";
import { withDocumentBase } from "../document-base.js";
import type { PodDocument } from "./pod.js";

/**
 * The statements of `document` as N-Quads, one per line, in the graph named by its address. Those
 * in graphs of its own are among them.
 *
 * Its blank nodes get names of their own: servers number them in every document from the start, and
 * the store would take two with the same name for one. The names depend on the document alone, so
 * reading it again changes nothing if it is the same.
 */
export async function graphOf(Store: WasmStoreCtor, document: PodDocument): Promise<string[]> {
  const { url, format } = document;
  const text = withDocumentBase(document.text, format, url);
  const store =
    (format === "jsonld" ? loadWithContexts(Store, text, format, false) : null) ??
    Store.load(text, format);
  let rows: SparqlBinding[];
  try {
    rows = JSON.parse(store.query("SELECT ?s ?p ?o { ?s ?p ?o }")).results.bindings;
  } finally {
    store.free();
  }
  const scope = await shortHash(url);
  const names = new Map<string, string>();
  const rename = (term: SparqlTerm): SparqlTerm => {
    if (term.type === "bnode") {
      const name = names.get(term.value) ?? `pod${scope}_${names.size}`;
      names.set(term.value, name);
      return { ...term, value: name };
    }
    if (term.type !== "triple") return term;
    const { subject, predicate, object } = term.value;
    return { ...term, value: { subject: rename(subject), predicate, object: rename(object) } };
  };
  return rows.map(({ s, p, o }) =>
    [rename(s), p, rename(o), { type: "uri", value: url } as const].map(termToNTriples).join(" ") + " .",
  );
}

async function shortHash(text: string): Promise<string> {
  const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return Array.from(new Uint8Array(hash, 0, 6), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

/** The name of the graph that a line of N-Quads is in, or null for the default graph. */
export function graphOfLine(line: string): string | null {
  if (!line.endsWith("> .")) return null;
  // No IRI contains a space, so this is the start of the last term, if that is an IRI at all.
  const start = line.lastIndexOf(" <") + 1;
  const last = line.slice(start, -2);
  if (!/^<[^<>"]*>$/.test(last)) return null;
  // With only a subject and a predicate before it, it is the object.
  return /^(?:<[^>]*>|_:\S+) <[^>]*>$/.test(line.slice(0, start - 1)) ? null : last.slice(1, -1);
}

/** Whether the graph `name` is one of `selection`, or is below one of its folders. */
export function isBelow(name: string, selection: readonly string[]): boolean {
  return selection.some((url) => (url.endsWith("/") ? name.startsWith(url) : name === url));
}

/**
 * Put the `incoming` lines into the `current` store in place of the graphs of `selection`. Those of
 * `unread`, documents and folders that could not be read this time, stay as they are.
 */
export function replaceGraphs(
  current: string,
  incoming: string,
  selection: readonly string[],
  unread: readonly string[],
): { store: string; removed: number } {
  const lines = current.split("\n").filter((line) => line !== "");
  const kept = lines.filter((line) => {
    const graph = graphOfLine(line);
    return graph === null || !isBelow(graph, selection) || isBelow(graph, unread);
  });
  return {
    store: [...kept, incoming].filter((part) => part !== "").join("\n"),
    removed: lines.length - kept.length,
  };
}
