"use client";

// The GRAPH result view: a dependency-free SVG drawing of a CONSTRUCT / DESCRIBE result (the
// engine answers those as flat N-Triples), as planned in research/gui-design.md §A.4. A graph
// library would be a large dependency for results this small; the layout is deterministic
// (lib/graph-layout.ts) and the statements become nodes, edges and RDF 1.2 annotations in
// lib/graph-model.ts. Large results are capped, and the view says so: the full result is in the
// N-Triples / Turtle views and the export.

import * as React from "react";

import { parseNTriples } from "@sparq/client";

import {
  EdgeLegend,
  GraphCanvas,
  GraphLinkList,
  type CanvasEdge,
  type CanvasNode,
} from "@/components/workbench/graph-canvas";
import type { ExplainTarget } from "@/components/workbench/proof-panel";
import { OTHER_MARK, TYPE_MARKS } from "@/lib/graph-lens-style";
import { placeNodes } from "@/lib/graph-layout";
import { buildGraphModel, graphTermLabel } from "@/lib/graph-model";

/**
 * The optional INFERRED-fact affordance: when the active inference regime has a materialised
 * closure, `keys` holds the canonical keys of every triple the closure ADDED (engine-context
 * `entailedTripleKeys`). An edge in that set is dashed, in the primary colour, and opens the
 * why() proof panel through `onExplain`. Asserted edges are untouched.
 */
export interface InferredAffordance {
  keys: ReadonlySet<string>;
  onExplain: (t: ExplainTarget) => void;
}

/** The most triples drawn: a bound on the drawing, not on the result. */
const MAX_TRIPLES = 200;

const IRI_MARK = { ...TYPE_MARKS[0], color: "var(--primary)" };

export function GraphView({
  ntriples,
  inferred,
  moreMatch = false,
}: {
  ntriples: string;
  /** The result was itself cut by its query, so its size is not the number of matches. */
  moreMatch?: boolean;
  /** Mark and explain inferred edges (absent = no affordance). */
  inferred?: InferredAffordance | null;
}) {
  const { model, positions, drawn, total } = React.useMemo(() => {
    const { statements } = parseNTriples(ntriples);
    const shown = statements.slice(0, MAX_TRIPLES);
    const model = buildGraphModel(shown);
    return {
      model,
      positions: placeNodes(model.nodes, model.edges),
      drawn: shown.length,
      total: statements.length,
    };
  }, [ntriples]);

  const nodes = React.useMemo<CanvasNode[]>(
    () =>
      model.nodes.map((node) => ({
        node,
        label: graphTermLabel(node.term),
        mark: node.term.kind === "iri" ? IRI_MARK : OTHER_MARK,
        radius: 7,
        description: node.term.nt,
      })),
    [model],
  );
  const edges = React.useMemo<CanvasEdge[]>(
    () =>
      model.edges.map((edge) => ({
        edge,
        label: graphTermLabel(edge.p),
        width: 1.25,
        onExplain:
          edge.asserted && inferred?.keys.has(edge.key)
            ? () => inferred.onExplain({ s: edge.s.nt, p: edge.p.nt, o: edge.o.nt })
            : undefined,
      })),
    [model, inferred],
  );

  const partial = moreMatch || total > drawn;

  if (total === 0) {
    return (
      <p className="p-3 text-sm text-muted-foreground" data-result-view="graph">
        Empty graph — the template produced no triples.
      </p>
    );
  }

  return (
    <div className="flex h-full flex-col" data-result-view="graph">
      {edges.some((e) => e.onExplain) && (
        <p
          className="border-b bg-card px-3 py-1 text-[11px] text-muted-foreground"
          data-graph-inferred-legend
        >
          <span className="font-medium text-primary">Dashed edges are inferred</span> by the
          active inference regime (not asserted) — click one to see its derivation.
        </p>
      )}
      {total > drawn && (
        <p className="border-b bg-warning/10 px-3 py-1 text-[11px] text-muted-foreground" data-graph-truncated>
          {moreMatch ? (
            <>
              Showing the first {drawn.toLocaleString()} triples; more match. Run the query in the
              Query tool with a higher LIMIT to read them all.
            </>
          ) : (
            <>
              Showing the first {drawn.toLocaleString()} of {total.toLocaleString()} triples
              (graph-view render cap). The full graph is in the N-Triples / Turtle views and the
              export.
            </>
          )}
        </p>
      )}
      <GraphCanvas nodes={nodes} edges={edges} positions={positions} partial={partial} initialFit>
        <EdgeLegend edges={edges} partial={partial} />
      </GraphCanvas>
      <details className="max-h-40 shrink-0 overflow-auto border-t px-3 py-1 text-xs">
        <summary className="cursor-pointer text-muted-foreground">
          List of {edges.length} links
        </summary>
        <GraphLinkList edges={edges} partial={partial} />
      </details>
    </div>
  );
}
