import {
  termToNTriples, type Policy, type PolicyModule, type SparqlResults, type WasmStoreCtor,
} from "@sparq/client";
import type { OdrlPane, OdrlPreviewArgs, OdrlPreviewResult } from "./odrl.js";
import type { PolicyRule } from "./policy-check.js";

// The filtered graphs are copied once per requester on the main thread.
const MAX_DATASET = 8 << 20;

function take(decision: ReturnType<Policy["preview"]>) {
  try {
    return {
      allow: decision.allow,
      matched_rules: decision.matchedRules,
      unmet_constraints: decision.unmetConstraints,
    };
  } finally {
    decision.free();
  }
}

function namedGraphs(results: SparqlResults) {
  const graphs = new Map<string, string[]>();
  for (const { g, s, p, o } of results.results.bindings) {
    if (g.type !== "uri" || g.value.startsWith("urn:sparq:")) continue;
    let quads = graphs.get(g.value);
    if (!quads) {
      quads = [];
      graphs.set(g.value, quads);
    }
    quads.push(`${[s, p, o, g].map(termToNTriples).join(" ")} .\n`);
  }
  return graphs;
}

/** Mirror odrl_preview. Only the ungated query and graph inventory touch the full dataset. */
export function previewPolicy(
  Store: WasmStoreCtor,
  module: PolicyModule,
  args: OdrlPreviewArgs,
): OdrlPreviewResult {
  if (args.dataset.length > MAX_DATASET || new TextEncoder().encode(args.dataset).length > MAX_DATASET) {
    throw new Error("The dataset is too large to preview in the browser. The limit is 8 MB.");
  }
  const raw = args.dataset.trim() ? Store.loadDataset(args.dataset, args.format) : new Store();
  let policy: Policy | undefined;
  try {
    const ungated_json = raw.query(args.query);
    const wrapped = module.wrapForView(args.query);
    let policy_error: string | null = null;
    try {
      policy = new module.Policy(args.policy, "turtle");
    } catch (e) {
      policy_error = e instanceof Error ? e.message : String(e);
      if (policy_error.startsWith("Policy too large")) throw e;
    }
    const refused = policy?.conflictAdmissibility() !== undefined;
    const rules: PolicyRule[] = policy ? JSON.parse(policy.rules()) : [];
    const graphs = namedGraphs(JSON.parse(raw.query(
      "SELECT ?g ?s ?p ?o WHERE { GRAPH ?g { ?s ?p ?o } }",
    )));
    const panes: OdrlPane[] = [];
    for (const requester of args.requesters) {
      const granted: string[] = [];
      const bridge_notes: string[] = [];
      const decision = policy
        ? take(policy.preview(args.action, args.target, requester))
        : { allow: false, matched_rules: [], unmet_constraints: [] };
      if (policy) {
        for (const [graph, quads] of graphs) {
          const read = take(policy.previewGraph(graph, requester));
          const why = read.matched_rules.length
            ? `rules ${read.matched_rules.join(", ")}`
            : read.unmet_constraints.join("; ");
          bridge_notes.push(`read <${graph}>: ${read.allow ? "allowed" : "denied"} (${why})`);
          if (read.allow && !refused) granted.push(quads.join(""));
        }
      } else {
        bridge_notes.push(`policy malformed — nothing granted (deny-everything): ${policy_error}`);
      }
      const view = granted.length ? Store.loadDataset(granted.join(""), "nquads") : new Store();
      try {
        panes.push({ requester, ...decision, bridge_notes, results_json: view.query(wrapped) });
      } finally {
        view.free();
      }
    }
    return {
      policy_ok: policy_error === null, policy_error, refused, ungated_json, panes,
      permissions: rules.filter((r) => r.kind === "permission").length,
      prohibitions: rules.filter((r) => r.kind === "prohibition").length,
    };
  } finally {
    policy?.free();
    raw.free();
  }
}
