import type { ToolOverride } from "@/data/tools";

export const LINEAGE_TOOL_OVERRIDE = {
  tier: "live-new-wasm",
  blurb: "Derive a graph with CONSTRUCT or DESCRIBE and record its inputs and agent in PROV-O.",
} satisfies ToolOverride;
