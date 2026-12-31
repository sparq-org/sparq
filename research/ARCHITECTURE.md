# sparq — architecture

What the code does today, where it does it, and why. The plan the project started from is kept as
[`architecture-blueprint.md`](architecture-blueprint.md), and
[§6](#6-where-the-code-left-the-blueprint) lists where the code went another way. Measured numbers
are not repeated here: they are on the [benchmarks dashboard](https://sparq.jeswr.org/dev/bench) and
in the records linked below.

If you change one of the parts described here, correct this page in the same change.

---

## 1. The parts

```text
 RDF text ──► parsers ──► dictionary + sorted indexes            sparq-core
                             │  pending changes, log, files
                             ▼
 SPARQL text ──► algebra ──► join order ──► join kernels ──► rows of IDs ──► terms, JSON, RDF
              spargebra        sparq-engine   sparq-substrate        sparq-engine
                             ▲
                             │  snapshots, one writer            sparq-serve
        sparq-cli · sparq-server · sparq-py · sparq-wasm · your Rust code
```

| Crate | Holds |
|---|---|
| [`sparq-core`](../crates/sparq-core) | Terms as IDs, the indexes, loading, changes, the files on disk. Knows nothing of SPARQL. |
| [`sparq-substrate`](../crates/sparq-substrate) | The inner loops that the query engine shares with the reasoners: joins over rows of IDs, numbers, the order of terms. |
| [`sparq-engine`](../crates/sparq-engine) | SPARQL queries and updates over a `Graph`. |
| [`sparq-serve`](../crates/sparq-serve) | Many readers and one writer on the same data, without an HTTP library. |

Three rules hold the parts together:

- **Joins compare integers.** Every term is a number from the first parse on. Strings are read again
  only for functions that need them and for the final answer.
- **The base is immutable.** Loading writes sorted indexes once. Changes go to a small layer on top,
  so a snapshot shares the base instead of copying it.
- **Extra abilities stay out.** Reasoning, SHACL, full-text search, GeoSPARQL and the rest are
  crates of their own that use the core. The core never depends on them
  ([§5](#5-around-the-engine)).

---

## 2. Storage: `sparq-core`

### 2.1 Terms and the dictionary

[`dict.rs`](../crates/sparq-core/src/dict.rs) gives each distinct term an ID of 32 bits.

- **Small whole numbers need no entry.** A canonical, non-negative `xsd:integer` below 2³⁰ is
  written into the ID itself (`INLINE_BASE`). The rest of the range is split between dictionary
  terms and the terms a query computes, so an ID tells which kind it is.
- **IDs carry no other order.** The ID of a term depends on how the data was loaded, not on its
  place in the alphabet. Only the inline integers sort by value.
- **Shared beginnings are stored once.** An IRI is a namespace, kept in a table, and a short rest.
  Datatypes are kept in a table too. A lookup hashes the term and compares it with the packed
  record, so the hash table holds IDs only.
- **Other numbers and dates have a cache beside the dictionary.** `Graph` keeps a parsed number and
  a parsed time per ID, so a comparison doesn't read the string again. Where a rounded value could
  give a wrong answer, the engine compares the exact lexical values.

*Why 32 bits:* IDs of 64 bits with more kinds of inline values were built and measured, and
rejected: [`u64-valueids-verdict.md`](u64-valueids-verdict.md). *Why no string compression:*
[`dict-compression-measured.md`](dict-compression-measured.md).

### 2.2 Indexes

[`store.rs`](../crates/sparq-core/src/store.rs) keeps every triple in several orders, each a sorted
array of three IDs.

- A native build has **all six orders** (SPO, SOP, PSO, POS, OSP, OPS). So each triple pattern is
  one contiguous range, and the range comes out sorted by whichever variable a merge join wants
  next.
- The browser build, and native builds with the `compact-index` feature, have **three** (SPO, POS,
  OSP). They still answer every pattern from one range. Some merge joins become hash joins.
- A range is found by binary search. Its two ends give its length, which is what the planner uses.
- [`compress.rs`](../crates/sparq-core/src/compress.rs) is the second storage form: blocks of rows,
  each row written as the difference to the one before, with a directory of the first row of each
  block. A scan decodes only the blocks it touches. On-disk stores and the browser can use it, the
  default in memory is the plain array:
  [`compressed-perms-verdict.md`](compressed-perms-verdict.md).
- For each predicate the store counts its triples, distinct subjects and distinct objects
  (`PredStat`).

Each named graph is a `Graph` with a dictionary and indexes of its own, held by the default graph.

### 2.3 Loading

| Input | How it is read |
|---|---|
| N-Triples, N-Quads | An own parser on bytes ([`nt.rs`](../crates/sparq-core/src/nt.rs)), in parallel over chunks of lines |
| Turtle, TriG | `oxttl`, in parallel over chunks that end at a statement. When the splitter isn't sure, or a chunk fails, the whole document is read in one piece. Turtle in simple lines has a faster path ([`turtle_lines.rs`](../crates/sparq-core/src/turtle_lines.rs)). |
| JSON-LD, RDF/XML | As a whole document, behind the features `jsonld` and `rdfxml` |

Each thread fills a dictionary of its own. They are merged afterwards and the IDs are rewritten.

For data that doesn't fit in memory, `Graph::build_external` sorts the triples in runs on disk and
writes the store directly ([`extsort.rs`](../crates/sparq-core/src/extsort.rs)). With the feature
`dict-spill`, which the CLI turns on, the dictionary has a memory limit too
([`external-dictionary.md`](external-dictionary.md)).

### 2.4 Changes and snapshots

`Graph::apply_delta` adds and removes triples without touching the base. The changes sit in an
overlay, which every scan merges in. `Graph::compact` folds them into a new base.

`Graph::fork` and `Graph::snapshot` share the base and copy only what is pending. The first one also
freezes the dictionary once. An old snapshot stays valid until its last reader drops it.

### 2.5 On disk

With the feature `mmap`, `Graph::save` writes a directory and `Graph::open` maps its files instead
of reading them. The dictionary and compressed indexes are checked when they are opened. A store is
still trusted input (boundary B5 in the [threat model](threat-model.md)).

- **One log entry per update.** A whole SPARQL update, also over several graphs, is first written to
  one journal as one record and synced. Only then do the graphs change. After a crash, opening the
  store repeats the complete records and drops an incomplete one.
- **One writable holder.** A lock on the directory keeps a second writer out
  ([`dir_lock.rs`](../crates/sparq-core/src/dir_lock.rs)).
- **Named graphs open when they are first used**, so a store with many of them opens quickly.
- The feature `log-shipping` copies the log to read-only replicas
  ([`shipping.rs`](../crates/sparq-core/src/shipping.rs)).

---

## 3. Queries: `sparq-engine`

### 3.1 From text to a plan

`spargebra` parses SPARQL into the W3C algebra, and the engine walks this algebra directly. With the
feature `algebra-rewrite` (on in the CLI, the server and the Python package) a first pass moves a
constant IRI from a FILTER into the triple patterns and turns `OPTIONAL … !BOUND` into an anti-join
([`rewrite.rs`](../crates/sparq-engine/src/rewrite.rs)).

A basic graph pattern then takes one of two ways
([`bgp.rs`](../crates/sparq-engine/src/exec/bgp.rs)):

- **Its patterns form a cycle** (a triangle, for example): Leapfrog Triejoin, one variable at a
  time. [§4](#4-why-cycles-get-their-own-join) says why.
- **They don't:** joins of two inputs at a time, in an order that the planner picks.

### 3.2 Join order

- **Greedy** ([`planning.rs`](../crates/sparq-engine/src/exec/planning.rs)): start with the smallest
  pattern, then add the connected pattern with the smallest estimated result. The estimates come
  from the length of the ranges and from `PredStat`. This is the default of the library and of the
  browser build.
- **Dynamic programming** ([`dp.rs`](../crates/sparq-engine/src/dp.rs), feature `dp-planner`):
  compares all connected orders, also bushy ones, and takes the cheapest (DPccp). Large or
  disconnected patterns go back to the greedy way. It is on in the CLI, the server and the Python
  package.

The order never changes the answer, only the time. Tests compare the plans with each other.

### 3.3 Joins

| Join | Used when |
|---|---|
| Index lookups (`bind_join`) | One side is much smaller than the other pattern: look each of its values up in the index |
| Merge join | Both sides are already sorted by the shared variable |
| Hash join | Otherwise. Large builds are partitioned over the threads. |
| Leapfrog Triejoin | The pattern has a cycle |

The loops are in [`sparq-substrate`](../crates/sparq-substrate/src/join.rs). They are generic
functions without trait objects, so the engine and the reasoners each compile their own copy
([`shared-eval-substrate.md`](shared-eval-substrate.md)). A check in CI keeps trait objects out.

### 3.4 The other operators

- **FILTER and BIND** look up their columns once and then run per row. A numeric comparison on a
  scanned column runs inside the scan.
- **EXISTS, NOT EXISTS and MINUS** are answered for all rows at once where the scoping rules allow
  it ([`exists_join.rs`](../crates/sparq-engine/src/exec/exists_join.rs),
  [`antijoin.rs`](../crates/sparq-engine/src/exec/antijoin.rs)). The rest is evaluated once per row.
- **Property paths** search breadth-first over index ranges. A bound end is used as the start, so
  only the nodes it can reach are visited.
- **GROUP BY** groups on IDs and adds up without building terms where the aggregate allows it
  ([`id_groups.rs`](../crates/sparq-engine/src/exec/id_groups.rs)).
- **ORDER BY with a small LIMIT** keeps only the best rows instead of sorting all.
- **Values that a query computes** get IDs in a vocabulary that lives as long as the query.

### 3.5 How it runs

- **Row by row, on IDs.** Each operator finishes its table of rows before the next starts. The last
  join of a SELECT is the exception: JSON results can leave while it still runs
  ([`stream_pipeline.rs`](../crates/sparq-engine/src/stream_pipeline.rs)).
- **In parallel on the shared `rayon` pool**, for inputs above a size (`PAR_THRESHOLD`). There is no
  pinning of threads and nothing specific to machines with several processors
  ([`parallelism-scaling.md`](parallelism-scaling.md)).
- **Within limits.** `QueryBudget` holds a deadline, a cancel flag, and caps on rows and bytes.
  Operators check it as they work. Tables are never written to disk: a query that goes over a cap
  stops with an error. If a fast plan went over it, the ordinary plan gets one try.
- **By column, as an option.** The feature `vectorized` filters and aggregates blocks of columns. No
  released program turns it on ([`vector-at-a-time-m4.md`](vector-at-a-time-m4.md)).

### 3.6 Updates

[`update.rs`](../crates/sparq-engine/src/update.rs) evaluates the WHERE part like a query and passes
the changed triples to `sparq-core`. `update_in_place` keeps the cost at the size of the change.
`update` builds a new graph.

---

## 4. Why cycles get their own join

Two facts decide between the two ways in §3.1. The proofs and sources are in [§4 of the
blueprint](architecture-blueprint.md#4-optimality-theory).

- **For a cycle, any order of two-way joins can be bad.** A triangle over three relations with *N*
  rows each has at most *N*<sup>3/2</sup> answers (the bound of Atserias, Grohe and Marx). A two-way
  join of two sides can produce *N*² rows first. Leapfrog Triejoin takes one variable at a time,
  intersects the sorted ranges of all patterns that use it, and stays within the bound up to a
  logarithmic factor.
- **Without a cycle, two-way joins are the better tool.** They have less work per row, and a good
  order keeps the tables in between small. This order rests on estimates, so nothing guarantees it.

The six sorted orders are what makes both cheap: every order of variables finds its ranges ready.

---

## 5. Around the engine

### 5.1 Serving

[`sparq-serve`](../crates/sparq-serve) holds a ring of generations. A reader takes the newest
snapshot without a lock. One writer thread collects the updates that arrive together, applies them
to a fork and publishes it as the next generation. Readers never wait for the writer.
[`concurrent-serving.md`](concurrent-serving.md) has the reasons. `sparq-server` adds HTTP, limits
and, with `--persist`, the log on disk.

### 5.2 Extensions

A crate that adds an ability to SPARQL uses one of these openings. The engine knows none of the
crates by name.

| Opening in `sparq-engine` | For | Example |
|---|---|---|
| `FunctionRegistry` | Functions with an IRI | `geof:` functions of `sparq-geo` |
| `SpatialProvider` | An index that narrows a FILTER | the spatial index of `sparq-geo` |
| `LocalServiceRegistry` | `SERVICE` answered in the process | validation reports of `sparq-shacl` |
| `DatasetView` | Named graphs that a query may see | access control in `sparq-solid` |
| `PreparedQuery::with_query` | A rewritten algebra | full-text search of `sparq-text` |

Most reasoners work on the `Graph` below the engine and add the derived triples before a query runs.
The one for OWL 2 QL rewrites the query instead. The [crate map in `AGENTS.md`](../AGENTS.md) and
the [skills](../skills/SKILL.md) cover the other crates.

### 5.3 In the browser

`sparq-wasm` compiles the same core and engine without threads, files or default features. It has
three orders instead of six and the greedy planner. `Store.loadCompressed` keeps the indexes in
compressed blocks when memory is short. A check in CI limits the size of the bundle, which is the
reason why many features are off unless you ask for them.

---

## 6. Where the code left the blueprint

| Blueprint | Today | Reason, or where to look |
|---|---|---|
| IDs of 64 bits with numbers, dates and points inside | 32 bits with small integers inside, caches for the rest | Measured: [`u64-valueids-verdict.md`](u64-valueids-verdict.md) |
| IDs in alphabetical order | IDs without an order of their own | A new term gets an ID without renumbering, so an update stays small |
| Front-coded or FSST strings | Shared namespaces, packed records | Measured: [`dict-compression-measured.md`](dict-compression-measured.md) |
| Blocks of columns, compressed with ZSTD | Plain rows, or blocks of row differences | [`compressed-perms-verdict.md`](compressed-perms-verdict.md) |
| A plan language of its own (physical IR) | The engine walks the algebra | [`dispatch.rs`](../crates/sparq-engine/src/exec/dispatch.rs) |
| Dynamic programming with interesting orders (DPhyp) | DPccp without them, or greedy | [`dp.rs`](../crates/sparq-engine/src/dp.rs) |
| Characteristic sets as the main estimate for stars | Counts per predicate. Characteristic sets are an option (`cs-planner`). | [`cs.rs`](../crates/sparq-engine/src/cs.rs) |
| A cost bound decides when to use Leapfrog Triejoin | A cycle in the pattern decides | [`bgp.rs`](../crates/sparq-engine/src/exec/bgp.rs) |
| Batches of columns between lazy operators | Tables of rows, with a streamed last join | [`vector-at-a-time-m4.md`](vector-at-a-time-m4.md) |
| Large tables move to disk | Caps that stop the query | [`budget.rs`](../crates/sparq-engine/src/exec/budget.rs) |
| Own pool of pinned threads | The shared `rayon` pool | [`parallelism-scaling.md`](parallelism-scaling.md) |
| Changes and reasoning as a later, separate store | Changes in the same store, reasoning in crates of its own | §2.4, §5.2 |

Some ideas were tried and left out, and others wait as options that no released program uses. Their
records say what was measured: [GPU execution](gpu-verdict.md), [Elias-Fano
columns](../crates/sparq-core/src/eliasfano.rs), [changing the plan while a query
runs](adaptive-replan-local-evaluator.md).
