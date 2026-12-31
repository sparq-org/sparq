// The state of an open lens graph: what the start query returned, which nodes are open, and
// where everything sits. Pure functions from state to state, so that the async part (which
// results may still be applied) stays small and this part is unit-tested.

import { parseNTriples, type RdfStatement } from "@sparq/client";

import { placeNodes, type Point } from "./graph-layout.js";
import { buildGraphModel, countAnnotationFacts, RDF_REIFIES, type GraphModel } from "./graph-model.js";
import { unescapeNT } from "./inferred-facts.js";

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
  const lines: string[] = [];
  let unread = 0;
  for (const [line] of ntriples.matchAll(/[^\r\n]+/g)) {
    const text = line.trimStart();
    if (!text || text.startsWith("#")) continue;
    if (lines.length < MAX_LENS_TRIPLES) lines.push(line);
    else unread++;
  }
  const { statements, passthrough } = parseNTriples(lines.join("\n"));
  return { statements, unread: unread + passthrough.length };
}

type Expansions = LensGraph["expansions"];

/** The picture after the last expansion, given the one before it: nothing drawn goes away. */
function drawNext(start: LensAnswer, expansions: Expansions, before?: GraphModel): GraphModel {
  return buildGraphModel(
    [start, ...expansions.map((e) => e.answer)].flatMap((a) => a.statements),
    { maxNodes: MAX_LENS_NODES, maxEdges: MAX_LENS_EDGES },
    before && {
      nodes: [...before.nodes.map((n) => n.key), ...expansions.map((e) => e.node)],
      edges: before.edges.map((e) => e.key),
    },
  );
}

function withPositions(
  start: LensAnswer,
  expansions: Expansions,
  model: GraphModel,
  placed?: ReadonlyMap<string, Point>,
): LensGraph {
  return { start, expansions, model, positions: placeNodes(model.nodes, model.edges, placed) };
}

export function openGraph(start: LensAnswer): LensGraph {
  return withPositions(start, [], drawNext(start, []));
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
  const expansions = [...graph.expansions, { node, answer }];
  const model = drawNext(graph.start, expansions, graph.model);
  return withPositions(graph.start, expansions, model, graph.positions);
}

/** Take away what opening `node` added, and close any open node that is then out of reach. */
export function collapseNode(graph: LensGraph, node: string): LensGraph {
  if (!isExpanded(graph, node)) return graph;
  let waiting = graph.expansions.filter((e) => e.node !== node);
  // Only a reifier can be drawn in two ways, so without any one drawing of all the rest will do.
  const describes = [graph.start, ...graph.expansions.map((e) => e.answer)].some((a) =>
    a.statements.some((st) => st.p.kind === "iri" && unescapeNT(st.p.value) === RDF_REIFIES),
  );
  let kept: Expansions = [];
  // The pictures after opening the first 0, 1, 2… nodes of `kept`, in the order of before.
  const models = [drawNext(graph.start, kept)];
  for (;;) {
    const reachable = new Set(models[models.length - 1].nodes.map((n) => n.key));
    const next = waiting.filter((e) => reachable.has(e.node));
    if (next.length === 0) break;
    // Keep the order in which the nodes were opened.
    const longer = graph.expansions.filter((e) => kept.includes(e) || next.includes(e));
    const changed = longer.findIndex((e, i) => e !== kept[i]);
    kept = longer;
    waiting = waiting.filter((e) => !next.includes(e));
    if (describes) {
      models.length = changed + 1;
      for (let i = changed; i < kept.length; i += 1) {
        models.push(drawNext(graph.start, kept.slice(0, i + 1), models[i]));
      }
    } else models.push(drawNext(graph.start, kept));
  }
  return withPositions(graph.start, kept, models[models.length - 1], graph.positions);
}

function plural(n: number, one: string): string {
  return `${n.toLocaleString("en")} ${one}${n === 1 ? "" : "s"}`;
}

/** What opening a node did to the picture, in words. */
export function describeOpening(label: string, before: LensGraph, after: LensGraph): string {
  const nodes = after.model.nodes.filter((n) => !before.positions.has(n.key)).length;
  const previous = new Map(before.model.edges.map((e) => [e.key, e]));
  const links = after.model.edges.filter((e) => !previous.has(e.key)).length;
  const hiddenNodes = Math.max(0, after.model.hiddenNodes - before.model.hiddenNodes);
  const hiddenLinks = Math.max(0, after.model.hiddenEdges - before.model.hiddenEdges);
  const more = `${plural(hiddenNodes, "more node")} and ${plural(hiddenLinks, "more link")}`;
  if (nodes > 0 || links > 0) {
    const added = `Opened ${label}: ${plural(nodes, "new node")} and ${plural(links, "new link")}.`;
    return hiddenLinks > 0 ? `${added} The drawing is full: ${more} are not drawn.` : added;
  }
  if (hiddenLinks > 0) return `Opened ${label}, but the drawing is full: ${more} are not drawn.`;
  if (after.model.edges.some((e) => e.asserted && previous.get(e.key)?.asserted === false)) {
    return `Opened ${label}: previously described links are now stated.`;
  }
  const annotated = after.model.edges.some((e) => {
    const old = previous.get(e.key)?.annotations ?? [];
    return e.annotations.length !== old.length || countAnnotationFacts(e.annotations) !== countAnnotationFacts(old);
  });
  if (annotated) return `Opened ${label}: new annotations on links that were there already.`;
  return `Opening ${label} added nothing new.`;
}

export function unreadTriples(graph: LensGraph): number {
  return graph.expansions.reduce((sum, e) => sum + e.answer.unread, graph.start.unread);
}
