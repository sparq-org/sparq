// [FABLE-5] sq-ixc3.14 — pure helpers for federated SERVICE query execution in the Query tool.
//
// The in-tab WASM engine fundamentally cannot evaluate a SPARQL 1.1 `SERVICE` clause (the
// browser has no blocking cross-origin HTTP — CORS), so the Query tool routes SERVICE-bearing
// queries to the desktop shell's native engine over Tauri IPC (`query_service`,
// gui/src-tauri/src/federation.rs), which evaluates them under the engine's STRICT fail-closed
// egress allowlist (the per-workspace federation setting). On the hosted web build the same
// detection produces an HONEST degradation message instead — per the tools.ts tier taxonomy
// this half of the Query tool is native-only there (the `walkthrough` tier's framing), never a
// silent wrong answer or a hang.
//
// Everything here is a PURE function (no React, no IPC) so the routing decision, the refusal
// classification, and the native-result parse are unit-testable in the node test runner.

import {
  formatSparqlJson,
  isAskResult,
  askValue,
  type SparqlResults,
} from "@sparq/client";

import { blankLiteralsCommentsAndIris, graphOutcome, type GraphOutcome } from "./query-form.js";

/**
 * The stable marker substring every engine SERVICE egress-refusal error carries — byte-for-byte
 * `sparq_engine::SERVICE_EGRESS_REFUSED_MARKER` (crates/sparq-engine-service/src/service.rs),
 * the same contract sparq-server uses to classify a refusal as policy (403) rather than fault.
 */
export const SERVICE_EGRESS_REFUSED_MARKER = "SERVICE egress refused";

/**
 * The honest web-build degradation message (the tools.ts taxonomy's "native-only" framing):
 * the browser cannot dial cross-origin SPARQL endpoints, and pretending otherwise would hang
 * or silently drop the SERVICE pattern. Shown instead of running the query.
 */
export const WEB_FEDERATION_MESSAGE =
  "Federated SERVICE queries are native-only: the browser build cannot dial remote SPARQL " +
  "endpoints (cross-origin HTTP is blocked by CORS, and the in-tab WASM engine ships no " +
  "federation client). Run this query in the sparq desktop app, where it executes on the " +
  "native engine under the workspace's federation allowlist.";

/**
 * Whether a query uses the SPARQL 1.1 `SERVICE` keyword (outside strings/comments/IRIs) and
 * should therefore route to the native federated path (desktop) or degrade honestly (web).
 * A pragmatic keyword scan, not a full parse: a false positive merely routes a query to the
 * native engine (which evaluates it identically), never to a wrong answer.
 */
export function queryUsesService(sparql: string): boolean {
  // Dots can be part of a prefixed name or end the triple before SERVICE.
  const text = blankLiteralsCommentsAndIris(sparql)
    .replace(/:[\w\u00B7-\uFFFF.:%-]+/g, ":");
  return /(?<![?$:@\w\u00B7-\uFFFF-])SERVICE(?![:\w\u00B7-\uFFFF-]|\.[\w\u00B7-\uFFFF.-]*:)/i.test(text);
}

/**
 * Classify a native-run error: an egress REFUSAL (the engine's stable marker) becomes an
 * actionable fail-closed message pointing at the per-workspace allowlist; anything else
 * returns `null` (surface the engine's own message unchanged).
 */
export function describeServiceRefusal(message: string): string | null {
  if (!message.includes(SERVICE_EGRESS_REFUSED_MARKER)) return null;
  return (
    "SERVICE endpoint refused (fail-closed): it is not on this workspace's federation " +
    "allowlist. Add the endpoint's host (or host:port) in the Federation control to allow " +
    `it. Engine: ${message}`
  );
}

/**
 * What the native `query_service` command returns — the Rust `ServiceAnswer`
 * (gui/src-tauri/src/federation.rs). `kind` comes from the query the native engine parsed:
 * `solutions` is SPARQL 1.1 results JSON (SELECT / ASK), `graph` is N-Triples (CONSTRUCT /
 * DESCRIBE), each exactly what the matching in-tab engine binding returns.
 */
export interface ServiceAnswer {
  kind: "solutions" | "graph";
  body: string;
}

/** The parsed outcome of a native `query_service` run. */
export type ServiceResultsOutcome =
  | GraphOutcome
  | {
      kind: "select";
      results: SparqlResults;
      rawJson: string;
      rowCount: number;
      totalRows: number;
      truncated: boolean;
    }
  | { kind: "ask"; value: boolean; rawJson: string }
  | { kind: "error"; message: string };

/** Turn a native answer into the Query tool's outcome; see {@link parseServiceResults}. */
export function parseServiceAnswer(answer: ServiceAnswer, rowCap: number): ServiceResultsOutcome {
  return answer.kind === "graph"
    ? graphOutcome(answer.body)
    : parseServiceResults(answer.body, rowCap);
}

/** Shown when a native SERVICE run is stopped: Stop cannot recall a request already sent. */
export const SERVICE_STOP_NOTE =
  "If a request to a remote endpoint was already sent, it cannot be recalled: the native engine " +
  "stops when that request returns or times out, and its answer is discarded.";

/**
 * Wait for `work`, but no longer than until `signal` fires: then call `onAbort` once and return
 * `{ aborted: true }` straight away. Whatever `work` does afterwards, including failing, is
 * dropped.
 */
export function untilAborted<T>(
  work: Promise<T>,
  signal: AbortSignal | undefined,
  onAbort: () => void,
): Promise<{ aborted: false; value: T } | { aborted: true }> {
  return new Promise((resolve, reject) => {
    const abort = () => {
      onAbort();
      resolve({ aborted: true });
    };
    work
      .finally(() => signal?.removeEventListener("abort", abort))
      .then((value) => resolve({ aborted: false, value }), reject);
    if (signal?.aborted) abort();
    else signal?.addEventListener("abort", abort, { once: true });
  });
}

/**
 * Parse the SPARQL 1.1 JSON results document the native `query_service` command returns into
 * the Query tool's outcome shape, applying the SAME row cap the streamed in-tab path applies
 * (rows beyond `rowCap` are counted but dropped, and the outcome records `truncated`) so the
 * result panel behaves identically wherever the query ran.
 */
export function parseServiceResults(json: string, rowCap: number): ServiceResultsOutcome {
  let parsed: SparqlResults;
  try {
    parsed = JSON.parse(json) as SparqlResults;
  } catch {
    return {
      kind: "error",
      message: "The native engine returned an unparseable result document.",
    };
  }
  const invalid = { kind: "error", message: "The native engine returned an invalid result document." } as const;
  if (!parsed || typeof parsed !== "object" || !parsed.head || typeof parsed.head !== "object" ||
      Array.isArray(parsed.head)) return invalid;
  if (isAskResult(parsed)) {
    if (parsed.results !== undefined) return invalid;
    return { kind: "ask", value: askValue(parsed) ?? false, rawJson: formatSparqlJson(parsed) };
  }
  const bindings = parsed.results?.bindings;
  if (parsed.boolean !== undefined || !Array.isArray(parsed.head.vars) ||
      parsed.head.vars.some((v) => typeof v !== "string") || !Array.isArray(bindings) ||
      bindings.some((row) => !row || typeof row !== "object" || Array.isArray(row))) {
    return invalid;
  }
  const kept = bindings.slice(0, rowCap);
  const capped: SparqlResults = {
    head: parsed.head,
    results: { bindings: kept },
  };
  return {
    kind: "select",
    results: capped,
    rawJson: formatSparqlJson(capped),
    rowCount: kept.length,
    totalRows: bindings.length,
    truncated: bindings.length > kept.length,
  };
}
