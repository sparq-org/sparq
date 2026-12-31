// Parse a line-based RDF document in slices, so that the tab stays responsive and the share
// parsed is known.
//
// Only N-Triples and N-Quads can be cut like this: one statement per line, and blank node labels
// that the engine keeps as written, so a label means the same node in every slice. Turtle and
// TriG carry prefixes and generated blank nodes from one statement to the next.

import type { ReportProgress } from "@/lib/ingest-progress";
import { yieldToBrowser } from "./yield.js";

const LINE_FORMATS = new Set(["ntriples", "n-triples", "nt", "nquads", "n-quads", "nq"]);

/** Characters per slice: small enough to keep input responsive, large enough to stay cheap. */
const SLICE_LENGTH = 256 * 1024;

export function isLineFormat(format: string): boolean {
  return LINE_FORMATS.has(format.toLowerCase());
}

/**
 * The N-Quads of `text`, one distinct quad per line. `parse` turns a complete document into
 * N-Quads. A document with an error is parsed again as a whole, so that its message gives
 * the position in the file and not in a slice.
 */
export async function parseLineDocument(
  text: string,
  parse: (document: string) => string,
  report: ReportProgress,
): Promise<string> {
  const quads = new Set<string>();
  const newline = /\r\n?|\n/g;
  for (let start = 0; start < text.length; ) {
    newline.lastIndex = start + SLICE_LENGTH;
    const end = newline.test(text) ? newline.lastIndex : text.length;
    let slice: string;
    try {
      slice = parse(text.slice(start, end));
    } catch {
      return parse(text);
    }
    for (const quad of slice.split("\n")) {
      if (quad !== "") quads.add(quad);
    }
    start = end;
    report("parse", start, text.length);
    await yieldToBrowser();
  }
  return Array.from(quads).join("\n");
}
