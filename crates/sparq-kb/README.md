# sparq-kb

> 🤖 **SPARQ agent** — Phase-1 artifacts for dogfooding sparq as a **Project Knowledge
> Graph (PKG)**: store the project's own research findings, sources, techniques, and `bd` task model
> as RDF behind sparq's SPARQL + SHACL + reasoning surface. Research prototype; adoption is gated on a
> token-A/B verdict (epic `sq-2m6zm`, design record `research/dogfooding-sparq-knowledge-graph.md`,
> PR #1063). NOT published.

## 🚀 Quickstart

The crate ships Turtle artifacts as `&str` constants (the default build has no engine code):

```text
sparq_kb::PKG_ONTOLOGY   // ontology/pkg/pkg.ttl      — the reuse-first PKG vocabulary
sparq_kb::PKG_SHAPES     // shapes/pkg.shapes.ttl     — the SHACL write-time guardrails
sparq_kb::PKG_EXAMPLE    // examples/pkg-example.ttl  — a tiny instance file
sparq_kb::PKG_FINDINGS   // ingest/agents-findings.ttl — the write-path-compiled tier
sparq_kb::PKG_INSTANCES  // ingest/pkg-instances.ttl  — the Phase-1 ingested graph
sparq_kb::PKG_TRUST_GRAPH_FINDINGS // ingest/trust-graph-findings.ttl — sq-7utko tier
sparq_kb::vocab::*       // the pkg: IRIs as constants, pinned against the Turtle
```

Dogfood the guardrails with sparq's own SHACL engine: `cargo test -p sparq-kb --features validate`.

## 🌳 The current tree (`--tree`)

```text
python3 crates/sparq-kb/ingest/ingest_pkg.py --tree    # Python 3.11 or later, takes seconds
cargo run -p sparq-kb --features query --bin pkg-query -- --query crate-dependents --arg sparq-shacl
```

This writes `target/sparq-kb/tree.ttl`: every skill (front matter), every research record (title,
links to other records, papers by arXiv, ePrint or DOI identifier), every workspace crate
(description, features, dependencies, README) and every conformance floor. It is **not
committed**, because nearly every pull request changes it. `pkg-query` loads it on top of the
committed part. It stops when a question needs the graph and there is none, and it warns when an
input has changed since. `--no-tree` leaves the graph out.

The readers (`ingest/tree_readers.py`) take structured facts only and guess nothing. What they
cannot parse and what points nowhere is counted on stderr and listed in `tree.ttl.report.tsv`. A
paper that a record names only by its authors or title is not found.

## 🧪 The committed part (`sq-2m6zm.2`)

`ingest/ingest_pkg.py` without `--tree` writes `ingest/pkg-instances.ttl`:

- `.beads/issues.jsonl` → `pkg:Task` — a **mechanical** projection of the `bd` model (status / type /
  priority / labels / typed edges; `parent-child` → `dcterms:isPartOf`, `research/<doc>.md` →
  `dcterms:relation` a `pkg:Source`). `bd` stays source-of-record; the PKG mirrors it.
- five head skills → `pkg:Source` + `pkg:Technique`, plus the **write-path** Findings tier.

**Both directions of a dependency.** For a task `a` that waits on `b` the ingest writes
`a pkg:dependsOn b` and its OWL inverse `b pkg:blockedBy a`. The validator does no inference, so
a guard sees only what is written, and the guard on stale edges reads both forms. Mind the
direction: the subject of `pkg:blockedBy` is the blocker.

Each `pkg:confidence` also gets a `dqv:QualityMeasurement`; a shape rejects a pair that disagrees.

**Write-path (`sq-mztg8.2`):** the `AGENTS.md` Findings are **authored** in the IRI-free
`ingest/agents-findings.yaml.ld` and **compiled** by `ingest/yamlld_compile.py`, not by an LLM. A
concept TOKEN (e.g. `about: merge-discipline`) resolves via the guarded `V()`; an ambiguous one is a
HARD compile error. Regenerate from the repo root:

```text
python3 crates/sparq-kb/ingest/ingest_pkg.py \
  --beads .beads/issues.jsonl --skills-dir skills \
  --findings-yamlld crates/sparq-kb/ingest/agents-findings.yaml.ld \
  --out crates/sparq-kb/ingest/pkg-instances.ttl
```

**SHACL conformance is the gate**: 0 violations. Stale closed→open `bd` edges are
**guardrail-excluded** (to `*.stale-edges.tsv`, not dropped). Tests: `--test ingest_shacl`,
`yamlld_write_path`, `tree_graph`; `scripts/tests/test_{ingest_pkg,yamlld_compile}.py`.

## 🔬 bd-bridge eval — can sparq REPLACE bd? (`sq-2m6zm.5`)

The honest answer (`tests/bd_bridge_eval.rs`, over the real backlog) is **BRIDGE, do not
replace** — the read-model meets **0/4** of the §4.5 gate. It does run three queries `bd`'s flat
CLI cannot: transitive blocker chains (`pkg:dependsOn+`), the §4.1 ready-frontier, and the
**knowledge↔task JOIN**.

| # | §4.5 replacement criterion | Met? | What `bd` does that the read-model does not |
|---|---|---|---|
| a | conflict-safe mutation ≥ Dolt 3-way merge | ❌ | read-model has no write-path / row merge; `bd`+Dolt give 3-way merge of issue rows (biggest reason to bridge) |
| b | frontier includes live git/gh/nproc state | ❌ | SPARQL is the dependency half only; `push-frontier.sh`'s in-flight / conflict-partition / CPU-cap are live state in no store |
| c | ready-query latency ≈ `bd ready` (offline) | ❌ | `bd ready` is offline, sub-second, no spin-up; sparq pays graph-load per process; nlq/frontier unexposed over CLI/HTTP |
| d | SessionStart / CLI ergonomics ≈ `bd` | ❌ | `bd` is a mature CLI + hooks + autoclose CI; sparq exposes raw SPARQL + VoID only |

**Verdict: BRIDGE.** Keep `bd` as source-of-record and mirror it into the KG — replacing the
write/merge/latency/CLI estate buys nothing (`part2_four_criterion_replacement_gate`).

## ✨ Features

- **Reuse-first ontology** — generalises the vendored `sig-impl:Assertion` into `pkg:Finding`; reuses
  PROV-O, SKOS, DCAT, **DQV** (a W3C **Note**), FaBiO/FRBR/DC, **CiTO**, schema.org and
  nanopublications. The net-new terms: [`ontology/pkg/PROVENANCE.md`](ontology/pkg/PROVENANCE.md).
- **SHACL guardrails** — `pkg.shapes.ttl` makes a source + a confidence value + an assurance basis +
  non-filler content **mandatory** on every `pkg:Finding`, and enforces a valid status / bounded
  priority / no-stale-edge on every `pkg:Task`.
- **Literature ingestion + tiered dump** (`literature`/`literature-live`, `sq-2489d.5`/`sq-tzars.*`) —
  `[connector]→[extract]→[ground]→[SHACL gate]→[sidecar]` on committed fixtures, ZERO network in CI;
  live adds CORE v3 connector + fail-closed licence routing; `run_tiered` splits per-tier ARTIFACTS.
- **Boundary-reject accounting** (`sq-tx8v9`) — what a live extractor's boundary drops is **counted,
  never silently dropped**: `RunMetrics::set_boundary_rejects` records the claimed DOI and a stable
  reason category, with no abstract-derived text.
- **Opt-in by construction** — the default build is data + constants; `validate` pulls in `sparq-core` + `sparq-shacl`. A sync test pins `vocab.rs` against `pkg.ttl`.
- **NL-tool envelope** (`query`, `sq-ve5dy`) — `pkg-query --json` returns the **executed SPARQL,
  resolved IRIs, grounding confidence and warnings**, so the caller can verify the answer.
- **Citation renderer** (`query`, `sq-2489d.11`) — `render_citations` renders `prov:wasDerivedFrom`
  sources as `[source]` and MEASURES the resolution rate and the fabricated count; `pkg-query --citations`.

## 📚 Learn more
- Design records: `research/dogfooding-sparq-knowledge-graph.md` (PR #1063), `research/provenance-driven-genai-kb.md` (§4/§5 literature, `sq-2489d.5`), `research/research-kb-program.md` (`sq-tzars`).
- `ontology/pkg/PROVENANCE.md` — per-term reuse + `skos:closeMatch` alignment; precedent: `crates/sparq-trust/`.
- Epic `sq-2m6zm`: ontology/shapes `.1`; ingestion `.2`; **query-the-PKG** helper + skill `.3`; bd-bridge `.5`; write-path `sq-mztg8.2`.
- `pkg-query --extra-graph <path>` loads extra Turtle alongside the PKG; its triples join `--close owl-rl` — the FO-KM benchmark seam (`sq-mztg8` Metric 1; `bench/fo-km/`).

## License

MIT — see the repository-root [`LICENSE`](../../LICENSE). © 2026 Jesse Wright.
