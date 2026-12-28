// Which quads of a workspace came from which local file.
//
// The store is a set of quads and remembers no origin. So for every file that can be read again,
// lib/local-files.ts keeps the quads that this file *added*: those the store did not hold before.
// They are the only quads a later re-read may take away. A quad that another import supplies too
// stops belonging to the file, from then on it stays. This errs on the side of keeping data.
//
// Quads are compared as the N-Quads lines the engine writes, which spell equal terms equally.

import { isLineFormat } from "./parse-lines.js";

/**
 * How the engine's parsers label the nodes they make up: `[]` in Turtle is numbered, one in TriG
 * or JSON-LD gets a random number in hex, without leading zeros. RDF stores write such labels
 * into their dumps too, so the spelling alone does not say that a label was made up.
 */
const LABEL = "_:(?:__ttl_anon_\\d+_\\d+|[0-9a-f]{20,32})";

/** The document that quads were parsed from; no `text` if the native loader read it from disk. */
export interface SourceDocument {
  format: string;
  text?: string;
}

/**
 * Rename the blank nodes a parser generated to `scope_0`, `scope_1`, … in order of appearance.
 *
 * The Turtle parser numbers them from a counter that starts again on every page load, so two
 * imports can produce the same label for different nodes, which the store would take for one.
 * Labels written in the document are left alone: they are how two files, or two versions of one,
 * speak about the same node.
 */
export function scopeGeneratedNodes(
  quads: string,
  scope: string,
  { format, text }: SourceDocument,
): string {
  // These formats have no unlabelled nodes.
  if (isLineFormat(format) || format === "hdt") return quads;
  if (!new RegExp(LABEL).test(quads)) return quads;
  const written = text === undefined ? null : new Set(text.match(new RegExp(LABEL, "g")));
  // Without the text, a hex label may be a written one. If it is not, it is random, and no other
  // import has it anyway.
  const generated = (label: string) =>
    written ? !written.has(label) : label.startsWith("_:__ttl_anon_");

  const names = new Map<string, string>();
  return replaceLabels(quads, (label) => {
    if (!generated(label)) return label;
    const name = names.get(label) ?? `_:${scope}_${names.size}`;
    names.set(label, name);
    return name;
  });
}

/** Replace the labels that look generated, but not text like them inside IRIs and literals. */
function replaceLabels(quads: string, replace: (label: string) => string): string {
  const token = new RegExp(`["<]|${LABEL}(?=\\s)`, "g");
  const parts: string[] = [];
  let copied = 0;
  for (let match = token.exec(quads); match; match = token.exec(quads)) {
    const start = match.index;
    if (match[0] === '"') {
      token.lastIndex = literalEnd(quads, start);
    } else if (match[0] === "<") {
      // `<<` opens a triple term, which may contain blank nodes.
      token.lastIndex = quads[start + 1] === "<" ? start + 2 : after(quads, ">", start);
    } else {
      parts.push(quads.slice(copied, start), replace(match[0]));
      copied = token.lastIndex;
    }
  }
  parts.push(quads.slice(copied));
  return parts.join("");
}

function after(text: string, end: string, from: number): number {
  const at = text.indexOf(end, from);
  return at === -1 ? text.length : at + end.length;
}

/** Not a regular expression, which runs out of stack on a literal of many megabytes. */
function literalEnd(text: string, start: number): number {
  let end = start + 1;
  for (;;) {
    end = after(text, '"', end);
    let backslashes = 0;
    while (text[end - 2 - backslashes] === "\\") backslashes++;
    if (backslashes % 2 === 0 || end === text.length) return end;
  }
}

/** A blank node scope that no other import has. */
export function newScope(): string {
  return `b${Array.from(crypto.getRandomValues(new Uint32Array(2)), (n) => n.toString(36)).join("")}`;
}

export function quadSet(quads: string): Set<string> {
  const set = new Set(quads.split("\n"));
  set.delete("");
  return set;
}

export const quadText = (quads: Iterable<string>): string => Array.from(quads).join("\n");

/** `quads` without those another import supplies: the file no longer decides about them alone. */
export function withoutShared(quads: Iterable<string>, supplied: ReadonlySet<string>): Set<string> {
  return new Set(Array.from(quads).filter((quad) => !supplied.has(quad)));
}

/** What importing or re-reading a file does to the store. */
export interface FileUpdate {
  /** The whole store afterwards, as N-Quads. */
  store: string;
  /** The quads the file supplied, as they went into the store. */
  supplied: Set<string>;
  /** The quads that belong to the file afterwards. */
  owned: Set<string>;
  /** The blank node scope used, to pass in as `previous.scope` next time. */
  scope: string;
  added: number;
  removed: number;
}

/**
 * Bring a file's `incoming` quads into the `current` store.
 *
 * With `reread`, the quads that belong to the file and are no longer in it go away. Without (an
 * ordinary import of a file that was imported before), they stay, and still belong to it.
 */
export function updateFromFile(
  current: string,
  incoming: string,
  previous: { owned: string; scope: string } | null,
  reread: boolean,
  document: SourceDocument,
): FileUpdate {
  const store = quadSet(current);
  const owned = quadSet(previous?.owned ?? "");

  // An unchanged file gets the labels it had, and changes nothing. In a changed file the count
  // may have shifted, and an old label could now name another node: use fresh ones.
  let scope = previous?.scope ?? newScope();
  let supplied = quadSet(scopeGeneratedNodes(incoming, scope, document));
  if (previous && !Array.from(supplied).every((quad) => store.has(quad))) {
    scope = newScope();
    supplied = quadSet(scopeGeneratedNodes(incoming, scope, document));
  }

  const next = new Set(store);
  if (reread) for (const quad of withoutShared(owned, supplied)) next.delete(quad);
  const removed = store.size - next.size;
  for (const quad of supplied) next.add(quad);
  return {
    store: quadText(next),
    supplied,
    owned: new Set([
      ...(reread ? [] : owned),
      ...Array.from(supplied).filter((quad) => owned.has(quad) || !store.has(quad)),
    ]),
    scope,
    added: next.size - (store.size - removed),
    removed,
  };
}
