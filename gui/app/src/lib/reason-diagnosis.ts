// Why reasoning over the live store failed, for the Inference tool.

import type { WasmReasoner } from "./reason-wasm";

/** What to change after reasoning failed. */
export type ReasoningProblem =
  /** The bundle is not in this build, or could not be loaded. */
  | { kind: "bundle" }
  /** The N3 reasoner refuses this rule document. */
  | { kind: "rules"; name: string; message: string }
  /** Neither: the reasoner refuses the workspace's data, or the rules together with it. */
  | { kind: "data" };

/**
 * Find out why reasoning failed. The rule documents and the data are read as one text, whose error
 * message does not say where in which document the mistake is, so try each `rules` document alone.
 */
export async function diagnoseReasoning(
  rules: readonly { name: string; text: string }[],
  load: () => Promise<Pick<WasmReasoner, "reasonN3">>,
): Promise<ReasoningProblem> {
  let reasoner: Pick<WasmReasoner, "reasonN3">;
  try {
    reasoner = await load();
  } catch {
    return { kind: "bundle" };
  }
  for (const { name, text } of rules) {
    try {
      reasoner.reasonN3(text);
    } catch (err) {
      return { kind: "rules", name, message: err instanceof Error ? err.message : String(err) };
    }
  }
  return { kind: "data" };
}
