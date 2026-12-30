import type { ToolOverride } from "@/data/tools";

export const VECTOR_TOOL_OVERRIDE = {
  tier: "live-new-wasm",
  group: "working",
  built: true,
  blurb: "Find neighbours with an exact cosine scan. Label search compares spelling, not meaning.",
} satisfies ToolOverride;
