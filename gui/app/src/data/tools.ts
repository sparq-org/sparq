// [OPUS-4.8] sq-ixc3.9 — the operational TOOLS taxonomy for the left-rail TOOLS list.
//
// Per research/gui-design.md §A.2: each tool is a VERB the user opens as a tab to RUN over the
// live store — NOT a marketing page that describes the feature. Each carries an honesty-TIER
// dot inherited from the engine's existing tier taxonomy (site/src/data/surfaces.ts) so a
// `walkthrough`/`soon` capability is never silently dressed up as `live`.
//
// Optional tools load their own bundles when the tab opens.

import { VECTOR_TOOL_OVERRIDE } from "@/components/workbench/vector-tool.meta";
import { LINEAGE_TOOL_OVERRIDE } from "@/components/workbench/lineage-tool.meta";
import { ZK_TOOL_OVERRIDE } from "@/components/workbench/zk-tool.meta";
import { MPC_TOOL_OVERRIDE } from "@/components/workbench/mpc-tool.meta";
import { GEOSPARQL_TOOL_OVERRIDE } from "@/components/workbench/geosparql-tool.meta";
import type { LucideIcon } from "lucide-react";
import {
  Database,
  Network as GraphIcon,
  ShieldCheck,
  FilePenLine,
  Brain,
  Search,
  Binary,
  MapPin,
  Radio,
  Lock,
  Users,
  Server,
  Scale,
  GitBranch,
  Gauge,
  Workflow,
  Shapes,
  Compass,
  IdCard,
} from "lucide-react";

/**
 * Live-execution tier — the honesty dot. Mirrors the engine's existing tier taxonomy
 * (site/src/data/surfaces.ts) so the GUI inherits the same honest "what runs where" framing.
 *   live           — shipped wasm, in-tab today
 *   live-new-wasm  — a separate bundle loaded on demand
 *   live-native    — LIVE on the desktop app's native engine; honestly unavailable in the
 *                    hosted web build (the capability is not in the wasm bundle)
 *   research       — runs for real, but on the research track: NOT externally audited
 *   walkthrough    — captured-I/O replay (native-only / different host)
 *   soon           — not yet built; honest placeholder
 */
export type Tier =
  | "live"
  | "live-new-wasm"
  | "live-native"
  | "research"
  | "walkthrough"
  | "soon";

export interface ToolDef {
  /** Stable id — the tab key + the Cmd-K (later) index key. */
  id: string;
  /** The VERB shown in the rail + the tab label. */
  label: string;
  /** One-line operational description (what running this tool DOES over the live store). */
  blurb: string;
  tier: Tier;
  icon: LucideIcon;
}

/**
 * [FABLE-5] sq-5lyme — an optional honesty-metadata override a per-tool PANEL FILE exports
 * (see the tool-panel registry), merged over the base `ToolDef` by `applyToolOverride`. This
 * is the seam that lets a later tool bead flip its tier or copy INSIDE its own panel file
 * when the working panel lands — never by editing this shared file. OMIT fields you do not
 * override (an explicit `undefined` field would clobber the base value).
 */
export interface ToolOverride {
  tier?: Tier;
  blurb?: string;
}

/** Merge a panel file's override (if any) over the base tool definition. */
export function applyToolOverride(tool: ToolDef, override?: ToolOverride): ToolDef {
  return override ? { ...tool, ...override } : tool;
}

/** The TOOLS list, in the rail order from research/gui-design.md §A.2. */
export const TOOLS: ToolDef[] = [
  {
    id: "query",
    label: "Query",
    blurb: "Run SPARQL 1.1/1.2 over the live store — SELECT/ASK/CONSTRUCT/DESCRIBE/UPDATE.",
    tier: "live",
    icon: Database,
  },
  {
    id: "builder",
    label: "Builder",
    blurb: "Draw a query pattern and get the SPARQL for it.",
    tier: "soon",
    icon: Workflow,
  },
  {
    id: "overview",
    label: "Overview",
    blurb:
      "See what the live store holds: classes by instance count, how classes link, and what each predicate connects.",
    tier: "live",
    icon: Shapes,
  },
  {
    id: "browse",
    label: "Browse",
    blurb:
      "Search resources, narrow them by class, predicate and value with exact counts, and follow links between them.",
    tier: "live",
    icon: Compass,
  },
  {
    id: "credentials",
    label: "Credentials",
    blurb: "List and query credentials in this workspace.",
    tier: "live",
    icon: IdCard,
  },
  {
    id: "plan",
    label: "Plan",
    // [FABLE-5] sq-ixc3.19 — the visual query-plan explorer: EXPLAIN / EXPLAIN ANALYZE as a
    // navigable operator tree (per-operator time / cardinality / q-error heat), over the
    // in-tab store, the desktop native engine (real wall times), or a server endpoint;
    // plus the this-workbench live query monitor with endpoint Kill.
    blurb:
      "Explore EXPLAIN / EXPLAIN ANALYZE as an operator tree — est vs actual rows, q-error heat, per-operator time — and monitor/kill in-flight queries.",
    tier: "live",
    icon: Gauge,
  },
  {
    id: "graph-view",
    label: "Graph view",
    blurb: "Node-link visualisation of CONSTRUCT/DESCRIBE results over the live store.",
    tier: "soon",
    icon: GraphIcon,
  },
  {
    id: "shacl",
    label: "SHACL",
    blurb: "Validate the live store against SHACL shapes; W3C report with sh:detail.",
    tier: "live",
    icon: ShieldCheck,
  },
  {
    id: "forms",
    label: "Forms",
    blurb: "Edit resources through DASH widgets chosen from SHACL shapes; validates as you type and commits one SPARQL update.",
    tier: "live",
    icon: FilePenLine,
  },
  {
    id: "inference",
    label: "Inference",
    // [SONNET-4.6] sq-bfimm — N3 joins the existing per-workspace RDFS / OWL 2 RL
    // entailment selector with persisted rule documents and ground-triple closure.
    blurb: "Per-workspace RDFS / OWL 2 RL / N3 entailment — forward-chain the closure so queries match entailed triples.",
    tier: "live-new-wasm",
    icon: Brain,
  },
  {
    id: "full-text",
    label: "Full-text",
    blurb: "BM25 full-text search via magic predicates over the live store.",
    tier: "live-new-wasm",
    icon: Search,
  },
  {
    id: "vector",
    label: "Vector",
    icon: Binary,
    ...VECTOR_TOOL_OVERRIDE,
  },
  {
    id: "geosparql",
    label: "GeoSPARQL",
    icon: MapPin,
    ...GEOSPARQL_TOOL_OVERRIDE,
  },
  {
    id: "streaming",
    label: "Streaming",
    blurb: "RSP-QL windowed stream processing with R/I/DSTREAM tick view.",
    tier: "live-new-wasm",
    icon: Radio,
  },
  {
    id: "zk",
    label: "ZK proofs",
    icon: Lock,
    ...ZK_TOOL_OVERRIDE,
  },
  {
    id: "mpc",
    label: "MPC",
    icon: Users,
    ...MPC_TOOL_OVERRIDE,
  },
  {
    id: "lineage",
    label: "Lineage",
    icon: GitBranch,
    ...LINEAGE_TOOL_OVERRIDE,
  },
  {
    id: "odrl",
    label: "Policies",
    blurb:
      "Check conflicts, compare ODRL policies and preview which graphs each requester can read.",
    tier: "live-new-wasm",
    icon: Scale,
  },
  {
    id: "server",
    label: "Server",
    blurb:
      "Connect to a running sparq-server (SPARQL 1.1 Protocol) — endpoint mode, subscriptions, health.",
    tier: "walkthrough",
    icon: Server,
  },
];

/** Tier → honesty-dot colour class + short label, for the rail dots and tab headers. */
export const TIER_META: Record<Tier, { dot: string; label: string }> = {
  live: { dot: "bg-[var(--success)]", label: "Live in-tab" },
  "live-new-wasm": { dot: "bg-[var(--success)]", label: "Live (new wasm)" },
  "live-native": { dot: "bg-primary", label: "Live (desktop native only)" },
  research: { dot: "bg-primary", label: "Research track, not audited" },
  walkthrough: { dot: "bg-muted-foreground", label: "Walkthrough (native-only)" },
  soon: { dot: "bg-muted-foreground", label: "Not yet built" },
};

export function toolById(id: string): ToolDef | undefined {
  return TOOLS.find((t) => t.id === id);
}
