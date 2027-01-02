// [FABLE-5] sq-ixc3.16 — pure helpers for the Streaming tool's WORKSPACE FEED: turn the live
// store's whole-dataset N-Quads snapshot (engine-context `snapshotStore()`) into the per-update
// TRIPLE DELTA the RSP-QL query handle consumes.
//
// Why N-Quads parsing here at all: the RSP wasm surface (`Rsp.push`) takes one triple as three
// Turtle-syntax TERM STRINGS, while the engine context hands back the whole dataset as one
// N-Quads document. Every N-Quads term is valid Turtle (N-Quads ⊂ Turtle for terms), so the
// tokenizer below only needs to SPLIT a line into its terms — it never rewrites them. Named
// graphs are FOLDED into the default graph (the same folding the RDFS/OWL-RL reasoner applies,
// engine-context `storeToNTriples`): an RSP window is defined over triples, and a quad's graph
// label is not part of the streamed element.
//
// The input is machine-generated (the engine's own snapshot serialiser), not user input — but
// the tokenizer still fails CLOSED: a line it cannot split cleanly is reported (`malformed`)
// rather than silently skipped, so a serialiser change can never silently starve the feed.

import { isLangTag, isTurtleBlankNodeLabel, isWritableIri } from "@sparq/client";

/** One folded triple as three Turtle-syntax term strings, ready for `Rsp.push(s, p, o, ts)`. */
export type FeedTriple = [s: string, p: string, o: string];

/** The delta between a previous snapshot and the current one. */
export interface FeedDiff {
  /** Triples present now but not in `prevKeys` (folded, deduplicated, in document order). */
  added: FeedTriple[];
  /** The CURRENT snapshot's full key set — becomes `prevKeys` for the next diff. */
  keys: Set<string>;
  /** Count of lines the tokenizer could not split into terms (fail-closed reporting). */
  malformed: number;
}

function iriEnd(line: string, start: number): number {
  const end = line.indexOf(">", start + 1);
  if (end < 0) return -1;
  const body = line.slice(start + 1, end).replace(/\\(?:u[\da-fA-F]{4}|U[\da-fA-F]{8})/g, "");
  return isWritableIri(body) ? end : -1;
}

/** Read one N-Quads term starting at `i` (caller must have skipped whitespace). */
function readTerm(line: string, i: number): { term: string; next: number } | null {
  const c = line[i];
  if (line.startsWith("<<(", i)) {
    const inner = readTriple(line, i + 3);
    if (!inner || !line.startsWith(")>>", inner.next)) return null;
    const next = inner.next + 3;
    return { term: line.slice(i, next), next };
  }
  if (c === "<") {
    // IRI — N-Triples/N-Quads IRIREF cannot contain an unescaped '>'.
    const end = iriEnd(line, i);
    if (end === -1) return null;
    return { term: line.slice(i, end + 1), next: end + 1 };
  }
  if (c === "_" && line[i + 1] === ":") {
    // A dot can occur inside the label, but never at its end.
    let j = i + 2;
    while (j < line.length && !/[\s<")#]/.test(line[j])) j++;
    while (line[j - 1] === ".") j--;
    if (!isTurtleBlankNodeLabel(line.slice(i + 2, j))) return null;
    return { term: line.slice(i, j), next: j };
  }
  if (c === '"') {
    // Literal — scan to the closing unescaped quote (backslash escapes: \" \\ …).
    let j = i + 1;
    while (j < line.length) {
      if (line[j] === "\\") {
        const escape = /^\\(?:[tbnrf"'\\]|u[\da-fA-F]{4}|U[\da-fA-F]{8})/.exec(line.slice(j, j + 10));
        if (!escape) return null;
        j += escape[0].length;
        continue;
      }
      if (line[j] === '"') break;
      j++;
    }
    if (j >= line.length) return null;
    let end = j + 1;
    // Optional @langtag or ^^<datatype>.
    if (line[end] === "@") {
      let k = end + 1;
      while (k < line.length && /[A-Za-z0-9-]/.test(line[k])) k++;
      const tag = line.slice(end + 1, k).replace(/--(?:ltr|rtl)$/, "");
      if (!isLangTag(tag)) return null;
      end = k;
    } else if (line[end] === "^" && line[end + 1] === "^") {
      if (line[end + 2] !== "<") return null;
      const dtEnd = iriEnd(line, end + 2);
      if (dtEnd === -1) return null;
      end = dtEnd + 1;
    }
    return { term: line.slice(i, end), next: end };
  }
  return null;
}

function skipWs(line: string, i: number): number {
  while (i < line.length && /\s/.test(line[i])) i++;
  return i;
}

function readTriple(line: string, at: number) {
  const s = readTerm(line, skipWs(line, at));
  if (!s || s.term.startsWith('"') || s.term.startsWith("<<")) return null;
  const p = readTerm(line, skipWs(line, s.next));
  if (!p || !p.term.startsWith("<") || p.term.startsWith("<<")) return null;
  const o = readTerm(line, skipWs(line, p.next));
  if (!o) return null;
  const triple: FeedTriple = [s.term, p.term, o.term];
  return { triple, next: skipWs(line, o.next) };
}

/**
 * Split one N-Quads line into its subject / predicate / object terms, FOLDING any graph label
 * (4th term) away. Returns `null` for a line that is not a well-formed N-Quads statement
 * (callers count these as `malformed`). Blank and comment lines must be filtered by the caller.
 */
export function parseNQuadsLine(line: string): FeedTriple | null {
  const result = readTriple(line, 0);
  if (!result) return null;
  let i = result.next;
  // Optional graph label (IRI or blank node) — folded away.
  if (line[i] === "<" || (line[i] === "_" && line[i + 1] === ":")) {
    const g = readTerm(line, i);
    if (!g || g.term.startsWith("<<")) return null;
    i = skipWs(line, g.next);
  }
  // A comment can follow the terminator.
  if (line[i] !== ".") return null;
  i = skipWs(line, i + 1);
  return i === line.length || line[i] === "#" ? result.triple : null;
}

/** The dedup/diff key for one folded triple. `\u0000` cannot occur in an N-Quads term. */
function tripleKey(t: FeedTriple): string {
  return t[0] + "\u0000" + t[1] + "\u0000" + t[2];
}

/**
 * The diff of one whole-dataset N-Quads snapshot against the previous snapshot's key set: the
 * triples ADDED since (folded to the default graph, deduplicated — a quad present in two named
 * graphs is ONE streamed triple), plus the new key set for the next round.
 *
 * Resumable, because comparing a very large snapshot in one go would freeze the tab: call
 * {@link step} until it returns `true`, yielding to the browser between calls.
 *
 * Deletions are deliberately NOT reported: an RSP stream is append-only (an element, once
 * arrived, is part of history) — removing a triple from the store cannot retract its past
 * arrival. Re-adding a previously-seen-and-removed triple DOES stream again (`prevKeys` is
 * always the previous snapshot's keys, not an all-time seen set).
 */
export class SnapshotDiff implements FeedDiff {
  readonly added: FeedTriple[] = [];
  readonly keys = new Set<string>();
  malformed = 0;
  private at = 0;

  constructor(
    private readonly prevKeys: ReadonlySet<string>,
    private readonly nquads: string,
  ) {}

  /** Compare up to `maxLines` more lines; `true` once the whole snapshot has been read. */
  step(maxLines: number): boolean {
    const { nquads, prevKeys } = this;
    const eol = /\r\n?|\n/g;
    for (let n = 0; n < maxLines && this.at < nquads.length; n++) {
      eol.lastIndex = this.at;
      const end = eol.exec(nquads)?.index ?? nquads.length;
      const line = nquads.slice(this.at, end).trim();
      this.at = eol.lastIndex || nquads.length;
      if (line === "" || line.startsWith("#")) continue;
      const triple = parseNQuadsLine(line);
      if (triple === null) {
        this.malformed++;
        continue;
      }
      const key = tripleKey(triple);
      if (this.keys.has(key)) continue;
      this.keys.add(key);
      if (!prevKeys.has(key)) this.added.push(triple);
    }
    return this.at >= nquads.length;
  }
}

/** {@link SnapshotDiff} in one synchronous pass. */
export function diffAddedTriples(prevKeys: ReadonlySet<string>, nquads: string): FeedDiff {
  const diff = new SnapshotDiff(prevKeys, nquads);
  diff.step(Infinity);
  return diff;
}

/** The full key set of a snapshot — the baseline captured when the workspace feed is enabled. */
export function snapshotKeys(nquads: string): Set<string> {
  return diffAddedTriples(new Set(), nquads).keys;
}
