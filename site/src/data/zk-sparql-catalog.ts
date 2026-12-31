// sq-1s2.1.3 — typed accessor over the canonical SPARQL → ZK gate-cost
// catalog (src/data/zk-sparql-catalog.generated.json, a build-time copy of
// bench/zk-compose/sparql_feature_catalog.json synced by scripts/sync-zk-catalog.mjs).
//
// The catalog is the SINGLE SOURCE OF TRUTH for the /benchmarks/zk SPARQL-coverage
// table: which SPARQL-1.1 feature compiles to which circuit member(s), each `covered`
// member's `bb gates -s ultra_honk` circuit_size (JOINED from the regression-gated
// snapshot, never hand-typed), and the coverage status (covered / partial / gap).
// NOTHING here hard-codes a gate count — every number rendered is read from the JSON,
// so the page auto-reflects the canonical catalog.
//
// HONESTY (load-bearing, mirrors the catalog's own discipline):
//   - Gate counts are DETERMINISTIC circuit-SIZE metrics (`bb gates -s ultra_honk`),
//     NOT performance/throughput. The accessor never derives a timing or a ratio.
//   - A `gap` row carries circuit_size: null and is NEVER given a fabricated number.
//   - A BOUNDED row (`p+`, `p*`) is `partial` and does carry a circuit_size: its circuit
//     is real, but proves less than the SPARQL feature. The page has to say so.
//   - A FILTER row whose value lane is compiled carries its MEASURED size. One without it
//     carries a `projected_after` ESTIMATE, surfaced verbatim and LABELLED as a
//     projection, never as a measured result.
//   - A flag or status that this file does not know stops the build. Dropping one would
//     hide a caveat.

import raw from "@/data/zk-sparql-catalog.generated.json";

/** Coverage status of a SPARQL feature against the ZK circuit estate. */
export type CatalogStatus = "covered" | "partial" | "gap";

const FLAGS = [
  "HIGH_GATE_blake3_binding",
  "HIGH_GATE_lattice",
  "VERIFIER_SIDE_OR_DESUGARED",
  "BOUNDED_DEPTH_EXISTENCE_ONLY",
  "NO_ZK_CIRCUIT_YET",
] as const;

/** High-gate / coverage flag exactly as the catalog emits it (or null). */
export type CatalogFlag = (typeof FLAGS)[number] | null;

/** One catalog query, as captured in the canonical JSON. */
interface RawQuery {
  feature: string;
  sparql: string;
  zk_members: string[];
  /** `bb gates -s ultra_honk` circuit_size; null for a gap, and for a partial row without
   *  a circuit of its own (never fabricated). */
  circuit_size: number | null;
  status: string;
  flag: string | null;
  circuit_size_per_member?: Record<string, number>;
  /** [min, max] per-member size; typed loosely as the JSON infers it as number[]. */
  circuit_size_range?: number[];
  /** Measured raw-compare floor for the blake3-bound double FILTER (Q06 only). */
  floor_circuit_size?: number;
  floor_member?: string;
  /** The value-lane circuit for the same FILTER, with its measured size. */
  value_lane_member?: string;
  value_lane_circuit_size?: number;
  /** PROJECTED post-reduction estimate — NOT a measurement. */
  projected_after?: string;
  reduction_target?: string;
  note: string;
}

interface RawCatalog {
  tool: string;
  bb_version: string;
  nargo_version: string;
  snapshot_source: string;
  high_gate_threshold: number;
  summary: {
    total_queries: number;
    covered: number;
    partial: number;
    gaps: number;
    high_gate_flagged: string[];
  };
  queries: Record<string, RawQuery>;
}

/** A normalised catalog row the table renders. */
export interface CatalogEntry {
  /** Stable id (e.g. "Q03_filter_integer_ge") — used as the React key. */
  id: string;
  feature: string;
  sparql: string;
  members: string[];
  circuitSize: number | null;
  status: CatalogStatus;
  flag: CatalogFlag;
  perMember?: Record<string, number>;
  /** [min, max] per-member circuit size, when the catalog records a range. */
  range?: readonly [number, number];
  floorMember?: string;
  floorCircuitSize?: number;
  valueLaneMember?: string;
  valueLaneCircuitSize?: number;
  /** Raw PROJECTED-after string from the catalog (already self-labelled an ESTIMATE). */
  projectedAfter?: string;
  reductionTarget?: string;
  note: string;
}

const data = raw as RawCatalog;

export function normStatus(s: string): CatalogStatus {
  if (s === "covered") return "covered";
  if (s.startsWith("partial")) return "partial";
  if (s.startsWith("NO ZK CIRCUIT YET")) return "gap";
  throw new Error(`zk-sparql-catalog: unknown status "${s}"`);
}

export function normFlag(f: string | null): CatalogFlag {
  const known = f === null ? null : FLAGS.find((flag) => flag === f);
  if (known === undefined) throw new Error(`zk-sparql-catalog: unknown flag "${f}"`);
  return known;
}

/** Catalog ordering matches the canonical JSON's insertion order (Q01 … Q26). */
export const ZK_SPARQL_CATALOG: readonly CatalogEntry[] = Object.entries(
  data.queries,
).map(([id, q]) => ({
  id,
  feature: q.feature,
  sparql: q.sparql,
  members: q.zk_members,
  circuitSize: q.circuit_size,
  status: normStatus(q.status),
  flag: normFlag(q.flag),
  perMember: q.circuit_size_per_member,
  range:
    q.circuit_size_range && q.circuit_size_range.length === 2
      ? [q.circuit_size_range[0], q.circuit_size_range[1]]
      : undefined,
  floorMember: q.floor_member,
  floorCircuitSize: q.floor_circuit_size,
  valueLaneMember: q.value_lane_member,
  valueLaneCircuitSize: q.value_lane_circuit_size,
  projectedAfter: q.projected_after,
  reductionTarget: q.reduction_target,
  note: q.note,
}));

export const ZK_SPARQL_SUMMARY = data.summary;
export const ZK_SPARQL_GATE_TOOL = data.tool;
export const ZK_SPARQL_BB_VERSION = data.bb_version;
export const ZK_SPARQL_NARGO_VERSION = data.nargo_version;
export const ZK_SPARQL_SNAPSHOT_SOURCE = data.snapshot_source;
export const ZK_SPARQL_HIGH_GATE_THRESHOLD = data.high_gate_threshold;

/** The numeric FILTER rows whose circuit hashes the literal's text (the blake3 binding), and
 *  what the value lane makes of each: a measured circuit, or only an estimate. */
export const ZK_TOKEN_BOUND_FILTERS: readonly CatalogEntry[] = ZK_SPARQL_CATALOG.filter(
  (e) => e.flag === "HIGH_GATE_blake3_binding",
);
