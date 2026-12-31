// Turns the statements of a CONSTRUCT / DESCRIBE answer into what the graph views draw: nodes,
// edges, and the RDF 1.2 annotations on those edges. Pure, so it is unit-tested without a browser.
//
// An annotation reaches us as `?r rdf:reifies <<( s p o )>>` plus the facts about `?r`. Drawn
// literally that is a loose node pointing at a triple; here it is attached to the s-p-o edge.

import type { RdfStatement, RdfTerm } from "@sparq/client";

import { keyOfRdfTerm, tripleKeyOfTerms, unescapeNT } from "./inferred-facts.js";
import { abbreviateIri } from "./iri-label.js";

export const RDF_REIFIES = "http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies";

/** Annotations of annotations are shown this many levels deep. */
export const MAX_ANNOTATION_DEPTH = 4;
/** Facts shown per edge: nested annotations can share reifiers, so the tree can grow fast. */
export const MAX_ANNOTATION_FACTS = 100;
/** And for the whole graph, which can have many annotated edges. */
export const MAX_ANNOTATION_FACTS_TOTAL = 2_000;

const LABEL_CHARS = 24;

/** One resource that describes (reifies) a triple, with the facts stated about it. */
export interface Annotation {
  reifier: RdfTerm;
  facts: AnnotationFact[];
}

export interface AnnotationFact {
  p: RdfTerm;
  o: RdfTerm;
  /** Annotations on this fact itself. */
  annotations: Annotation[];
}

export interface GraphNode {
  key: string;
  term: RdfTerm;
}

export interface GraphEdge {
  key: string;
  from: string;
  to: string;
  s: RdfTerm;
  p: RdfTerm;
  o: RdfTerm;
  /** False when the triple is only described by a reifier, and not itself stated in the answer. */
  asserted: boolean;
  annotations: Annotation[];
  /** True when the depth or size limit cut `annotations` short. */
  annotationsCut: boolean;
}

export interface GraphModel {
  nodes: GraphNode[];
  edges: GraphEdge[];
  /** Distinct nodes and edges left out by the limits. */
  hiddenNodes: number;
  hiddenEdges: number;
}

export interface GraphLimits {
  maxNodes: number;
  maxEdges: number;
}

function clip(text: string): string {
  const chars = Array.from(text);
  return chars.length > LABEL_CHARS ? `${chars.slice(0, LABEL_CHARS - 1).join("")}…` : text;
}

/** A short caption for a term. Display only, never identity. */
export function graphTermLabel(t: RdfTerm, depth = 0): string {
  switch (t.kind) {
    case "iri":
      return clip(abbreviateIri(unescapeNT(t.value)));
    case "bnode":
      return clip(`_:${t.label}`);
    case "literal":
      return `"${clip(unescapeNT(t.value))}"`;
    case "triple":
      // A term nested more than twice adds nothing readable to a caption.
      return depth >= 2
        ? "«…»"
        : `«${[t.s, t.p, t.o].map((part) => graphTermLabel(part, depth + 1)).join(" ")}»`;
  }
}

function isReification(st: RdfStatement): boolean {
  return st.p.kind === "iri" && unescapeNT(st.p.value) === RDF_REIFIES && st.o.kind === "triple";
}

/** What is on screen already, and so stays there. */
export interface KeptGraph {
  nodes: Iterable<string>;
  /** Drawn first, so that the limits cannot push them out. */
  edges: readonly string[];
}

export function buildGraphModel(
  statements: readonly RdfStatement[],
  limits: GraphLimits = { maxNodes: Infinity, maxEdges: Infinity },
  kept: KeptGraph = { nodes: [], edges: [] },
): GraphModel {
  const byKey = new Map<string, RdfStatement>();
  for (const st of statements) {
    const key = tripleKeyOfTerms(st.s, st.p, st.o);
    if (!byKey.has(key)) byKey.set(key, st);
  }

  const reifiersOf = new Map<string, RdfTerm[]>();
  const add = <T>(map: Map<string, T[]>, key: string, value: T) => {
    const list = map.get(key);
    if (list) list.push(value);
    else map.set(key, [value]);
  };
  const described = new Map<string, RdfStatement>();
  const reifiers = new Set<string>();
  const outgoing = new Map<string, RdfStatement[]>();
  for (const st of byKey.values()) {
    const subject = keyOfRdfTerm(st.s);
    if (st.o.kind === "triple" && isReification(st)) {
      const { s, p, o } = st.o;
      const key = tripleKeyOfTerms(s, p, o);
      add(reifiersOf, key, st.s);
      described.set(key, { s, p, o });
      reifiers.add(subject);
    } else add(outgoing, subject, st);
  }

  // Facts about a reifier live on the badge, unless it is drawn already or something drawn points
  // at it: then it is an entity in its own right (a marriage, a claim) with links of its own.
  const drawnReifiers = new Set<string>();
  for (const key of kept.nodes) if (reifiers.has(key)) drawnReifiers.add(key);
  const queue = [...outgoing].flatMap(([subject, facts]) =>
    reifiers.has(subject) && !drawnReifiers.has(subject) ? [] : facts,
  );
  for (let st = queue.pop(); st; st = queue.pop()) {
    const object = keyOfRdfTerm(st.o);
    if (!reifiers.has(object) || drawnReifiers.has(object)) continue;
    drawnReifiers.add(object);
    for (const fact of outgoing.get(object) ?? []) queue.push(fact);
  }

  let totalBudget = MAX_ANNOTATION_FACTS_TOTAL;
  const annotate = (tripleKey: string) => {
    // Always enough for one reifier and one fact, so that no annotated edge loses its badge.
    const allowed = Math.max(2, Math.min(MAX_ANNOTATION_FACTS, totalBudget));
    let budget = allowed;
    let cut = false;
    const walk = (key: string, path: readonly string[]): Annotation[] =>
      (reifiersOf.get(key) ?? []).flatMap((reifier) => {
        const id = keyOfRdfTerm(reifier);
        // `path` also stops a reifier that (wrongly) describes a fact about itself.
        if (path.includes(id) || path.length >= MAX_ANNOTATION_DEPTH || budget <= 0) {
          cut = true;
          return [];
        }
        budget -= 1;
        const facts: AnnotationFact[] = [];
        for (const st of outgoing.get(id) ?? []) {
          if (budget <= 0) {
            cut = true;
            break;
          }
          budget -= 1;
          facts.push({
            p: st.p,
            o: st.o,
            annotations: walk(tripleKeyOfTerms(st.s, st.p, st.o), [...path, id]),
          });
        }
        return [{ reifier, facts }];
      });
    const annotations = walk(tripleKey, []);
    totalBudget -= allowed - budget;
    return { annotations, annotationsCut: cut };
  };

  const nodes = new Map<string, GraphNode>();
  const hiddenNodes = new Set<string>();
  const edges: GraphEdge[] = [];
  let hiddenEdges = 0;
  const handled = new Set<string>();
  const draw = (key: string, { s, p, o }: RdfStatement, asserted: boolean) => {
    if (handled.has(key)) return;
    handled.add(key);
    const ends = [s, o].map((term) => ({ key: keyOfRdfTerm(term), term }));
    const fresh = new Set(ends.filter((end) => !nodes.has(end.key)).map((end) => end.key));
    const nodesFit = nodes.size + fresh.size <= limits.maxNodes;
    if (!nodesFit || edges.length >= limits.maxEdges) {
      hiddenEdges += 1;
      for (const end of fresh) hiddenNodes.add(end);
      return;
    }
    for (const end of ends) {
      if (!nodes.has(end.key)) nodes.set(end.key, end);
      hiddenNodes.delete(end.key);
    }
    edges.push({ key, from: ends[0].key, to: ends[1].key, s, p, o, asserted, ...annotate(key) });
  };

  for (const key of kept.edges) {
    const stated = byKey.get(key);
    const st = stated ?? described.get(key);
    if (st) draw(key, st, stated !== undefined);
  }
  for (const [key, st] of byKey) {
    const subject = keyOfRdfTerm(st.s);
    if (!isReification(st)) {
      if (!reifiers.has(subject) || drawnReifiers.has(subject)) draw(key, st, true);
      continue;
    }
    // The reification itself is the badge. The triple it describes needs an edge of its own only
    // when the answer does not state it.
    const target = st.o.kind === "triple" ? tripleKeyOfTerms(st.o.s, st.o.p, st.o.o) : "";
    const triple = described.get(target);
    if (triple && !byKey.has(target)) draw(target, triple, false);
  }

  // Reifiers that describe themselves or each other can leave a triple that is neither a link nor
  // on a badge of one. Follow the badges from every link, and draw what they do not lead to.
  const onBadges = new Set<string>();
  const follow = (edgeKey: string) => {
    const keys = [edgeKey];
    for (let key = keys.pop(); key !== undefined; key = keys.pop()) {
      for (const reifier of reifiersOf.get(key) ?? []) {
        const id = keyOfRdfTerm(reifier);
        if (onBadges.has(id)) continue;
        onBadges.add(id);
        for (const st of outgoing.get(id) ?? []) keys.push(tripleKeyOfTerms(st.s, st.p, st.o));
      }
    }
  };
  for (const key of handled) follow(key);
  for (const [key, st] of byKey) {
    if (isReification(st) || handled.has(key) || onBadges.has(keyOfRdfTerm(st.s))) continue;
    draw(key, st, true);
    follow(key);
  }

  return { nodes: [...nodes.values()], edges, hiddenNodes: hiddenNodes.size, hiddenEdges };
}

/** The total number of annotation facts on an edge, nested ones included. */
export function countAnnotationFacts(annotations: readonly Annotation[]): number {
  return annotations.reduce(
    (sum, { facts }) =>
      sum + facts.reduce((n, fact) => n + 1 + countAnnotationFacts(fact.annotations), 0),
    0,
  );
}

/** `s p o` as short captions, for accessible names. */
export function edgeCaption(edge: Pick<GraphEdge, "s" | "p" | "o">): string {
  return [edge.s, edge.p, edge.o].map((t) => graphTermLabel(t)).join(" ");
}
