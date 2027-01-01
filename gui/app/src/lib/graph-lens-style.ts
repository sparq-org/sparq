// How a lens turns ?type, ?label and ?rank into marks. Pure and unit-tested.
//
// Type is identity: a colour from a fixed three-hue palette that was checked for colour-vision
// deficiency, always with a shape of its own. Six types get a mark; the shapes alone tell them
// apart, so hue is never the only signal. Further types share one neutral mark and stay readable
// in the captions and the list. Rank is magnitude: the mark's area, or the line's width.

import type { RdfTerm, SparqlBinding, SparqlTerm } from "@sparq/client";

import { graphTermLabel } from "./graph-model.js";
import { keyOfRdfTerm, keyOfSparqlTerm } from "./inferred-facts.js";
import { abbreviateIri } from "./iri-label.js";

export type MarkShape =
  | "circle"
  | "square"
  | "triangle"
  | "diamond"
  | "triangle-down"
  | "cross"
  | "ring";

export interface Mark {
  shape: MarkShape;
  /** A CSS colour from the theme. */
  color: string;
}

/** One mark per type, in the order types are first seen. */
export const TYPE_MARKS: readonly Mark[] = [
  { shape: "circle", color: "var(--viz-1)" },
  { shape: "square", color: "var(--viz-2)" },
  { shape: "triangle", color: "var(--viz-3)" },
  { shape: "diamond", color: "var(--viz-1)" },
  { shape: "triangle-down", color: "var(--viz-2)" },
  { shape: "cross", color: "var(--viz-3)" },
];
export const OTHER_MARK: Mark = { shape: "ring", color: "var(--muted-foreground)" };

export interface StyleInfo {
  type?: { key: string; label: string };
  label?: string;
  rank?: number;
}
/** Style facts by term key. Only ever added to while a graph is open, so marks do not change. */
export type StyleMap = ReadonlyMap<string, StyleInfo>;

function termText(t: SparqlTerm): string {
  if (t.type === "uri") return abbreviateIri(t.value);
  if (t.type === "triple") return "«triple»";
  return t.type === "bnode" ? `_:${t.value}` : t.value;
}

/** Add the rows of a style query to `styles`. The first value for a term's field wins. */
export function mergeStyles(
  styles: StyleMap,
  rows: readonly SparqlBinding[],
  variable: "node" | "edge",
): Map<string, StyleInfo> {
  const next = new Map(styles);
  for (const row of rows) {
    const subject = row[variable];
    if (!subject) continue;
    const key = keyOfSparqlTerm(subject);
    const info: StyleInfo = { ...next.get(key) };
    const { type, label, rank } = row;
    if (type && !info.type) {
      // Order types by when they arrived, even if this term already had a label.
      next.delete(key);
      info.type = { key: keyOfSparqlTerm(type), label: termText(type) };
    }
    if (label && termText(label).trim() !== "") info.label ??= termText(label);
    if (rank?.type === "literal" && rank.value.trim() !== "") {
      const n = Number(rank.value);
      if (Number.isFinite(n) && n >= 0) info.rank ??= n;
    }
    next.set(key, info);
  }
  return next;
}

/** The mark of each type, by type key. Types beyond the palette are absent. */
export function typeMarks(styles: StyleMap): Map<string, Mark> {
  const marks = new Map<string, Mark>();
  for (const { type } of styles.values()) {
    if (!type || marks.has(type.key) || marks.size >= TYPE_MARKS.length) continue;
    marks.set(type.key, TYPE_MARKS[marks.size]);
  }
  return marks;
}

export function maxRank(styles: StyleMap): number {
  let max = 0;
  for (const { rank } of styles.values()) max = Math.max(max, rank ?? 0);
  return max;
}

const MIN_RADIUS = 7;
const MAX_RADIUS = 16;

/** Area grows with rank. Without a rank the mark is the smallest. */
export function rankRadius(rank: number | undefined, max: number): number {
  if (rank === undefined || max <= 0) return MIN_RADIUS;
  const share = Math.min(1, rank / max);
  return Math.sqrt(MIN_RADIUS ** 2 + share * (MAX_RADIUS ** 2 - MIN_RADIUS ** 2));
}

/** Line width from 1.25 to 4. */
export function rankWidth(rank: number | undefined, max: number): number {
  if (rank === undefined || max <= 0) return 1.25;
  return 1.25 + 2.75 * Math.min(1, rank / max);
}

/** A term's caption: the lens's ?label, else the shortened term. */
export function styledLabel(term: RdfTerm, styles: StyleMap): string {
  const label = styles.get(keyOfRdfTerm(term))?.label;
  if (label === undefined) return graphTermLabel(term);
  const chars = Array.from(label.replace(/\s+/g, " ").trim());
  return chars.length > 28 ? `${chars.slice(0, 27).join("")}…` : chars.join("");
}

export interface LegendEntry {
  mark: Mark;
  label: string;
  count: number;
}

/** The marks on screen with what they stand for. */
export function typeLegend(terms: readonly RdfTerm[], styles: StyleMap): LegendEntry[] {
  const marks = typeMarks(styles);
  const entries = new Map<string, LegendEntry>();
  for (const term of terms) {
    if (term.kind === "literal" || term.kind === "triple") continue;
    const type = styles.get(keyOfRdfTerm(term))?.type;
    const mark = type && marks.get(type.key);
    const id = mark ? type.key : type ? "other" : "none";
    const label = mark ? type.label : type ? "Other types" : "No type";
    const entry = entries.get(id) ?? { mark: mark || OTHER_MARK, label, count: 0 };
    entry.count += 1;
    entries.set(id, entry);
  }
  const order = [...marks.values(), OTHER_MARK];
  return [...entries.values()].sort((a, b) => order.indexOf(a.mark) - order.indexOf(b.mark));
}
