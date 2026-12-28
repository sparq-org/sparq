// The state of an open lens graph: what the start query returned, which nodes are open, and
// where everything sits. Pure functions from state to state, so that the async part (which
// results may still be applied) stays small and this part is unit-tested.

import { parseNTriples, type RdfStatement } from "@sparq/client";

import { placeNodes, type Point } from "./graph-layout.js";
import { buildGraphModel, type GraphModel } from "./graph-model.js";

/** Bounds on what is drawn. The view says so when they are reached. */
export const MAX_LENS_NODES = 150;
export const MAX_LENS_EDGES = 400;
/** Triples read from one answer, so that a huge answer cannot stall the page. */
export const MAX_LENS_TRIPLES = 2_000;

export interface LensAnswer {
  statements: readonly RdfStatement[];
  /** Triples in the answer that were not read: over the limit, or not understood. */
  unread: number;
}

export interface LensGraph {
  start: LensAnswer;
  /** Open nodes in the order they were opened, with what each one added. */
  expansions: readonly { node: string; answer: LensAnswer }[];
  model: GraphModel;
  positions: ReadonlyMap<string, Point>;
}

/** Read a graph answer up to the limit. */
export function readAnswer(ntriples: string): LensAnswer {
  let end = 0;
  let lines = 0;
  while (lines < MAX_LENS_TRIPLES && end < ntriples.length) {
    const next = ntriples.indexOf("\n", end);
    end = next < 0 ? ntriples.length : next + 1;
    lines += 1;
  }
  let unread = 0;
  for (let at = end; at < ntriples.length; unread += 1) {
    const next = ntriples.indexOf("\n", at);
    at = next < 0 ? ntriples.length : next + 1;
  }
  const { statements, passthrough } = parseNTriples(ntriples.slice(0, end));
  return { statements, unread: unread + passthrough.length };
}

function drawn(start: LensAnswer, expansions: LensGraph["expansions"]): GraphModel {
  return buildGraphModel(
    [start, ...expansions.map((e) => e.answer)].flatMap((a) => a.statements),
    { maxNodes: MAX_LENS_NODES, maxEdges: MAX_LENS_EDGES },
  );
}

function build(
  start: LensAnswer,
  expansions: LensGraph["expansions"],
  placed?: ReadonlyMap<string, Point>,
): LensGraph {
  const model = drawn(start, expansions);
  return { start, expansions, model, positions: placeNodes(model.nodes, model.edges, placed) };
}

export function openGraph(start: LensAnswer): LensGraph {
  return build(start, []);
}

export function isDrawn(graph: LensGraph, node: string): boolean {
  return graph.positions.has(node);
}

export function isExpanded(graph: LensGraph, node: string): boolean {
  return graph.expansions.some((e) => e.node === node);
}

/** Add what opening `node` returned. A node that is gone by now is left alone. */
export function expandNode(graph: LensGraph, node: string, answer: LensAnswer): LensGraph {
  if (!isDrawn(graph, node) || isExpanded(graph, node)) return graph;
  return build(graph.start, [...graph.expansions, { node, answer }], graph.positions);
}

/** Take away what opening `node` added, and close any open node that is then out of reach. */
export function collapseNode(graph: LensGraph, node: string): LensGraph {
  if (!isExpanded(graph, node)) return graph;
  let waiting = graph.expansions.filter((e) => e.node !== node);
  let kept: LensGraph["expansions"] = [];
  for (;;) {
    const reachable = new Set(drawn(graph.start, kept).nodes.map((n) => n.key));
    const next = waiting.filter((e) => reachable.has(e.node));
    if (next.length === 0) break;
    // Keep the order in which the nodes were opened.
    kept = graph.expansions.filter((e) => kept.includes(e) || next.includes(e));
    waiting = waiting.filter((e) => !next.includes(e));
  }
  return build(graph.start, kept, graph.positions);
}

export function unreadTriples(graph: LensGraph): number {
  return graph.expansions.reduce((sum, e) => sum + e.answer.unread, graph.start.unread);
}
