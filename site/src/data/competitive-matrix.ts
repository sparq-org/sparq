// [OPUS-4.8] sq-vw3ax.16 — the honest competitive feature matrix, data layer.
//
// Competitor marks come from section 1 of research/competitive-feature-analysis-2026-07.md.
// The sparq notes describe the repository today.

// HONESTY CONTRACT (the sq-vw3ax.16 invariant, mirrors the design record):
//   * NO performance numbers live here — measured, same-box comparative evidence is
//     itself open work (beads sq-hmd7l / sq-vw3ax.12); the page LINKS the benchmark
//     dashboard and never inlines a figure.
//   * Competitor marks are their PUBLISHED capabilities/claims as surveyed in the
//     design record, not measured by us.
//   * A PARTIAL / GAP row that names TRACKED future work carries its governing bead id
//     so the row links to its tracker issue (build-in-public); a few explicitly-deferred
//     items are not yet beaded and say so in the note ("deferred" / "not beaded"). The
//     data test test/competitive-matrix.test.mjs enforces this — every such row either
//     carries a bead or openly flags itself untracked — so the copy and the data cannot
//     silently drift apart.
//   * The ZK/MPC row stays caveated: the estate is research-grade, its verifiers are
//     pending external audit (sq-qhy4) and sparq-mpc is honest-majority semi-honest
//     only — no settled privacy/soundness property is claimed.
//
// The page (app/compare/page.tsx) is a pure renderer over this data.

/** A competitor's support for a feature, as surveyed in the design record. */
export type Mark = "yes" | "partial" | "no";

/**
 * sparq's honest standing on a feature, bucketed for colour. More specific wording lives in
 * `tierLabel`. The note explains the rating.
 */
export type Tier = "LEAD" | "PARITY" | "PARTIAL" | "GAP" | "SKIP";

export interface MatrixRow {
  feature: string;
  /** Competitor marks, in the column order [RDFox, Stardog, GraphDB, TopBraid, Ent.]. */
  rdfox: Mark;
  stardog: Mark;
  graphdb: Mark;
  topbraid: Mark;
  ent: Mark;
  /** Colour bucket for the sparq-status badge. */
  tier: Tier;
  /** Optional precise wording shown on the badge (defaults to `tier`). */
  tierLabel?: string;
  /** The honest one-line framing of sparq's standing. */
  note: string;
  /**
   * Governing tracker beads — rendered as build-in-public links. Optional: a PARTIAL/GAP
   * row that names future work carries its bead(s) here when the work is TRACKED; a few
   * explicitly-deferred items are not yet beaded and instead flag that in `note`.
   */
  beads?: string[];
}

export interface MatrixSection {
  id: string;
  title: string;
  rows: MatrixRow[];
}

export const COMPETITORS = [
  { key: "rdfox", label: "RDFox" },
  { key: "stardog", label: "Stardog" },
  { key: "graphdb", label: "GraphDB" },
  { key: "topbraid", label: "TopBraid" },
  { key: "ent", label: "Ent." },
] as const;

export const MATRIX: MatrixSection[] = [
  {
    id: "reasoning",
    title: "Reasoning",
    rows: [
      {
        feature: "OWL profile coverage (RL / EL / QL / …)",
        rdfox: "partial", stardog: "yes", graphdb: "partial", topbraid: "partial", ent: "no",
        tier: "LEAD", tierLabel: "LEAD · breadth",
        note: "RL forward-chaining, EL classification and QL query rewriting for supported fragments. The opt-in DirectChecker can return unknown. RDFox has no EL/QL classification.",
        beads: ["sq-6tykl", "sq-pbz04"],
      },
      {
        feature: "Materialization with incremental insert",
        rdfox: "yes", stardog: "no", graphdb: "yes", topbraid: "no", ent: "no",
        tier: "PARITY",
        note: "sparq-reason has incremental maintenance; per-dimension perf vs RDFox's published claims is an open, same-box bench axis (linked, never inlined).",
        beads: ["sq-hmd7l"],
      },
      {
        feature: "Incremental deletion at FBF grade",
        rdfox: "yes", stardog: "no", graphdb: "yes", topbraid: "no", ent: "no",
        tier: "PARTIAL",
        note: "Incremental deletion exists, but deletion-heavy efficiency is unmeasured versus RDFox's FBF / GraphDB's smooth-delete. Bead: a deletion-workload bench + retraction optimization.",
        beads: ["sq-6tykl.4", "sq-hmd7l"],
      },
      {
        feature: "Stratified negation + aggregation in recursive rules",
        rdfox: "yes", stardog: "partial", graphdb: "partial", topbraid: "no", ent: "no",
        tier: "PARITY",
        note: "The opt-in datalog feature maintains recursive rules across inserts and deletes. It recomputes affected strata with negation or aggregation and rejects cycles through either.",
        beads: ["sq-6tykl.3"],
      },
      {
        feature: "owl:sameAs canonical-representative rewriting",
        rdfox: "yes", stardog: "no", graphdb: "yes", topbraid: "no", ent: "no",
        tier: "PARTIAL",
        note: "Union-Find sameAs inside the OWL-RL fixpoint exists; store-level representative rewriting is absent and deferred (even RDFox cannot compose it with negation/aggregation).",
        beads: ["sq-6w7x6"],
      },
      {
        feature: "Explanation / proof trees (engine)",
        rdfox: "yes", stardog: "yes", graphdb: "partial", topbraid: "partial", ent: "no",
        tier: "PARITY",
        note: "The explain feature supplies proof trees. The workbench shows a witness for inferred facts.",
        beads: ["sq-ixc3.20"],
      },
      {
        feature: "Query-time rewriting mode + multiple named schemas",
        rdfox: "no", stardog: "yes", graphdb: "no", topbraid: "no", ent: "no",
        tier: "PARTIAL",
        note: "QL is rewriting-shaped, but a first-class “reason under schema X per query” toggle is absent. Deferred and noted for the reasoner program.",
      },
      {
        feature: "SWRL ingestion",
        rdfox: "yes", stardog: "yes", graphdb: "no", topbraid: "no", ent: "no",
        tier: "GAP",
        note: "Only a migration-story parser is envisaged. Small; deferred until migration demand appears (not beaded).",
      },
      {
        feature: "Reasoning profiler (per-rule cost)",
        rdfox: "yes", stardog: "partial", graphdb: "no", topbraid: "no", ent: "no",
        tier: "PARITY",
        note: "The optional profile feature reports per-rule costs during RDFS and OWL RL materialization.",
        beads: ["sq-6tykl.5"],
      },
      {
        feature: "SHACL-AF rules + sh:values node expressions",
        rdfox: "no", stardog: "no", graphdb: "no", topbraid: "yes", ent: "no",
        tier: "LEAD", tierLabel: "LEAD · among engines",
        note: "Node expressions, sh:values and opt-in SHACL-AF rules have conformance tests. TopBraid is the only peer elsewhere, and it is not an engine.",
      },
    ],
  },
  {
    id: "engine",
    title: "Engine / query capabilities",
    rows: [
      {
        feature: "SPARQL 1.1 conformance",
        rdfox: "partial", stardog: "yes", graphdb: "yes", topbraid: "yes", ent: "partial",
        tier: "LEAD",
        note: "A W3C SPARQL ratchet counting passes and documented divergences, plus SPARQL 1.2 triple terms; RDFox's SPARQL surface trails its reasoner. Conformance evidence lives on the assurance page, not inlined here.",
      },
      {
        feature: "RDF 1.2 triple terms",
        rdfox: "partial", stardog: "partial", graphdb: "yes", topbraid: "partial", ent: "partial",
        tier: "LEAD", tierLabel: "LEAD-candidate",
        note: "Native triple terms in the engine and parsers; Stardog's own docs flag known perf problems here, making it a bench wedge once same-box numbers exist.",
        beads: ["sq-hmd7l"],
      },
      {
        feature: "PATHS full-path queries (endpoints + intermediate nodes, VIA)",
        rdfox: "no", stardog: "yes", graphdb: "partial", topbraid: "no", ent: "partial",
        tier: "PARITY",
        note: "The optional paths feature enumerates shortest or bounded paths with intermediate nodes. VIA accepts a predicate or a graph pattern.",
        beads: ["sq-lsp7k.3"],
      },
      {
        feature: "Standing queries with incremental answer deltas",
        rdfox: "yes", stardog: "no", graphdb: "no", topbraid: "no", ent: "no",
        tier: "PARTIAL",
        note: "/subscriptions streams WebSocket deltas and /subscriptions/sse streams SSE deltas; the RDFox differentiator is true incremental view maintenance (no re-eval) + retrievable change history (L/XL).",
        beads: ["sq-lsp7k.6"],
      },
      {
        feature: "Anytime queries (partial results under budget + resumption)",
        rdfox: "no", stardog: "no", graphdb: "no", topbraid: "no", ent: "yes",
        tier: "GAP",
        note: "Budgets and timeouts exist but return errors, not partial results plus a continuation token. Matters the day anyone hosts a public sparq endpoint (M).",
        beads: ["sq-lsp7k.4"],
      },
      {
        feature: "In-query graph analytics (PageRank etc. composable in queries)",
        rdfox: "no", stardog: "no", graphdb: "no", topbraid: "no", ent: "yes",
        tier: "PARTIAL",
        note: "sparq-algos exposes algorithms such as PageRank in Rust. They are separate from the SPARQL engine.",
        beads: ["sq-mg5hk"],
      },
      {
        feature: "Facet-count fast path (grouped class/predicate/value distributions)",
        rdfox: "no", stardog: "no", graphdb: "no", topbraid: "no", ent: "yes",
        tier: "PARITY",
        note: "sparq-introspect counts facets over filtered subjects. The server exposes POST /facets when enabled.",
        beads: ["sq-lsp7k.5"],
      },
      {
        feature: "Point-in-time query (arbitrary timestamp)",
        rdfox: "no", stardog: "partial", graphdb: "yes", topbraid: "partial", ent: "partial",
        tier: "PARTIAL",
        note: "time-travel pins queries to recent generations (the ring); a CDC stream and PITR backup deltas exist. The gap is a persistent temporal index for arbitrary timestamps (L).",
        beads: ["sq-lsp7k.7"],
      },
      {
        feature: "ACID + MVCC multi-user serving",
        rdfox: "yes", stardog: "yes", graphdb: "yes", topbraid: "yes", ent: "yes",
        tier: "PARTIAL",
        note: "The optional txn feature provides snapshot isolation and write conflict detection in the engine. The HTTP server publishes updates in generations.",
        beads: ["sq-0g6g"],
      },
      {
        feature: "HA / replication",
        rdfox: "partial", stardog: "yes", graphdb: "yes", topbraid: "no", ent: "yes",
        tier: "PARTIAL",
        note: "The opt-in log-shipping feature supports seeding a replica and applying the writer’s log. Automatic failover is outside its scope and deferred. RDFox's own HA is architecturally modest, so no moat is lost.",
      },
      {
        feature: "Persistence / snapshot-restore / encryption at rest",
        rdfox: "yes", stardog: "yes", graphdb: "yes", topbraid: "no", ent: "yes",
        tier: "PARTIAL",
        note: "An on-disk format, mmap, and online backup + delta PITR ship; at-rest encryption is researched but not shipped. A checkbox, deferred.",
        beads: ["sq-o5bi", "sq-bu1a"],
      },
    ],
  },
  {
    id: "integration",
    title: "Integration / interop",
    rows: [
      {
        feature: "SPARQL SERVICE federation",
        rdfox: "partial", stardog: "yes", graphdb: "yes", topbraid: "no", ent: "partial",
        tier: "LEAD",
        note: "The opt-in sparq-fedclient supports discovery, TPF/brTPF, pushdown and streaming joins. Adaptive replanning requires fedclient-adaptive. RDFox gained federation only recently.",
      },
      {
        feature: "MCP server",
        rdfox: "no", stardog: "no", graphdb: "yes", topbraid: "yes", ent: "no",
        tier: "PARITY", tierLabel: "PARITY-PLUS",
        note: "sparq-mcp exposes facets and shapes. Optional tools include form edits, full-text search and template invocation.",
        beads: ["sq-lsp7k.10"],
      },
      {
        feature: "Tabular→RDF ingest (CSV / R2RML materializing import)",
        rdfox: "yes", stardog: "yes", graphdb: "yes", topbraid: "partial", ent: "yes",
        tier: "PARTIAL",
        note: "The CLI’s optional tabular feature imports CSV by direct mapping or an R2RML subset over CSV tables.",
        beads: ["sq-lsp7k.8"],
      },
      {
        feature: "Virtual graphs / SQL pushdown (query external DBs in place)",
        rdfox: "yes", stardog: "yes", graphdb: "yes", topbraid: "no", ent: "yes",
        tier: "GAP", tierLabel: "GAP · scoped out",
        note: "Full per-dialect virtualization is a multi-year platform play. sparq's counter-story is materializing import + reload speed; only a one-dialect bridge if demanded. Not beaded.",
      },
      {
        feature: "BI/SQL wire-protocol facade (Tableau/Power BI connect directly)",
        rdfox: "no", stardog: "yes", graphdb: "no", topbraid: "no", ent: "no",
        tier: "GAP",
        note: "A big rock (XL). Almost no OSS RDF store does this, and Rust has mature pgwire crates. Parked at P3 pending maintainer appetite.",
        beads: ["sq-lsp7k.12"],
      },
      {
        feature: "GraphQL over RDF / shapes",
        rdfox: "no", stardog: "yes", graphdb: "yes", topbraid: "yes", ent: "no",
        tier: "GAP",
        note: "SHACL forms are available. A read-only GraphQL schema derived from shapes is deferred.",
        beads: ["sq-lsp7k.13"],
      },
      {
        feature: "Kafka / CDC change feed out",
        rdfox: "no", stardog: "no", graphdb: "yes", topbraid: "no", ent: "no",
        tier: "PARITY",
        note: "A durable, replayable CDC stream landed on the substance; Kafka packaging is niche and skipped.",
      },
      {
        feature: "Notebook UX (%%magic + hosted notebooks)",
        rdfox: "no", stardog: "no", graphdb: "no", topbraid: "no", ent: "yes",
        tier: "PARTIAL",
        note: "The Python package has a %%sparq magic for graphs and endpoints, and graph-notebook's %%sparql runs against sparq-server. There are no hosted notebooks, and no zero-install demo in the browser yet.",
        beads: ["sq-lsp7k.11"],
      },
      {
        feature: "Third-party explorer compat (graph-explorer etc.)",
        rdfox: "no", stardog: "no", graphdb: "no", topbraid: "no", ent: "yes",
        tier: "PARTIAL",
        note: "graph-explorer searches, expands and draws data from sparq-server. CONSTRUCT and DESCRIBE in its query tab do not work: it asks for them in a format only some stores offer.",
        beads: ["sq-lsp7k.11"],
      },
      {
        feature: "JSON-LD 1.1 full pipeline",
        rdfox: "no", stardog: "partial", graphdb: "partial", topbraid: "partial", ent: "partial",
        tier: "LEAD",
        note: "Native expansion, flattening, compaction and framing. JSON-LD is enabled by default in the CLI, server and Python package and optional in the lean wasm build.",
      },
      {
        feature: "HDT read + write",
        rdfox: "no", stardog: "no", graphdb: "no", topbraid: "no", ent: "no",
        tier: "LEAD",
        note: "HDT write support is rare anywhere. sparq-hdt reads archives and offers writing with the write feature.",
      },
      {
        feature: "Arrow columnar results",
        rdfox: "no", stardog: "no", graphdb: "no", topbraid: "no", ent: "no",
        tier: "LEAD",
        note: "sparq-arrow exposes results in the Arrow columnar format.",
      },
      {
        feature: "Python / JS bindings",
        rdfox: "yes", stardog: "yes", graphdb: "yes", topbraid: "yes", ent: "yes",
        tier: "PARITY",
        note: "sparq-py plus a WASM binding; the RDF/JS conformance program is open.",
        beads: ["sq-iwhl8", "sq-xqchl"],
      },
    ],
  },
  {
    id: "ml",
    title: "ML / vector / NLQ",
    rows: [
      {
        feature: "Vector index architecture",
        rdfox: "partial", stardog: "partial", graphdb: "partial", topbraid: "no", ent: "yes",
        tier: "LEAD", tierLabel: "LEAD · architecture",
        note: "Native in-engine HNSW + DiskANN + quantization, and the only in-browser graph+vector story. Honest caveat: raw ANN perf versus purpose-built vector systems is being closed under a matched-recall Pareto gate.",
        beads: ["sq-lhcot"],
      },
      {
        feature: "NL→SPARQL grounded loop",
        rdfox: "no", stardog: "yes", graphdb: "yes", topbraid: "yes", ent: "yes",
        tier: "PARITY", tierLabel: "PARITY-PLUS",
        note: "The core ground→generate→validate→execute→repair loop plus a measured cheap-model NL tool. Wiring it into the GUI is an existing bead; the agent-platform zoo is skipped.",
        beads: ["sq-96o1"],
      },
      {
        feature: "LLM-in-SPARQL magic predicates",
        rdfox: "no", stardog: "no", graphdb: "yes", topbraid: "no", ent: "yes",
        tier: "SKIP",
        note: "A deliberate non-goal: nondeterminism inside evaluation muddies semantics and caching. MCP (the LLM calls the database) is the right direction, and sparq has it.",
      },
      {
        feature: "GNN pipelines",
        rdfox: "no", stardog: "no", graphdb: "no", topbraid: "no", ent: "yes",
        tier: "SKIP",
        note: "Interop instead: .spqv embedding import/export already exists.",
      },
      {
        feature: "Full-text search in SPARQL",
        rdfox: "partial", stardog: "yes", graphdb: "yes", topbraid: "no", ent: "yes",
        tier: "PARITY", tierLabel: "PARITY-PLUS",
        note: "Native BM25 text: magic predicates, in-process, in the wasm build; a bench axis versus jena-text is in flight (linked, never inlined).",
        beads: ["sq-hmd7l"],
      },
    ],
  },
  {
    id: "shacl",
    title: "SHACL & validation",
    rows: [
      {
        feature: "SHACL Core validation",
        rdfox: "yes", stardog: "yes", graphdb: "yes", topbraid: "yes", ent: "partial",
        tier: "PARITY", tierLabel: "PARITY-PLUS",
        note: "SHACL Core, SHACL-SPARQL and custom components, with W3C suite tests including SHACL 1.2 and optional SHACL-AF rules.",
      },
      {
        feature: "Validation callable in-query (violations as rows)",
        rdfox: "yes", stardog: "yes", graphdb: "no", topbraid: "no", ent: "no",
        tier: "PARITY",
        note: "The CLI’s shacl feature exposes validation results as query rows via SERVICE <urn:sparq:shacl:validate>.",
        beads: ["sq-lsp7k.2"],
      },
      {
        feature: "Guard mode (transactions rejected on violation)",
        rdfox: "no", stardog: "yes", graphdb: "yes", topbraid: "yes", ent: "no",
        tier: "PARITY",
        note: "With the shacl feature, sparq-server can reject violating updates and Graph Store writes using --shacl-guard and --shacl-shapes.",
        beads: ["sq-lsp7k.2"],
      },
      {
        feature: "SHACL-driven forms (authoring UX)",
        rdfox: "no", stardog: "no", graphdb: "no", topbraid: "yes", ent: "no",
        tier: "PARITY",
        note: "The forms engine supports live validation and edits in the workbench. Optional MCP tools describe forms and apply edits.",
        beads: ["sq-lsp7k.1"],
      },
      {
        feature: "DASH suggestions (one-click constraint repair)",
        rdfox: "no", stardog: "no", graphdb: "no", topbraid: "yes", ent: "no",
        tier: "PARITY",
        note: "With the review feature, sparq-forms offers built-in repairs and supports a subset of dash:suggestionGenerator updates. The workbench can apply the proposed changes to a draft.",
        beads: ["sq-lsp7k.1"],
      },
    ],
  },
  {
    id: "workbench",
    title: "Workbench UI",
    rows: [
      {
        feature: "SPARQL editor + results + saved state",
        rdfox: "yes", stardog: "yes", graphdb: "yes", topbraid: "yes", ent: "yes",
        tier: "PARITY",
        note: "An editor with highlighting/completion, multi-view results, workspaces, and a command palette.",
        beads: ["sq-ixc3"],
      },
      {
        feature: "Visual query-plan explorer",
        rdfox: "partial", stardog: "yes", graphdb: "no", topbraid: "no", ent: "no",
        tier: "PARITY",
        note: "The plan explorer displays operator trees and q-error. Native analysis can also show operator timings.",
        beads: ["sq-ixc3.19"],
      },
      {
        feature: "Click-to-explain inferred facts (proof-tree UI)",
        rdfox: "yes", stardog: "yes", graphdb: "no", topbraid: "partial", ent: "no",
        tier: "PARITY",
        note: "Open a proof tree for an inferred fact in the Inference tool or from an inferred edge in the graph view. No other open-source engine in this survey offers this.",
        beads: ["sq-ixc3.20"],
      },
      {
        feature: "Dataset summary views (class bubble/chord, domain-range)",
        rdfox: "no", stardog: "no", graphdb: "yes", topbraid: "no", ent: "no",
        tier: "PARTIAL",
        note: "The overview shows class hierarchies, links between classes and predicate summaries.",
        beads: ["sq-ixc3.21"],
      },
      {
        feature: "Graph viz of results + expansion",
        rdfox: "yes", stardog: "yes", graphdb: "yes", topbraid: "partial", ent: "yes",
        tier: "PARITY",
        note: "The graph view supports SPARQL expansion lenses and RDF 1.2 annotations on edges (almost no viz shows the latter).",
        beads: ["sq-ixc3.22"],
      },
      {
        feature: "Faceted browse (search→expand→filter with counts)",
        rdfox: "no", stardog: "partial", graphdb: "no", topbraid: "partial", ent: "yes",
        tier: "PARITY",
        note: "The workbench supports filtering with facet counts and a map for supported geographic data.",
        beads: ["sq-ixc3.23", "sq-lsp7k.5"],
      },
      {
        feature: "Visual query builder (diagram→SPARQL)",
        rdfox: "no", stardog: "yes", graphdb: "no", topbraid: "no", ent: "yes",
        tier: "PARITY",
        note: "Build a pattern on the canvas or edit its SPARQL directly. The builder flags queries it cannot draw.",
        beads: ["sq-ixc3.24"],
      },
      {
        feature: "Autocomplete index + rank-ordered defaults",
        rdfox: "no", stardog: "yes", graphdb: "yes", topbraid: "yes", ent: "partial",
        tier: "PARTIAL",
        note: "The optional /complete endpoint indexes IRIs and labels. With complete-rank, callers can request PageRank ordering via rank=importance.",
        beads: ["sq-lsp7k.9"],
      },
      {
        feature: "Instance editing / authoring",
        rdfox: "no", stardog: "no", graphdb: "partial", topbraid: "yes", ent: "partial",
        tier: "PARITY",
        note: "Edit instances in the workbench’s SHACL forms, review draft changes and commit them.",
        beads: ["sq-lsp7k.1"],
      },
      {
        feature: "Ontology / shape editor (meta-circular)",
        rdfox: "no", stardog: "yes", graphdb: "no", topbraid: "yes", ent: "no",
        tier: "GAP",
        note: "A follow-on after forms: the forms engine pointed at shape resources IS the shape editor. Not beaded yet; noted as forms phase 2.",
      },
      {
        feature: "Server-side parameterized query/update templates",
        rdfox: "no", stardog: "partial", graphdb: "yes", topbraid: "no", ent: "no",
        tier: "PARITY",
        note: "The templates feature supports named queries and updates with typed parameters over REST. MCP can list and invoke registered templates.",
        beads: ["sq-lsp7k.10"],
      },
      {
        feature: "NL chat in workbench",
        rdfox: "no", stardog: "yes", graphdb: "yes", topbraid: "yes", ent: "no",
        tier: "PARTIAL",
        note: "The NL→SPARQL loop exists (see ML/vector/NLQ); wiring it into the workbench chat is an existing bead.",
        beads: ["sq-96o1"],
      },
      {
        feature: "Admin / monitoring / kill-query",
        rdfox: "yes", stardog: "yes", graphdb: "yes", topbraid: "yes", ent: "yes",
        tier: "PARTIAL", tierLabel: "PARITY-PARTIAL",
        note: "The server provides health, Prometheus metrics and subscriptions. The plan explorer can request cooperative cancellation through the optional query registry.",
        beads: ["sq-ixc3.19"],
      },
    ],
  },
  {
    id: "governance",
    title: "Governance / trust / deployment",
    rows: [
      {
        feature: "Access-control expressiveness",
        rdfox: "yes", stardog: "yes", graphdb: "yes", topbraid: "yes", ent: "yes",
        tier: "LEAD", tierLabel: "LEAD · language",
        note: "WAC and ACP authorization and ODRL policy evaluation (nobody else has ODRL). sparq-server supports bearer tokens. The separate experimental LWS server supports Solid-OIDC.",
      },
      {
        feature: "ZK / MPC / verifiable queries / canonicalization / VC",
        rdfox: "no", stardog: "no", graphdb: "no", topbraid: "no", ent: "no",
        tier: "LEAD", tierLabel: "LEAD · research-grade",
        note: "No competitor plays here at all. The research-grade proof verifiers await external cryptographer sign-off (sq-qhy4). The MPC threshold example assumes an honest majority and semi-honest participants. No settled guarantee is claimed.",
        beads: ["sq-qhy4"],
      },
      {
        feature: "Provenance / lineage",
        rdfox: "yes", stardog: "partial", graphdb: "yes", topbraid: "yes", ent: "partial",
        tier: "PARITY", tierLabel: "PARITY-PLUS",
        note: "PROV-O lineage for derived graphs plus the attestation estate.",
      },
      {
        feature: "Versioning / audit",
        rdfox: "no", stardog: "partial", graphdb: "yes", topbraid: "yes", ent: "partial",
        tier: "PARTIAL",
        note: "See the point-in-time row: the gap is a persistent temporal index (L).",
        beads: ["sq-lsp7k.7"],
      },
      {
        feature: "Edge / embedded / browser",
        rdfox: "yes", stardog: "no", graphdb: "no", topbraid: "no", ent: "no",
        tier: "LEAD",
        note: "Browser wasm supports SHACL and separate reasoning, full-text and streaming bundles. Native applications can use the Rust crates directly.",
      },
    ],
  },
];
