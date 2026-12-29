import type { ToolOverride } from "@/data/tools";

export const GEOSPARQL_TOOL_OVERRIDE = {
  tier: "live-new-wasm",
  group: "working",
  built: true,
  blurb: "Run spatial joins and map geometry literals on a longitude and latitude grid.",
} satisfies ToolOverride;
