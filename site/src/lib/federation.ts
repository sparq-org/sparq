// Framework-free data and request building for the federation demo on /capabilities.
//
// The demo runs the real sparq-fedplan planner in the tab (crates/sparq-fedplan-wasm). This
// module holds the sample it starts from, plus the planner's captured answer for that sample,
// which the page shows until the bundle has loaded and falls back to if it cannot load.
//
// HONESTY CONTRACT. `SELECTION` and `SCENARIOS` are planner output, never written by hand.
// crates/sparq-fedplan-wasm/tests/fixtures/surface-federation.json holds the same request and
// answers: the crate's tests check that file against the live planner, and
// site/test/federation.test.mjs checks this module against that file. To change the sample,
// change the fixture first and copy the planner's answer.
//
// Cardinalities and costs are the planner's abstract estimates over declared statistics, not
// measurements.

/** The prefixes used across the sample. */
export const PREFIXES = {
  foaf: "http://xmlns.com/foaf/0.1/",
  dcterms: "http://purl.org/dc/terms/",
  wgs84: "http://www.w3.org/2003/01/geo/wgs84_pos#",
} as const;

/** One served `void:propertyPartition` row of a source descriptor. */
export interface PredPartition {
  /** Prefixed predicate name (display form of the full IRI). */
  predicate: string;
  triples: number;
  distinctSubjects: number;
  distinctObjects: number;
}

/** One mined characteristic set (`scs:` vocab) — subjects sharing a predicate set. */
export interface CharSetRow {
  predicates: string[];
  subjects: number;
  avgMultiplicity: number[];
}

/** One federated endpoint as the planner sees it: a served VoID/scs descriptor. */
export interface FedSource {
  /** Endpoint IRI (the fixture's declared SourceId). */
  endpoint: string;
  /** Short display label. */
  label: string;
  totalTriples: number;
  partitions: PredPartition[];
  charSets: CharSetRow[];
}

/** The sample endpoints. Everything the planner knows about them is on the page. */
export const SOURCES: FedSource[] = [
  {
    endpoint: "https://social.example/sparql",
    label: "social",
    totalTriples: 50_000,
    partitions: [
      {
        predicate: "foaf:name",
        triples: 2_000,
        distinctSubjects: 2_000,
        distinctObjects: 1_970,
      },
      {
        predicate: "foaf:knows",
        triples: 8_000,
        distinctSubjects: 800,
        distinctObjects: 1_800,
      },
    ],
    charSets: [
      {
        predicates: ["foaf:name", "foaf:knows"],
        subjects: 800,
        avgMultiplicity: [1.0, 10.0],
      },
      { predicates: ["foaf:name"], subjects: 1_200, avgMultiplicity: [1.0] },
    ],
  },
  {
    endpoint: "https://pubs.example/sparql",
    label: "pubs",
    totalTriples: 90_000,
    partitions: [
      {
        predicate: "dcterms:creator",
        triples: 12_000,
        distinctSubjects: 9_000,
        distinctObjects: 3_000,
      },
      {
        predicate: "foaf:name",
        triples: 900,
        distinctSubjects: 900,
        distinctObjects: 890,
      },
    ],
    charSets: [],
  },
  {
    endpoint: "https://geo.example/sparql",
    label: "geo",
    totalTriples: 30_000,
    partitions: [
      {
        predicate: "wgs84:lat",
        triples: 15_000,
        distinctSubjects: 15_000,
        distinctObjects: 14_000,
      },
      {
        predicate: "wgs84:long",
        triples: 15_000,
        distinctSubjects: 15_000,
        distinctObjects: 14_000,
      },
    ],
    charSets: [],
  },
];

/** The query's triple patterns, in prefixed form. */
export const PATTERNS = [
  "?paper dcterms:creator ?author",
  "?author foaf:name ?name",
  "?author foaf:knows ?friend",
] as const;

/** The same patterns as one SPARQL block, for display. */
export const FED_QUERY = `PREFIX foaf:    <${PREFIXES.foaf}>
PREFIX dcterms: <${PREFIXES.dcterms}>

SELECT ?paper ?name ?friend WHERE {
  ?paper  dcterms:creator ?author .
  ?author foaf:name       ?name .
  ?author foaf:knows      ?friend .
}`;

/** One retained (pattern, source) candidate with its CostFed cardinality estimate. */
export interface Candidate {
  /** Index into SOURCES. */
  source: number;
  estimatedCardinality: number;
}

/** The planner's source selection for one pattern. */
export interface PatternSelection {
  /** Index into PATTERNS. */
  pattern: number;
  retained: Candidate[];
  /** Source indices the descriptors PROVE cannot contribute (HiBISCuS prune). */
  pruned: number[];
  /** Union cardinality across retained sources (the planner's leaf input size). */
  total: number;
}

/** Captured selection for the sample. It does not depend on the plan options. */
export const SELECTION: PatternSelection[] = [
  {
    pattern: 0,
    retained: [{ source: 1, estimatedCardinality: 12000 }],
    pruned: [0, 2],
    total: 12000,
  },
  {
    pattern: 1,
    retained: [
      { source: 0, estimatedCardinality: 2000 },
      { source: 1, estimatedCardinality: 900 },
    ],
    pruned: [2],
    total: 2900,
  },
  {
    pattern: 2,
    retained: [{ source: 0, estimatedCardinality: 8000 }],
    pruned: [1, 2],
    total: 8000,
  },
];

export type JoinAlgo = "Bind" | "Hash" | "Streaming";

/** One binary join step of the left-deep plan (innermost first). */
export interface JoinStep {
  /** Pattern index (into PATTERNS) joined on the right of this step. */
  right: number;
  algo: JoinAlgo;
  /** Estimated output rows of this join. */
  cardinality: number;
  /** Estimated cost of this join, in the planner's abstract cost units. */
  cost: number;
}

/** A left-deep join plan. */
export interface JoinPlan {
  joinOrder: number[];
  steps: JoinStep[];
  totalCost: number;
  rootCardinality: number;
}

/** The planner's whole answer to one request. */
export interface Explanation {
  selection: PatternSelection[];
  plan: JoinPlan;
}

/** The planner's cost options (`PlanOptions` in sparq-fedplan). */
export interface PlanOptions {
  /** Cost of one bound request in a bind join. */
  requestCost: number;
  /** Combined input rows above which a hash-class join runs as a streaming join. */
  streamThreshold: number;
  /** Use distinct subject/object counts for joins that are not stars. */
  usePredicateSelectivity: boolean;
}

/** The planner's own defaults. */
export const DEFAULT_OPTIONS: PlanOptions = {
  requestCost: 1,
  streamThreshold: 100_000,
  usePredicateSelectivity: false,
};

/** One preset of the plan options, with the captured plan for the sample. */
export interface PlanScenario {
  id: string;
  /** Chip label. */
  label: string;
  /** What the preset shows. True of the sample only, so it is hidden once the input changes. */
  caption: string;
  options: PlanOptions;
  plan: JoinPlan;
}

/** Captured plans for the sample: only the cost options differ. */
export const SCENARIOS: PlanScenario[] = [
  {
    id: "default",
    label: "Default cost model",
    caption:
      "Round trips are cheap, so per-row bound requests (SERVICE/VALUES push-down) win both joins.",
    options: DEFAULT_OPTIONS,
    plan: {
      joinOrder: [1, 0, 2],
      steps: [
        { right: 0, algo: "Bind", cardinality: 2900, cost: 5800 },
        { right: 2, algo: "Bind", cardinality: 8000, cost: 10900 },
      ],
      totalCost: 16700,
      rootCardinality: 8000,
    },
  },
  {
    id: "pricier-round-trips",
    label: "Pricier round-trips",
    caption:
      "Doubling the cost of a request flips the wide second join to a local hash join: scan both sides once instead of sending one bound request per row.",
    options: { ...DEFAULT_OPTIONS, requestCost: 2 },
    plan: {
      joinOrder: [1, 0, 2],
      steps: [
        { right: 0, algo: "Bind", cardinality: 2900, cost: 8700 },
        { right: 2, algo: "Hash", cardinality: 8000, cost: 10900 },
      ],
      totalCost: 19600,
      rootCardinality: 8000,
    },
  },
  {
    id: "bounded-memory",
    label: "Bounded memory",
    caption:
      "With a lower streaming threshold, the large hash join runs as the non-blocking StreamJoin operator (emit as you go, spill when full). Same cost, different execution.",
    options: { ...DEFAULT_OPTIONS, requestCost: 2, streamThreshold: 10_000 },
    plan: {
      joinOrder: [1, 0, 2],
      steps: [
        { right: 0, algo: "Bind", cardinality: 2900, cost: 8700 },
        { right: 2, algo: "Streaming", cardinality: 8000, cost: 10900 },
      ],
      totalCost: 19600,
      rootCardinality: 8000,
    },
  },
];

/** The preset whose options are exactly `options`, if any. */
export function scenarioFor(options: PlanOptions): PlanScenario | undefined {
  return SCENARIOS.find(
    ({ options: o }) =>
      o.requestCost === options.requestCost &&
      o.streamThreshold === options.streamThreshold &&
      o.usePredicateSelectivity === options.usePredicateSelectivity,
  );
}

/** Why the planner pruned `source` for a pattern of the query. */
export function pruneReason(patternIdx: number, source: FedSource): string {
  return `${source.label} declares no ${patternPredicate(patternIdx)} partition, so it provably holds no match`;
}

/** The predicate (prefixed) of a PATTERNS row. */
export function patternPredicate(patternIdx: number): string {
  return PATTERNS[patternIdx].split(/\s+/)[1];
}

/** `foaf:name` → its full IRI. */
function expand(name: string): string {
  const colon = name.indexOf(":");
  const prefix = name.slice(0, colon);
  if (colon < 0 || !Object.hasOwn(PREFIXES, prefix)) return name;
  return PREFIXES[prefix as keyof typeof PREFIXES] + name.slice(colon + 1);
}

/** The request `FederationPlanner.explain` takes, with every prefixed name expanded. */
export function planRequest(sources: FedSource[], options: PlanOptions) {
  return {
    sources: sources.map((s) => ({
      id: s.endpoint,
      totalTriples: s.totalTriples,
      predicates: s.partitions.map((p) => ({ ...p, predicate: expand(p.predicate) })),
      characteristicSets: s.charSets.map((c) => ({
        subjects: c.subjects,
        predicates: c.predicates.map((p, i) => ({
          predicate: expand(p),
          avgMultiplicity: c.avgMultiplicity[i],
        })),
      })),
    })),
    patterns: PATTERNS.map((p) =>
      p.split(/\s+/).map((t) => (t.startsWith("?") ? t : `<${expand(t)}>`)),
    ),
    options,
  };
}

export const isCount = (n: number) => Number.isSafeInteger(n) && n >= 0;
export const isAmount = (n: number) => Number.isFinite(n) && n >= 0;

/**
 * The first edited value the planner cannot take, as a message naming the field, or `null`.
 * The planner refuses these too, but its message gives a position in a JSON document the
 * visitor never sees.
 */
export function inputProblem(sources: FedSource[], options: PlanOptions): string | null {
  const whole = "must be a whole number, zero or more";
  const amount = "must be a number, zero or more";
  for (const s of sources) {
    if (!isCount(s.totalTriples)) return `${s.label}: total triples ${whole}.`;
    for (const p of s.partitions) {
      for (const [name, n] of [
        ["triples", p.triples],
        ["subjects", p.distinctSubjects],
        ["objects", p.distinctObjects],
      ] as const) {
        if (!isCount(n)) return `${s.label}: ${p.predicate} ${name} ${whole}.`;
      }
    }
    for (const c of s.charSets) {
      const set = `{${c.predicates.join(", ")}}`;
      if (!isCount(c.subjects)) return `${s.label}: ${set} subjects ${whole}.`;
      if (c.avgMultiplicity.length > c.predicates.length) {
        return `${s.label}: ${set} has extra multiplicities.`;
      }
      const bad = c.predicates.findIndex((_, i) => !isAmount(c.avgMultiplicity[i]));
      if (bad >= 0) return `${s.label}: ${set} ${c.predicates[bad]} per subject ${amount}.`;
    }
  }
  if (!isAmount(options.requestCost)) return `Request cost ${amount}.`;
  if (!isAmount(options.streamThreshold)) return `Streaming threshold ${amount}.`;
  return null;
}

/** `source` without one declared predicate. Characteristic sets that mention it go
 *  too, or the descriptor would contradict itself. */
export function withoutPredicate(source: FedSource, predicate: string): FedSource {
  return {
    ...source,
    partitions: source.partitions.filter((p) => p.predicate !== predicate),
    charSets: source.charSets.filter((c) => !c.predicates.includes(predicate)),
  };
}

/** The query's predicates that `source` does not declare. */
export function missingPredicates(source: FedSource): string[] {
  return PATTERNS.map((_, i) => patternPredicate(i)).filter(
    (name) => !source.partitions.some((p) => p.predicate === name),
  );
}
