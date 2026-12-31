"use client";

// [FABLE-5] sq-5lyme — the static tool-panel REGISTRY (was an if-chain): one panel file per
// tool, so each later tool bead lands in ITS OWN file with zero shared-file conflict (epic
// sq-2ucrz, research/gui-consolidation-fix-plan.md).
//
// [FABLE-5] sq-qgkwy.2 — CODE-SPLIT: every panel except the default Query tab is loaded via a
// lazy `next/dynamic` import(), so a rarely-opened tool costs ZERO first-load bytes and its
// chunk is fetched only when its tab is first opened (then stays mounted, exactly as before).
// The Query panel stays a STATIC import — it is the default tab and must paint first render.
//
// A registry entry may carry the optional honesty-metadata override its panel owns (ToolOverride
// in data/tools.ts); `resolveTool` merges it over the base ToolDef. That read path (rail / tab)
// runs at FIRST PAINT, so overrides are imported EAGERLY from each tool's
// sibling `.meta.ts` file — still one per-tool file, so a tool bead flips its tier/copy
// inside its OWN meta file, never in the shared data/tools.ts (the sq-5lyme seam, unchanged).

import dynamic from "next/dynamic";
import { Loader2 } from "lucide-react";
import { useState, type ComponentType } from "react";
import { QueryWorkbench, QUERY_TOOL_OVERRIDE } from "@/components/workbench/query-workbench";
import { ToolBoundary } from "@/components/workbench/tool-boundary";
import { GRAPH_VIEW_TOOL_OVERRIDE } from "@/components/workbench/graph-view-tool.meta";
import { FULL_TEXT_TOOL_OVERRIDE } from "@/components/workbench/full-text-tool.meta";
import { STREAMING_TOOL_OVERRIDE } from "@/components/workbench/streaming-tool.meta";
import { SERVER_TOOL_OVERRIDE } from "@/components/workbench/server-tool.meta";
import { ODRL_TOOL_OVERRIDE } from "@/components/workbench/odrl-tool.meta";
import { PLAN_TOOL_OVERRIDE } from "@/components/workbench/plan-explorer.meta";
import { CREDENTIALS_TOOL_OVERRIDE } from "./credentials-tool.meta";
import { BUILDER_TOOL_OVERRIDE } from "@/components/workbench/builder-tool.meta";
import { applyToolOverride, toolById, type ToolDef, type ToolOverride } from "@/data/tools";

/**
 * The placeholder a lazily-loaded panel shows while its chunk is fetched (local disk in the
 * Tauri webview — effectively instant; one small request on the hosted web target). Layout-only:
 * no tool copy, no fabricated state.
 */
function PanelLoading() {
  return (
    <div className="flex h-full items-center justify-center text-muted-foreground">
      <Loader2 className="size-4 animate-spin" aria-hidden />
      <span className="sr-only">Loading tool…</span>
    </div>
  );
}

/** `loader`'s panel, downloaded when it is first shown, and once more after each failure. */
function lazyPanel(loader: () => Promise<{ default: ComponentType }>): ComponentType {
  // React keeps the outcome of a lazy component for good, also a failed download. So a failure
  // makes a new one, for the next time that the panel is mounted.
  let panel: ComponentType;
  const renew = () => {
    panel = dynamic(
      () =>
        loader().catch((error: unknown) => {
          renew();
          throw error;
        }),
      { loading: PanelLoading },
    );
  };
  renew();
  return function LazyPanel() {
    const [Panel] = useState(() => panel);
    return <Panel />;
  };
}

// Lazily-imported panels — one webpack chunk each. `.then((m) => ({ default: m.X }))` selects
// the named export; the panel module (and everything only IT imports, e.g. the graph renderer)
// stays out of the shared first-load chunks.
const ShaclTool = lazyPanel(() =>
  import("@/components/workbench/shacl-tool").then((m) => ({ default: m.ShaclTool })),
);
const InferenceTool = lazyPanel(() =>
  import("@/components/workbench/inference-tool").then((m) => ({ default: m.InferenceTool })),
);
const FormsTool = lazyPanel(() =>
  import("@/components/workbench/forms-tool").then((m) => ({ default: m.FormsTool })),
);
const GraphViewTool = lazyPanel(() =>
  import("@/components/workbench/graph-view-tool").then((m) => ({ default: m.GraphViewTool })),
);
const FullTextTool = lazyPanel(() =>
  import("@/components/workbench/full-text-tool").then((m) => ({ default: m.FullTextTool })),
);
const VectorTool = lazyPanel(() =>
  import("@/components/workbench/vector-tool").then((m) => ({ default: m.VectorTool })),
);
const GeoSPARQLTool = lazyPanel(() =>
  import("@/components/workbench/geosparql-tool").then((m) => ({ default: m.GeoSPARQLTool })),
);
const StreamingTool = lazyPanel(() =>
  import("@/components/workbench/streaming-tool").then((m) => ({ default: m.StreamingTool })),
);
const ServerTool = lazyPanel(() =>
  import("@/components/workbench/server-tool").then((m) => ({ default: m.ServerTool })),
);
const ZkTool = lazyPanel(() =>
  import("@/components/workbench/zk-tool").then((m) => ({ default: m.ZkTool })),
);
const MpcTool = lazyPanel(() =>
  import("@/components/workbench/mpc-tool").then((m) => ({ default: m.MpcTool })),
);
const LineageTool = lazyPanel(() =>
  import("@/components/workbench/lineage-tool").then((m) => ({ default: m.LineageTool })),
);
const OdrlTool = lazyPanel(() =>
  import("@/components/workbench/odrl-tool").then((m) => ({ default: m.OdrlTool })),
);
const PlanExplorer = lazyPanel(() =>
  import("@/components/workbench/plan-explorer").then((m) => ({ default: m.PlanExplorer })),
);
const BuilderTool = lazyPanel(() =>
  import("@/components/workbench/builder-tool").then((m) => ({ default: m.BuilderTool })),
);
const OverviewTool = lazyPanel(() =>
  import("@/components/workbench/overview-tool").then((m) => ({ default: m.OverviewTool })),
);
const BrowseTool = lazyPanel(() =>
  import("@/components/workbench/browse-tool").then((m) => ({ default: m.BrowseTool })),
);

const CredentialsTool = lazyPanel(() => import("./credentials-tool"));

interface ToolPanelEntry {
  Component: ComponentType;
  /** The optional honesty-metadata override the panel's `.meta.ts` owns (undefined = none yet). */
  override?: ToolOverride;
}

const TOOL_PANELS: Record<string, ToolPanelEntry> = {
  // [FABLE-5] sq-ixc3.14 — blurb override: the Query tool now also runs federated SERVICE
  // (native engine on desktop, allowlist-gated fail-closed; honestly native-only in the browser).
  // STATIC import: the default tab paints on first render, never behind a chunk fetch.
  query: { Component: QueryWorkbench, override: QUERY_TOOL_OVERRIDE },
  builder: { Component: BuilderTool, override: BUILDER_TOOL_OVERRIDE },
  overview: { Component: OverviewTool },
  browse: { Component: BrowseTool },
  credentials: { Component: CredentialsTool, override: CREDENTIALS_TOOL_OVERRIDE },
  shacl: { Component: ShaclTool },
  // [GPT-5.6] sq-lsp7k.1.2 — invocation-only chunk shared by desktop and hosted web.
  forms: { Component: FormsTool },
  // [OPUS-4.8] sq-tp1m — the Inference tool is a real, working panel (per-workspace RDFS /
  // OWL 2 RL entailment wired to the engine's forward-chaining reasoner), not an honest stub.
  inference: { Component: InferenceTool },
  "graph-view": { Component: GraphViewTool, override: GRAPH_VIEW_TOOL_OVERRIDE },
  vector: { Component: VectorTool },
  geosparql: { Component: GeoSPARQLTool },
  "full-text": { Component: FullTextTool, override: FULL_TEXT_TOOL_OVERRIDE },
  streaming: { Component: StreamingTool, override: STREAMING_TOOL_OVERRIDE },
  server: { Component: ServerTool, override: SERVER_TOOL_OVERRIDE },
  lineage: { Component: LineageTool },
  zk: { Component: ZkTool },
  mpc: { Component: MpcTool },
  odrl: { Component: OdrlTool, override: ODRL_TOOL_OVERRIDE },
  // [FABLE-5] sq-ixc3.19 — the visual query-plan explorer (EXPLAIN/ANALYZE operator tree +
  // q-error heat + the this-workbench query monitor with endpoint Kill).
  plan: { Component: PlanExplorer, override: PLAN_TOOL_OVERRIDE },
};

/**
 * Resolved (base ⊕ panel-meta override) tool metadata — the honest read path for rail / tab /
 * palette consumers, so honesty flips land with the panel that earns them (sq-5lyme seam).
 */
export function resolveTool(id: string): ToolDef | undefined {
  const base = toolById(id);
  return base ? applyToolOverride(base, TOOL_PANELS[id]?.override) : undefined;
}

export function ToolPanel({ toolId }: { toolId: string }) {
  const entry = TOOL_PANELS[toolId];
  if (entry) {
    return (
      <ToolBoundary>
        <entry.Component />
      </ToolBoundary>
    );
  }
  return <p className="p-8 text-center text-sm text-muted-foreground">Unknown tool: {toolId}</p>;
}
