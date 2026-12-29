// Runs the ODRL evaluator in the tab, from its own wasm bundle (crates/sparq-policy-wasm →
// public/wasm/policy). As with the other per-demo bundles (src/lib/sparq-text-wasm.ts), the glue is
// imported at runtime with webpackIgnore, so none of it is in a page bundle.
import { expandIri, type AccessRequest, type Decision, type ValueKind } from "./policy";

interface WasmPolicy {
  evaluate(request: WasmRequest): WasmDecision;
  free(): void;
}

interface WasmRequest {
  on(target: string): void;
  by(party: string): void;
  with(leftOperand: string, kind: ValueKind, value: string): void;
  discharge(dutyAction: string): void;
  free(): void;
}

interface WasmDecision {
  readonly allow: boolean;
  readonly matchedRules: string[];
  readonly unmetConstraints: string[];
  free(): void;
}

interface PolicyModule {
  default: (opts?: { module_or_path: string | URL }) => Promise<unknown>;
  Policy: new (rdf: string, format: string) => WasmPolicy;
  Request: new (action: string) => WasmRequest;
}

/** The evaluator could not be loaded, as opposed to a policy or request it refused. */
export class PolicyEngineError extends Error {}

let modulePromise: Promise<PolicyModule> | null = null;
let failedLoads = 0;

/** Loads the bundle once. A failed load is forgotten, so a later call tries again. */
export function loadPolicyEngine(): Promise<PolicyModule> {
  modulePromise ??= (async () => {
    const base = `${process.env.NEXT_PUBLIC_BASE_PATH ?? "/sparq"}/wasm/policy`;
    // A browser may keep a failed import for the life of the page, so a retry needs a new URL.
    const retry = failedLoads > 0 ? `?retry=${failedLoads}` : "";
    try {
      const mod = (await import(
        /* webpackIgnore: true */ `${base}/sparq_policy_wasm.js${retry}`
      )) as PolicyModule;
      const wasm = new URL(`${base}/sparq_policy_wasm_bg.wasm`, window.location.origin);
      await mod.default({ module_or_path: wasm });
      return mod;
    } catch (cause) {
      modulePromise = null;
      failedLoads += 1;
      throw new PolicyEngineError("The policy engine did not load.", { cause });
    }
  })();
  return modulePromise;
}

/** Evaluates a request against a Turtle policy. Throws what the evaluator says about a policy or a
 *  value it cannot read, and {@link PolicyEngineError} when there is no evaluator. */
export async function evaluatePolicy(turtle: string, request: AccessRequest): Promise<Decision> {
  const { Policy, Request } = await loadPolicyEngine();
  const held: { free(): void }[] = [];
  const hold = <T extends { free(): void }>(value: T): T => {
    held.push(value);
    return value;
  };
  try {
    const policy = hold(new Policy(turtle, "turtle"));
    const wasmRequest = hold(new Request(expandIri(request.action)));
    if (request.target) wasmRequest.on(request.target);
    if (request.party) wasmRequest.by(request.party);
    for (const { left, kind, value } of request.context ?? []) {
      wasmRequest.with(expandIri(left), kind, value);
    }
    for (const duty of request.discharged ?? []) wasmRequest.discharge(expandIri(duty));
    const decision = hold(policy.evaluate(wasmRequest));
    return {
      allow: decision.allow,
      matched: decision.matchedRules,
      unmet: decision.unmetConstraints,
    };
  } finally {
    for (const value of held) value.free();
  }
}
