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

/** Read one N-Quads term starting at `i` (caller must have skipped whitespace). */
function readTerm(line: string, i: number): { term: string; next: number } | null {
  const c = line[i];
  if (c === "<") {
    // IRI — N-Triples/N-Quads IRIREF cannot contain an unescaped '>'.
    const end = line.indexOf(">", i + 1);
    if (end === -1) return null;
    return { term: line.slice(i, end + 1), next: end + 1 };
  }
  if (c === "_" && line[i + 1] === ":") {
    // Blank node label — runs to the next whitespace.
    let j = i + 2;
    while (j < line.length && !/\s/.test(line[j])) j++;
    if (j === i + 2) return null;
    return { term: line.slice(i, j), next: j };
  }
  if (c === '"') {
    // Literal — scan to the closing unescaped quote (backslash escapes: \" \\ …).
    let j = i + 1;
    while (j < line.length) {
      if (line[j] === "\\") {
        j += 2;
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
      if (k === end + 1) return null;
      end = k;
    } else if (line[end] === "^" && line[end + 1] === "^") {
      if (line[end + 2] !== "<") return null;
      const dtEnd = line.indexOf(">", end + 3);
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

/**
 * Split one N-Quads line into its subject / predicate / object terms, FOLDING any graph label
 * (4th term) away. Returns `null` for a line that is not a well-formed N-Quads statement
 * (callers count these as `malformed`). Blank and comment lines must be filtered by the caller.
 */
export function parseNQuadsLine(line: string): FeedTriple | null {
  let i = skipWs(line, 0);
  const s = readTerm(line, i);
  if (!s || s.term.startsWith('"')) return null; // a literal subject is not N-Quads
  i = skipWs(line, s.next);
  const p = readTerm(line, i);
  if (!p || !p.term.startsWith("<")) return null; // predicate must be an IRI
  i = skipWs(line, p.next);
  const o = readTerm(line, i);
  if (!o) return null;
  i = skipWs(line, o.next);
  // Optional graph label (IRI or blank node) — folded away.
  if (line[i] === "<" || (line[i] === "_" && line[i + 1] === ":")) {
    const g = readTerm(line, i);
    if (!g) return null;
    i = skipWs(line, g.next);
  }
  // The statement terminator, then nothing but whitespace.
  if (line[i] !== ".") return null;
  if (skipWs(line, i + 1) !== line.length) return null;
  return [s.term, p.term, o.term];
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
    for (let n = 0; n < maxLines && this.at < nquads.length; n++) {
      const newline = nquads.indexOf("\n", this.at);
      const end = newline === -1 ? nquads.length : newline;
      const line = nquads.slice(this.at, end).trim();
      this.at = end + 1;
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
