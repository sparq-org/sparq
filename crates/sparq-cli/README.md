# sparq-cli

<p>
  <a href="https://crates.io/crates/sparq-cli"><img src="https://img.shields.io/crates/v/sparq-cli.svg" alt="crates.io"></a>
  <a href="https://docs.rs/sparq-cli"><img src="https://docs.rs/sparq-cli/badge.svg" alt="docs.rs"></a>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
</p>

The [sparq](../../README.md) CLI loads RDF files, builds and queries memory-mapped
indexes, benchmarks queries and runs reasoners. It reads `.gz`, `.bz2` and `.zst`
files transparently. SELECT and ASK support table, TSV, CSV, XML and JSON output.

## 🚀 Quickstart

```sh
# Query a file (Turtle / N-Triples / N-Quads / TriG / JSON-LD / RDF/XML, optionally .gz / .bz2 / .zst)
cargo run --release -p sparq-cli -- query data.ttl turtle \
  'SELECT ?s ?o WHERE { ?s <http://schema.org/name> ?o } LIMIT 10'

# Build on-disk indexes once, then query them memory-mapped (out-of-core, ~0 heap)
cargo run --release -p sparq-cli -- build data.nt ntriples ./idx
cargo run --release -p sparq-cli -- query-mmap ./idx 'SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }'

# Materialize RDFS/OWL-RL/N3 inference before querying
cargo run --release -p sparq-cli -- query data.ttl turtle 'SELECT * WHERE { ?s ?p ?o }' --reason rdfs

# Answer an OWL 2 QL query from a workspace checkout, with schema and data together
cargo run --release -p sparq-cli --features ql -- query data.ttl turtle --reason ql \
  'PREFIX : <urn:ex:> SELECT ?x ?y { ?x :p ?z . ?y :p ?z }' --format tsv
```

## ✨ Features

- **`query`** — load a file and run one query; SELECT/ASK output as table / tsv / csv / xml /
  json (`--format`), CONSTRUCT/DESCRIBE as N-Triples.
- **`--shapes <shapes-file>`** on `query` / `query-mmap` *(opt-in `shacl`)* — read SHACL validation results
  of the loaded graph as rows of `SERVICE <urn:sparq:shacl:validate> { … }`, and join them with the data.
- **`ask <data-file> <format> <question>`** or **`ask <index-dir> <question>`** *(opt-in `ask`)* — answer a question in
  plain language. A model behind your own chat-completions endpoint (`SPARQ_NLQ_ENDPOINT_URL`, `_MODEL` and, if
  needed, `_KEY`) writes a SPARQL query, and the answer comes with that query, so that you can check it. The endpoint
  gets the question, a summary of the schema and some values of the data. The quality depends on your model.
  `--no-run`, `--transcript`, `--record` and `--replay`: see the skill. Only in a build from git.
- **`build` / `query-mmap`** — build on-disk indexes once and query them memory-mapped.
- **`memstat <file> <format> [compressed]`** reports encoding, permutation count, heap and Linux
  post-load and peak RSS. Load time includes the default mimalloc collection. Opt in to
  [SPO, POS and OSP](../../research/compact-index-native.md) with `--features compact-index`
  to save memory at a potential join cost. The native default keeps all six indexes.
- **`bench` / `bench-mmap`** time each `*.rq` in a directory over repeated runs. Output is TSV
  with optional `--json <path>` (`name`, `rows`, `min_micros`). Keep timings out of commits.
- **`dump <file> <in-fmt> <out-fmt>`** — re-serialize to stdout: `turtle[-pretty]` / `trig[-pretty]` /
  `nquads` / `ntriples` / `jsonld[-expanded|-flattened|-compacted]` / `jsonld-pretty…`; `jsonld-compact[-pretty]`
  runs full W3C JSON-LD 1.1 Compaction against `--context <ctx.jsonld>` and `jsonld-framed[-pretty]` Framing
  with `--frame <frame.jsonld>` (`--jsonld-base`, `--rdf-direction`, opt-in `--allow-remote-contexts`). The matrix is the `serialize-rdf`
  feature (default-on via `jsonld`). <!-- sq-0kq6k --> Opt-in **`streaming-serialization`** streams
  `turtle`/`trig` straight to stdout (byte-identical, no whole-document `String`); a broken pipe
  (`dump … | head`) exits quietly instead of panicking.
- **`to-hdt <file> <in-fmt> <out.hdt[.gz|.zst|.bz2]>`** *(opt-in `hdt-write` feature, which
  implies `hdt`; sq-8ju74)* — export a loaded document (any ingestible format, HDT
  itself included) as a standard-layout **HDT v1.0 archive** via `sparq-hdt`'s direct in-memory
  encoder; the output container is chosen by the output extension. HDT holds a single default
  graph: named graphs are dropped **loudly** (a stderr warning with the dropped counts).
- **JSON-LD I/O (`jsonld`) and RDF/XML input (`rdfxml`) are default-on.** A JSON-LD input keeps its named
  graphs. `--no-default-features --features mmap,mimalloc,dict-spill` drops both (such an input then exits 2).
- **`--reason <rdfs|owl-rl|n3>`** — opt-in forward-chaining materialization before query.
- **`--reason datalog:<rules.dlog>`** *(opt-in `datalog`; sq-p4zci)* — run a **stratified Datalog** program
  over the parsed triples, then query the closure: negation as failure + `AGGREGATE`/`FILTER`, which monotone RDFS/OWL-RL
  cannot express. Loud exit-1 outside the fragment or on a `NOT`/`AGGREGATE` cycle; exit 2, no fall-back, when off.
- **`classify <file> <format> [out.nt]` / `--reason el`** (opt-in `el`) materialises the
  OWL 2 EL class and role hierarchies. The CLI enables `rbox` for E1+E2 coverage and omits
  `cdomain`. Concrete-domain axioms count as `skipped_axioms` and may leave the hierarchy
  incomplete. `classify` prints a tab-separated report. Skipped axioms, non-regular role
  hierarchies and unsatisfiable classes are reported on stderr. Without `el`, exit 2.
- **`query … --reason ql`** requires `--features ql` in a workspace build (off by default,
  stripped from crates.io). The [OWL 2 QL rewriter](../sparq-reason-ql/README.md) checks
  the loaded default graph for consistency, prunes against its indexes and runs conjunctive
  SELECT or ASK queries including UNION. SELECT returns distinct answers. The graph stays
  unchanged and `--format` and `--count` still work. A violation names the axiom and exits 1.
  Unknown consistency gives one stderr note and answers from captured axioms. Each
  `owl:Thing` subject needs another class or role atom in its branch. Unsupported queries,
  rewritings exceeding 100,000 distinct CQs, a missing feature and `reason … ql` exit 2.
  Each consistency query gets a separate limit. Exceeding it leaves that axiom unchecked.
- **`federate --source <url> … <query | ->`** (opt-in `federate`, workspace builds) answers one query over
  several SPARQL endpoints as if their data were one dataset. `--explain` lists the requests instead.
- **`tabular <csv[.gz|.zst|.bz2]> …`** *(opt-in `tabular` feature; sq-lsp7k.8)* —
  **materializing tabular→RDF import**: stream CSV rows through a direct mapping (subject IRI
  template `{col}`/`{_row}` via `--template`, per-column predicates, `xsd` datatype inference,
  per-row `rdf:type`) or an **R2RML mapping** (`--mapping <r2rml.ttl>`, CSV logical tables bound
  by `rr:tableName` = file stem) into a loaded graph (`--query` runs SPARQL in the same shot) or
  an N-Triples stream (`--out out.nt[.gz|.zst|.bz2]`). Streaming end-to-end (no whole-file buffering).
  (sq-u1z86) adds cross-CSV **joins** (`rr:parentTriplesMap` + `rr:joinCondition`, run as
  a keyed hash join over a one-pass parent index), **named-graph** output (`rr:graphMap`/`rr:graph`
  → N-Quads + a dataset load, so `GRAPH ?g { … }` works) and `--row-provenance`
  (`prov:wasDerivedFrom` the source row). SQL-connection R2RML stays out of scope (`rr:sqlQuery`,
  `rr:sqlVersion`, `rr:inverseExpression` fail loudly — sparq materializes, it does not virtualize).
- **`terse <query | ->`** *(opt-in `terse` feature; sq-vczh2)* — transpile a terse query
  (the `K:<name>` keyword layer over canonical SPARQL) into the **canonical SPARQL** it expands to,
  printing the verifiable JSON `{ canonical_sparql, keywords, resolutions, warnings, legendVersion }`
  (the same contract the server's `POST /terse/transpile` returns). It never executes the query —
  pipe `canonical_sparql` into `query`. Loud-fails (exit 2) on an unknown keyword or a `V(...)`
  construct rather than guessing; `--features terse-vectors` resolves `V(...)` from given data. Lean build — depends only on `spargebra`. `--features terse`. (`terse`, `terse-vectors` and `el` reach unpublished crates, so the crates.io package omits them; build from git.)
- **Engine features the default CLI build lights** — the CLI's `sparq-engine` dependency enables
  `dp-planner` (DPccp cost-optimal join ordering, sq-7d3dj.30.5) and `algebra-rewrite` (the
  result-equivalent pre-execution rewrite of #1735 — `FILTER(?v = <iri>)` constant folding +
  `!bound` anti-join; sq-7d3dj.30.13), so the shipped binary and every canonical
  benchmark run the same plans. The engine **library** defaults stay lean (both OFF there).
- **Transparent decompression** — gzip, bzip2 and zstd inputs detected by content, not name.
  The gzip path defaults to the pure-Rust `miniz_oxide` backend; the opt-in, native-only `zlib-ng`
  cargo feature (`cargo build -p sparq-cli --features zlib-ng`, or `--features hdt,zlib-ng` to extend it to
  `.hdt.gz`) swaps in the faster zlib-ng C backend for gzip inflate. Off by default; never in the wasm build.

## 📚 Learn more

- **How-to** — [`skills/cli/SKILL.md`](../../skills/cli/SKILL.md) (full subcommand reference)
  and [`skills/inference/SKILL.md`](../../skills/inference/SKILL.md) (reasoning).
- **API reference** — `cargo run -p sparq-cli` prints usage. See [rustdoc](https://docs.rs/sparq-cli).
- **Design** — [`research/ARCHITECTURE.md`](../../research/ARCHITECTURE.md).
- **Performance** — see the [benchmarks dashboard](https://sparq.jeswr.org/dev/bench).
- **Contribute** — [`AGENTS.md`](../../AGENTS.md) and [`CONTRIBUTING.md`](../../CONTRIBUTING.md).

## License

[MIT](../../LICENSE).
