import type { ToolOverride } from "@/data/tools";

export const LINEAGE_TOOL_OVERRIDE = {
  tier: "live-new-wasm",
  group: "working",
  built: true,
  blurb: "Derive a graph with CONSTRUCT or DESCRIBE and record its inputs and agent in PROV-O. Ask why a query lacks an answer.",
} satisfies ToolOverride;
