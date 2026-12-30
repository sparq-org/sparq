// Loader for the federated query planner bundle (crates/sparq-fedplan-wasm →
// public/wasm/fedplan). A separate bundle fetched only when the federation demo opens. The
// wasm-pack glue is imported at RUNTIME (webpackIgnore), so it never enters a page bundle.
import { resolveWasmAsset } from "@sparq/client";

import { basePath } from "./base-path";
import {
  planRequest,
  type Explanation,
  type FedSource,
  type PlanOptions,
} from "./federation";

interface FedplanModule {
  default: (opts: { module_or_path: URL }) => Promise<unknown>;
  FederationPlanner: { explain(request: string): string };
}

export interface Planner {
  /** Runs the planner. Throws with a readable message when it refuses the request. */
  explain(sources: FedSource[], options: PlanOptions): Explanation;
}

let planner: Promise<Planner> | null = null;

/** Loads the bundle once. A failed load is forgotten, so a later call tries again. */
export function loadPlanner(): Promise<Planner> {
  planner ??= load().catch((e: unknown) => {
    planner = null;
    throw e;
  });
  return planner;
}

async function load(): Promise<Planner> {
  const base = basePath();
  const [glue, wasm] = await Promise.all([
    resolveWasmAsset("fedplan/sparq_fedplan_wasm.js", base),
    resolveWasmAsset("fedplan/sparq_fedplan_wasm_bg.wasm", base),
  ]);
  const mod = (await import(/* webpackIgnore: true */ glue)) as FedplanModule;
  await mod.default({ module_or_path: new URL(wasm, window.location.origin) });
  return {
    explain: (sources, options) =>
      JSON.parse(mod.FederationPlanner.explain(JSON.stringify(planRequest(sources, options)))),
  };
}
