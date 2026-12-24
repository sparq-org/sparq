// (#2700) The Builder tool's honesty metadata, read eagerly by the tool-panel registry while the
// panel itself loads when its tab is first opened.

import type { ToolOverride } from "@/data/tools";

export const BUILDER_TOOL_OVERRIDE: ToolOverride = {
  tier: "live",
  built: true,
  group: "working",
  blurb:
    "Draw a query pattern with choices from the live store, see the SPARQL it stands for, and run or edit it.",
};
