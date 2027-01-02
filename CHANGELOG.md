# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- **`LOAD` keeps named graphs**, as SPARQL 1.2 Update says: without `INTO GRAPH`, the graphs of a
  TriG, N-Quads or JSON-LD document go to the graphs of the same names. With `INTO GRAPH`, a
  document that has named graphs is now an error. Before, the triples of all its graphs went to one
  graph (#8158).
- **sparq-engine:** a streamed SELECT with `ORDER BY` skips the sort if the last join already
  gives the solutions in that order. The first solutions leave earlier, and `LIMIT` ends the
  join early (#2811).
- **sparq-serve, sparq-server:** a full backup (feature `backup`) is written in pieces. It no longer
  holds every triple and the whole text in memory first. A store with a triple that could not be
  restored, such as one with a literal as predicate, gives an error instead of a panic.

- **sparq-serve, sparq-server:** a commit with the change log on (feature `change-stream`), and an
  incremental backup, no longer write both states of the dataset out as text to find what changed.
  They compare the pending changes, or the triples as numbers after a compaction. In Rust,
  `Graph::changes_since` of `sparq-core` gives the changes.

- **sparq-core:** dropping a named graph during journal replay avoids checking every other
  graph for writes. Later positions still shift, and the name index periodically renumbers
  its entries. (#7274)

### Fixed

- **sparq-reason (N3):** the parser reads a literal with a base direction, `"x"@ar--rtl`, as the
  Turtle loader does. Before, one such literal made the whole document an error. `log:langlit` makes
  one from the language `"ar--rtl"`. (#2874)
- **sparq-reason (N3):** the parser no longer gives a node without a label (`[ ]`, a step of a
  path, an IRI under `@forSome`) a label that the document uses itself, which made two nodes one.
  `@forSome` declares another node in each formula, and for each IRI with the same local name. A
  comment ends at a lone carriage return. The parser rejects an unclosed `[`, a line break
  in a short string, a sign in `\u+123`, `?` without a name and `_a:b`. In an implication
  premise, only the boolean `true` can stand for an empty formula. (#2874)

- **sparq-reason:** the RIF/XML importer reads the superclass of a `<Subclass>` formula from
  `<super>`, as the recommendation has it. Before, it refused such a document and wanted
  `<sup>`. The strict Turtle reader no longer takes N3's `@true` and `@false`.

- **sparq-shacl:** an annotation on one constraint, such as
  `sh:minCount 1 {| sh:severity sh:Info |}`, now works for every kind of constraint. Before,
  counts, lengths, ranges, patterns, lists, comparisons, `sh:closed`, queries and custom
  components ignored its severity, its messages and `sh:deactivated true`.

## [0.2.2] - 2027-01-01

### Added

- **HTTP and HTTPS `LOAD`** in updates is available with the opt-in `load-http` feature of
  `sparq-engine` and `sparq-server`. The server (`--load-allow`) and Rust's strict policy
  (`LoadHttp::new(true, hosts)`) allow only listed hosts. In Rust, `LoadHttp::new(false, hosts)`
  also allows other hosts with public addresses. Both modes use the address checks of
  `SERVICE` and limit download size and time (#8083).

- **sparq-server, sparq-cli:** the feature `terse-vectors` resolves `V("phrase")` in a terse
  query to the entity with that label. If no label matches, it takes the entity nearest to a
  vector that the client sends, from the store in `--terse-vectors` (#3231).

- **sparq-engine, sparq-cli, sparq-server, sparq-py:** dates, times and durations as the SPARQL
  community group proposes them in SEP-0002. `+`, `-`, `*` and `/` work with them, by the rules
  of XPath: `?end - ?start` is an `xsd:dayTimeDuration`. `YEAR`, `MONTH`, `DAY`, `TIMEZONE` and
  `TZ` take an `xsd:date`, and `HOURS`, `MINUTES`, `SECONDS`, `TIMEZONE` and `TZ` an `xsd:time`.
  New are `ADJUST`, which changes the time zone, and casts to `xsd:time`, `xsd:duration`,
  `xsd:dayTimeDuration` and `xsd:yearMonthDuration`. In the library this is the opt-in feature
  `sep-0002`. Before, all of this was an error.

- **sparq-cli:** `ask` (opt-in feature `ask`) answers a question in plain language over a data
  file or an index directory. A model behind the endpoint in `SPARQ_NLQ_ENDPOINT_URL` writes
  the SPARQL query, and the answer is printed with it (#2488).
- **sparq-nlq:** `Nlq::translate` returns the checked query without running it. The error for
  an endpoint whose reply is not JSON has the HTTP status.

- **sparq-lws-crypt:** `StreamSealer` and `StreamOpener` seal and open bytes of any length in
  constant memory, for objects that are too large for one envelope (format `s1`).

- **sparq-server:** `partial=true` on a SELECT with JSON results returns the rows found before a time,
  row or byte limit in a complete document. Its last member, `partial`, gives the reason and a token
  for the next part. The parts joined are the complete answer (#2709). In `sparq-engine`,
  `query_json_part_prepared_with_budget` evaluates one part.

### Changed

- **sparq-reason, sparq-reason-wasm:** N3 rules in WebAssembly use the fast paths for transitive
  properties and joins with IRIs of up to 72 bytes, as on other machines. Before, IRIs
  longer than 36 bytes switched them off there.

- **sparq-introspect:** `facets`, and with it `POST /facets` and the MCP tool, counts a whole
  graph from the POS index, and builds the text only of values that can be among the most
  frequent. The benchmark now compares it with the same counts in SPARQL (#2708).

- **sparq-core:** `Graph::compact` and `Graph::vacuum` open the named graphs of a store on
  several threads. A store opens each graph on first use, so a whole compaction has to open
  all that were not used yet.

### Fixed

- **sparq-engine:** `EXISTS` with a `MINUS` gives the answer of SPARQL 1.1 when the group also has
  `VALUES`, `BIND`, a path, `GRAPH`, `SERVICE`, a triple term or another `EXISTS`. Before, the
  terms of the tested solution were compared only after the `MINUS`, so it removed too much.

- **sparq-engine:** `=` and `<` compare `xsd:hexBinary` and `xsd:base64Binary` values by their bytes. They compared the
  text, so `"FF"^^xsd:hexBinary` was not equal to `"ff"^^xsd:hexBinary`.

- **sparq-server:** requests that the SPARQL Protocol and the Graph Store HTTP Protocol describe
  and the server got wrong. The W3C's protocol tests now run against it. (#2874)
  - Relative IRIs resolve against the URL of the endpoint in queries and updates, and against the
    name of the graph in a Graph Store body. The default graph has no name, so there JSON-LD with
    a relative IRI is a `400`; before, its triples were dropped.
  - A request with more than one `query` or `update` is a `400`; before, one of them ran.
  - Dataset parameters in the URL of a form request are no longer dropped, and a `QUERY` form may
    name graphs in its body.
  - A query or update may arrive compressed with gzip.
  - `POST /sparql/graph` accepts `multipart/form-data`, and names a new graph in `Location`.
  - `graph=` that is empty, relative or given twice is a `400`, not a `500`.
  - `text/*` and `application/*` in `Accept` are understood.
  - XML results keep carriage returns, and a `405` says what is wrong.
  - Over HTTP/2 and HTTP/3, the name of a graph under `/graphs/` keeps the host of the request.

- HDT files (`sparq-hdt`): `header()` failed for the whole header as soon as one text in it
  contained a quotation mark, a backslash or a line break; it now reads them. `save` wrote
  the classes of the dataset and the formats of its parts as text, so that a search for
  `void:Dataset` in the header found nothing; they are IRIs now, as hdt-cpp writes them.
  `save` also emptied an existing file before it refused a graph that HDT can't hold; the
  file now stays as it was.

- **sparq-mcp:** `tools/list` says which tools only read (`readOnlyHint`). Without this hint,
  clients take every tool for one that may delete data, and ask before each call. (#2874)

- **sparq-prov:** with a clock, `prov_from_proof` puts `prov:generatedAtTime` on each fact that a
  rule generated. Before, it stood on the rule's activity, which made that activity a
  `prov:Entity` as well, and PROV allows nothing to be both.
- **Datalog rules** (`sparq-reason`, feature `datalog`): a string or an IRI in a rule now
  decodes its escapes as Turtle does, so `"a\nb"` or `"say \"hi\""` matches the data. A lone
  `-` or `+`, a relative IRI, and an `AGGREGATE` output that is also an `ON` variable are now
  errors. Before, such a rule loaded and matched nothing, or joined on the computed value.

- **sparq-terse:** a `V("phrase")` that is the label of two entities, or a part of two labels,
  is an error that names both. It used to take one of them.

- **sparq-server:** an event stream (`GET /subscriptions/sse`) reports an update that commits
  while the stream opens. It stayed unknown to the client until the next update.
- **sparq-server:** the server does not start with a `--service-allow` or `--cors-allow-origin` entry
  whose port is not a number, such as `[::1]:80x`. It ignored such a port, or the whole entry.

- **sparq-wasm, @sparq-org/sparq:** when a document uses a prefix that it does not declare,
  the error of `Store.parseShaclCompact` gives the line and column of that name, not of
  what follows it.

- **sparq-engine:** `xsd:string` writes a double or float of a million or more, or below
  0.000001, as XPath defines it (`1.0E7`, before `10000000`), and `xsd:dateTime` of an
  `xsd:date` gives its midnight instead of an error.

- **sparq-crdt:** on Unix, opening a journal by bare file name now syncs the current
  directory. When comparing replicas, `missing_intervals` now scans only the dots of
  each replica in turn instead of scanning every dot for every replica.

- **sparq-fedplan:** two `StreamJoin`s that run at the same time no longer use the same
  temporary files, so none reads or deletes rows of the other. Values with line breaks or
  control characters come back from such a file as they were, and never make two different
  join keys equal.

- **sparq-lws-core:** with encryption at rest or `SOLID_SERVER_RECONCILE_INTERVAL_SECS` set, a write
  that puts a document into its folder over an older one deletes the bytes of the older one. They
  stayed on disk until the search for orphans found them.

- **sparq-lws-core (LWS):** after a change that could not be put back at once, a container listing no longer stays without
  `Last-Modified` until the next change to the container.

- Live query results of `sparq-server` keep the base direction of a value (`its:dir`), and a
  change of the direction alone is reported. A live query that fails gives the status and the
  message of `/sparql`, also for a memory limit and for a refused `SERVICE`. Live queries no
  longer miss updates after a restore while other clients were writing. (#2874)

### Merged changes

- fix(engine): apply the rule for MINUS in every EXISTS group (#8330)
- perf(reason): use the N3 fast paths for everyday IRIs in WebAssembly too (#8418)
- fix(client): bring the tracked wasm declarations up to date (#8485)
- fix(reason): run OWL 2 RL in WebAssembly (#8382)
- feat(zk): prove conclusions, single visits and unlinkable claims from hidden facts (#8142)
- fix(engine): compare hexBinary and base64Binary by their bytes (#8204)
- perf(wasm): leave the literal search of regex out of browser packages (#8049)
- fix(gui): say when a proof would need limits on the facts (#8476)
- fix(lws): delete the bytes of a replaced member behind the shared index (#8357)
- perf(core): open a store's graphs on several threads before a whole compaction (#8232)
- fix(server): report an update that commits while an event stream opens (#8201)
- perf(engine): compute with small integers a block of rows at a time (#8127)
- feat(engine): LOAD over HTTP from allowed hosts, off by default (#8154)
- fix(lws): send an empty file when its last bytes are asked for (#8415)
- perf(core): keep closed named graphs small in memory (#8125)
- fix(lws): keep the date of a folder when two tasks see the same owed touch (#8219)
- fix(engine): cast doubles to strings as XPath defines it (#8135)
- perf(core): keep only the numbers and dates in the value caches (#8105)
- fix(engine): compare durations and times of day by value (#8096)
- feat(cli): answer a question in plain language with ask (#8087)
- fix(gui): importing by address resolves short IRIs and asks for RDF (#8354)
- fix(lws): read Link, Slug and Content\-Type of a new resource as the client meant them (#8331)
- perf(engine): compile shared parts of the engine once (#8046)
- fix(shaclc): indent nested shapes, escape control characters in long strings (#8391)
- fix(reason): read constants in Datalog rules as Turtle does (#8324)
- fix(gui): read and write queries in the builder as SPARQL defines them (#8206)
- perf(engine): look up compatible rows with unbound cells (#8044)
- fix(server): live queries keep text direction, errors and updates (#8355)
- fix(wasm): repair faults in the packages for the browser (#8322)
- perf(lws): look up a resource's record without a query (#8124)
- perf(core): build small named graphs side by side (#8071)
- perf(engine): compare stored nodes without building their terms (#8042)
- fix(gui): repair faults that unusual data shows in the workbench (#8341)
- fix(server): pass the W3C protocol tests (#8136)
- perf(core): load large files in chunks and fix parallel Turtle and TriG cuts (#7833)
- fix(lws): wait for a stop signal before the first connection (#8056)
- fix(engine): answer LIMIT and ASK over a triple term with variables (#8028)
- fix(gui): keep the views of the app true to the data (#8213)
- fix(engine\-service): refuse broken XML answers of SERVICE (#8089)
- feat(lws\-core): decide the Solid surface by ACP \(opt\-in\) (#7760)
- perf(engine): use the sparse join plans on compressed stores (#8005)
- fix(gui): keep every imported file and judge credentials by their real dates (#8205)
- perf(reason): match the joins of an N3 premise in a better order (#8038)
- perf(core): stop decoding a compressed block after the range ends (#8013)
- perf(engine): start a join operand from the keys of a small one (#7979)
- feat(server,cli): resolve V\("phrase"\) in terse queries (#7977)
- perf(reason): skip an N3 rule while nothing it reads changes (#8037)
- feat(sparq\-text): one ranking for keyword search over many collections (#8220)
- feat(n3\-compat): a package with the API of N3\.js (#8153)
- fix(gui): show an edit in every form field with the same path (#8077)
- perf(reason): check the depth of a long N3 list once (#8034)
- perf(reason\-dl): classify an OWL 2 DL ontology on one growing model (#8026)
- perf(engine): choose between the spatial index and direct checks by cost (#7966)
- fix(acbench): generate the corpus that the parameters promise (#8284)
- fix(hdt): read headers with quotes, and keep a file when a graph is refused (#8132)
- fix(engine\-serialize): keep every default graph slice and valid prefixes (#8221)
- fix(shacl): find every shape that the shapes graph defines (#8170)
- feat(comunica\-compat): a package with the API of Comunica's QueryEngine (#8147)
- fix(reason\-el): apply domains, ranges and every property chain (#7981)
- feat(gui): prove answers about workspace facts in the ZK tool (#7975)
- feat(engine,server): partial answers with a token to continue (#7963)
- fix(lws\-wasm): restore a pod that is nearly full from its snapshot (#8356)
- fix(jsonld): bundle the published contexts instead of shortened ones (#8316)
- fix(client): let the web app connect to a server on the same machine (#8266)
- fix(acbench): compare query answers with something else than themselves (#8258)
- feat(zk): read derived credentials from JSON\-LD, and notice planted faults in the crate (#8237)
- fix(shacl): read a function call whose node has other statements (#8148)
- fix(serve): keep the change log readable after a failed write, and end a broken NATS connection (#8139)
- fix(substrate): compare large decimals exactly, and test the arithmetic behind it (#8115)
- feat(fedclient): sign in to private sources such as Solid pods (#8100)
- perf(wasm): sort lists outside the query engine through one shared sort (#8050)
- feat(reason): a second N3 parser, generated from a grammar (#7962)
- feat(server): complete the terms of one named graph (#7960)
- feat(lws): keep each snapshot's key list in the object store (#7955)
- fix(http3,lws\-blob\-fs): pass on trailers and accept only regular files (#8263)
- fix(py): raise the errors that Python code expects and refuse stale reads (#8228)
- fix(n3\-patch): refuse a formula as the patch resource (#8114)
- fix(codec): read a misnamed text file that starts like bzip2 (#8112)
- perf(spargebra): read function calls through one table (#8070)
- fix(jsonld): accept a protected term that is defined again with the same meaning (#8008)

### Package plan

- `@sparq-org/eyereasoner-compat` — ship v0.2.2
- `@sparq-org/solid-server` — ship v0.2.2
- `@sparq-org/sparq` — ship v0.2.2
- `ghcr.io/sparq-org/sparq-server` — ship v0.2.2
- `sparq-rdf` — ship v0.2.2

The CLI and desktop archives follow the tag. See the [release notes](https://github.com/sparq-org/sparq/releases/tag/v0.2.2) for verified registry versions.

## [0.2.1] - 2026-12-31

0.2.0 was tagged, but its release build stopped, because the native Solid server did not
compile on Windows. Only container images of it were published: it has no GitHub Release and
is not on npm or PyPI. 0.2.1 is the first complete release with the changes listed under
0.2.0, including its security fixes. Read that section too before you upgrade from 0.1.10.

### Changed

- **Native Solid server:** a running server now folds the logs of its index one graph at a
  time and serves requests in between, instead of rewriting the whole index while every
  request waits. This is on by default when the logs together reach 256 MiB. Set
  `SOLID_SERVER_SPARQ_WAL_COMPACT_BYTES` to another size, or to `0` to turn it off. It also
  works when the index directory is a mount point. In Rust, `Graph::compact_named_slot`
  (sparq-core) and `EmbeddedSparqClient::compact_graph` (sparq-lws-core) fold the log of one
  named graph and leave the other graphs alone. (#7189)

- **sparq-jsonld:** documents that name the same context by URL share the parsed and processed
  context, as long as the loader returns the same text. The loader is still asked for each
  document. Many small documents with a large context, such as the one of schema.org, load
  much faster. (#7991)

- **sparq-shacl:** `sh:datatype` checks dates, times and numbers against the exact XSD forms.
  Integers of more than 38 digits are valid now. A time without seconds (`12:30`), a year
  with a needless leading zero, and a date or time with spaces around it are invalid now.

- **Release cadence guard:** a maintainer-authorized exception for one release lets v0.2.1
  follow the exact v0.2.0 tag directly, because the v0.2.0 release build failed. All other
  versions keep the 24-hour minimum.

### Added

- **Which graphs a query reads.** `sparq_engine::with_read_trace` (feature `read-trace`)
  reports the graphs that queries read, across worker threads and under a `DatasetView`.
  `sparq-server --access-audit-graphs` (feature `access-audit`) writes them to the
  access-audit sink for each query on `/sparql` (#3376).

### Merged changes

- fix(lws): compile on Windows
- fix(shacl): check dates, times and numbers against their exact XSD forms
- perf(shacl): compare each value with the least limit first (#8031)
- perf(engine): evaluate EXISTS groups with OPTIONAL, MINUS and subqueries once (#7954)
- perf(jsonld): reuse contexts given by URL for later documents (#8006)
- fix(reason): use an OWL list only when it is whole (#7988)
- feat(gui): find resources by name in forms and the command palette (#7959)
- feat(lws): fold the index logs one graph at a time while serving \(\#7948\) (#7948)
- feat(engine,server): record which graphs each query reads (#7945)

### Package plan

- `@sparq-org/eyereasoner-compat` — ship v0.2.1
- `@sparq-org/solid-server` — ship v0.2.1
- `@sparq-org/sparq` — ship v0.2.1
- `ghcr.io/sparq-org/sparq-server` — ship v0.2.1
- `sparq-rdf` — ship v0.2.1

The CLI and desktop archives follow the tag. See the [release notes](https://github.com/sparq-org/sparq/releases/tag/v0.2.1) for verified registry versions.

## [0.2.0] - 2026-12-30

Only container images were published. Use 0.2.1.

### Added

- **OWL 2 EL, QL and RL membership** on the full structural model in `sparq-reason-dl`.
  `owl2dl::check_profiles` combines the OWL 2 DL report with the profile grammars and
  EL property chain restrictions. It reports violations with source triple indices,
  including the first missing range per chain. Profiles share bounded messages and
  group repeated findings per axiom. Exhausting the EL range budget leaves membership
  undecided unless a violation is known. The RDF mapping accepts OWL 1 data range
  enumerations and distinguishes ontology property targets from ontology headers.
  Both W3C profile tag directions use this check.
  ALCH reasoner routing is unchanged.
- **Indexed GeoSPARQL joins** use an installed spatial provider for common-point
  relations and bounded metric distances between disconnected groups. The provider
  bounds its tree walk by the target layer size. If the provider declines after
  evaluation, the join reuses the groups it already scanned. Mandatory
  filters can prune rows as soon as their variables are bound. The exact
  spatial predicate checks surviving candidates, including pairs with
  unindexed values.
  `GeoIndex::build_with_predicates` lets layers keep their own serialization
  predicates. Existing providers can decline the new operation by default (#2756).

- **OWL 2 QL query rewriting** is available in workspace builds of `sparq-cli` with
  `--features ql`. Use `query <file> <format> --reason ql '<sparql>'` for conjunctive
  SELECT and ASK queries, including unions. The CLI checks consistency and runs the
  rewriting over the asserted graph. Rust callers can use `rewrite_with_data` and
  `DataFacts` to prune impossible or redundant disjuncts and inspect the counts.
  QL requires another atom on each `owl:Thing` subject in its branch, ignores annotation-only
  domain, range and subproperty axioms, and skips axioms using ambiguous restrictions.
  A declared object or datatype subproperty of an annotation-only property now
  counts as a skipped axiom and triggers the CLI note.
  Rewriting stops at 100,000 distinct CQs per query. Indexed consistency checks apply
  that limit separately to each violation query.

- **sparq-server:** a CONSTRUCT or DESCRIBE result and a Graph Store read follow the
  `profile` of an `Accept: application/ld+json` range (`expanded`, `flattened`,
  `compacted`, `framed`). `--jsonld-document IRI PATH` gives the contexts and frames
  that a `Link` header may name; the server fetches none.
- **sparq-cli:** `dump` (feature `serialize-rdf`) takes `--frame`, `--jsonld-base` and
  `--rdf-direction`. The opt-in feature `remote-contexts` adds
  `--allow-remote-contexts HOSTS`.
- **sparq-text:** `Collection` indexes documents under keys of the caller's choice and can
  replace and delete them. Many collections can rank their documents with the scores of one
  common index: they add up their `WordCounts` first, and `merge_ranked` joins their results
  (#2948).
- **sparq-py:** `expand`, `compact`, `flatten` and `frame`, and `context`, `frame` and
  `options` for `Graph.serialize`.
- **JavaScript:** `packages/comunica-compat`, a package in this repository that is not published
  yet, has the API of Comunica's `QueryEngine` on top of `@sparq-org/sparq`: queries and updates over
  any number of RDF/JS stores, documents, SPARQL endpoints and pattern fragments at once. It runs
  Comunica's own tests and the SPARQL tests of the W3C, with a list of the ones that fail and why
  (#1576).
- **sparq-wasm, @sparq-org/sparq:** `SparqStore.fromStream` loads a document from the
  chunks of a stream, `compact()` frees the space of deleted triples and unused terms,
  and `serializeFramed` writes framed JSON-LD.
- **sparq-zk (opt-in `vc-bridge`):** `vc_bridge_json::parse_sd_vc_json` splits a derived
  `bbs-2023` or `ecdsa-sd-2023` credential in JSON-LD, with its `u` (base64url)
  `proofValue`, into the presentation for the host's verifier.
  `RegistryEntry::from_commitment` records the method of the commitment it is given.
- **sparq-jsonld:** `to_rdf::to_rdf_sink` hands each quad to a caller's `RdfSink`, and
  `rdf_text::TripleTermNesting` checks a document that arrives in chunks.
- **sparq-fedclient:** `Select::stream` runs a planned SELECT over several endpoints. It
  sends one query for each request group, pushes solutions as `VALUES` blocks where the
  planner picks a bind join, and streams the joined solutions. The `federate` example adds
  discovery, source selection and `sparq-engine` for the rest of the query (#3049).
- **sparq-reason (N3):** a rule premise's own `@forAll` is supported in more places. Its
  atoms can be proved by separately quantified statements, its predicate can be a
  variable, `rdf:first` or `rdf:rest`, and backward rules are allowed when they conclude
  none of the premise's predicates. The refusals that remain (builtin operands, quoted
  values, scoped clauses, blank constants) are unchanged. (#6882)
- **sparq-vectors:** `VectorCollection` holds vectors in memory under keys of the caller's
  choice, with replacement and deletion. `merge_nearest` joins the results of many collections
  into the exact ranking over all, and refuses results of another query or another
  `EmbeddingProvenance` (#2948).
- **sparq-core:** `Graph::load_jsonld_with_loader` loads JSON-LD whose contexts
  are given by URL, from a caller's `DocumentLoader`.
- **sparq-jsonld:** `JsonLdError::limit_message` names the processor limit that a document
  passed.
- **sparq-fedclient:** `SignedHttp` queries and discovers private sources, such as Solid
  pods. Each `Storage` has its own token or signing function, which is sent only to URLs
  under its base URL, and can name the default graph of its queries (#2948).
- **sparq-jsonld:** `to_rdf::to_rdf_sink_str` hands the quads of a document to an
  `RdfSink` from its text, one item at a time of
  a top-level array or of a `@graph` that has only a `@context` before it, and
  `ToRdfLimits::for_input_len` gives limits that grow with the document. The new
  `ToRdfLimits::max_memory` bounds what an item of the document and its expansion take.
  A definition now counts four units of `max_context_work`, whose default is higher.
  A sink that keeps each term once sets `RdfSink::INTERNS`, so that `max_bytes` does not count
  the terms of every quad, and `RdfSink::stopped` ends a conversion early. A
  conversion applies a context that many nodes share only once.

- **Python:** the `%%sparq` notebook magic queries a graph in the notebook or a SPARQL
  endpoint, and `Term.n3()` returns a term in N-Triples syntax.

### Changed

- **Indexed GeoSPARQL joins** choose between the spatial index and direct checks by
  the size of the geometries. Up to four rows against a large layer always skipped the
  index before. Now they use it when the checks would be expensive, for example to find
  what lies in one detailed region. One row that covers the whole layer no longer
  switches the index off for the other rows (#7964).
- **sparq-engine, sparq-server, sparq-mcp:** the triples of a `CONSTRUCT` or `DESCRIBE`
  now count against the row and byte limits. `--max-results`, `--max-query-rows` and
  `--max-query-bytes` can therefore refuse a graph result that passed before.

- **sparq-solid:** an `.acr` in which a literal, such as an IRI in quotes, stands for an access
  control, a policy, a matcher or a resource is refused, like the other terms the ACP view does
  not evaluate.

- **sparq-policy:** parsing refuses an ODRL policy it cannot hold as written: a rule without
  an `odrl:action` (unless it states only its class), an `odrl:` property that ODRL does not
  define for the policy, rule, duty or constraint it is on, a rule that no policy links to,
  a constraint that is several kinds at once, a prohibition with several actions, targets
  or assignees or one that no request can match, a duty with several actions, an action,
  target, assignee or constraint stated for the whole policy, and an inherited policy that is
  not in the document. State these on each rule.

- **sparq-core** keeps less in memory for each term. The cached values of numbers and dates
  now take one bit and a running count for a term without such a value, where at most a
  quarter of the terms have one. Until now every term had room for a number (#3189).

- **Workspace Rust callers** now use `p256` 0.14. The JOSE, SAML and SSI helpers
  in `sparq-lws-authn` and its suites use `p256::PublicKey`. The ECDSA helpers in
  `sparq-vc` and `sparq-zk-answers` use `p256::ecdsa::VerifyingKey` and
  `p256::ecdsa::SigningKey` respectively. These crates are unpublished. Existing
  keys, signatures and proofs keep their byte formats.
  `sparq_lws_authn::jose::sign_es256` takes a `p256::ecdsa::SigningKey` and
  produces the same deterministic signature as `EcKey::sign`.
- **sparq-core** takes much less memory for a named graph that a store has on disk and that
  nobody has read yet. A Solid server has such a graph for every resource after a start.
- **sparq-reason** now shares one id-level rules kernel across the opt-in
  `compiled-rules`, `datalog` and `rif-core` features. RIF-Core evaluates ordinary
  rules directly and reuses N3's fast path for transitive rules. Newly derived
  facts can bind a function output for a value check, as in exported N3. IRIs
  beginning with `=` pass through the N3 parser. Datalog `NOT` groups stop at
  the first match for each distinct outer key. The public APIs and compiled N3
  limits are unchanged.
- **zk/sparql-evaluator:** the RISC Zero SDK moves to 3.2.0, with `risc0-build` 3.0.8 and the
  matching circuit crates. Some of the versions used before are yanked from crates.io. The guest images
  have new identities, the backend identifiers of the zkVM methods name 3.2.0, and `r0vm` 3.2.0 is
  required. Receipts made with an earlier version no longer verify and have to be made again.
- **sparq-lws-core (`blob-object`):** a writer on an object backend stores the key list of
  each online snapshot in the blob store, as `pins/<timestamp>`, before it publishes the
  snapshot, and pins every list found there at each start. So a writer with another data
  directory keeps the bytes that older snapshots need. It does not start when it cannot read
  a list. To expire a snapshot there, move its directory away as before **and** run the new
  `sparq-lws-core forget-snapshot <timestamp>` on the stopped server. New:
  `EmbeddedSparqClient::share_snapshot_pins`.
- **Solid server and credentials:** `sparq-lws-core`, the `vc-api` feature of `sparq-vc` and the
  `vc-bridge` feature of `sparq-zk` convert JSON-LD to RDF with `sparq-jsonld`, like every `Graph`
  loader, instead of `oxjsonld`. Documents give the same RDF as before, except where that parser
  departed from JSON-LD 1.1.
  - **Signatures:** the RDF of some numbers changes, so a signature that sparq made over one no
    longer verifies, while one made as the specification says now does. A number that is not whole,
    is 10^21 or more or is typed `xsd:double` is now rounded to a 64-bit float and written with up to
    15 digits after the point, as JSON-LD requires. That changes some short ones too: `8.2` becomes
    `8.199999999999999E0`. Whole numbers from 10^20 up to 10^21 are written out in full, as an
    `xsd:integer` unless they have another type. The members of a JSON literal are sorted by UTF-16
    code units, which matters only for keys with characters above U+FFFF next to others from U+E000.
    Issue such credentials again.
  - **Solid access control: check stored access documents in JSON-LD before you upgrade**, and
    the group documents that they name. An ACL that is refused now grants nothing, its owner's access
    included, and a group document that is refused has no members. One that JSON-LD 1.1 reads
    differently can grant more or less than before. In particular, `acl:origin` is no longer
    `http://www.w3.org/ns/auth/acl#origin` when the context defines `acl` as an object without
    `"@prefix": true`, and a rule without that property applies to every origin.
  - **Solid documents, now refused:** an object with the same key twice, a node with two different
    `@index` values, a term that maps to no IRI, a number too large for a 64-bit float, an
    `@included` value that is not a node, a relative `@vocab` without a base, a `null` context after
    a protected one, and some `@reverse` values. The nesting limit is about 125 levels instead of 128.
  - **Solid documents, now read differently:** compact IRIs whose prefix is a term that is no prefix,
    `.` and `..` segments in an `@base` or after `//`, `@type` maps with relative keys or scoped
    contexts, an `@id` that is a term mapped to `null` or looks like a keyword, statements below a key
    that maps to no IRI, and the numbers above. An invalid `@base` no
    longer refuses the document, and an invalid blank node label no longer drops its statements.
  - Reading a stored JSON-LD document in another format can list its statements in another order.
- **sparq-jsonld:** the number `-0.0` typed as `xsd:double` becomes `0.0E0`, as the specification says.
  `untrusted::check_unique_keys` refuses a JSON text with a repeated key, and `quads::to_quads`
  (feature `oxrdf`, off by default) converts a document to `oxrdf` quads.
- **sparq-server:** paused clients no longer keep superseded store generations in memory
  indefinitely while the store is being written. Materialised results release their generation
  before sending. A streamed JSON SELECT buffers a bounded remainder; if a larger one's client
  accepts no bytes for `ServerConfig::stale_stream_timeout` (`--stale-stream-timeout`,
  `SPARQ_STALE_STREAM_TIMEOUT`, default 60 seconds, `0` = off), it needs one of
  `ServerConfig::max_stale_streams` permits (`--max-stale-streams`, `SPARQ_MAX_STALE_STREAMS`,
  default 4) or is truncated with reason `snapshot-pressure`. A client that keeps accepting
  bytes is not cut off by this, however slow.

- **sparq-cli, sparq-server:** default builds read RDF/XML files. The streaming and external
  loaders of `sparq-core` read it too, where they took such a file for N-Triples.
- **sparq-cli:** `--shapes` reads files named `.rdf` and `.owl` as RDF/XML.
- **sparq-cli:** `dump` exits 2 for an unknown option, and for one without an
  effect on the chosen format. It ignored them.
- **sparq-reason:** `MaterializedN3Graph` maintains stratified `log:notIncludes`
  incrementally: negation over derived predicates no longer runs in fallback mode, and a
  change to a negated predicate no longer rebuilds the closure. Recursive rules are
  maintained by delete-and-rederive, and recomputed only when a change takes out a
  large share of their facts. A rule that reads an unbound builtin input now runs in
  fallback mode. (#2895)
- **JSON-LD loading (minor release):** every loader now uses sparq's own JSON-LD 1.1
  processor: `Graph::load_str`, `load_file`, `load_dataset`, `load_reader`, `load_metered` and their variants with a base, and with them the CLI, the server, Python, MCP and wasm.
  Valid documents that lost or misread statements, such as node objects in `@type`
  maps, now load in full. Documents that are invalid JSON-LD and used to load can now
  fail, for example those with an invalid term definition or conflicting indexes. So do
  those nested about 128 or more levels deep, where a chain of term definitions that
  each need the next counts as nesting, and those with a number beyond the range of a
  double. A document reaches a work limit if its contexts or base IRI expand it to far
  more text than it has, or if a large context, or the scoped contexts of its terms, apply
  in very many different ways, and a large document one of memory if it is little else
  than tiny values or named graphs. Error messages differ.
  Also different: the last of two equal keys in a JSON object counts; an integer below
  10^21 is an `xsd:integer` in any notation; an `xsd:double` keeps 15 fraction digits;
  a term is a prefix only if its definition is simple and ends in a delimiter, or has
  `@prefix`; and named graphs come in the order of the document.
  Contexts with a keyword-like term, an `@import` that the caller's `DocumentLoader`
  loads, and a list directly in a graph container are valid again. `sparq-core` no
  longer depends on `oxjsonld`.

- **sparq-solid:** on a directory-backed store, a request with several operations can
  include a `DELETE`/`INSERT … WHERE` with a variable `GRAPH` target. It commits as one
  journal frame, so a crash leaves all of it or none. It is still refused, before
  anything is written, when the default graph is in memory over directory-backed named
  graphs, or when the request drops a graph name the dataset stores more than once.

- **sparq-core:** N-Quads and TriG with many small named graphs load much faster on
  several threads. Each graph was merged through tables of its own for every thread.
- **sparq-core / sparq-engine:** while a committed journal frame is not fully applied,
  `Graph::check_writable`, `commit_txn_ops` and the update entry points return an error
  until the store is reopened, which recovers the frame. A caller that commits a frame
  itself must call `finish_txn` before the next commit or update.

- **sparq-core:** a journaled commit that creates named graphs is refused before it is
  written when the store has almost no graph slot ids left; `save` renumbers them.

- **sparq-solid:** `PodStore::new` over a directory-backed store that must be reopened
  first keeps that store and refuses every request, instead of serving an in-memory fork.

- **Python:** `repr()` of a triple term is now `Term(<<( s p o )>>)` instead of the bare
  `Term(s p o)`, and carriage returns in literals are escaped.

- **sparq-wasm, @sparq-org/sparq:** `Store.parseShaclCompact` uses the strict parser of
  `sparq-shaclc`, which is generated from a grammar. It also reads the RDF 1.2 additions
  (triple terms, `@en--ltr`, `TripleTerm`, `reifierShape`) and predeclares `owl:`. Names
  that the grammar does not allow, such as `ex:-a` or `ex:%2`, are now errors, and so is a
  `base` that is not an absolute IRI. Blank nodes are labelled `b0`, `b1`, … in every result,
  so the text of two results can no longer be joined into one document. A minimum count below
  zero, or a zero written `+0` or `00`, states no `sh:minCount`. The point directly after an
  integer ends the constraint and is no longer read as part of a decimal. An ill-formed language tag
  such as `@e` is an error, where it used to give Turtle that could not be loaded. Error
  messages differ and still name the line. (#3709)

- **sparq-reason-dl, sparq-dl-wasm:** classification of an OWL 2 DL ontology goes on from one
  growing model instead of starting afresh for every class, and `owl2dl::Budget::default()`
  allows ten times as many steps. Ontologies such as the OWL guide's wine ontology and DOLCE,
  which ended in `ResourceBudget`, are classified. An ontology that is still too hard takes
  longer to say so: pass a smaller `max_steps` (`maxSteps`) to keep the old limit. (#7172)

### Deprecated

- **sparq-shacl:** `parse_scs` and `parse_scs_to_graph` (`scs::parse`,
  `scs::parse_to_graph`; feature `scs`). Use `parse_strict` of `sparq-shaclc` and
  `graph_from_triples`. They stay for one more release. (#3709)

### Fixed

- **sparq-lws-core:** the `embedded-sparq` and `log-shipping` features compile without the
  default features. They used a dependency that only `sparql-endpoint` turned on.
- **sparq-engine:** row, byte and time limits now stop a join inside one group of equal
  keys. Before, a limit was checked only after the whole group had been expanded, so a
  short query over one very common value could use far more memory than its limit allows.

- **@sparq-org/sparq:** `SparqlJsonRowsParser` reads SPARQL JSON results with spaces or line
  breaks before the first row, as many endpoints write them. It found no rows in them. (#1576)

- **sparq-engine:** a deadline or a cancelled query now also stops the loops of `FILTER`,
  `BIND`, `ORDER BY` keys, aggregates, `VALUES`, `MINUS`, `OPTIONAL` conditions, update
  templates and result writing.

- **sparq-geo:** set operations and buffers of polygons whose sides nearly coincide and
  cross each other are an ordinary error instead of running without an end.

- **Workbench:** a triple term in a stream result no longer closes the whole workbench. Shape
  files keep their own blank nodes, so two files that both use `_:p` are no longer mixed. Two
  files with the same name are both imported, the message about a faulty N3 rule names its file,
  and a JSON-LD export says when it cannot keep triple terms.

- **sparq-core, sparq-cli, sparq-wasm:** Turtle, TriG, N-Triples and N-Quads with triple
  terms nested more than 128 deep are an ordinary error from every loader. Before, some
  loaders overflowed the stack, which ended the process or broke the WebAssembly instance.

- **sparq-spargebra:** `CONCAT`, `COALESCE` and `BNODE` may have a space, a line break or a
  comment before the bracket, like all other functions. Queries with many function calls
  parse faster, and the browser packages are smaller.

- **sparq-solid, sparq-mcp:** a long variable name in a query no longer makes the rewritten
  query many times larger.

- **sparq-mcp:** the `shapes` tool counts only the instances of the class it is asked about,
  and says `max_count: 1` only where no instance has two values. `text_search` leaves out
  deleted literals, `stats` also counts the named graphs, and `void` refuses a dataset that is
  not an IRI. An argument that a tool does not have, or of the wrong type or range, is an
  error instead of being ignored. For this, `shapes::class_shape` takes the graph, and
  `shapes::Cardinality` is gone. (#2874)
- **sparq-mcp:** an invalid request is answered under its own id, and a request with the id
  `null` is no longer taken for a notification. Text that is not JSON has the error code
  `-32700`, and a response gets no answer. (#2874)
- **sparq-mcp, feature `solid`:** `resource_put` and `container_create` refuse names with a
  fragment or with `.` and `..` segments, and names that differ only in the last slash from an
  existing resource. Blank nodes with the same label in two documents are no longer one node
  in a query, and a JSON-LD document with named graphs is refused. (#2874)

- **sparq-engine:** a deadline or a cancelled query also stops expressions with very many
  operands, such as `IN` with a long list, patterns that are built for each row, and results
  with thousands of columns.

- **sparq-jsonld, sparq-server:** a deadline or a cancelled query also stops the writing of a
  graph result as JSON-LD, with or without a context or a frame.

- **sparq-engine, sparq-reason:** a query, update or rule set with a very long base IRI no longer
  keeps room for the base in every relative IRI.

- **sparq-engine:** the rows of all graphs that `GRAPH ?g` visits count together against the row
  and byte limits, also when a `FILTER` selects the graphs by a prefix. `SERVICE` answers whose
  variables differ between blocks of bindings are matched by name, and only the variables of the
  pattern are kept.
- **sparq-engine (`service`):** an XML answer that ends early or holds no `<results>`, such as an
  HTML page, now fails the `SERVICE` call; it used to count as a shorter or empty answer. So does a
  variable, binding or literal with an unreadable attribute, which used to be ignored. A
  self-closing `<result/>` counts as a solution.

- **sparq-lws-core (LWS):** a `Link` header with an `anchor` for another resource gives the resource
  being written no type and no link, and doesn't make it a container. Types stated in Turtle are read
  however the client writes `text/turtle`, except types in the LWS namespace, which only the server
  gives. An `&` in a `Slug` no longer cuts the name off.
- **sparq-lws-core:** on the Solid surface, `DELETE` removes the access rules of a document or
  container together with it, so they no longer apply to a resource created later at the same
  name. With trash enabled they are kept, inactive, and come back with a restore. Rules left by
  earlier deletes stay: the Solid skill has a query that lists them. Deleting the storage root
  answers `405`. An application with its own `Store` or `SparqlClient` must implement
  `delete_with_rules`.

- **sparq-core, sparq-cli, sparq-py, sparq-wasm, sparq-mcp:** Turtle and TriG that use names of
  more than 256 bytes, or reifiers and annotations, so often that their text would be far larger
  than the document are an ordinary error when loaded from memory or a stream of chunks.

- **sparq-jsonld:** a later context can no longer give a protected term another meaning by a
  reverse property, or remove it with an `@id` or `@reverse` that looks like a keyword.

- **sparq-vc (`vc-api`):** the test service signs and verifies credentials with a JSON literal, such
  as the `jsonSchema` of a `JsonSchemaCredential`. It refused all of them. `validFrom` and
  `validUntil` accept every `xsd:dateTimeStamp` and are compared with all their fraction digits,
  and a credential with the v1 context needs an `issuanceDate`.
- **sparq-vc, sparq-trust:** a `did:key` whose key type is written with more bytes than needed is
  refused, so that a key has one DID.
- **sparq-forms, sparq-mcp:** a derived form has a limited number of parts and amount of text, and stops at the
  deadline of the query limits around it. A form that hits a limit says so in its validation.
  `describe_form` and `validate` run under the limits of the server.

- **sparq-shacl, sparq-server:** a list that many shapes share is read a limited number of
  times, and so are long texts, SPARQL queries and prefix declarations; a constraint past the limit
  is recorded as ill-formed, and the report then never conforms (`POST /shacl/validate` answers 413, the MCP tool with an error). Long messages, paths and values in results count against a byte limit. `POST /shacl/validate` runs
  under the time, row and byte limits of a query.

- **sparq-shacl:** three kinds of shapes are no longer skipped without a word: a shape whose
  only target is `sh:targetWhere`, a shape without a type that `sh:shape` names in the data,
  and a shape that is a class through a subclass of `rdfs:Class` or `sh:NodeShape` in the
  shapes graph, such as `owl:Class`. Strict validation also checks named shapes that nothing
  refers to, and refuses a blank node that is both a shape and a class.

- **sparq-engine:** a deadline or a cancelled query also stops `DISTINCT`, property path and
  counting scans that read many rows and find few values. The limits also apply while a chain of
  property paths is joined through a node with very many edges.

- **sparq-engine, sparq-server:** one computed string has at most 64 MiB, and all that are in use at
  one time at most 1 GiB. A byte limit (`--max-query-bytes`) replaces both. Before, a short query with
  nested `REPLACE`, `CONCAT` or `GROUP_CONCAT` could use all memory. The copies that the templates of an
  update make count too, and against its row and byte limits. Functions over long strings stop at the
  query's deadline; only one single search inside one string still runs to its end.

- **sparq-lws-core:** a stop signal that arrives as soon as the server is ready lets it finish its
  requests, like a later one. Before, it could end the process at once.

- **sparq-lws-core:** a query on the Solid surface holds back writes for at most half a second
  by default, as in the LWS mode, and is then answered with `503` and `Retry-After`.
  `SOLID_SERVER_LWS_SPARQL_BARRIER_MS` changes the limit.
- **Solid sign-in:** the end of validity of a key or a SAML assertion counts only if it is a real
  date and time. 30 February was read as 2 March, and `24:30:00` as half past midnight.
  A SAML assertion with a character reference that XML doesn't allow, such as `&#+65;` or `&#0;`,
  is refused.

- **sparq-lws-core:** with the embedded index, the server looks up the record and the access rules of
  a resource directly instead of through SPARQL queries. Reads, writes and pod queries take less time.

- **sparq-lws-core:** in LWS mode, a request for the last bytes of an empty file
  (`Range: bytes=-500`) gets the empty file instead of `416`.

- **sparq-solid:** a very long list of triple patterns in a pod query is answered instead of
  overflowing the stack.

- **sparq-solid (`trust-graph`):** a credential admitted for one resource grants access to that
  resource only, from its issue time on.

- **sparq-shacl (`sparql-rl`):** a rule set whose long declarations would be read again for very many IRIs or expressions is
  refused with a limit error.

- **sparq-lws-wasm:** a pod that is nearly full can be restored from its snapshot. The snapshot
  kept the body that a resource was created with beside the current one, and a separate record for
  each insert, so `SolidServer.withSnapshot` could refuse it with "insufficient storage" and the
  pod did not start again. Snapshots that an earlier version wrote are restored too.
- **Desktop app:** the preview of the Policy tool refuses `SERVICE`, so a pasted query cannot send data to another server.

- **sparq-reason:** OWL 2 RL in WebAssembly no longer stops with "unreachable" for an ontology with
  a list, such as `owl:intersectionOf`, or another rule that needs more than one round. A leftover
  time measurement asked for a clock that WebAssembly does not have.
- **sparq-policy:** a request that says nothing about party collections leaves membership in a collection the policy declares
  undecided: a prohibition on that collection applies, and a permission for it does not. `Request::with_party_memberships` with
  no pairs says that the requester is in none. A node of class `odrl:Duty` linked as a rule is refused.

- **sparq-engine:** `MIN` and `MAX` over very long values stop at the query's deadline.

- **sparq-engine:** durations, `xsd:time` and the Gregorian datatypes such as `xsd:gYear` compare by value in filters, joins,
  `ORDER BY`, `MIN` and `MAX`. They compared by their text, so `"PT60M"^^xsd:duration` was not equal to `"PT1H"^^xsd:duration`
  and came after it. Two values without an order, such as `P1M` and `P30D`, are now an error in `<`.

- **sparq-lws-core (`odrl-authz`):** an attached policy that prohibits reading a document also closes its old versions and its
  trashed copy.
- **sparq-lws-crypt:** the AWS provider asks the address in
  `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` if a full address is set too, as AWS's own tools do. The
  Azure provider asks again, instead of failing, while the instance metadata service is updated.
  AWS credentials that end on a day that doesn't exist, such as 30 February, are used once and not
  kept.

- **sparq-zk-answers:** a sorted range opening that fixes or bounds the object now returns `Rejection::IndexedRangeObjectKeys`
  before compilation, because its circuit can be too large to prove reliably (#7995).

- **sparq-reason (N3):** `log:notEqualTo` no longer holds between a universal variable of
  the document and a term that one of its values equals. A rule filtered by it could
  conclude a universal statement that also covered the excluded value. Such a filter is
  undecided, and no `log:notIncludes`, `log:forAllIn` or `log:collectAllIn` holds because
  of it. (#7733)
- **sparq-core:** saving or building a store over an earlier one removes its write-ahead
  logs, so the next open does not replay old records over the new data.
- **sparq-vectors:** a filtered `vec:` query could use the filter of an earlier query after an
  update that replaced triples without changing their number or the terms, and after a switch
  to another dataset with the same terms. It then missed answers. Each query now derives its
  filter from its own graph. `DiskAnnIndex::nearest_filtered` could return too few or wrong
  neighbours when the matches lie away from the query; it now scans the matches in that case.
  The default `FilterConfig::prefilter_floor` is 4,096 instead of 256. (#3194)

- **sparq-reason-ql** now returns answers that require two projected variables to
  agree or a projected variable to equal a constant. Branch filters and VALUES see
  the restored bindings. SELECT counts each projected tuple once. Inverse and range
  rewrites preserve the RDF subject restriction on literals.
- **sparq-serve, sparq-server:** the change log (feature `change-stream`) no longer loses the
  records that follow a failed write, such as one on a full disk, after it was rebased. It also
  opens again after a crash in the moment when a new segment file was created, and the name of a
  new segment file now survives a power failure.

- **sparq-serve:** `NatsSink` (feature `change-sink`) stops using a connection after an error.
  Before, a late answer of the broker could confirm messages that it had never received, and a
  message that was sent only in part could damage the next one.

- **sparq-server, sparq-cli:** XML and TSV results keep the base direction of a literal
  (`its:dir` and `@en--rtl`). They dropped it.

- **VoID descriptions** from `sparq-introspect`, `sparq-server` and `sparq-mcp` now say how
  many distinct objects each property has (`void:distinctObjects`). Without that number the
  federated planner took a pattern with a fixed object, such as `?s :status "open"`, for as
  large as the whole property, and often started a query with the wrong pattern. (#2874)
- **sparq-solid** keeps the full readable union as the default graph when a query
  opts in alongside other dataset clauses. `FROM NAMED` limits only `GRAPH`
  patterns. Even `GRAPH <g> { }` requires read access to `g` with the opt-in.
  The union is visible to `EXISTS` in `BIND`, `ORDER BY` and aggregates, except
  when its pattern has a blank node or a path sequence, which is a parse error.
  With multiple variable `GRAPH` patterns the opt-in rewrite rejects more than
  65,536 entries or 4 MiB of names across their filters, counting each distinct
  `FROM NAMED` name once per pattern. The union IRI is still ignored in
  `FROM NAMED`. With `legacy-union-default-graph`,
  `PodStore` leaves the IRI uninterpreted.
- **JSON-LD output:** the base direction of a literal is written, as `@direction`.
  Compaction no longer drops a direction that a `@language` container cannot hold, or
  writes a relative IRI that resolves to another IRI. `rdfDirection` no longer converts a
  literal that a value object cannot hold in full.

- **sparq-reason (RIF):** decimals that differ only in a digit beyond the precision of a double are
  compared exactly also where they have no common scale within 128 bits. Before, such a pair counted
  as equal. The change is in `Num::cmp_relational` of `sparq-substrate`.

- **sparq-reason:** `MaterializedN3Graph` agreed with a fresh run only for some insert
  orders when a premise joined on the subject of a `log:uri` over a literal that is not a
  plain `xsd:string`, or read a variable written inside a triple term in a builtin
  operand. (#2895)
- **sparq-jsonld:** compaction and framing keep JSON literals as they are, also
  arrays, `null` and those that contain framing keywords, and no longer put another
  value under a `@json` or `@list` term that would read it differently. A term named
  by its own IRI leaves no other spelling, so a value that its `@container` or `@json`
  type can read differently is an error there. Framing with `compactArrays` off writes a
  missing property as `[]`, no longer as `[["@null"]]`. Value
  objects always get a string `@type`, and index maps of reverse properties, `@nest`
  inside `@reverse` and empty lists under reverse terms are written so that they can be
  read back. The whole value of a `@json` term is one JSON literal also under an
  `@index`, `@id` or `@language` container, as the recommendation has it.
  Expansion accepts a scalar under a term whose scoped context redefines a
  protected term.
- **sparq-engine-serialize:** expanded, flattened and prefix-compacted JSON-LD keep every
  statement. List cells that are used elsewhere, or that also name a graph, are written
  as nodes. The compacted
  `@context` declares only the prefixes that a JSON-LD processor resolves as written.

- **sparq-shacl:** a call of a custom SPARQL function in a node expression works when its node
  has other statements too, such as an `rdfs:comment`. Before, the order of the statements
  decided whether the call was read or refused as unsupported.

- **sparq-server:** with the `brtpf` feature, a binding can hold a literal that contains
  spaces, and the page links of a `GET /tpf` response keep its `values` parameter. Before,
  the first was refused and every page after the first was unrestricted.

- **sparq-fedclient:** a brTPF binding restricts the position its variable has in the
  pattern, whatever the variable is called, and `BrTpfSource::solutions` returns each match
  once. `encode_bindings_text` takes the pattern as its first argument.
- **sparq-rsp:** the RSP-QL parser changes only the keywords of a query. Variables such as
  `?window`, names such as `ex:window` and long strings keep their text, comments are left
  out, and a `<` in a filter no longer hides the clauses after it. Names of windows and streams mean
  the same as in SPARQL, also with a relative `BASE` or escapes, and prefixes can stand
  before `REGISTER`. A `RANGE` or `STEP` of 0, or of more seconds than there are
  timestamps, is an error and no longer a panic. Windows near the largest timestamp no
  longer overflow.

- **sparq-fedclient:** the functions that run a join plan (`materialize_*`, `stream_*` and
  `execute_adaptive_*`, for one source or several) no longer join blank nodes of different
  answers because they have the same label. Nodes of different sources never join. A join on
  a blank node between two answers of one source is refused with `FedError::Unsupported`
  (#7985).
### Merged changes

- **BREAKING** feat(jsonld): read JSON\-LD in the Solid server and credential code with sparq\-jsonld \(\#7889\) (#7889)
- **BREAKING** feat(core): load JSON\-LD with sparq's own processor (#7827)
- **BREAKING** feat(vc): check method, purpose, period and issuer when verifying credentials (#7746)
- fix(engine): count long text against the deadline, and update templates
- fix(lws\-core): apply an attached policy to old versions and trashed documents
- fix(engine): stop MIN and MAX over long values at the query's deadline
- fix(gui): refuse SERVICE requests in the policy preview
- fix(policy): apply a group's prohibition when memberships are not stated
- fix(engine): bound the strings a query computes
- fix(shacl): count how often a rule set's declarations are read
- fix(engine): stop long distinct and path scans at the query's deadline
- fix(policy): refuse an ODRL policy that can only be read in part
- fix(solid): refuse an access control resource that links its parts by a literal
- fix(solid): bound how long a query holds writes in the Solid mode by default
- fix(shacl): read a list that many shapes share a limited number of times
- fix(forms): limit the time and size of a derived form
- fix(jsonld): let no later context change a protected term
- fix(core): refuse long names and reified triples that repeat too much text
- fix(engine): count the rows of all graphs together under GRAPH ?g
- fix(parser): do not keep room for a long base IRI in every resolved IRI
- fix(server): stop JSON\-LD output at the query's time limit
- fix(solid): keep the added graph variables short
- fix(engine): count rows by the size of their expression and width
- fix(lws\-core): delete access rules together with their resource
- fix(core): refuse deeply nested triple terms in every loader
- fix(engine): share one row count across the folds of a parallel join
- fix(core): keep the Turtle statement scan linear in long literal lists
- feat(solid): bound trust grants to the admitted target and period
- fix(geo): limit the splitting of nearly coincident segments
- fix(engine): apply query limits inside row loops and graph output
- fix(engine): check row and byte limits before a join expands a key group
- feat(gui): policy comparison, lineage and federated planning tools (#7935)
- perf(wasm): leave spatial joins out of the browser bundle (#7930)
- feat(lws): run a server as a read replica of another (#7932)
- feat(wasm): parse SHACL Compact Syntax with sparq\-shaclc (#7931)
- perf(engine): send the first solutions of a large join while it runs (#7922)
- feat(reason\-dl): check OWL 2 EL, QL and RL membership on the full model (#7934)
- feat(gui): Credentials tool and workspace type (#7892)
- feat(core): keep the write journal readable by a follower (#7912)
- feat(kb): cover the whole repository in the project knowledge graph (#7925)
- perf(core): store dictionary terms in 16\-byte slots (#7924)
- perf(engine): join two sets of geometries through the spatial index (#7876)
- perf(wasm): leave canonical answers out of the browser bundle (#7914)
- fix(solid): honour an explicit union request with the legacy union feature (#7911)
- fix(lws): leave native\-only lifecycle state out of the wasm build (#7920)
- perf(core): answer the exact\-number questions while loading (#7808)
- feat: vector search and GeoSPARQL in the browser and the app (#7907)
- feat(canon): limit the depth of nested triple terms before parsing (#7901)
- feat(lws): delay the deletion of replaced bodies (#7913)
- perf(engine): join property paths from their bound ends (#7895)
- perf(storage): open named\-graph slots on first access (#7562)
- fix(reason): leave N3 filters on an uninstantiated universal undecided (#7904)
- feat(solid): stored trust policy, ODRL rule provenance and party collections (#7741)
- perf(solid): run a session's query as algebra instead of printed text (#7875)
- fix(solid): journal multi\-operation updates with variable graphs (#7520)
- feat(mpc): optional checked mode for the three\-party engine (#7881)
- perf(engine): evaluate computed sort keys and aggregate arguments directly (#7863)
- feat(zk\-exact): post\-quantum exact method \(Spartan \+ WHIR, ML\-DSA registry issuers\) \(\#7680\) (#7680)
- perf(engine): run value joins under row caps and query budgets (#7824)
- feat(engine): canonical answers for query evaluation (#7843)
- feat(forms): check, repair and commit form edits, for people and agents (#7856)
- fix(server): bound the completion workers that outlive their requests \(\#7846\) (#7846)
- feat(release): a version PR that keeps itself current, and daily releases of what changed (#7853)
- fix: updates resolve IRI\(\) against each operation's base, and five related corrections (#7825)
- feat(site): evaluate ODRL policies live in the browser (#7748)
- feat(shaclc): specify the extended SHACL Compact Syntax and correct the parsers (#7849)
- perf(engine): keep fast plans under limits and pending changes (#7762)
- feat(reason\-ql): complete certain answers and add query \-\-reason ql (#7834)
- feat(zkrdf): add the compact matches method and faster curve arithmetic (#7698)
- feat(e2ee): signed commit history, opaque broker and sync client for encrypted RDF repositories (#7795)
- perf(core): sync a staged base once, remove the old one in the background and keep storage directories owner\-only (#7696)
- perf(engine): evaluate string functions on stored text (#7770)
- feat(solid): ODRL rules on part of a graph, for queries and updates (#7759)
- fix(brtpf): one bindings grammar for the server and the federation client (#7803)
- feat(zk): exact SPARQL answers over credentials with Groth16 \(sparq\-zk\-exact\) (#7571)
- fix(js): let the full bundle through its package checks (#7839)
- feat(text): complete IRIs and labels in the editor and over HTTP (#7838)
- fix(server): keep a literal's base direction in XML and TSV results (#7837)
- feat(site): run the federation planner live in the tab (#7831)
- fix(reason\-dl): bound how far shared class expressions expand (#7832)
- fix(geo): exact polygon overlays and single\-part results (#7458)
- perf(jsonld): process a new frame's context once, in linear time (#7710)
- feat(lws): rotate keys, look up blob references in one step and test encrypted storage end to end (#7556)
- feat(specs): Solid vector search and MCP for Solid drafts, and the full union default graph (#7823)
- feat(server): stop paused readers holding superseded store generations (#7721)
- fix(jsonld): JSON\-LD output that every processor reads back unchanged (#7817)
- feat(python): %%sparq notebook magic, graph\-explorer recipes (#7813)
- feat(gui): Overview, Browse, query builder, graph lenses and background streams (#7815)
- feat(solid): re\-derive only the origins an access\-control write affects (#7764)
- feat(site): replay CLI and Python sessions, fix the nightly sweep (#7738)
- fix(update): prologues before later operations, and no data loss in MOVE and COPY (#7810)
- feat(trust,ci): let a preference forbid an assumption, and make the mutation sweep finish (#7744)
- feat(jsonld): JSON\-LD forms on every surface, RDF\/XML by default, streaming wasm loads (#7697)
- fix(lws): bound Solid query evaluation and make conditional writes atomic (#7737)
- fix(engine): keep every variable of a GRAPH ?g pattern (#7751)
- fix(lws): share one control\-document name rule on every create (#7714)
- feat(mpc): DISTINCT and paths on shares only, noise without a dealer, and text search (#7806)
- perf(reason\-dl): count at\-most successors and check for OWL 2 DL input (#7749)
- feat(vectors): optional keyed tag over a whole \.spqv file (#7711)
- feat(lws): drain writes before handing over the index lock (#7548)
- fix(shacl): repair the build after two merges (#7805)
- feat(shacl): query SHACL validation results through SERVICE (#7735)
- feat(shacl): check constraint component parameters (#7755)
- feat(n3): quantified premises in more places and incremental negation (#7796)
- perf(engine): sort ORDER BY rows on integer keys (#7757)
- fix(core): make the dictionary validator proofs finish (#7786)
- feat(mpc): joins, comparisons and a three\-party engine without a dealer (#7752)
- feat: rule costs, facets and ranked completion in the CLI, server and MCP (#7723)
- feat(server): opt\-in slow\-query log with plans (#7720)
- fix(engine): round a cast to xsd\:float once (#7724)
- perf(engine): push down spatial relations in both operand orders (#7722)
- fix(ci): repair the scheduled lanes that are red on main (#7685)
- perf(engine): evaluate EXISTS filters for all solutions together (#7695)

### Package plan

- `@sparq-org/eyereasoner-compat` — ship v0.2.0
- `@sparq-org/solid-server` — ship v0.2.0
- `@sparq-org/sparq` — ship v0.2.0
- `ghcr.io/sparq-org/sparq-server` — ship v0.2.0
- `sparq-rdf` — ship v0.2.0

The CLI and desktop archives follow the tag. See the [release notes](https://github.com/sparq-org/sparq/releases/tag/v0.2.0) for verified registry versions.

## [0.1.10] - 2026-12-28

A patch release that limits what untrusted RDF, SPARQL, SHACL, N3 and geometry input can
cost, applies query limits on every worker thread, and closes gaps in the ACP, ODRL and MCP
access checks. Read the ACP and MCP entries before upgrading. It also carries every change
merged since 0.1.9: the main ones are below, and the compare link at the end of this file
shows them all. This entry does not mean the release is published: verify the tagged run
and every registry and release artifact. crates.io publication still waits on the bootstrap.

### Changed

- **SPARQL:** a query or update is a syntax error if its operators nest more than 512
  levels (256 in WebAssembly), its groups or function calls more than 128, or if its
  prefixes and repeated terms expand far beyond its size. Long chains of `||`, `&&`,
  `UNION` and joined groups stay valid. An ill-typed `xsd:boolean` now sorts after all
  well-typed literals, in `ORDER BY`, `MIN` and `MAX`. An update template instance that
  is not an RDF triple is left out.

- **RDF input:** request bodies, and the JSON-LD and RDF/XML loaders of `sparq-core`,
  refuse documents whose terms or entities expand far beyond their size or that nest
  too deeply. In JSON-LD, remote contexts through `@import`, empty term IRIs and a list
  directly in a graph container are refused too. Applications that load other syntaxes
  from untrusted sources can call `sparq_core::untrusted::check_untrusted`.

- **sparq-engine:** query limits, cancellation and the `SERVICE` policy apply on every
  worker thread.

- **sparq-solid:** an ACP document closes its resource if it uses matcher attributes,
  named individuals or modes that sparq does not evaluate, and a write that would leave
  such a document is refused. Check stored `.acr` documents before upgrading. Each
  recorded ODRL rule has its own ledger entry.

- **sparq-mcp:** in pod mode, deleting a resource needs write access to its container
  and removes the resource's own access rules, and an ACP server with an `agent` needs a
  `client` and an `issuer`.

- **sparq-shacl:** paths, node expressions and brackets of the compact syntax nest at
  most 64 levels.

- **sparq-geo:** non-finite coordinates, very long arcs, and overlays or buffers whose
  segments meet too often are ordinary expression errors.

- **sparq-reason:** finite `ClosureLimits::max_join_rows` and `max_total_join_rows`
  also count the N3 text engine's search work: every backward-rule attempt, facts
  tried inside a proof, formula matching, data-list walks, regex compilation and
  search, premise atoms by the size of their operands, and nested closures.
  `ClosureLimits::deadline` is read during that work as well as between rounds. The
  default limits count none of it.

- **sparq-server:** `ServerConfig::solid_authz_trust_auto_budget` records automatic
  or explicit combined-budget selection. The default infers it from the existing
  limit and transport settings; embedders can also choose it explicitly.

- **sparq-server:** a sole trust-limit environment override retains the legacy
  signature/pair ceiling and derives its companion verification allowance from
  the transport limit. Explicit paired overrides remain independent.

- **sparq-server:** combined trust pricing includes public-key decoding and each
  credential's canonicalize-and-commit before admission. Its default allowance
  accommodates the existing rule/credential and certification boundaries, while
  the original pairing allowance remains independently enforced.

### Fixed

- **sparq-server:** code-built configurations that set only the existing trust
  pair limit retain its legacy signature/pair meaning. Explicit combined limits
  remain available through the automatic-budget setting.

- **sparq-core:** bounded parallel dataset ingestion retains source-occurrence
  accounting for duplicate rows and resumes syntax diagnostics at the incomplete
  statement, preserving earlier charges without parsing the accepted prefix again.

- **sparq-server:** trust budget finalization applies to code-built configurations
  as well as environment loading, and preserves explicit combined limits.

- **sparq-server / sparq-mcp:** eligible larger bounded datasets retain the ordinary
  parallel loader before bulk admission. Accepted group inputs share the
  loader's rejection analysis and generation cache. Generated trust text is
  charged before each retained fragment.

- **sparq-server / sparq-mcp:** stateless authorization parsing and Solid group
  writes use the request ledger; MCP message limits apply before JSON parsing.
  Dataset ingestion, assembled authorization input and policy phases retain
  separate accounting scopes. Resource pruning preserves the request deadline
  without spending the input enumeration allowance again. Group writes meter
  only documents read by accepted WAC controls.

## [0.1.9] - 2026-12-19

A patch release that makes the published `@sparq-org/sparq` wasm and wasm-node bundles
evaluate REGEX/REPLACE, the hash builtins, NOW/RAND/UUID/STRUUID and the `xsd:date` cast. It
also carries every change merged since 0.1.8, listed below. This entry does not mean the
release is published: verify the tagged run and every registry and release artifact.
crates.io publication still waits on the bootstrap.

### Added

- **@sparq-org/sparq (wasm, wasm-node):** the published bundles now evaluate
  `REGEX`/`REPLACE`, `MD5`/`SHA1`/`SHA256`/`SHA384`/`SHA512` and
  `NOW`/`RAND`/`UUID`/`STRUUID`. New opt-in features: `sparq-wasm` `digest` and
  `volatile-builtins`, and `sparq-engine` `wasm-volatile-builtins`, which reads
  the clock from the host `Date` and entropy from `crypto.getRandomValues`. The
  lean bundle is unchanged.

- **sparq-engine:** the `xsd:date` constructor cast. A string must be a valid
  date lexical; a dateTime keeps its local date and timezone.

- **sparq-core:** `decimal_needs_exact_comparison` checks decimal precision and
  magnitude. `numeric_literal_f64` converts validated literals for approximate summaries.

- **sparq-lws-core (LWS):** `SOLID_SERVER_LWS_MOUNT_BASE_PATH` opts the native
  listener into mounting at the path in `SOLID_SERVER_BASE_URL`; the default
  remains storage-relative routing behind a prefix-stripping proxy. The bare
  mount root redirects with `308` to its trailing-slash URL, preserving the query.
  Paths outside the mount, dot segments after the prefix, and protected-resource
  metadata paths under the storage prefix return `404`; origin-level discovery
  stays unchanged. Unrecognized non-empty switch values fail startup.

- **sparq-lws-core:** lifecycle starts establish a writer epoch before intent recovery.
  HTTP index updates carry that epoch alongside their per-operation nonce guards.
  In-memory and embedded clients need no durable epoch. The HTTP backend remains
  refused for LWS because it does not assure exclusive index ownership.

### Fixed

- **sparq-server / sparq-engine:** the server's default build enables the equality-FILTER
  value join. `FILTER(?a = ?b)` across otherwise disconnected pattern groups (the SP2Bench
  q05a/q12a shape) runs as a hash join under the query deadline instead of a cross product,
  including for ASK and LIMIT. The join polls the deadline and cancellation flag; a row or
  byte budget still selects the original plan.

- **sparq-core / sparq-engine:** the numeric cache skips decimals that can lose
  precision or underflow, so FILTER agrees with BIND (#7322). Opening an older
  numeric cache rebuilds it in memory from the dictionary.

- **sparq-lws-core:** embedded and HTTP read plans bound query depth for long
  paths. Short walks use balanced constant-graph branches; longer walks retain
  the VALUES plan. Embedded reads retain one actor snapshot; both clients retain
  metadata validation and candidate order.

- **sparq-lws-core:** an insert that races a fold retries once with the same blob
  when the index records the original key as the current key's direct fold
  predecessor. Other inserts can change the validators before or after the fold.
  A failed fold switch briefly defers another attempt on that snapshot. Insert-only
  PATCH without Read uses atomic child creation and appends if another writer wins.

- **sparq-lws-core:** metadata writes, resource deletes, containment removals and
  append/fold publication use fenced HTTP updates. Resource deletion detaches its
  parent edge in the same write.
  Journals retain unsettled write and metadata-delete fences through rollback and
  commit, including removal of legacy membership edges. Regression coverage checks
  that unsettled rewrites retain their fence and candidate bytes.
- **sparq-lws-core (LWS):** authentication challenges for paths without dot segments
  name RFC 9728 metadata for the requested resource or service endpoint, preserving
  encoded paths and trailing slashes.
  Paths with literal or percent-encoded dot segments retain storage-root metadata in
  challenges, and their derived metadata paths return `404`. Metadata is served
  independently of resource existence and caller identity. Linkset
  edits that change `up`, and content replacements with `Prefer: set-linkset` that change it,
  return `409 Conflict` before writing when they declare a different parent; plain content
  replacements leave `up` unchanged. Quiet container listings run concurrently. A listing
  that encounters a busy member or detects an overlapping change is redone once under the
  exclusive container lock. If the server cannot acquire that lock within the usual lock
  wait, it returns `503` with `Retry-After`. Storage descriptions also link the root
  container type.
  The builtin LWS.net ratchet checks exact expected failure names and requires their removal when they pass.

### Changed

- **sparq-core:** `Graph::has_high_precision_decimal` is renamed to
  `Graph::has_decimal_needing_exact_comparison` to reflect the magnitude guard.
  The former name remains available as a deprecated forwarding alias.

- **sparq-lws-core:** insert-only LDP PATCH without Read stores inserts beside a
  Turtle, N-Triples or N-Quads document and returns `204` with no Location or ETag
  for both append and creation. Other stored types remain refused from index
  metadata; creation still requires Append on the container. New public
  `Store::append` and `SparqClient::publish_append` support
  merged reads, replacement, put-back and reclamation. Reader-triggered folding uses
  `SparqClient::fold_appends` to replace a matching snapshot with merged bytes while
  preserving its validators. `SparqClient::fold_successor` lets a pending insert
  retry after a direct fold. The public `store::APPEND_FOLD_THRESHOLD` sets
  when readers attempt a fold. Merged snapshots are cached and insert fetches overlap.
  `store::append_dir` names an insert directory, and
  `SparqClient::begin_reclaim_with_appends` reports its presence with a reclaim claim.
  The public SPARQL helpers include `sparql::select_append_receipt`,
  `sparql::p_append_seq` for the sequence predicate, and
  `sparql::select_reclaim_with_appends`. `update_put_meta` and
  `update_put_meta_fenced` now write `appendSeq 0`.
  Individual inserts and layout-only folds do not create history versions.
  The wasm persistence journal
  records and replays stored inserts.
  **Breaking:** `ResourceMeta` gains the public `append_seq: u64` field; downstream
  struct literals must initialize it. Insert-only PATCH creation without Read
  changes from `201 Created` to `204 No Content`. Insert-only PATCH on a container by a writer
  without Read now returns `403` (`401` for anonymous callers), whether present or
  absent. All `If-Match` and `If-None-Match` headers on that path require Read,
  including `*`. The unused metadata-only `bump_append` API has been removed.
  `Store::create_in_container_if_absent` and `SparqClient::create_child_if_absent`
  expose conditional creation to storage adapters.
- **Breaking — sparq-lws-core:** the public `update_create_child_fenced` and
  `update_delete_container_if_empty_fenced` builders take an `epoch` parameter after
  their nonce. Other public `*_fenced` builders also require the epoch. The internal
  `fence_guard` takes `Option<u64>` in place of a boolean; `None` selects an unfenced
  update. `update_begin_epoch(epoch, owner)` records the start's owner nonce alongside
  the epoch. HTTP updates carrying a superseded epoch are reported as refused.
  Confirmed completion markers and delete receipts are removed with best-effort cleanup.

- **Release cadence guard:** the one-release v0.1.8 exception is removed now that v0.1.8 is
  out; only the v0.1.3 recovery evidence can shorten the 24-hour minimum again.

## [0.1.8] - 2026-11-05

Patch release that publishes `@sparq-org/sparq` with `checkOwlDl` (its 0.1.7 npm publish
stopped at `npm ci`) and fixes that release path. Publication is not implied by this entry;
verify the tagged run and every registry and release artifact. crates.io publication still
waits on the bootstrap. npm users of `@sparq-org/sparq` move from 0.1.6, so they also get
every 0.1.7 change listed below.

### Added

- **@sparq-org/sparq:** `checkOwlDl(tbox, abox?, options?)`, `store.checkOwlDl` and
  `openOwlDlSession()` for OWL 2 DL consistency, profile checking and classification, backed by
  a separate `wasm-dl/` bundle loaded on first use. They were in the 0.1.7 source but reach npm
  first in this release.

### Changed

- **Release cadence guard:** a maintainer-authorized, one-release exception admits v0.1.8
  directly after the exact v0.1.7 tag, with pinned tag evidence and definitive crates.io
  absence, because v0.1.7's `@sparq-org/sparq` npm publish failed. All other versions keep
  the 24-hour minimum.

### Fixed

- **npm release:** v0.1.7's `@sparq-org/sparq` npm publish stopped at `npm ci`
  (`@sparq-org/solid-server`, `@sparq-org/eyereasoner-compat` and PyPI `sparq-rdf` 0.1.7 did
  publish). The publish npm (11.x) refuses a `package-lock.json` that cannot satisfy every
  manifest, and `@sparq-org/solid-server` pinned its native platform packages at a version npm
  did not have, so the lock could not record them. The source manifest no longer pins them;
  `publish.yml` adds the pins only in a dispatch that publishes those packages first. The `js`
  workflow now runs `npm ci` with the publish npm on PRs that touch an npm workspace manifest
  or the lock. `@sparq-org/solid-server@0.1.7` carries those unsatisfiable pins: it installs,
  but an npm 11 `npm ci` of a project locked to it fails, so use 0.1.8.

## [0.1.7] - 2026-11-04

Patch release carrying the exact SHACL numeric range comparison (#7294) and the changes
merged since 0.1.6. Publication is not implied by this entry; verify the tagged run and
every registry and release artifact. crates.io publication still waits on the bootstrap.

### Added

- **@sparq-org/solid-server:** native Solid (`--native`) and LWS (`--protocol lws`) launch
  modes that run the `sparq-lws-core` executable from an optional
  `@sparq-org/solid-server-native-<platform>` package (#7248). Those platform packages are not
  on npm yet, so in 0.1.7 the npm install serves the WebAssembly mode only and the native
  modes report the missing package. To run the native server in 0.1.7, run `sparq-lws-core`
  directly (a source build or the `ghcr.io/sparq-org/sparq-lws-core` image) instead of
  through the npm CLI.
- **sparq-core / sparq-engine:** durable UPDATE journals now record named-graph creation and
  removal alongside triple changes, with ordered replay and support for the previous journal
  format. Hardens named-graph layout recovery alongside directory ownership support:
  stable manifest slots, checked allocation and cleanup, complete durability barriers, and
  shared write refusal after indeterminate log writes. Removing a child from the attached
  in-memory set no longer removes its on-disk manifest entry; durable drop methods change the
  persisted set. Read-only opens leave undeclared slots alone; writable cleanup failures warn
  with the affected path. Cleanup follows opening the complete declared tree and preserves
  separate stores and held descendant locks. Journal format upgrades use durable file
  publication. Invalid declared layouts leave slots intact, and linked named-graph
  containers are refused before cleanup or batch-drop publication.
- **sparq-core (`mmap`): one writer per store directory.** A store is locked while a graph is
  open from it: `<dir>.lock` beside the directory, taken when it exists or can be created, then
  `sparq.lock` inside it, always, in that order, by every opener. A second writable open, save,
  build or compaction of the same store fails at once (`WouldBlock`) instead of corrupting it;
  `Graph::open_read_only` opens share the lock with each other. A store whose parent directory
  is not writable (a mount root, say) still opens, writable or read-only, held by its inside
  lock alone; a compaction, vacuum or restore there (they rename the directory) is refused with
  an error naming the parent. Compaction and restore swaps stage the new base under a recorded
  staging name, recover an interrupted swap at once, and roll back on a failure; a swap that
  can neither complete nor roll back freezes the graph: `Graph::is_frozen` reports it, every
  write is refused, and the embedded LWS store and the Python `Graph` (`frozen` property) report
  it as an error instead of serving it. New: `Graph::open_read_only`, `Graph::restore_in_place`,
  `Graph::is_backed_by`, `Graph::check_writable`, `Graph::is_frozen`, `Graph::into_dict`, and
  `dir_lock::{store_root, is_inside_store, is_reserved_store_path}`.
- **sparq-cli:** output files (`--out`, `reason`, tabular conversions) are written under a fresh
  name beside the target and renamed into place; an output path that names a store, a path
  inside one or a reserved name (lock files, in any letter case) is refused (exit 2), and a
  symbolic link is followed to the file it names, which is the file replaced.
- **sparq-zk-compose (`dual-leaf`):** complete dispatch coverage for the V2 component-witnessed
  scan `(1,16,4)` and join `(16,16)` members with dedicated `CircuitId` variants.
  V2 ids are legal only under `DualLeafV2`. Checked constructors, serde and package-name
  parsing refuse uncompiled V2 shapes. Canonical VK selection uses the dedicated packages.
  Extended-fragment and value-FILTER refusals remain closed. Experimental and unaudited.

- **sparq-zk / sparq-zk-compose (opt-in `dual-leaf`):** `DualLeafV2` routes all six value lanes,
  and the host builds every lane's value-lane sub-proof inputs from typed operands.
  `dual_leaf_v2::is_hookable_datatype` and `encode_literal` now route `xsd:boolean`,
  `xsd:dateTime` and `xsd:date` as well as `xsd:integer`, `xsd:decimal` and `xsd:double`, so a
  graph committed under `DualLeafV2` carries a real value hook, under that datatype's own lane
  constant, for every literal on them — which is what a value-lane FILTER member needs the
  committed leaf to be. Two deliberate consequences. The three newly routed lanes inherit the
  fail-closed ingest rule, so any lexical outside their §13.2 value domain (non-canonical spellings such as
  `"1"^^xsd:boolean` or a `24:00:00` instant, and also XSD-canonical forms the domain excludes:
  an untimezoned or non-`Z` `xsd:dateTime`/`xsd:date`, or more than three fraction digits) now fails the WHOLE commitment instead
  of taking the degenerate string lane. And **a V2 commitment over a graph that CONTAINS a
  literal on one of those three lanes changes**; every leaf on the three already-routed lanes,
  every degenerate string-lane leaf, every IRI and blank-node leaf, and the whole-graph
  commitment over a graph of only those are BYTE-IDENTICAL, pinned by a fixed vector captured
  before the change. `DualLeafV1`'s routing is unchanged, so an already-issued V1 graph is
  unaffected. Beside this, `build::build_filter_value_dl_{int, f64, decimal}(&Literal, FilterOp,
  bound: &Literal)` complete the V2 builder set next to the existing `_bool` / `_datetime` /
  `_date` entries, over ONE shared assembly: both operands go through the lane's own
  `dual_leaf_v2` encoder, the COMMITTED literal's lane constant is carried, and the disclosed
  verdict is COMPUTED by that member's host verdict mirror (`build::integer_verdict`,
  `build::double_bits_verdict`, the shared `build::signed_epoch_verdict`) rather than taken from
  the caller. The decimal lane rescales the FILTER constant to the committed literal's scale
  EXACTLY — never rounded — refusing an inexact or overflowing rescale with
  `BuildValueDlV2Error::DecimalScaleNotRepresentable`, through the same two functions
  `value_pin` pins with. `BuiltFilterValueDlNumeric::lane_proof` feeds the checked typed prove
  entry, so the `Prover.toml` is rendered from validated typed fields and never from caller TOML.
  Every lane's builder output satisfies `value_pin::check_value_lane_pin` for the matching typed
  FILTER, and changing any single pinned field of it — member, lane constant, op, bound, verdict
  — is refused with that field's own `PinError`. **The value-lane verifier gates are UNCHANGED
  and still CLOSED:** `verifier::prefilter_manifest_structure` refuses every value-lane sub-proof
  at stage 0 with `CheckError::ValueLaneSubProofNotAccepted`, the stage-2 operand match,
  `filter_edge_true` and `encode_pattern_slot` are untouched, and a test asserts per lane that a
  manifest assembled entirely by these builders is still refused. Host-side Rust only; no `.nr`
  source changed. Research grade, NOT externally audited (`sq-qhy4`); the value lanes carry the
  #769-accepted INV-VL downgrade (CR-G8). No soundness or privacy claim.
  <!-- privacy-claims-allow: opt-in host routing + build helpers; the INV-VL downgrade and the external audit are framed as OPEN obligations; the verifier gates are stated as unchanged and closed; asserts no soundness/privacy property; sq-qhy4 / CR-G8 -->

- **sparq-zk-compose:** verifier-side **authenticated commitment method**. The verifier no longer has
  to assume which commitment method a committed graph was made under, and it does not read one from
  the manifest either — it RECOVERS it from the issuer signature. `method_auth` builds one candidate
  signed message per `CommitmentMethod::recognised()` method from values the verifier already
  established (the commitment, the issuer-attested salt, the issuer-bound status reference, and the
  attested holder digest when the attestation is holder-bound) plus the method-UNBOUND message, and
  `classify` reports which one the presented signature verifies over: `AuthenticatedMethod::Bound(m)`
  or `AuthenticatedMethod::Unbound`. `MethodPolicy` is the relying party's decision over the answer,
  carried on the external trust anchor as `KeySet::with_method_policy` (the
  `with_hidden_issuer_depth` precedent, so no public verifier signature changes):
  `MethodPolicy::current()` is the default, `require_method_bound()` refuses an attestation that binds
  no method (`CheckError::MethodNotAuthenticated`), and `admit_legacy_dual_leaf_v1()` is the
  written-down opt-in for an attested superseded method (refused otherwise with
  `CheckError::MethodNotAdmitted`); more than one method's message verifying is
  `CheckError::AmbiguousMethod`. For a HIDDEN-ONLY commitment the method is selected by the hidden
  entry's declared `message`, which must EQUAL one of the candidates — a value matching none of them
  is refused with `CheckError::HiddenIssuerMessageMismatch`, and the policy applies to the method the
  hidden-issuer proof is then required to bind. Every entry over a hidden-only commitment is checked,
  and they must all select the same candidate, so the message check does not depend on the order
  the entries are listed in. New PRESENTATION message shapes and signers in `sparq-zk`, each under its own
  domain tag: `sig::presentation_message_with_status_and_scheme` (`ZKSIG_M5`, for a bearer
  attestation) and `sig::commitment_message_with_holder_and_scheme`
  (`ZKSIG_M4`, the one shape binding both a holder key and a method), signed with
  `SecretKey::{sign_presentation_with_status_and_scheme, sign_commitment_with_holder_and_scheme}`. A
  REGISTRY entry's own `ZKSIG_M3` signature is deliberately NOT a presentation attestation — recording
  a commitment in an issuer's registry is a separate statement from authorising its presentation, so
  presenting one as a clear attestation reports `CheckError::InvalidIssuerSignature`. Back-compatible
  with ONE qualification, about the declared `message` of hidden-issuer entries: a hidden-issuer entry's declared `message` was previously not read at all,
  and over a hidden-only commitment it is now required to equal a verifier-built candidate (for every
  entry over that commitment), so a hidden-only manifest whose declared message is empty,
  not decodable as a field element, or unmatched is now refused with `CheckError::HiddenIssuerMessageMismatch`;
  a refusal of a malformed hidden-only manifest may also be reported earlier, in the pre-filter, than
  it was before. The hidden-issuer stage likewise requires EVERY entry's declared `message`, including
  one over a commitment that also has a clear attestation, to equal the message its proof is checked
  against, and that check may now be reported ahead of an entry's depth or proof refusal. Otherwise
  every manifest that verified before still verifies under the default
  policy — an attestation over the method-unbound `ZKSIG_C3`/`ZKSIG_C4` message authenticates as
  `Unbound`, which the default policy accepts, and a bad signature still reports
  `CheckError::InvalidIssuerSignature`. The newly accepted manifests are only those carrying an
  issuer signature over a method-bound PRESENTATION message (`ZKSIG_M5`/`ZKSIG_M4`). Not externally
  audited (sq-qhy4); no soundness or
  privacy property is claimed.
- **sparq-zk:** `verify::fragment_typed_filters` re-derives a query's FILTER obligations keeping each
  constant as the typed `oxrdf::Literal` the query spells (`verify::TypedQueryFilter { variable, op,
  constant }`), for a relying party that needs the constant's datatype and lexical form rather than a
  `u64`. It shares one private walker with `fragment_filters`, whose behaviour and error strings are
  unchanged (a regression test asserts the messages verbatim), and widens the datatype axis only: the
  admitted comparison shape is still `?var op <literal>` after the `const op ?var` flip, with
  everything else fail-closed. Also `commit::CommitmentMethod::recognised()`, the enumeration
  counterpart of `from_scheme_iri`.
- **sparq-zk-compose:** `value_pin` holds the relying party's **pinned value-lane inputs** for the
  dual-leaf lanes (OFF-by-default `dual-leaf` feature): given an authenticated `DualLeafV2` method and
  a typed query FILTER, `expected_value_lane` / `check_value_lane_pin` state what a value-lane
  sub-proof's member, lane constant (for the decimal lane, the scale it names), op, bound and verdict
  would have to be, each equality failing closed with its own `PinError`; `scan_method` requires every
  commitment a scan draws from to have authenticated the same method, and `check_lane_routed` refuses
  a lane the whole-graph commitment builder does not route. **The value-lane verifier gates stay
  CLOSED:** the unconditional stage-0 `CheckError::ValueLaneSubProofNotAccepted` refusal is unchanged
  and still first, the stage-2 binding-edge operand match and `filter_edge_true` are untouched, and a
  manifest every one of whose pins holds is still refused (a test asserts exactly that). Computing a
  pin is not enforcing one; the gate-opening change is separate. Research-grade, not externally
  audited (sq-qhy4); the value lanes carry the #769-accepted INV-VL downgrade (CR-G8).
- **sparq-zk:** `dual_leaf_v2` is a second dual-leaf commitment method (`CommitmentMethod::DualLeafV2`,
  scheme IRI `https://sparq.dev/ns/zk#poseidon2-dualleaf-v2`) behind the OFF-by-default `dual-leaf`
  feature. It keeps V1's leaf shapes and re-derives the constants: lane constants in BLAKE3's
  key-derivation mode over the length-framed `(datatype IRI, lane params)` pair, the degenerate fold
  left in the plain mode, and a `value_none()` re-derived until it falls outside the reachable
  value-handle band, which `is_in_handle_band` decides and a test asserts — the checkable invariant
  `research/zk-field-native-encoding.md` §14.1 asks for, discharging that reserved-tag requirement on
  the HOST side. The in-circuit half landed with the component-witnessed members in the entry below: the
  `zk/dual-leaf-v2` Noir library mirrors the sentinel and its band check, and
  `compose_core::dual_leaf_v2_leaf` applies it at the `scan_v2dl_*` / `join_eq_v2dl_*` witnessed
  component sites, which no `CircuitId` names. On the value-lane FILTER members a sentinel is
  still refused only because their `u64` range decomposition cannot represent it. V1's constants, vectors and public API are
  unchanged and V1 stays recognised and verifiable, but it is no longer production-selectable. The
  §14.1 `LANG_NONE` separation is asserted on the host side only (see the hardening entry below). Both versions carry the same #769-accepted INV-VL
  downgrade; not externally audited (CR-G8 / sq-qhy4).
- **sparq-zk-compose:** `filter_value_dl_bool` is the `DualLeafV2` `xsd:boolean` lane's dedicated
  member — `filter_value_dl_int`'s public layout field-for-field, plus in-circuit constraints that the
  witnessed `VALUE_HOOK` and the public bound lie in `{0, 1}`, so a handle the integer member's `u64`
  range decomposition admits is refused by the relation. Wired through `CircuitId::FilterValueDlBool`,
  `ProofInputs::FilterValueDlBool`, `manifest::boolean_lane_const_v2`,
  `build::build_filter_value_dl_bool`, `toml::filter_value_dl_bool_prover_toml`, the verifier's
  public-input reconstruction and the dispatch matrix. The `DualLeafV1` boolean lane keeps sharing the
  integer member, unchanged. The boolean, dateTime and date lanes have V2 builders; the integer,
  decimal and double lanes have V2 host encoders and V2 renderers but no V2 `build` helper yet. No
  soundness or privacy claim.

- **sparq-zk-compose (opt-in `successful-results`):** METHOD-BOUND successful-result issuance,
  added beside the retained contract rather than replacing it. Two new members,
  `result_v5_k1_n16_p3_r4_f0_d10` and `result_v5_k2_n16_p3_r4_f0_d10`, compile a new
  `compose_core::result_m5::result_check_m5` relation that folds the METHOD-BOUND presentation
  message `sig::presentation_message_with_status_and_scheme(root, salt, status_ref,
  scheme_iri_to_field(CommitmentMethod::StringCanonicalV1.scheme_iri()))` (`ZKSIG_M5`), so the
  issuer attests the string-canonical commitment METHOD and not merely the commitment. The scheme
  digest is a compile-time constant of the relation, so the public ABI is the version-1 f=0 one
  unchanged and the verifier's public-input reconstruction does not move. `prepare_result` selects
  these members by default at one or two credentials with no private predicate and status depth 10,
  and refuses any other bucket by name instead of silently issuing a method-unbound proof.
  `compose_core::result` and `compose_core::result_public` are byte-for-byte as they were, so every
  shipped version-1 to version-4 member keeps its compiled circuit, ABI and verification-key bytes
  and the fixed-foundation rebuild check passes unchanged.
  `crates/sparq-zk-compose/tests/result_scheme_pin.rs` pins the new relation as the legacy one with
  only the signed message substituted, with a control test that the substitution does change it.
  Gate-count baselines and the constraint-count pack cover the two members. Research grade, NOT
  externally audited (`sq-qhy4`). No soundness or privacy claim.
  <!-- privacy-claims-allow: describes an added method-bound relation and its retained legacy contract; the external audit is named as an OPEN obligation and the downgrade is written down; asserts no soundness/privacy property; sq-qhy4 -->

### Changed

- **Breaking — LWS capacity refusals:** subscription and access-request bounds now return the
  same `429` response; service-pool exhaustion returns that response instead of `507`.
  General storage refusals retain `507`. The new public `ServerError::ServicePoolFull`,
  `BlobError::ServicePoolFull` and `SparqError::ServicePoolFull` variants require downstream
  exhaustive matches to handle them. Notification recipients are selected on
  a task the write response never awaits, using the subscriptions, grants and resource state
  captured at commit.

- **Breaking — sparq-lws-core:** LWS resource DELETE requires Read for `If-None-Match: *`.
  A non-reader's data DELETE with `If-Match: *` is treated as unconditional: settled present
  and absent targets answer `204`, subject to the same full-budget and set-aside-parent checks.
  Other `If-Match` values on DELETE, including malformed or empty lists, require Read too.
  POST with either bare `*` works without Read. Concrete tags and
  applicable dates require Read on every method. LDP exempts bare `*`, and LWS service
  containers retain their existence-only handling. Conditional POST to the storage root
  needs no Read when `Accept` selects its public description.
- **Breaking — sparq-lws-core:** `Store::lifecycle` is required and returns `Arc<Lifecycle>`;
  `CompositeStore` clones share it. `SparqClient::reset_marker` requires a lifecycle guard;
  wrappers must forward it, or a marker reset is refused by the trait default.
- **sparq-core (BREAKING API):** `Graph::dict` and `Graph::store` are no longer public fields;
  read them with `Graph::dict()` / `Graph::store()`, and take the dictionary out with
  `Graph::into_dict()` (rebuild with `Graph::from_parts`). These openers and writers of a
  store's files became crate-internal, so a store's files are reachable only through the
  locked `Graph`: `Dict::{save, save_mmap, open_mmap, fork}`, `TripleStore::{open, save,
  save_compressed, save_pred_stats, fork}`, `compress::CompressedPermWriter::{create, create_with,
  finish}`, and `extsort::{spill_run, kway_merge, kway_merge_compressed, external_sort,
  external_sort_compressed, map_perm}`. Migration: open, save and build through `Graph`
  (`Graph::open`, `Graph::save`, `Graph::build_external*`), fork through `Graph::fork`, and restore an
  open store with `Graph::restore_in_place` (`Graph::restore_into_durable` refuses a directory a
  graph is open from).
- **Breaking — sparq-zk-compose:** `CircuitId::package()` now returns
  `Result<String, CircuitIdError>`. `ProofManifest::to_json()` and
  `FragmentManifest::to_json()` now return `Result<String, serde_json::Error>`;
  hand-built uncompiled V2 ids return an error instead of panicking.
  With `dual-leaf`, opaque scan/join ids are refused under `DualLeafV2`;
  use the dedicated V2 component-witnessed ids instead.
- **sparq-zk-compose (`dual-leaf`):** restore the explicit `admit_unbound()` downgrade:
  all-Unbound sub-proofs resolve as `StringCanonicalV1`, matching pattern encoding.
  Opaque scans/joins remain legal; mixed Unbound + Bound sub-proofs remain refused.
  Under `admit_unbound` the commitment is ASSUMED string-canonical; nothing checks it.
  The downgrade is sound only if the issuer signed unbound messages over
  string-canonical commitments alone. A dual-leaf commitment signed unbound cannot
  use the V2 members, and its opaque presentations are not sound.
  Orphan sub-proofs still require method-independent members.

- **sparq-zk-compose:** the verifier now selects each sub-proof's circuit member — and therefore
  its canonical verification key — from the AUTHENTICATED commitment method of the commitments
  that sub-proof is bound to, instead of from the manifest's declared `CircuitId` alone. The
  method is derived per sub-proof: a `Scan` (and an `extended-fragment` `PathReach`) resolves
  every commitment in its own `commitments` vector, a `JoinEq` resolves the ENDPOINT commitments
  of every declared `JoinEdge` that covers it (`sub_proofs[edge.scan_a].commitments[edge.graph_a]`
  and `sub_proofs[edge.scan_b].commitments[edge.graph_b]`) rather than its own prover-declared
  `commit_a`/`commit_b`, and a `Filter*` member inherits the method of the source scan of every
  validated binding edge that binds it; all of them must agree. The declared id is resolved through the
  `(commitment-method x circuit)` dispatch matrix (`dispatch::resolve_circuit`, opt-in behind
  `dual-leaf`) and only the resolved member is used. Five new fail-closed refusals:
  `CheckError::MemberNotLegalForMethod` (the member is not legal for that method),
  `CheckError::SubProofMethodUnresolved` (no single method could be derived — differing methods
  across bound commitments, a mixture of attested and unattested ones, an unparseable bound
  commitment, or a sub-proof with no derivable method whose member is not legal under every
  admissible method), `CheckError::SubProofCommitmentNotAuthenticated` (a bound commitment is
  ABSENT from the authenticated map, so nothing was authenticated for it at all),
  `CheckError::AuxiliaryMemberIdInSubProof` (a manifest sub-proof declares an id that belongs to
  one of the auxiliary bb roles below) and `CheckError::MemberNotForFixedRole`. Absence from the
  authenticated map is NOT read as `Unbound`: it is refused by name. Under the explicit
  `admit_unbound()` downgrade, a sub-proof all of whose
  bound commitments authenticate as Unbound resolves as `StringCanonicalV1`:
  opaque scan/join members remain legal. Under `admit_unbound` the commitment is
  ASSUMED string-canonical; nothing checks it. The downgrade is sound only if the
  issuer signed unbound messages over string-canonical commitments alone. A dual-leaf
  commitment signed unbound cannot use the V2 members, and its opaque presentations
  are not sound. Under the default policy,
  unbound attestations are refused upstream. Under `dual-leaf`, orphan sub-proofs require
  method-independent members; without it, they retain their declared member.
  A sub-proof bound to a commitment covered only by a hidden-issuer
  proof defers its resolution until after `bind_hidden_issuer_attestations`, so a candidate
  method is never read as authenticated. The five auxiliary bb gates (hidden and fully-hidden
  revocation, hidden issuer, holder PoK, holder set) are method-independent by construction —
  their member is fixed by the relying party's own policy or registry and declared nowhere in the
  manifest — and each now selects it through a named per-role fixed-member path that refuses any
  id outside its own role. This adds refusals and no acceptance. **Behaviour change:** a manifest
  whose sub-proof binds commitments that authenticated different methods, or a mixture of
  attested and unattested ones, used to be accepted and is now refused. For a `Scan` that is
  narrower than it sounds: `CheckError::ScanPatternMethodsMixed` already refused commitments
  whose methods disagree on the pattern-constant ENCODER, so what is newly refused there is the
  pairing of a method-UNBOUND commitment with a `StringCanonicalV1` one, which share one encoder.
  A `Filter*` and a `JoinEq` had no such check. An edge-less FILTER over a member legal under
  every admissible method still verifies. **Scope:** method folding and both resolution
  passes now run in every build. The dispatch matrix and `MemberNotLegalForMethod` remain
  behind the OFF-by-default `dual-leaf` feature. Without it, a successful fold retains the
  declared member under the existing method-policy and encoder checks. The other four
  refusals above, the stage 2g′ endpoint gate, `CheckError::JoinProofNotBoundToAnEdge`,
  `FixedMemberRole` and its per-role selection path are unconditional.
  Not externally audited (sq-qhy4); no soundness or privacy property is claimed as
  achieved.

- **sparq-zk-compose:** the hidden-join gate's ENDPOINT half now runs in BOTH stage-1 regimes.
  `bind_joins` enforces two separable things — the endpoint resolution plus commitment-matching
  (each declared `JoinEdge`'s join proof must carry public `commit_a`/`commit_b` byte-equal to the
  two referenced scans' `commitments[graph_*]`), which reads only the manifest, and the slot
  binding, which re-derives the query's patterns. The first is now its own gate
  (`bind_join_endpoints`, stage 2g′) and is no longer deferred with the second in the
  `extended-fragment` regime; only the slot binding and the N-way chain check remain deferred
  there (sq-1zf94). It is also what the `JoinEq` member resolution above reads its endpoints from.
  **Behaviour change (`extended-fragment` only):** a declared hidden `JoinEdge` whose join proof
  names commitments other than its endpoint scans' is now refused
  (`CheckError::JoinCommitmentMismatch`) instead of standing as a prover-declared linkage, and a
  hidden join one of whose endpoints is a bounded-path (`PathReach`) sub-proof rather than a
  `Scan` is refused fail-closed (`CheckError::JoinEdgeKindMismatch`). The flat regime's ENDPOINT
  verdicts are unchanged — it already ran that half of the gate — but see the coverage rule
  below, which is new in both regimes. In BOTH regimes and in EVERY feature state, a
  `JoinEq` sub-proof that no `JoinEdge` names is now refused
  (`CheckError::JoinProofNotBoundToAnEdge`): its `commit_a`/`commit_b` were free of the manifest's
  declared linkage, and no later gate read them. Adds refusals and no acceptance.

- **sparq-zk-compose (opt-in `extended-fragment`):** the extended-fragment verifier now REFUSES
  the query/presentation shapes it does not discharge, instead of accepting them.
  (1) A query one of whose re-derived branches carries a `FILTER` is refused by the routing gate
  (`FragmentDispatchError::FilterNotDischarged { branch, filters }`): the flat FILTER obligation
  lives in `bind_query_correctness`, which this regime skips, and nothing on this path reads
  `FragmentBranch::filters`, so an accepted presentation would have answered the query as though
  the FILTER were absent. Checked over EVERY branch, attributed or not; the branch-local typed
  FILTER obligation that would lift it does not exist yet.
  (2) A `VALUES` cell now constrains its variable whether or not that variable is PROJECTED:
  `bind_fragment_join_coherence` merges every selected non-`UNDEF` cell — re-encoded by the
  verifier from the query text, never a prover encoding — into the branch coherence map before
  the atoms are read, so the scan slot or `PathReach` endpoint carrying the variable must equal
  it. `bind_fragment_solution` still binds only the PROJECTED cells, having no disclosed term for
  the rest; before the merge an unprojected `VALUES` variable entered no map at all. Two blocks
  pinning one variable to disagreeing cells is `FragmentJoinError::ValuesCellIncoherent`, a cell
  the verifier cannot re-encode is `ValuesCellUnencodable`, and an atom disagreeing with a seeded
  cell is `Incoherent` against that atom.
  (3) The branch coherence maps refuse a DISAGREEING duplicate rather than overwriting it, so a
  variable occurring twice in ONE atom is compared: a path whose subject and object are the same
  variable (`ASK { ?x <p>+ ?x }`) must carry `src_enc` equal to `dst_enc`, and the two slots of a
  self-joining BGP atom must agree in the selected row.
  (4) `verify_fragment_manifest` refuses a presentation carrying NO `BranchWitness`
  (`CheckError::FragmentNoBranchWitness`): every branch-local layer iterates the witnesses, so an
  empty vector left all four of them with nothing to check and the accept would have rested on the
  crypto stage alone. `dispatch_fragment`'s per-branch ROUTING stays a deliberate no-op over such a
  manifest, since it is also used over stage-1-style presentations; its query-hygiene, FILTER
  and id checks still run.
  (5) A disclosed binding must be BOUND BY THE ATTRIBUTED BRANCH, projected, and unique.
  `bind_fragment_solution` and `bind_fragment_scans` build the re-encoded disclosed map through one
  shared admissibility rule: a branch binds the variables of its pattern `SlotPattern::Var` slots,
  its `path_reach` subject/object positions, and the `VALUES` columns whose SELECTED row carries a
  non-`UNDEF` cell. A disclosed variable outside that set is refused
  (`FragmentSolutionError::SolutionVariableNotBoundByBranch`) — previously a solution could carry a
  variable the attributed branch binds nowhere (the other arm of a `UNION`, a branch with no atoms,
  or a `VALUES` column selected at an `UNDEF` row) and every obligation over it was simply absent.
  A variable the query does not project is refused (`SolutionVariableNotProjected`), and a second
  binding of one variable is refused (`DuplicateSolutionVariable`) instead of silently replacing the
  first, which went unchecked.
  (6) A `VALUES` cell is encoded under the commitment method the branch's scans AUTHENTICATE:
  `bind_fragment_join_coherence` now takes `&AuthenticatedMethods`, resolves one pattern-constant
  encoder across the branch's scans and encodes each seeded cell with `encode_pattern_slot` under
  it, so the cell is comparable to the slots and endpoints it constrains under the authenticated
  method rather than under string-canonical always. A branch whose scans resolve no single method,
  or disagree, is refused (`FragmentJoinError::ValuesMethodUnresolved`). This is a breaking change
  to that function's signature; it is `pub` behind the opt-in feature and has no callers outside
  the crate's own verifier path.
  (7) The lane has ONE encoding policy. `verify_fragment_manifest` reads the authenticated-method
  map BEFORE the first layer that re-encodes a disclosed term and refuses a presentation referring
  to a commitment that authenticated any method other than
  `sparq_zk::commit::CommitmentMethod::StringCanonicalV1`
  (`CheckError::FragmentUnsupportedCommitmentMethod`; a method-UNATTESTED commitment is admitted,
  its pattern encoder being the same one). The layers re-encode a disclosed term with `encode_term`
  — string-canonical — and compare the result against disclosed scan-row slots and `PathReach`
  endpoint encodings, which is coherent only under that method; under another, an HONEST
  presentation would be refused for an encoding mismatch and nothing would be admitted, so the
  combination is refused by name instead. This is a bound on the lane, not a property established
  about any proof, and one coherent policy across all four surfaces is the deferred follow-up. Two
  consequences of reading the map earlier: an unattested or revoked commitment is now reported
  before the disclosed-solution layer rather than after it (both refusals, same accept set), and
  `bind_fragment_join_coherence` stays method-aware for the `VALUES` seed even though the lane
  admits only the one method.
  All of these ADD refusals and open nothing. The feature is OFF by default, so no default-build
  verdict changes with them, and no new dependency is added. Research grade, NOT externally audited
  (`sq-qhy4`). No soundness or privacy claim.
  <!-- privacy-claims-allow: describes added fail-closed refusals on an opt-in research lane, each with the obligation it does NOT yet discharge named; the external audit is restated as an OPEN obligation; asserts no soundness/privacy property as achieved; sq-qhy4 -->

- **sparq-zk-compose (extended-fragment):** a scan attributed to a branch witness must disclose
  at least one ACTIVE row (`FragmentScanError::NoActiveRow`). The scan circuit admits an empty
  result, and a fully ground pattern binds no variable, so the ground-pattern shortcut in
  `bind_fragment_scans` previously accepted a branch over a triple the graph lacks (for example
  `ASK { <a> <p> <b> }`, or a `VALUES`-supplied answer beside a ground pattern). The check now runs
  ahead of that shortcut for every attributed scan. A standalone empty scan proof is unaffected.
  Adds a refusal and opens nothing.

- **sparq-zk:** every query extractor refuses a solution SLICE (`LIMIT` and/or `OFFSET`) at any
  depth, under one shared reason, instead of descending through it: `verify::fragment_query`'s
  top-level modifier peel and its subquery arm, and the flat `verify::fragment_patterns`,
  `verify::fragment_filters` and `verify::fragment_expr_trees` walkers. A proof of this design
  states that a disclosed solution is a MEMBER of the query's answer, and a slice makes that
  unprovable from the disclosed data in both directions: a positive `OFFSET` can empty a
  non-empty answer (`SELECT ?x WHERE { VALUES ?x { <urn:a> } } OFFSET 1` has no solutions at all),
  `LIMIT 0` always empties it, and a `LIMIT` smaller than the answer selects an
  implementation-nondeterministic subset. Peeling the modifier off therefore proved membership in
  the UNSLICED answer and accepted a solution the query text excludes. `DISTINCT` / `REDUCED` are
  still peeled. `sparq_zk_compose::planner` already refused to PLAN a sliced query, so no honest
  consumer in the estate asks for one. Adds refusals and opens nothing.

- **sparq-zk-compose:** stage 2g′ (`bind_join_endpoints`) collects the covered join-proof indices
  in the SAME pass that validates the declared edges, so the coverage rule is a set lookup per
  sub-proof rather than a re-walk of `join_edges` for each one, and the `JoinEq` arm of the
  per-sub-proof member resolution reads a per-manifest index of validated endpoints
  (`JoinEndpointIndex`, built once) rather than re-validating the matching edges for every
  sub-proof it is asked about. Both vectors are prover-controlled, so neither product is a cost a
  presentation can choose any more. No verdict changes: the same edges are validated and the same
  endpoints are read.

- **sparq-lws-core (notifications):** subscription expiry is decided against a durable
  high-water time stored in the index, so a restart with the clock stepped back does not revive
  an expired subscription. On the first start after upgrading, and after a restore that drops
  index-only records, every subscription with an `expires` is removed and its subscriber must
  subscribe again; subscriptions without one are kept. Notifications now start only over a store
  that can raise that time atomically (the in-memory and embedded indexes); `LwsState::new`
  fails over any other. While the time cannot be stored, notification endpoints answer `503`
  and nothing is delivered. A stored time ahead of the clock stands (subscriptions expiring
  before it stay expired); to recover from a clock that jumped forward, correct the clock and
  start once with `SOLID_SERVER_LWS_RESET_SUBSCRIPTION_CLOCK=1` (`LwsConfig::reset_subscription_clock`),
  which, while the state is built, removes every subscription with an `expires` and then stores
  the clock.
  An `LwsState` now holds a lease per store handle (shared by every clone of its store,
  `LwsState::store`, and by any `Tracked` wrapper of one) while it lives: a second `LwsState`
  built over a clone or a wrapper of a running state's store is refused, so a state that replaces
  another must be built after the old one is dropped. A store that keeps no lease of its own
  (`Store::lifecycle` is `None`, as for a plain `CompositeStore`) gets a new one in each
  `LwsState::new`, so two states built over clones of one such store each get their own lease;
  a store opened again separately over the same backend has a lease of its own too. `Store::reset_marker` takes that lease's guard. `Tracked::new` takes its inner
  store's lease and no longer accepts one from the caller, and the store's generic mutators refuse
  an IRI shaped like the stored time, which changes only through `raise_marker` and
  `reset_marker`.

- **sparq-reason (N3 backward chaining):** a variable substitution is cheaper to COPY, with no
  change to any name or answer. The `name -> term` map a premise evaluation and a backward proof
  carry now holds the variable's name as a reference-counted string rather than an owned one, so
  copying a substitution — which the backward path does once per candidate rule site and once per
  solution, the join path once per candidate fact, and a formula multiset match once per pairing
  it tries — no longer allocates a fresh name for every entry it carries. That mattered most where
  the substitution is largest: a backward step's renamed variables stay in the substitution its
  whole subtree inherits, so the copies grew with the depth of the proof in allocation count, not
  merely in bytes. Alongside it, the unification of a backward goal against a rule conclusion
  decides the cases it can decide — the two sides already equal, or either one an unbound variable
  — on BORROWED terms, where it used to resolve and deep-copy both sides every time; only the
  member-wise unification of two compounds still owns its two sides, and only the term actually
  bound is copied. On the FORWARD side, a premise atom's variable names are now minted at most once
  for the whole atom rather than once per candidate fact, so matching a join atom against its
  candidates no longer allocates and frees a name per bound variable per row; a name is minted on
  the first row that actually binds its position, so a position no candidate ever binds costs
  nothing at all.

  **The hasher is unchanged and the amount of hashing is unchanged.** A key is still hashed as the
  variable name's bytes under SipHash, which is what keeps a crafted document from degrading the
  map, and a lookup still computes one hash of the same bytes and lands in the same bucket — one
  lookup per lookup, as before; the saving is in what a copy costs, not in what a lookup costs. No output depends on the
  substitution's iteration order: every reader of a whole binding, including the proof-mode
  tie-break, sorts it or asks a question of every entry. That substitution optimisation
  preserved names, facts, proofs and refusals against its parent (#7080). The later #6943
  correction below changes surviving backward names and their identity keys, `why()` strings
  and `sparq-prov` IRIs; the W3C N3 inference conformance report remains unchanged.

- **sparq-zk-compose / zk (sq-j506, #7121; Noir library #7103):** the `DualLeafV2` **component-witnessed** scan and
  hidden-join circuit members, and a **method-aware** pattern-constant encoder. Two NEW Noir
  members, `scan_v2dl_k1_n16_r4` and `join_eq_v2dl_na16_nb16`, recompute each graph's per-slot
  term encodings from witnessed V2 leaf components through
  `compose_core::dual_leaf_v2_leaf::recompute_term` — applying the reserved-sentinel band check
  and the reserved language-tag check at the witnessed component sites — and then run the
  UNCHANGED `scan_check` / `join_eq_check` bodies. The shipped `scan_*` / `join_eq_*` members and
  the relation sources are byte-unchanged, so existing verification keys and all issued material
  stay valid; each new member's public-input vector is its shipped counterpart's, and the two are
  told apart by their verification keys. `verifier::encode_pattern_slot` now folds a query pattern
  constant with the encoder the scan's AUTHENTICATED commitment method selects, with no fallback,
  and `bind_scan_pattern_methods` adds two named refusals — `CheckError::ScanPatternMethodsMixed`
  (a `K > 1` scan whose commitments select different encoders: one pattern constant cannot match
  two encodings) and `CheckError::ScanPatternMethodNotEncodable`. `verifier::bind_fragment_scans`
  takes the authenticated-method map as a second argument. **Gate order:** the attestation gate
  that authenticates the methods runs AHEAD of the stage-1 query-binding gates, and
  `bind_scan_pattern_methods` immediately after it, so every comparison site reads an
  authenticated map rather than comparing string-canonically whatever the attested method was;
  in the `extended-fragment` regime `verify_fragment_manifest` runs it before
  `bind_fragment_scans`, which is that regime's only scan-slot binding. The gate SET is
  unchanged and every gate still runs, so nothing that was refused becomes acceptable; what
  changes is which refusal is reported first for a manifest that fails both an attestation check
  and a structural check, and that the pattern gates now refuse strictly more. The value-lane and
  V2-scan verifier gates stay CLOSED: nothing becomes acceptable, and every change here only
  adds refusals.
  **BEHAVIOUR CHANGE in a DEFAULT build:** a scan whose authenticated method is `DualLeafV1` or
  `DualLeafV2` is now refused when the `dual-leaf` feature is off, because the host dual-leaf
  encoders are behind that feature and the verifier must not re-check such a scan's pattern
  constants string-canonically. Such a manifest used to be accepted. Research-grade, not
  externally audited (sq-qhy4).

- **sparq-zk-compose (BREAKING for `successful-results` users):** successful-result issuance and
  verification are METHOD-BOUND by default. A method-UNBOUND (`ZKSIG_C3`) credential, which attests
  no commitment method at all, is refused with a named error, and the new
  `ResultPolicy::admit_unbound_legacy` field (a public struct field, so constructing `ResultPolicy`
  requires it) is the written-down opt-in that acts on already-issued unbound material and issues
  through the retained legacy members. It has the same shape and meaning as
  `MethodPolicy::admit_unbound`: under it the commitment method rests on trusted-issuer honesty
  rather than an attestation the circuit recomputes. The signed (`result_v3_*`) and public-pattern
  (`result_v4_*`) families have no method-bound member yet, so they need that opt-in. The
  requirement is ONE boundness check on the SELECTED member, not one arm per contract family, so a
  family added later cannot inherit the legacy behaviour by omission. Each selected
  credential is now witnessed under the message the SELECTED member's relation folds, and an
  incoherent pairing — a method-bound attestation through a legacy member, or the reverse — is
  refused by name rather than witnessed into a proof that could not succeed. Legacy proofs stay
  verifiable; nothing previously refused is admitted.
- **sparq-zk-compose (BREAKING for a relying party on default settings):** `MethodPolicy::current()`
  — the default policy on `verifier::KeySet` — now **REFUSES** a method-UNBOUND commitment
  attestation (`CheckError::MethodNotAuthenticated`) instead of accepting one. A commitment whose
  method is not issuer-attested has no authenticated leaf shape, so there is nothing for a later
  gate to pin a lane constant or a pattern-slot encoding against; refusing it by default is the
  prerequisite that makes an authenticated method something a gate could rely on (sq-j506). A
  manifest whose attestation signs only the `ZKSIG_C3`/`ZKSIG_C4` message verified before and is
  now refused: re-issue over the method-bound `ZKSIG_M5`/`ZKSIG_M4` shapes, or state the downgrade
  with `KeySet::with_method_policy(MethodPolicy::current().admit_unbound())`. The new
  `MethodPolicy::admit_unbound()` is that written-down opt-in, and `require_method_bound()` takes
  the requirement back again; the unbound dial and `admit_legacy_dual_leaf_v1()` are independent,
  so neither widens the other. **It opens no gate:** the Stage-0 `ValueLaneSubProofNotAccepted`
  value-lane refusals are untouched and stay closed. Research-grade, NOT externally audited
  (sq-qhy4) — no soundness or privacy property is claimed as achieved.

- **sparq-zk-compose (opt-in `successful-results`):** the successful-result relations now
  authenticate every credential slot over the METHOD-BOUND presentation message
  `sig::presentation_message_with_status_and_scheme` (`ZKSIG_M5`) instead of the method-UNBOUND
  `commitment_message_with_status` (`ZKSIG_C3`), with the folded scheme digest fixed to the
  STRING-CANONICAL method. The relations prove `h3(Enc(s), Enc(p), Enc(o))` leaves over the
  string-canonical term encoding and nothing else, so the digest is a compile-time constant in the
  circuit (`compose_core::result::SCHEME_STRING_CANONICAL_V1`, with `hashes::h5` for the arity the
  message needs) rather than a public input — which makes the commitment method part of the
  relation instead of a prover choice. The host refuses per cause: an attested method that is not
  string-canonical, and a method-unbound attestation, which attests no method at all. There is no
  opt-in for the unbound case here, because the circuit side has no unbound message to recompute.
  A `ResultCredential` must therefore carry a `ZKSIG_M5` signature; an already-issued `ZKSIG_C3`
  one is refused. `crates/sparq-zk-compose/tests/result_scheme_pin.rs` pins the message the circuit
  recomputes from its own Noir literals to the one the host signs, so the two sides cannot drift
  apart silently. Every `result_v1_*`/`result_v2_*`/`result_v3_*`/`result_v4_*` member routes
  through the two shared library functions, so no member source changes; the `zk/compose` source
  hashes and verification-key/gate evidence are regenerated by the dedicated-hardware measurement
  run. NOT externally audited (sq-qhy4).
- **sparq-reason (N3 backward chaining):** the per-goal cost of naming a backward renaming by
  its proof-tree fingerprint is reduced. This optimisation preserved names and answers
  against its parent; the later #6943 correction below changes surviving backward names. A goal's
  canonical identity key is built into one pre-sized buffer with the length prefix written
  straight into it, instead of a fresh string per term and a fresh string per length; the walk
  that resolves a goal's variables to the end of their chains now BORROWS the terms it did not
  have to rebuild, and keeps its occurs-check stack by reference; a candidate rule application
  folds its node key once rather than three times, and renders its `__bw<n>.` application prefix without
  allocating. `log:conclusion` on a nested formula with no `<=` rule no longer registers that
  formula's scope salt: a purely forward nested closure can mint no name, so it no longer spends
  the run's backward identity allowance nor grows the run's tables, and the salt's value is
  unchanged either way. The naming optimisation itself preserved facts, proofs and
  identity; the #6943 correction below changes surviving names and thus identity keys,
  `why()` strings and `sparq-prov` IRIs. The W3C N3 inference report remains unchanged.

  **This does change which runs are refused, in the direction of refusing fewer.** Nested
  closures accumulate their salts run-wide against `max_join_rows × max_rounds` while each
  closure gets a fresh join/round allowance of its own, so a document with no `<=` rule
  anywhere but a deep CHAIN of nested `log:conclusion` closures could be refused with the
  `backward proof-node limit exceeded` cut for backward naming it can never perform. Such a
  document now answers under limits that previously refused it. A document that DOES have a
  backward rule and also nests forward-only closures can still be refused under tight limits,
  but the cut it is refused with may change from `backward proof-node limit exceeded` to a
  forward-closure limit. Wherever both the old and the new behaviour answer, the answers are
  identical; no run that previously answered is now refused.

- **sparq-core (`sq-ycle`):** hardens named-graph layout recovery. Stable manifest slots,
  checked allocation and removal, complete file-sync barriers, and ordered journal replay
  integrate with exclusive directory locks and role markers. Read-only opens do no cleanup.
  Whole-tree compaction keeps the existing rollback and frozen-view recovery behavior.
  Layout-generation lookups follow path ancestors; ordinary slot records do not scan the log.
  Dictionary metadata and named manifests write version 2 while reading version 1. A legacy
  single-file dictionary must be re-saved before atomic UPDATE journaling. Preserve a backup
  if an older executable must remain usable.

- **sparq-zk-compose:** hardening — the salt a HIDDEN-ONLY commitment's issuer-signed message is
  recomputed from is now resolved by AGREEMENT over every hidden-issuer entry declared over that
  commitment, instead of from whichever entry the prover listed first. All such entries must carry
  a salt, every one must decode to a field element, and all must decode to the SAME one (the hex
  spelling may differ, since agreement is compared on the decoded element). If any is absent or
  malformed, or two disagree, the salt does not resolve and the commitment is refused as
  unreferenced — the same fail-closed outcome a single missing salt already produced. The previous
  first-entry-wins resolution made that verdict depend on entry order (`[no salt, salt]` refused
  while `[salt, no salt]` proceeded, and a second, disagreeing salt was never read). Under
  `verify_manifest` the new rule refuses strictly more: the clear-attestation-preferred path is
  unchanged, and no manifest that verified before is newly refused unless it carried a salt-less,
  malformed-salt or disagreeing hidden-issuer entry over the same commitment. The structural
  prefilter alone is not a verifier: there, an unresolved salt now skips the salt-reuse check, and
  the full verifier refuses the commitment as unreferenced instead.
- **sparq-zk:** doc correction — `RegistryEntry::issued_with_status` documented its signed message
  as the method-unbound `commitment_message_with_status` (`ZKSIG_C3`); it signs the method-bound
  `commitment_message_with_status_and_scheme` (`ZKSIG_M3`), which is what the code already did and
  what `verify_commitment_signature_with_status` recomputes. No behaviour change.
- **sparq-zk:** hardening — the dual-leaf encoders now assert the §14.1 `LANG_NONE` separation
  on the host side instead of assuming it. `dual_leaf::degenerate_value_component` and
  `dual_leaf_v2::degenerate_value_component` return `Result<Fr, DualLeafError>` and refuse a language
  tag whose language constant equals the reserved `LANG_NONE` sentinel with the new
  `DualLeafError::ReservedLanguageConstant`, so such a tag fails the literal, term, triple and
  whole-graph encoders rather than being encoded; `checked_lang_const` (in both modules) is the gate.
  A language constant is a 248-bit truncated BLAKE3 digest and `LANG_NONE` is the field element `1`,
  so only a fixed-target preimage reaches the refusal. No committed value, vector or leaf changes. The
  in-circuit half of the assert landed with the component-witnessed `scan_v2dl_*` /
  `join_eq_v2dl_*` members, which no `CircuitId` names and so no verify path selects
  (`research/zk-field-native-encoding.md` §14.1, §14.3).

- **sparq-reason (N3):** rule existentials are now skolemized in a deterministic order, so for
  the same parsed input, and as long as the binding values and firing sets are themselves
  stable, their labels (`__sk<n>_<label>`), and the statement keys and `sparq-prov` entity IRIs
  of facts carrying them, no longer depend on hash-set traversal order or hasher width (native
  vs `wasm32`). Bindings that still carry traversal order (for example a `log:collectAllIn`
  list) can still change those keys (#6844). Existing labels are renumbered, so these keys and
  IRIs differ from those minted by earlier versions; regenerate stored ones. `why()` proof
  trees can still vary with traversal order. Ranking each round's existential firings adds a
  per-firing cost to rules with existential conclusions, since reduced (#6843). (#6749)

- **sparq-reason (N3):** the per-round ranking that makes existential skolem labels
  deterministic (#6749) now orders a round's firing keys by a packed prefix of the keys rather
  than by comparing whole keys, and a binding whose firing already minted its existentials no
  longer allocates its key. The labels, the statement keys and the proof steps are unchanged,
  byte for byte; only the cost of arriving at them is lower. Measured against the pre-#6749
  path on an existential-heavy closure, a wide-firing-key closure and a proof-mode run.
  (#6843)

- **sparq-zk:** `CommitmentMethod::DualLeafV1` is no longer production-selectable
  (`is_production_selectable()` is `false` for it), and `secprop::production_method_iris()` yields the
  V2 scheme IRI in its place. V1 stays recognised, decodable and verifiable for already-issued
  graphs; the new `CommitmentMethod::checked_for_issuance` refuses it fail-closed when a NEW entry
  selects a method. **Breaking — registry:** `RegistryEntry::scheme` is no longer a public field
  (read it through `RegistryEntry::scheme()`); the method is set only at construction, by
  `RegistryEntry::new_already_issued(doc, c, salt, method)` (records any recognised method, for
  decoding and already-issued entries), `RegistryEntry::new_for_issuance(…)` and the signed
  `RegistryEntry::{issued, issued_with_status}(…, method, …, sk)`, which return
  `Result<_, MethodNotSelectable>` and refuse a non-selectable method. `with_method` is removed with
  no replacement builder, so a recorded method cannot be rewritten after construction. The issuer
  signature now covers the recorded method, for every method including `string-canonical`:
  issuance signs the new `sig::commitment_message_with_scheme` /
  `commitment_message_with_status_and_scheme`, which bind `sig::scheme_iri_to_field(scheme)`,
  and `verify_commitment_signature{,_with_status}` recompute that message from the recorded
  scheme, so an entry whose `zk:scheme` was changed after signing fails verification and an
  unrecognised scheme fails closed. **Breaking — behaviour change:** a registry entry is never verified over the
  method-independent `sig::commitment_message_with_salt` / `commitment_message_with_status`
  message, so a registry signature made before this change does not verify. No such entry
  shipped: `sparq-zk` is unpublished, and no released artifact calls the registry issuance
  code. The manifest attestation path
  (`verifier`'s issuer-signature check) is a separate message and is unchanged. Retiring V1 in a
  deployed registry stays the operator's choice: an existing entry keeps its method. These host
  entry points take a `commit::MethodUse` (`NewIssuance` is the default and is refused for a V1
  method or constant; `LegacyAlreadyIssued` is the written-down opt-in for re-deriving or
  re-verifying an already-issued commitment, and is a CALLER ASSERTION — nothing reads a
  signature, entry or timestamp to confirm it): `dual_leaf::{commit_triples_dual,
  commit_graph_dual}` (new `DualCommitError::MethodNotSelectable`),
  `dispatch::resolve_circuit_for_use` (new `DispatchError::MethodNotSelectableForIssuance`) and
  `sparq-zk-compose`'s `driver::CircuitProver::prove_value_lane` (below).
  `dispatch::resolve_circuit` itself is unchanged — it is the verification view, so an
  already-issued graph keeps resolving. Per-term encoders (`dual_leaf::encode_literal`,
  `dual_leaf_boolean::encode_boolean`, `dual_leaf_datetime::{encode_datetime, encode_date}`, …) are
  deliberately NOT gated: they produce components, not a commitment, a recorded entry, a rendered
  `Prover.toml` or a proof.
- **sparq-zk-compose:** **Breaking — V1 value-lane helpers move behind `legacy_v1`.** Everything
  that produces a `DualLeafV1` value-lane constant is reachable only by naming the new
  `legacy_v1` module: `legacy_v1::{boolean_datatype_const, datetime_datatype_const,
  date_datatype_const}` (moved from `manifest`), `legacy_v1::{build_filter_value_dl_boolean,
  build_filter_value_dl_datetime, build_filter_value_dl_date}` (returning
  `legacy_v1::BuildValueDlV1Error::{Encode, Pairing}`) and the V1 renderers
  `legacy_v1::filter_value_dl{,_boolean,_f64,_decimal,_datetime}_prover_toml`, each of which
  admits V1 constants only (`DispatchError::NotALegacyV1LaneConst`). The ordinary names produce
  V2 only: `build::{build_filter_value_dl_datetime, build_filter_value_dl_date}` now encode the
  V2 dateTime/date lanes (returning `DualLeafError`), and every ordinary value-lane
  `toml::filter_value_dl*_prover_toml` drops its `MethodUse` argument, returns
  `Result<String, DispatchError>` and refuses a V1 constant. Verification-side V1 support is
  unchanged: raw `bb` verification of a V1 proof, `dispatch::resolve_circuit`, the verifier's
  id derivation and the `LegacyAlreadyIssued` pairing view all still accept V1 (the manifest
  pre-filter refuses every value-lane sub-proof, V1 or V2, as before).
- **sparq-zk-compose:** **Breaking — one typed checked prove entry.**
  `driver::CircuitProver::prove_value_lane(method, use_, challenge, &value_lane::ValueLaneProof,
  out_dir, tag)` replaces `prove_in_for_method` (removed, with
  `DriverError::ProverTomlLaneMismatch` and `driver::top_level_datatype_const`). It takes no
  circuit id and no TOML: the new `value_lane` module's `ValueLaneProof` (one typed variant per
  lane, built with `ValueLaneProof::from_inputs(&ProofInputs, LaneWitness)` or a builder's
  `lane_proof()`) carries the public inputs and private witnesses, the member is derived from the
  lane by `ValueLane::member` (through `ValueLaneProof::circuit_id`), the table
  `value_lane::derive_value_lane_member` and the verifier's id derivation also read, and the `Prover.toml` is rendered inside the entry by
  `ValueLaneProof::checked_prover_toml` after the `(method, member, use)` dispatch, the
  canonical-`FieldHex` check over every written field (challenge and private witnesses
  included), the lane↔member allow-list and the method/constant version agreement
  (`DispatchError::MethodLaneVersionMismatch`). A refusal precedes any `nargo`/`bb` subprocess.
  The raw `CircuitProver::{prove, prove_in, gen_witness*}` entries stay ungated and are
  documented as such. Every value-lane renderer, ordinary or legacy, refuses a non-canonical
  `FieldHex` in any field it writes, using the same decoder as the dispatch check, so the
  rendered text is always the flat form.
- **sparq-zk-compose:** each value-lane `datatype_const` is now bound to its own member by an
  AFFIRMATIVE allow-list decided on DECODED field elements.
  `dispatch::check_lane_const_for_member(&CircuitId, &FieldHex, MethodUse)` and
  `check_lane_member_pairing{,_for_use}` accept a constant on a member iff a shipped lane derives
  it for that member — V1 integer and V1 boolean on `filter_value_dl_int`, V1/V2 double on
  `filter_value_dl_f64`, V1/V2 decimal at any encodable scale (`fd ∈ 1..=19`) on
  `filter_value_dl_decimal`, V1/V2 dateTime and date on `filter_value_dl_datetime`, V2 integer on
  `filter_value_dl_int`, and the V2 boolean constant on `filter_value_dl_bool` and nothing else —
  with a V1 constant accepted only under `MethodUse::LegacyAlreadyIssued`. A constant no lane
  derives is refused on every member (`DispatchError::UnknownLaneConst`), a known constant on
  another member is `LaneMemberMismatch`, a V1 constant for new issuance is
  `LegacyLaneConstForIssuance`, and a text that is not the canonical rendering of the element it
  decodes to is `NonCanonicalFieldHex` (`field_from_hex_str` also accepts uppercase, `0x`-less,
  short and at-or-above-modulus spellings, which a text comparison would let through).
  The `ProofInputs`-level `check_lane_member_pairing{,_for_use}` checks `operand_enc` and
  `datatype_const` for canonical spelling, and every value-lane renderer and the checked prove
  entry check every `FieldHex` they write (public inputs, challenge and private witnesses) with
  the same decoder. The same pairing function runs at the value-lane builders, every value-lane
  renderer, `CircuitProver::prove_value_lane` and stage 0 of
  `verifier::prefilter_manifest_structure` (`CheckError::LaneMemberMismatch`). The
  `ProofInputs`-level check additionally requires the VARIANT and the declared `id` to name the
  same member (`DispatchError::ValueLaneVariantIdMismatch`), with the member derived from the
  variant by `value_lane::derive_value_lane_member`, the function the verifier's id derivation
  shares; a typed `ValueLaneProof` carries no separate id, so the checked prove entry cannot be
  handed a crossed pair. The raw `CircuitProver::{prove, prove_in, gen_witness*}` entries stay
  method- and lane-agnostic, so a caller rendering its own `Prover.toml` is outside this
  boundary. `datatype_const` is a public input no member pins, which is why the decision lives
  here. `check_lane_member_pairing_for_use` alone does not cross-check the method version
  against the constant version under `MethodUse::LegacyAlreadyIssued`; `prove_value_lane` does
  (a `DualLeafV1` method needs a V1 constant and a `DualLeafV2` method a V2 one; the
  research-only `ValueOnlyV1`, reachable only under `LegacyAlreadyIssued`, has no dual-leaf
  version and accepts either). This is a host
  boundary plus one structural pre-filter refusal: the value-lane verifier gates stay closed
  until the verifier authenticates the method and pins member, lane, scale and bound itself
  (sq-j506).
- **sparq-zk-compose:** `verifier::prefilter_manifest_structure` refuses EVERY value-lane
  sub-proof (`CheckError::ValueLaneSubProofNotAccepted`). The refusal is unconditional on the
  sub-proof being a value-lane member and inspects no edge; it is sound to refuse them wholesale
  because `filter_edge_true` discharges a query FILTER only through a `filter_int` edge, so no
  value-lane member can discharge an obligation in this verifier (that wiring is sq-j506).
  **Behaviour change:** such a manifest was previously ACCEPTED, with the sub-proof
  reconstructed and verified while discharging nothing. When sq-j506 wires the value-lane query
  binding, this refusal is what it replaces with a real edge check.
- **sparq-reason:** `MaterializedN3Graph::with_limits` builds the incremental N3 graph under
  a `ClosureLimits` (`new` uses the default). The counting path now sizes each builtin's
  argument list and result before building it and charges a round and fact allowance; past
  a limit the graph rebuilds through the batch engine, which refuses with
  `"n3: forward closure limit exceeded …"`, so the graph fails closed instead of growing a
  term every round. (#6937)
- **sparq-reason:** `ClosureLimits::max_join_rows` is an opt-in allowance for the
  transient work of one round of an N3 forward closure: the binding rows its premise joins
  produce and the times its rules fire, counted together. The default is unbounded, so
  every closure accepted before is still accepted; set a limit to opt in. The text engine,
  the `compiled-rules` evaluator and the incremental counting engine of
  `MaterializedN3Graph` charge each before it is stored; a round past a set allowance
  returns `"n3: forward closure limit exceeded … max_join_rows …"` instead of building rows
  that multiply with each unconstrained premise pattern. `ClosureLimits` is
  `#[non_exhaustive]`, so the new field is additive. The `compiled-rules` evaluator's
  first round of each stratum is now naive, as the text engine's is, instead of seeding
  each join position with the whole store. (#6951)

- **sparq-reason (N3):** a forward rule whose premise declares its own universal
  (`{ @forAll :x. :x :p :o } => { … }`, W3C `simple_forAll_premise.n3`) now fires where
  the store proves the quantified premise, instead of being refused. A premise universal
  binds only a universal of the store: a document-level `@forAll` one, or inside a
  `log:conclusion` / `log:supports` run that formula's own (never an enclosing formula's).
  Distinct premise universals need distinct store universals, and no other variable of the
  firing may mention one, at any depth, or bind a value holding a blank node (an
  existential whose witness may depend on it). A ground fact never proves it. Supported where the
  universal is a subject or object (or in a list or triple term there) of a
  stored-predicate atom, in a document with no backward rules; every other placement (or a
  premise that also holds a blank constant, as a rule inside a closed formula can), or
  a document with backward rules, is still refused with the same error. N3 query
  documents now use the forward firing's same independence check and placement limits;
  backward rules in either data or query still cause the same refusal. The
  `compiled-rules` engine compiles such a rule as one that never fires (its store is ground), and
  `MaterializedN3Graph` evaluates it in fallback mode. (#6882)

- **sparq-core:** `net::is_forbidden_ip` is the one outbound-address classifier behind the
  SSRF guards of SERVICE, sparq-fedclient and the LWS federation client, which re-export it
  under the names they had; its answers are unchanged (#6927).
  `Graph::is_directory_backed()` reports whether a graph or any named graph under it is
  opened from a directory; it is always `false` without the `mmap` feature (#6944).
- **sparq-solid:** an ODRL permission attached to a pod document now grants per request
  through `sparq_policy::decide`, for a target that exists and has a full static decision:
  Read on `odrl:read` (#6941); Write when one policy permits `odrl:modify` and
  `odrl:delete`, and Append on `odrl:append` or wherever Write is granted (#6942), each
  from a rule that names the action, so an `odrl:use` permission still grants Read only.
  Write and Append are never granted on a container or a referenced group document, and
  apply only in an update made of `INSERT DATA`, `DELETE DATA` and `DELETE`/`INSERT …
  WHERE`: attached policies grant data changes, not graph management (`CLEAR`, `DROP`,
  `CREATE`, `LOAD`, `COPY`, `MOVE`), and `PodStore::decide_removal` (used by the MCP
  `resource_delete` tool) ignores them. No permission grants a create or Control, and a
  prohibition or an explicit deny still vetoes.
- **Security-property vocabulary:** two ordered dimensions, `secx:AdversaryModel`
  (Malicious ⊐ Covert ⊐ SemiHonest) and `secx:CorruptionThreshold` (DishonestMajority ⊐
  HonestMajority ⊐ SuperHonestMajority), with ODRL leftOperands
  `secx:requiresAdversaryModel` / `secx:requiresCorruptionThreshold` and their order chains
  in the admissibility ruleset. sparq-mpc ships a per-protocol annotation graph behind the
  default-off `secprop-annotations` feature. The change is additive, but the serialised
  `sparq-secprop-vocab` registry, the ODRL profile Turtle and the admissibility ruleset text
  gain the new facts, so anything that pins those outputs byte for byte will see them
  (#6977).
- **sparq-reason (N3):** matching a quoted-formula pattern against a quoted-formula value
  now has a step budget for its backtracking over statement pairings. A match that never
  backtracks is not limited; past the budget the formula does not match and the run
  records a cut (`formula unification exhausted its step budget`), so a negation or
  aggregation in that run is refused. (#6953)
- **sparq-engine / sparq-fedclient:** SERVICE and federation requests no longer use proxy
  environment variables (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`) and have no proxy support,
  so the address the egress resolver vets is always the address that is dialled.
- **sparq-reason (N3):** a run already refused by a `ClosureLimits` limit no longer reports
  a negation or aggregation evaluated after the refusal ("refused a negation or aggregation
  … over an incomplete set"); it fails with the refusal itself, which names the limit
  (for example `… over max_term_bytes (…)`). Both are refusals: only the error text
  changes. (#6951)
- **sparq-reason (N3):** formula-level `@forAll` declarations keep their own scope,
  including nested and sibling quoted formulas. Naive, compiled and incremental engines
  reject `@forAll` in a rule's own premise or a scoped body pattern with a specific error;
  a `log:forAllIn` / `log:collectAllIn` clause or a `log:includes` / `log:notIncludes`
  pattern bound through a variable is checked when it is evaluated and fails the run the
  same way. Templates and other quoted values keep their own universals at any nesting
  depth. A document parsed by `log:parsedAsN3` / `log:semantics` declares its top-level
  `@forAll` in the resulting formula, the same term as the inline `{ @forAll … }`.
  Quoted formula terms retain identity matching, conclusion universals keep their own
  scope, and closure-introduced universals are restored in the result formula.
  Document-level `@forAll` is unchanged. Exact writers place each formula-level
  declaration inside its formula. (#6851)
- **Breaking (sparq-reason, `compiled-rules` feature):** `n3::compiled::eval` and
  `BoundRuleSet::eval` now return `Result<Vec<[Id; 3]>, String>` and run under the default
  `ClosureLimits`; new `n3::compiled::eval_with_limits` and `BoundRuleSet::eval_with_limits`
  take a `ClosureLimits`. A compiled closure past its round, fact or term-size allowance
  returns `Err("n3: forward closure limit exceeded …")` instead of running until memory
  runs out. (#6934)
- **Breaking (sparq-reason):** `ClosureLimits` has a new field, `max_term_bytes` (default
  16 MiB), and is now `#[non_exhaustive]`, so it can no longer be built with a struct literal
  outside the crate. Start from the default and set fields:
  `let mut l = ClosureLimits::default(); l.max_term_bytes = 1 << 20;`. A forward N3 closure
  whose rules would build a term past the limit (a string or list that doubles each round)
  now returns `Err("n3: forward closure limit exceeded …")` instead of aborting on a failed
  allocation. (#6833)
- **Breaking (sparq-fedclient):** pushed-down `VALUES` cells, `ORDER BY` keys and filter
  conjuncts are typed and checked instead of inserted as text. `render_values_block` takes
  `&[Vec<Term>]` and returns `Result<String, RenderError>`, rendering each cell with the
  strict term renderer; `RenderError` has a new `Values` variant; `push_group` takes
  `&[OrderKey]` (`OrderKey::asc("x")`, `OrderKey::desc("x")`) and returns `None` for an
  invalid key. A filter conjunct is pushed only when its text parses as exactly one SPARQL
  expression over its declared variables, with no `EXISTS` and no `\u`/`\U` escape;
  otherwise it is evaluated locally. A group with any local conjunct projects all its
  variables and is sent without its `LIMIT`, so local evaluation sees every row it needs.
  (#6949)
- **sparq-reason (N3):** the blank nodes of a document parsed at run time
  (`log:parsedAsN3`, `log:semantics`) are standardized apart as `__rp{k}_{key}_<label>`,
  where the key is derived from the document's text and base with SHA-256. Before, every
  such document's `_:a` was one node, shared with the rules document's `_:a`. The label is
  the same on every build, in a materialization and in `why()`, and for a
  `MaterializedN3Graph`'s whole life; re-reasoning exported output is a fixed point. A
  text that spells a graph's caller prefix (`__bs{k}_`) is no longer refused. A run or graph
  keeps at most 100,000 distinct runtime documents; one more fails the run. Documents with
  no runtime parse evaluate as before. (#6867)
- **sparq-solid:** a multi-operation update that includes a `DELETE`/`INSERT … WHERE` with a
  `GRAPH ?var` target now runs, all-or-nothing, on a store with no directory behind it: each
  operation is authorized against what it writes, and one unwritable target refuses the
  whole request. A directory-backed store still refuses such a request, and its error names
  the reason. `CLEAR NAMED`/`DROP NAMED` now also needs Write on graphs that earlier
  operations of the same request wrote or created. (#6944)
- **SERVICE:** both results readers build terms with one shared literal and triple-term
  builder. An SRX triple term missing its subject or predicate reports `triple term without
  subject` / `predicate`, as SRJ does, and an invalid one is printed with `Display`. A
  `<binding>` whose `<variable>` is declared only after the results have started is
  ignored. (#6905)
- **Dependencies:** sparq-fedclient drops its unused direct `serde` dependency and
  serde_json's `raw_value` feature (#6911); sparq-engine-service drops `rustc-hash` (#6917).

### Fixed

- **sparq-shacl:** `sh:minInclusive`, `sh:maxInclusive`, `sh:minExclusive`, `sh:maxExclusive`,
  `sh:lessThan` and `sh:lessThanOrEquals` compare `xsd:decimal` and integer-family values
  exactly, at any length, instead of as `f64`, so `1.000000000000000015` no longer passes
  `sh:minInclusive 1.00000000000000002` and integers past 2^53 no longer pass an exact bound
  they miss (#7294). A float or double operand promotes the pair as the SPARQL and XPath
  specifications define, at any length. An ill-typed numeric literal, such as
  `"1.5"^^xsd:integer`, is now out of range, as it is for a SPARQL comparison.
- LWS content-only PATCH retains metadata from its Read authorization check for
  notification capture, skips LWS metadata lookups in open mode, and reads metadata for a
  closed-mode owner only when a non-owner subscription exists or is registering. If the early
  read was omitted, commit rechecks after capturing registration eligibility, including parent
  and ancestor subscriptions registered during the write.

- LWS quarantined access requests no longer take places from live requests; held-back and
  quarantined subscriptions count only against the owner's total. Record settlements reserve
  places per principal only for unknown outcomes in closed mode, while the shared bound
  covers each whole change. Principal permit waits release the high-water gate and listing
  locks; pending-listing claims preserve conditional tag checks through memory confirmation.
  Subscriptions claim only their subscriber's listing, leaving whole-listing owner creates
  available. Claims replace released listing guards; only the subscriber record's container
  publication guard remains, preserving whole-listing conditional-create windows.
  Notification selection retains request admission through webhook queueing, and delayed
  record announcements retain a shared or maintenance place through that work. Those places
  are released before stream publication waits. Pending stream publications have a separate
  storage-wide delivery bound. Known outcomes release their principal permit before memory
  confirmation.
  Principal bookkeeping ends with the last change; withdrawal eligibility uses the state
  captured at commit.
  Stream deactivation uses its subscriber's settlement places, preserving the expiry
  sweeper's maintenance places and closing the stream before durable removal.

- **sparq-lws-core:** marker recognition includes path-based storage roots for generic store and raw index mutations.
- **sparq-lws-core:** separately assembled composites over clones of an index share its lifecycle lease.
- **sparq-lws-core:** marker resets require a guard belonging to the store's and raw index client's backend lease.
- **sparq-lws-core:** access grant/request lookups hide records owned by another principal;
  subscription lookups clone only owned records. An unconditional LWS data DELETE allowed by an
  unconstrained Delete grant without Read returns `204` for settled present or absent targets,
  and for an absent prior during in-flight or set-aside creates, including anonymous callers
  with public Delete grants. Read on an absent target is decided without stored metadata,
  including partial create metadata and orphan creator records. Concurrent removals use the
  settled-absent decision, including under the delete lock; a full set-aside budget returns
  `503` with `Retry-After`, before checking whether the parent is set aside.
  A set-aside change to a previously present resource retains `503`.
  A set-aside parent container returns `503` for both present and absent children.
  An absent delete changes and announces nothing. Pending metadata on a present resource and
  type- or format-constrained Delete grants remain residual differences from absence.
  Resource-linkset OPTIONS returns fixed `204` for every caller; unsupported methods return `405`,
  both before backend reads, with `Allow`, `Accept-Patch` and the anchor `Link`. For readers too,
  OPTIONS now returns `204` where an absent target previously returned `404` and a set-aside
  target `503`. Anonymous grant denials skip metadata reads. For a non-creator, malformed
  unrelated metadata fields such as `links` or `pending` no longer make `allowed()` answer `500`;
  its fast path returns false. Raw index mutations refuse service-marker operands; marker resets
  require a lifecycle guard.
  Access decisions refresh grants after metadata reads, and malformed creator metadata remains
  `InvalidMetadata`, so capability stream connects return `403`.

- **sparq-lws-core (capability streams, follow-up to #7214):** readable set-aside topics,
  store read errors, a halted notification service and bounded access checks that
  cannot finish keep the subscription for reconnect. Connect returns `503` with `Retry-After`; an open
  WebSocket closes with `1013` and SSE ends without withdrawal. Confirmed denial
  still withdraws the subscription (`403`, `4403` or SSE `revoked`), including for hidden
  topics and stored metadata that does not parse. Any readable topic wins even while
  another topic waits; otherwise an undecided topic keeps the check undecided even
  when another topic is denied.
  A slow WebSocket consumer closes with `1013` and withdraws its subscription.
- **sparq-lws-core (capability lookup):** connections use a SHA-256 digest index
  maintained with subscription registration, removal and restart.
  A connection does not scan other principals' subscriptions. Duplicate stored digests
  quarantine the second record; removing it preserves the digest mapping of the record still in force.
- **sparq-zk-compose:** hardening: method-fold refusals now apply in every build.
  Default builds now return `SubProofCommitmentNotAuthenticated` for a bound
  commitment absent from the authenticated-method map, and `SubProofMethodUnresolved`
  when bound commitments disagree or deferred resolution cannot complete after the
  hidden-issuer gate. The `dual-leaf` dispatch matrix remains opt-in.
- **sparq-lws-core (LWS records and notifications, follow-up to #7174):** putting a change back
  while a request waits on it tries each step up to three times, each attempt waiting for a
  fence two seconds at most (counted from the store's answer); a step whose write failed
  unsettled and whose fence has not succeeded is set aside, its fence first, and never tried
  again before that fence succeeds, in the request or in the background (the background
  put-back and the start-up settling still wait as long as the store takes). A removal whose
  fence lands with the record still stored is answered at once from the listing; one whose
  outcome cannot be read after its fence stays out of force and is settled in the background.
  A journal's commit fences an unsettled clearing of its intent before reading the intent. A service-container
  create whose precondition compares no state (a bare `If-Match: *`) takes the container shared,
  as an unconditional create does, so it no longer waits on a removal being settled or holds up
  other creates. A background fence's attempts are capped at the store's own call timeout
  (`Store::call_timeout`, new, defaulting to `STORE_CALL_TIMEOUT`; the `http` index reports the
  timeout it was built with), clamped to between two seconds and one hour per attempt.
  Forward removals and intent creates keep their unsettled fences through rollback and commit.
  A settled removal whose outcome cannot be read stays out of force until the listing answers.
  A WebSocket socket closes `1011` for the client to reconcile at the
  next point where the subscriber may read the topic after any notification was dropped
  (whether it could not be read or its check could not be made), instead of delivering later
  ones; a receive token has at most one socket open at a time (a second connect gets `401`); pings
  are answered while an access check runs. A due tick takes priority over inbound frames and
  queued notifications, pre-empts a running notification or lag check and notes it as missed:
  a reader gets `RECONCILE` for either dropped check, rather than `OVERFLOW` for a dropped lag
  check. Within two periods of losing Read the socket closes: `1008` for a confirmed denial,
  or `1011` if the timer check is undecided. Each check has at most one period; a slower check
  counts as undecided and the client must resubscribe. An LDP write also refuses a dot segment around a
  %-decoded slash (`..%2Fx`). A topic being created is decided as a URI where nothing is,
  whatever metadata the change kept.

- **sparq-reason (N3):** a quoted formula a backward (`<=`) rule RETURNS now carries the
  bindings its proof made for it. A formula is opaque to substitution, so a variable the
  proof produced survived the projection onto the goal — and the substitution that bound it
  was dropped the moment the projection ended, so the value named a variable nothing would
  ever bind, and that name — not the term the proof found — became part of the derived
  fact's term identity, its `why()` string and its `sparq-prov` IRI:
  `{ ?x :pattern ?f } <= { ( { ?x :p :b } ) list:member ?f }` proved for `:c` returned
  `{ ?__bw<n>_x :p :b }` where the proof had bound that variable to `:c`, and now returns
  `{ :c :p :b }`. Only what the PROOF produced is instantiated: a name the caller already
  binds, and a name the goal itself writes, are the caller's to resolve and are left exactly
  as they are, so a formula a caller supplies and a formula read from the store come back as
  they went in. A variable no premise binds keeps its derivation fingerprint, escaped to
  `__bx<fold>.name` before it enters the top-level fact store or query result. Nested
  closures preserve only the enclosing live names present in their input formula; names
  their own proofs mint escape before entering their store. Re-proving the same
  goal in a later round therefore treats the stored name as an ordinary free variable.
  Proof-support lookup uses the store's same spelling, preserving `why()` support when
  a later round re-proves the goal. A quoted
  formula's own `@forAll` binder is never bound by a proof, so it is untouched. Returned-formula
  expectations pin the change from a leaked name to the term the proof bound. Backward names
  use the internal `__bw<fold>.` prefix while their proof is live. For facts retaining
  an unbound backward name, the changed spelling changes identity keys, `why()` strings
  and `sparq-prov` IRIs; regenerate persisted lineage for those facts.

- **sparq-reason (N3):** inside a backward (`<=`) proof, a clause, template or pattern that
  arrives through a VARIABLE — `log:collectAllIn`, `log:forAllIn`, `log:includes`,
  `log:notIncludes`, `log:supports` — is now resolved and MATCHED as the formula the document
  configured, instead of being matched with variables in it that nothing could bind. Before
  this, a containment pattern reached through a variable fell back to the EMPTY pattern unless
  it was ground AS STORED, which made `log:includes` hold of everything and `log:notIncludes`
  of nothing; and an aggregation clause was matched with its own variables still free, so it
  constrained nothing, `log:forAllIn` held VACUOUSLY and fired a rule that must not fire, and
  `log:collectAllIn` collected against a constraint that was not there. The common
  "configured pattern" idiom — `:cfg :cl { ?x :type :T }` read through `?cl` and used as a
  clause — is answered, with the answer a forward rule over the same premise gives.

  Resolution follows a variable's chain until it reaches the VALUE, and then stops. The
  variables written inside that value belong to it: they are renamed apart under a fresh
  `__bp.<fold>.` prefix, one prefix per atom evaluation, so names shared between the arriving
  values of one atom stay shared — `( ?template ?clause ?list )` whose template and clause
  come from one configured list, and `( ?clause-a ?clause-b )` whose two clauses do. They are
  never looked up in the live binding: a binding is one flat domain in which a stored
  formula's own variable and a caller's can be spelled the same, so looking one up would read
  whichever the document happened to spell, and the answer would turn on a caller's arbitrary
  choice of variable name. Only the names the ENGINE minted are resolved — a backward
  application's `__bw<fold>.` renaming, and the `__bp.` names of an outer atom — which is what
  keeps a clause the rule built out of its own text sharing with the rule that wrote it.
  The dot in the backward prefix cannot occur in a source variable name. Exact writers
  give ordinary backward and escaped names legal, bijective spellings across the output
  document, while retaining the existing refusal for backward copies of universals.
  Exact serialization borrows one document-wide name plan for each statement and rule,
  avoiding per-unit copies and discarded local plans. `reason_n3_pass_all` output with
  unbound backward variables can grow on re-run: written names become ordinary source
  variables on re-read, so re-derivation can add a distinct formula. This is a second
  fixpoint exception beside fresh conclusion existentials; fully bound output still
  reaches a fixpoint. A backward projection past the term-depth limit reports an `n3:`
  refusal naming backward projection and the nested-container allowance.
  A free minted name stays shared only if its canonical prefix names a live application
  whose rule actually renamed that variable. Names from completed producers, padded IDs
  and other source spellings are renamed apart for each containment match. These free
  names cannot read unrelated caller bindings during preparation. Aggregation outputs
  restore their original names, so no local `__bp.` name enters a derived fact. Scoped
  operators read the registered ancestry, keeping ordinary proof paths to one fingerprint.

  Stopping at the value is also what keeps a quoted formula OPAQUE. A clause written inline is
  never spliced with the formula a variable beside it is bound to: a stored formula put into
  an inline clause position stops being a term compared by identity and becomes a structural
  PATTERN, so `( { :d :has ?f } { :k0 :ok ?f } ) log:forAllIn` would hold of two formulas that
  are not the same formula. Slots nothing arrived through are untouched — a `{ … }` the rule
  wrote, a variable with no binding entry (the ordinary spelling of a `collectAllIn`
  template), anything that is not a variable — as is the SCOPE of an aggregation, which is the
  data a clause is searched against rather than a pattern that has to match. A quoted
  formula's own `@forAll` binder is never renamed, and an arriving `@forAll` formula is still
  refused as an antecedent, because arrival is classified before anything is substituted.
  Forward rules are unaffected: their atoms are never standardized apart, so nothing arrives
  through an engine name there, and the as-stored rule below still governs them.

- **sparq-reason (N3):** the projection of a backward proof onto its goal now resolves INSIDE
  the value each variable lands on, not just up to it. A term a proof bound can itself hold
  variables the same substitution binds, and stopping at the first value left them in the
  derived fact: `{ ?s :pat { ?l :p :b } } <= { ( { ?y :q :r } ) list:member ?l . ?s :val ?y }`
  returned `{ { ?__bw<n>_y :q :r } :p :b }` with `?y` bound all along, and now returns
  `{ { :v :q :r } :p :b }`. Only names the engine minted are resolved, so a variable written
  in data or by a caller is left as it is. The descent carries an occurs check and a cycle
  guard, so a self-referential binding terminates as it did before. It also follows an ALIAS
  CHAIN wherever it sits, not only inside a quoted formula: one hop of `?a → ?b → :c` leaves
  `?b` behind, and in a list or a triple term nothing else resolved it, so
  `{ ( ?x ?y ) :cl ( ?x ) } <= { :seed :value ?y }` asked as `( ?t ?t ) :cl ?cl` derived
  NOTHING — the projection declined to bind `?cl` and the fact was dropped — where the same
  position written `{ :a :q ?x }` derived `{ :a :q :c }`. Both now derive the value.

  A binding whose values share subterms is a DAG, and resolving into it builds that DAG's
  UNFOLDING, which can grow exponentially from a small N3 document. The size is computed
  from borrowed terms before building, memoized by address and remaining depth and alias
  allowances. Oversized terms are refused on size; structural nesting uses the run's
  term-depth allowance, while alias fuel uses the binding length plus one, independently
  of backward search depth. Excess structural depth fails with a named term-depth refusal
  even in a positive-only rule. The existing structural bound is unchanged: a parsed-text
  run allows 128 nested containers, so a fully nested 200-member chain is refused on depth;
  a 200-member chain within that nesting allowance resolves fully. Ordinary
  substitution is unchanged — a quoted formula is a value, and a formula a caller passes in
  still comes back as the caller wrote it.

- **sparq-lws-core (LWS notifications, type index, records):** notifications follow the
  subscriber's current access. A WebSocket notification the subscriber may no longer read is
  not sent and decides no close; an access timer (every 30 seconds, `ACCESS_RECHECK`) closes the
  socket (1008) once read access is gone; a check that cannot be made closes it `1011` (on the
  timer) or drops the notification and asks a subscriber that may read to reconcile
  (`1011`) at the next tick. The receive token gates connecting only: an open socket is not
  closed when it expires, and an expired token never connects again in the process. A webhook
  subscription decides access before asking whether its topic exists, and a topic being created
  is decided with nothing read of it. The type index decides read access before anything else is
  asked of a resource, passes over one the caller may not read as one not there (failing only
  when a grant names the caller itself), and charges linkset-record names nothing against its
  budget. A record removal waits for its fence at most as long as for a lock in the request, and
  in the background for longer each attempt up to the store's call timeout
  (`STORE_CALL_TIMEOUT`); it keeps the container held until a removal left to settle in the
  background is settled, and answers `507` when the store refuses it for want of room; a
  subscription being cancelled hears nothing until it is back in force; a subscription create
  decides its subscriber's due subscriptions before counting. An LDP write refuses a dot segment
  a URL normaliser could resolve away (%-decoded, or between backslashes) with `400`; what is
  stored under one can still be read and deleted.

- **sparq-reason (N3):** with a `{ … }` formula (or `{}`) as the scope, a `log:includes`
  / `log:notIncludes` / `log:supports` pattern given through a variable DIRECTLY bound to
  a stored formula that holds no variable at any depth is matched as that formula, as
  stored (its blank nodes are its existentials), the same as the formula written in the
  rule; its statements are charged to the round's `max_join_rows` allowance. It was
  matched as the empty pattern, so `log:includes` held whatever the formula held and
  `log:notIncludes` never fired. Every other value (a formula holding a variable, a
  non-formula value, an unbound variable) and every bound pattern with the store as the
  scope still match as the empty pattern (#6943). Each containment matches its pattern's
  blank nodes afresh: a witness found by one `log:includes` no longer constrains the next
  one in the premise. (refs #6936, #6943)

- **sparq-reason (N3):** three more N3 outputs no longer depend on hash-set traversal order,
  so the same input gives byte-identical labels, proofs and `term_key` / `statement_keys` on
  every run and every target. A `log:conclusion` / `log:supports` closure's DERIVED rows are
  sorted into a canonical term order instead of the nested closure's fact-set order (a
  formula's row order is part of its term identity). The rdf:first/rest cell labels minted
  when a list value is interned (`_l<k>_<n>`) are numbered by interning every reachable list
  value up front in that same order, instead of from a counter bumped as the rows arrived.
  And where a round derives ONE fact several ways — a rule whose conclusion is symmetric or
  has several triples firing under distinct bindings, two different rules, or the transitivity
  fast path walking several intermediate paths — the proof step records the derivation with the
  least premise vector rather than whichever one arrived first, so `why()` names the same
  supporting facts every run. (refs #6844)

- **sparq-reason (N3):** the backward chainer's freshened application names (`__bw<n>.`) now
  address the DERIVATION they standardize apart, instead of counting applications. A rule
  conclusion can bind a goal variable to a quoted formula that still holds that application's
  renamed variables, and that value reaches a derived fact — so the name was part of the
  fact's term identity (its `term_key` / `statement_keys`, its `why()` string, its
  `sparq-prov` IRI) while the counter's value depended on how many applications had run
  before it, and so on a fact set's traversal order and the hasher's width (native vs
  `wasm32`). A name is now the FINGERPRINT of the derivation: a 64-bit fold of the evaluation
  scope, the node's place in the proof tree (the premise-atom index, then the
  `(rule, conclusion)` site index, plus a scoped operator's clause position) and the goal
  being proved — folded step by step, each step from the one above it, so neither the name nor
  the work of building it grows with the depth of the proof. The application uses the
  internal `__bw<n>.` spelling; the later #6943 correction escapes surviving names to
  `__bx<n>.` in facts and query output, changing affected identity keys, `why()` strings
  and provenance IRIs. A name's length does not grow with the depth of the proof.
  Two derivations that fold alike are refused — the run fails rather than let them share one
  set of renamed variables, and the table that detects it belongs to the whole top-level run,
  so a collision between a data closure, a query's own evaluation and a nested
  `log:conclusion` closure is caught too. Every part a name is built from is registered the
  same way, the goal included: it enters the name as an INTERNED id, not as a bare fold, so
  two different goals cannot merge by folding alike, and it is identified from its FULLY
  RESOLVED form — every variable walked to the end of its binding chain, through lists,
  triple terms AND quoted formulas — so two goals that differ only past one binding (a
  repeated query variable aliasing two renamed ones), or only inside a quoted formula whose
  variable the caller bound and a `log:includes` premise reads, stay two goals instead of
  merging and losing a row. Two branches that reach the SAME resolved goal do share one
  renaming: their proofs' formula values are then one term rather than two α-variants, so a
  query projecting only the proved value can return one row where the counter returned two
  — the same collapse that makes the #6757 programs saturate. A branch the conclusion
  projects still gets its own row. Sibling nested closures at one nesting
  depth are also told apart, by the nested document's canonical key — its `term_key`s folded
  in explicit `u64` arithmetic, NOT the pointer-width-dependent hash the import-cycle guard
  uses, so a nested closure's names agree between native and `wasm32` as well. **A run can
  now be refused for this:** the nodes and identities a run registers are charged to
  `ClosureLimits::max_join_rows` × `ClosureLimits::max_rounds` — the per-round row allowance
  times the rounds the run may take, since the tables accumulate over every round — and the
  entry that would be one too many fails the run with a cut; a `(rule, conclusion)` site is
  registered only once its conclusion unifies with the goal, so the sites a search rejects
  cost nothing, and the DEFAULT `max_join_rows` is the unbounded sentinel, so a
  default-limits run is never refused for it, and an evaluation with no `<=` rule in it
  registers nothing at all, since no name it could mint would ever rename a variable. The
  resolution that identifies a goal leaves a variable it is already inside the expansion of
  as it is — a formula bound to `?x` may name `?x` itself, and that occurrence is the
  formula's own — so a self-naming formula resolves to a finite term instead of being
  refused; a goal the resolution does refuse (its depth or its term size) now FAILS the run
  with that reason, where it used to come back as an empty proof that read as "not
  provable"; and a site's fingerprint is checked against the run's table before it renames
  anything, since a fold already held by another key renames the conclusion into names the
  inherited bindings hold, which fails unification and would otherwise skip the check
  entirely. Three
  consequences: a fact carrying
  a renamed variable has a different identity than before, so regenerate stored `sparq-prov`
  IRIs for such facts; proofs of different goals keep the distinct values they had, including
  values inside a quoted formula, which substitution does not reach; and a program whose only
  round-to-round growth was that counter (the #6757 shape: a backward rule concluding a
  formula with a variable, a forward rule copying it out) now SATURATES instead of being
  refused at the closure limit, because re-proving one goal mints one name. A program that
  diverges by growing its terms is still refused. (#6844)

- **sparq-reason:** `MaterializedN3Graph::new` / `with_limits` now ignore a `base_facts`
  entry with a variable outside a formula, as `insert` already does, instead of adding it
  to the base.

- **sparq-reason (N3):** a rule whose existential conclusion contains a quoted formula with
  variables (e.g. `{ ?x :p :v } => { _:e :q { ?x :r :v } }`) now fires once per distinct
  binding of those variables. Before, it could fire only once and drop the other bindings'
  conclusions, so such closures can now be larger and may reach closure limits sooner. (#6749)

- **sparq-reason:** deleting a fact that the rules document itself asserts from a
  `MaterializedN3Graph` now sticks when the graph re-runs the batch engine (fallback mode),
  and `why()` no longer cites such a deleted fact as a premise. The re-run took the
  document's facts from its source text as well as from the graph's base.

- **sparq-policy:** `contains` and `detect_conflicts` now prove containment and certain
  overlap through `odrl:and` / `odrl:or` / `odrl:xone` compound constraints where the
  runtime semantics decide it, instead of always answering `Unknown` / `Possible`; they
  still never report `Contains` or `Certain` a compound cannot prove (#6985).
- **sparq-solid:** blank nodes in ACL/ACR documents are skolemized on the document's IRI
  instead of its position, so writing or deleting one document no longer renumbers another
  document's skolem IRIs and clears the authorization cache (#6960).
- **sparq-reason (N3):** `ClosureLimits::max_term_bytes` now also covers numeric builtin
  results, forward and reverse, which are sized from their value before the literal is
  rendered (#6929), and the parse behind `log:parsedAsN3` and `log:semantics`, which is
  charged as it builds terms, so a short source whose prefixes or copied terms expand is
  refused before the expanded formula is built (#6894). The document's own parse stays
  uncharged.
- **sparq-engine:** a `SELECT` whose deadline passes or that is cancelled while its result
  terms are materialised returns the budget error instead of a complete, late result. This
  covers `query`, `query_with_budget`, the `WHERE` step of `CONSTRUCT`/`DESCRIBE` and
  `EXPLAIN ANALYZE`. (#6946)
- **SERVICE (results XML):** elements and attributes are matched by namespace as well as
  local name, so an element in another namespace or with an undeclared prefix is ignored and
  can no longer stand in for a result, binding or term, or cut a literal short (#6932);
  `its:dir` sets a literal's direction only when `its` is declared as the ITS namespace
  (#6935); triple terms nested more than 61 deep are refused, the depth SRJ admits (#6916).
- **sparq-zk:** `ZkDataset::query_traced` refuses a query with a `FROM` or `FROM NAMED`
  clause, with the verifier's reason, instead of returning an empty trace. (#6950)
- **sparq-solid:** a graph named by a bare `scheme://` (for example `<https://>`) is no
  longer seeded as the container of every pod root, so its `.acl`/`.acr` no longer take part
  in their inheritance. (#6939)
- **LWS:** extension link relations compare case-insensitively wherever they are stored,
  matched or searched, as RFC 8288 requires (#6899); the storage owner is notified of a
  Delete whose prior state cannot be read, and every other non-open subscriber is still
  refused (#6912); a listing has no `Last-Modified` when the container's or any member's
  time is unknown, a member of unknown time lists no `modified`, and a linkset's `self`
  entry omits `modified` instead of dating it the epoch (#6919, #6924); while a journaled
  change is being put back, requests and subscription topic checks are decided on the
  resource as it was before the change, so a caller only the change would admit gets `403`
  at once instead of `503` (#6925).

## [0.1.6] - 2026-10-13

First release with the `sparq-rdf` PyPI wheels (the v0.1.5 wheel builds failed; npm 0.1.5
packages were published). Publication is not implied by this entry; verify the tagged run
and every registry and release artifact.

The entries for #6869 and #6897 were added after the v0.1.6 release commit (`66bebdb3`).
Both changes are in that commit, but its copy of this file does not list them.

### Added

- **sparq-lws-core:** the type index and `QUERY` type search, paged, listed in the storage
  description. Experimental. (#6650)
- **sparq-lws-core:** the token endpoint accepts OpenID Connect ID tokens, with DPoP proofs
  for bound ones. (#6721)
- **LWS authentication suites as packages:** `sparq-lws-authn` defines the suite interface;
  `sparq-lws-authn-saml` adds SAML 2.0 subject tokens, `sparq-lws-authn-openid` holds the
  OpenID Connect suite and `sparq-lws-authn-ssi` the did:key and controlled identifier
  suites. A deployment chooses which suites the token endpoint offers. Experimental, not
  published to crates.io. (#6819, #6820, #6821)
- **CI:** hosted previews of the site, specs and papers for pull requests that change them.
  (#6818)
- **Research prototypes** (proof-methods/, not part of the shipped runtime): a Noir opening
  written with field-constraint rotations and additions (#6815), and tamper checks for both
  Noir openings plus a gate-count script (#6816).

- **sparq-e2ee-ng:** `PublicGrant::check_epoch` enforces a grant's signed `max_epoch`
  ceiling. (#6853)
- **Research prototypes** (zk/, not part of the shipped runtime): one variable-length BLAKE3
  opening for the 64-bit integer result circuits (#6829).

### Changed

- **LWS token endpoint:** a SAML 2.0 subject token is refused unless the assertion's
  `NameID` is an http(s) URL. Every subject token's expiry is checked again just before an
  access token is issued, still with the clock-skew allowance, so a token that expires while
  its documents are fetched is refused. (#6819, #6821)
- **sparq-trust (status lists):** `decode_encoded_list` now rejects a `u` (base64url) body
  whose length is ≡ 1 mod 4 even when the leftover bits are zero (for example `ugAAAA`);
  such a body has no byte-string meaning, and every other non-canonical form was already
  refused. A list published by a conforming encoder is unaffected. (#6873)
- **Breaking (sparq-fedclient):** pushed-down SPARQL renders every pattern position strictly as
  one SPARQL term. `lower_leaf` now returns `Result<SubQuery, RenderError>`, the interpreters
  report `InterpError::Render`, and `push_group` returns `None` for a pattern holding a
  variable name that is not a SPARQL `VARNAME`, an IRI with a character `IRIREF` forbids, or a
  `"`-prefixed literal that is not exactly one SPARQL literal. Pre-rendered literals are
  re-serialised with canonical escaping. (#6877)
- **Breaking (sparq-e2ee-ng):** `encode_secret` returns `Zeroizing<Vec<u8>>`, built in one
  buffer that is wiped on drop (#6862). `Commit::decode` refuses a parent set that is not
  sorted and duplicate-free, and `Commit::encode` writes it that way (#6845).
- **Breaking (sparq-lws-core):** `parse_links` returns an iterator of `Link` values parsed on
  demand, so the header caps bound the parsing work (#6839). The notification sender takes a
  `Prepared` batch; `Notifier::dropped()` counts only notifications that were owed, and
  subscriptions past the delivery bound are counted by `Notifier::unprepared()` (#6841).
- **sparq-reason:** deleting from a materialized graph with an RDFS meta schema runs an
  incremental DRed delete instead of rebuilding the closure. (#6842)
- **sparq-solid:** a rules-free `DELETE`/`INSERT … WHERE` update commits without forking the
  store. (#6830)
- **SERVICE and sparq-fedclient** share one SPARQL results decoder and SRJ driver, one SSRF
  resolver, and one pattern and N-Triples term renderer; sparq-fedclient parses federation
  results with the engine's streaming SRJ reader. (#6840, #6872, #6879, #6884, #6895, #6896,
  #6898)
- **sparq-core:** shared hex, percent, JSON-string, civil-date, base58btc and base64url codecs
  replace per-crate copies. (#6850, #6864, #6866, #6868, #6873)
- **sparq-shacl:** one JS report renderer replaces the two wasm copies, with public
  `to_js_json` and `message_text` helpers on the report. (#6856)
- **CI:** zk-native-composition also runs when `supply-chain/config.toml` changes (#6861); the
  LWS.NET suite's own 57 test definitions run as a ratchet (#6831).

### Fixed

- **Release pipeline:** release files are staged in an empty `release-assets/` directory.
  v0.1.5 published the repository's `assets/logo.svg` as an extra asset with no provenance;
  every other v0.1.5 asset is covered by the isolated-builder bundles. (#6812)
- **Publish pipeline:** the `sparq-rdf` wheel build no longer passes `--release` with
  `--profile`, which current maturin rejects, and the npm provenance checks wait for the
  registry to serve the new version. (#6817)
- **sparq-solid / sparq-prov (date stamps):** epoch seconds before 0000-03-01 now format to the
  correct proleptic-Gregorian date. The previous conversion was one day late there (and could
  emit 29 February in a non-leap year); the only dates it already got right were
  29 February of years divisible by 400. For such instants a trust-graph grant's
  `auth:notAfter` and its deterministic grant IRI change (for example `-62167219200` now formats
  as `0000-01-01`, not `0000-01-02`), and years -1 to -999 are now written with four digits
  after the sign (`-0001`, not `-001`), as XSD requires. Instants from 0000-03-01 onwards are
  unchanged; signature inputs and PROV IRIs are unaffected. (#6864)
- **SSRF:** the egress classifier shared by SERVICE, sparq-fedclient and the LWS federation
  client refuses every non-global address range. (#6852, #6870)
- **LWS:** SAML subject confirmations are alternatives, as SAML Core defines them: one
  satisfied bearer confirmation confirms the assertion (#6827); the server checks authorization before revealing set-aside or lock state
  (#6848); a store write that times out is treated as having an unknown outcome (#6860); the
  server binary forbids unsafe code (#6876).
- **sparq-mpc:** federated plans fail closed when a participant has no privacy policy. (#6825)
- **JavaScript:** the remaining RDF and SPARQL text builders validate interpolated terms
  against the grammar. (#6826)
- **sparq-reason:** the N3 nesting limit fits a 2 MiB thread stack, so deeply nested input is
  refused instead of overflowing the stack. (#6835)
- **sparq-reason:** base-graph blank nodes stay distinct from blank labels the N3 parser
  allocates. (#6779)
- **sparq-reason:** the N3 evaluator bounds its stack use on untrusted input. Under the default
  policy, terms built past 128 levels are dropped as cuts, nested closures and proof steps
  share one stack allowance per run, and a run with cuts refuses a later negation or
  aggregation instead of reading missing facts. (#6869)
- **sparq-fedclient:** the ASK reachability probe keeps an endpoint's existing query string
  and replaces only its `query` parameter. (#6897)
- **LWS:** a type-search filter too long to page is refused as too complex (422). (#6889)
- **sparq-shacl:** `LATERAL` blocks are covered by the SHACL-SPARQL pre-binding checks and the
  `VALUES` push-down. (#6846)
- **JSON-LD conformance:** the oracles compare arrays inside `@json` literals in order. (#6857)
- **CI:** the scheduled and full-sweep runs are green again (#6824, #6837), and the nightly
  visual sweep builds its inputs first and pushes re-minted baselines to a review branch
  (#6858, #6887, #6890, #6892, #6893).

## [0.1.5] - 2026-10-10

Fix-forward release after the v0.1.4 release workflow failed before creating a GitHub
Release (no v0.1.4 assets, npm or PyPI packages were published). Publication is not
implied by this entry; verify the tagged run and every registry and release artifact.

### Fixed

- **Release pipeline:** the Windows matrix rows write their archive, binary and GUI bundle
  digests in text mode (`<hex>  <name>`). Git Bash's binary-mode `*<name>` record failed the
  archive-digest collector, which stopped the v0.1.4 run before provenance and the GitHub
  Release. (#6717)
- **sparq-policy / sparq-solid (ODRL):** hardened ODRL policy evaluation and the ODRL
  authorization bridge. Some policies accepted by v0.1.4 are now rejected at parse time.
  (#6734, #6737)
- **sparq-solid:** a SPARQL Update's WHERE clause is now evaluated against the session's read
  view, the same as a query, and graphs named in `USING` / `USING NAMED` need Read access.
  (#6763)
- **sparq-solid:** a SPARQL Update request with more than one operation can no longer include a
  `DELETE`/`INSERT … WHERE` with a variable `GRAPH` target; send that operation on its own.
  (#6763)
- **sparq-server / sparq-lws-core (ODRL):** rules that target an `odrl:AssetCollection` now
  apply to the collection's `odrl:partOf` members on the server's ODRL lane and the LWS ODRL
  gate. (#6773)
- **sparq-solid:** if rebuilding the authorization view fails after an accepted `.acl` / `.acr`
  change, the store denies every request until a rebuild succeeds, instead of continuing to
  enforce the previous rules. (#6742)
- **sparq-reason:** `@forAll` universals are named by their full IRI, so `@forAll a:x, b:x`
  are two variables and `reason_n3_pass_all` no longer prints internal `__ua_` names. Exact
  writers refuse a document that would not re-read the same way. (#6701)
- **sparq-reason:** a forward N3 closure that never reaches a fixpoint stops with an error once
  it exceeds the configurable `ClosureLimits` round or fact count. The limits count rounds and
  facts, not bytes, so rules that grow a term each round can still use unbounded memory. (#6769)
- **sparq-reason:** `math:` comparisons promote numeric types as XPath does. (#6772)
- **sparq-reason:** the RDFS closure reaches its fixpoint when schema properties have schemas
  of their own, including with `why()` and incremental updates. (#6736)
- **sparq-core / sparq-engine:** `xsd:dateTimeStamp` without a timezone is ill-formed (#6725),
  and XSD 1.1 year zero is accepted (#6747).
- **sparq-engine:** integers and decimals beyond `i128` order by value (#6697), `ROUND` keeps a
  negative zero (#6703), CONSTRUCT and DESCRIBE go through `PreparedQuery` and honour `BASE`
  (#6677), and the query budget bounds CONSTRUCT / DESCRIBE N-Triples output (#6714).
- **sparq-canon:** tied RDFC-1.0 N-degree hashes break ties independently of blank-node labels
  (#6645), and RDF 1.2 permutation enumeration is lazy and budgeted (#6702).
- **sparq-shacl:** date and dateTime comparisons use the shared exact temporal comparator.
  (#6733)
- **sparq-server:** CSV, TSV and XML SELECT results are streamed instead of rendered whole.
  (#6708)
- **sparq-lws-core:** durable intents restore changes that a process stop interrupted. (#6767)
- **sparq-client:** the shared N-Triples writer validates term parts. (#6716)
- **@sparq-org/sparq:** `@sparq-org/sparq/wasm/*` resolves through the package `exports` map,
  and the wasm copy step runs on any platform Node runs on. (#6739)
- **sparq-forms:** update terms that can't be written safely are rejected. (#6707)
- **Desktop GUI:** Graph view refuses UPDATE (#6704), full-text search terms and SHACL report
  strings are escaped (#6741), and the ODRL preview shows the policy's own per-request verdict
  (#6760).
- **Site and wasm:** horizontally scrolling tables and code blocks are keyboard-focusable
  (#6777), and the parser size optimisation applies again after the spargebra rename (#6782).
- **Dependencies:** Rust dependency updates in the root and side lockfiles (#6694), and an
  npm override for `basic-ftp` (#6751).

### Added

- **sparq-solid:** `PodStore::attach_odrl_policy` keeps an ODRL policy on the store and
  evaluates its prohibitions for the requesting session on every read, query, decision and
  update path. (#6759)
- **sparq-lws-core:** `SOLID_SERVER_PROTOCOL=lws` serves the LWS 1.0 storage surface:
  storage description, paged containers, data resources with preconditions and byte ranges,
  `POST` / `PUT` / `DELETE` and linksets. Experimental. (#6728) It also accepts JSON Patch on
  data resources (#6805) and linksets (#6806), and serves access grants and access requests
  (#6730) and webhook notifications (#6731).
- **Research prototypes** (zk/ and proof-methods/, not part of the shipped runtime): the
  stacked ZK and credential-query work (#6647), a revealed-signature mode for the zkVM
  eddsa-rdfc-2022 relation (#6787), the `eddsa-sha256-merkle-2026` Merkle-root cryptosuite and
  spec (#6789), a disclosed-credential re-evaluation method (#6788), a QuickSilver prover for
  the zk/compose circuits (#6790), an AWS Nitro Enclaves attestation method (#6794), a paper
  measurement harness and executor evidence records (#6791, #6793), and a hand-written ACIR
  prototype for the integer literal opening (#6803).
- **sparq-proved-evaluator (research):** the V5 host rejects DESCRIBE and dataset clauses
  (`FROM` / `FROM NAMED`). (#6792)
- `sparq-vectors` can open canonical little-endian `.spqv` stores on big-endian hosts by
  validating the file and byte-swapping its dense f32 region into aligned owned storage; `.spqv`
  writers and the `.spqg` reader/writer remain little-endian-host only.

### Changed

- **Breaking (sparq-reason):** an N3 document whose rules cycle through negation
  (`log:notIncludes`, `log:collectAllIn`, `log:forAllIn` over a predicate the same document
  derives) now returns an error naming the negated predicate, at every N3 entry point. Acyclic
  documents are evaluated stratum by stratum. The `*_with_cycles` variants opt in to the
  previous acceptance. (#6705)
- **Breaking (sparq-engine, JSON-LD compaction):** `graph_to_jsonld_compact`, the CLI's
  `jsonld-compact` and the wasm serializer now produce JSON-LD 1.1 compaction output. The RDF is
  unchanged, but a single top-level node has no `@graph` wrapper, nodes come out in `@id`
  order, and `@id`/`@type` maps and reverse properties follow the spec. (#6674)
- **Breaking (sparq-engine, JSON-LD framing):** `graph_to_jsonld_framed`, `write_jsonld_framed`
  and the wasm framed serializer now use the JSON-LD 1.1 framing algorithm. Frames match over
  the merged graph, so matches no longer carry named-graph wrappers, `@link` behaves as
  `@once`, and a frame that matches nothing returns `{}`. (#6727)
- **Breaking (sparq-core):** the native N-Triples / N-Quads parser follows the W3C grammar.
  IRIs must be absolute, may not contain the excluded characters and allow only `\u` / `\U`
  escapes, so input it used to accept may now fail to parse. (#6723)
- **Breaking (sparq-core):** the native N-Triples / N-Quads parser requires well-formed BCP47
  language tags and an exact `ltr` / `rtl` base direction, matching the serial parser. (#6740)
- **Breaking (sparq-mcp):** `container_list` leaves out members the session cannot read, the
  stdio transport refuses requests larger than `ServerConfig::max_request_bytes`, and a new
  `query_timeout_ms` setting bounds query time. (#6700)
- Workspace, desktop, and public npm package versions move to 0.1.5, with every
  path-dependency requirement and lockfile record following.
- **Breaking (@sparq-org/solid-server):** the optional `fastify` peer dependency is now
  `^5.12.5` (was `^4.28.0 || ^5.0.0`). Fastify 4.x is end of life and has no release that
  fixes GHSA-p68q-wchp-6fh7 (authentication bypass via malformed URLs); fastify releases
  before 5.12.5 carry further request-validation advisories.

- **Breaking (sparq-vc):** `sign`, `sign_graph`, `verify` and `verify_graph` validate
  proof options before any signing or verification work: `verificationMethod` must be
  an absolute IRI, `proofPurpose` a supported VC v2 term or an absolute IRI, and
  `created` an XSD 1.1 `dateTime`. The `authentication`, `capabilityDelegation`,
  `capabilityInvocation` and `keyAgreement` purposes now hash as their VC v2 context
  IRIs (`sec:…Method`), and absolute-IRI purposes hash verbatim. Proofs signed with
  those purposes by earlier releases **no longer verify** and must be re-signed; there
  is no fallback. `assertionMethod` proofs are unaffected.
- `FROM` graph merges standardize source blank nodes apart, including a
  single `FROM`. A blank node in that merged default graph no longer aliases its
  source node accessed with `GRAPH`, even when `FROM NAMED` names the same graph.
  Protocol dataset overrides and LWS union-default expansion use this behavior;
  blank-node labels in results may change.
- `sparq_engine::QueryBudget` adds temporal/numeric capacity controls and
  an optional EBV dialect selector. Exhaustive struct literals must supply the
  new fields or use `..Default::default()`; defaults retain ordinary native
  behavior. Additive detailed evaluation APIs distinguish row/byte capacity,
  numeric/temporal capacity, deadline, cancellation and execution failure.
- Query wrappers retain `VERSION` announcements through algebra rewrites.
  Unknown or incompatible labels reject during query preparation; proof profiles
  explicitly require REC 2013 semantics, and UPDATE remains REC-only.

## [0.1.4] - 2026-09-26

[GPT-5] Recovery candidate after the immutable v0.1.3 release workflow failed before
creating a GitHub Release. Publication is not implied by this entry; verify the
tagged run and every registry and release artifact before using the install paths.

### Fixed

- The release job reads the pinned SLSA generator's actual `provenance-name` output
  for both signed bundles and rejects missing or unexpected names before downloading.
  The v0.1.3 workflow requested an absent output, downloaded unrelated artifacts,
  and failed while generating checksums over their directories.

### Changed

- Workspace, desktop, and public npm package versions move to 0.1.4. Root lockfile
  records follow the workspace with external dependency versions unchanged; the
  standalone bench, fuzz, and desktop lockfiles are regenerated by cargo against their
  current manifests.
- The crates.io publish set is the focused core of 12 crates plus the `sparq-spargebra`
  parser fork (see [docs/release.md](docs/release.md) §4); every other workspace crate is
  `publish = false`. The three empty `sparq-wrapper-*` stub crates are removed.
- The v0.1.3 tag and already-published container artifacts remain intact. This
  candidate rebuilds and attests its own bytes under a new immutable source tag.

## [0.1.3] - 2026-09-21

[GPT-6] New complete-release candidate after the immutable v0.1.2 attempt.
Publication is not implied by this entry; use the [release runbook](docs/release.md)
and require the cadence guard and hosted release verification to pass.

### Fixed

- [GPT-6] Already-expired or cancelled SELECT-JSON requests refuse before scanning,
  emitting output, or waiting for unrelated Rayon pool work.
- GUI installer staging uses Bash 3.2-compatible glob options on macOS. The shared
  staging step is exercised by hermetic fixtures for every desktop platform; empty
  output still fails and the full release alias/provenance contracts remain enforced.
- Desktop package and installer metadata now match the release version, instead of
  retaining the old 0.1.0 value underneath versioned asset filenames.

### Changed

- Workspace packages, Python's derived version, all three public npm packages and
  the desktop application target 0.1.3. Lockfiles preserve external dependencies;
  the private LWS crate and tooling retain their independent versions.
- Release preparation and installation documentation now distinguish the incomplete
  v0.1.2 attempt from this new candidate. The existing v0.1.2 tag, containers and
  provenance remain intact; they are not rebuilt or renamed as v0.1.3 artifacts.
- A maintainer-authorized cadence exception admits only the v0.1.3 recovery with
  pinned predecessor/tag evidence and definitive crates.io absence. All other
  versions retain the 24-hour minimum, and indeterminate reads still refuse.

## [0.1.2] - 2026-09-20

[GPT-6] **Incomplete GitHub Release.** Both container publication lanes completed,
but [run 35540471918](https://github.com/sparq-org/sparq/actions/runs/35540471918)
failed on macOS GUI staging and the alias completeness gate correctly blocked the
GitHub Release. The immutable tag and published containers remain unchanged.
The fix and next complete-release candidate belong to v0.1.3.

[GPT-6] Recovery release prepared from the changes after the immutable `v0.1.1`
source tag. Publication is not implied by this version entry; verify the release
artifacts and registries using [the release runbook](docs/release.md).

### Added

- Experimental, default-off `sparq-core/overlay-deleted-projections` caches
  deletion counts by index permutation. Its retained-memory and cold-read tradeoffs
  are documented in the core README and `bench/overlay-count`; no universal speedup
  is claimed.
- The experimental private `sparq-lws-core` server resolves `acl:agentGroup`
  membership from same-pod group documents. Missing, malformed, off-origin, and
  non-member groups grant nothing; resolution performs no outbound fetch.

### Changed

- Bind joins reuse contiguous groups only after validating sorted input; capped
  seed blocks can reuse bounded right-hand scans when no query budget is armed.
- Core updates preserve the numeric memo when the dictionary is unchanged.
- Workspace packages and all three public npm packages target `0.1.2`, including
  `@sparq-org/eyereasoner-compat` (previously `0.1.0`). The private native LWS crate
  retains its independent version. PyPI `sparq-rdf` derives the workspace version.
- CI now verifies completed nightly work and reporter identity, reserves heavy
  runner capacity, and bounds benchmark dashboard publication. Site and GUI
  dependency patches update Next.js and sharp.

### Fixed

- Nested queries restore the outer budget, cancellation handle, accounting, and
  sticky error on return or unwind; child budgets remain independent.
- Predicate statistics serialize in stable predicate-ID order without changing
  the on-disk format. UPDATE differential tests preserve RDF term identity.
- Scheduler queue-occupancy tests park both workers and release them safely on
  assertion panic, preventing the feature-matrix test hang.
- Release SLSA permissions permit the reusable provenance workflow. The Cargo
  bootstrap graph excludes the path-only introspection test dependency, while
  retaining versioned dev-dependencies in dependency-first publish validation.
- Release and package workflows require matching tag, build commit, and manifest
  versions. Automatic release-plz version calculation is contained until the first
  crates.io bootstrap; the manual version PR's tag handoff remains active.

## [0.1.1] - 2026-08-31

[GPT-6] **Incomplete bootstrap, not a complete release.** The immutable source tag
points to `1a63aa7c638bd80da55f1811d5fb97e8d014f631`. The features below describe
that source snapshot, not successful registry or binary publication. As verified on
2026-09-12, its release workflow failed before starting jobs; no GitHub Release,
crates.io packages, or PyPI `sparq-rdf` distribution were published. npm
`@sparq-org/sparq@0.1.1` and `@sparq-org/solid-server@0.1.1` exist without
`dist.attestations` and cannot be republished to add provenance.

The earlier `v0.1.0` tag was also incomplete. Both tags remain fixed for auditability;
post-tag fixes and complete-release recovery belong to `0.1.2`, not this snapshot.
APIs remain experimental and unstable.

**Crates.io build caveat:** crates.io builds resolve upstream `spargebra` 0.4.6 — the vendored SPARQL-parser conformance fixes (`vendor/spargebra/SPARQ-PATCHES.md`) apply only to git builds until the upstream PRs land.

### Added

- **Storage (`sparq-core`)** — dictionary-encoded triple store with six sorted permutation
  indexes (Hexastore/RDF-3X lineage); a 3-permutation compact-index mode (~half the index
  memory) for memory-constrained targets; parallel index construction.
- **Out-of-core mode** — build the indexes on disk and query them memory-mapped: a 100M-triple
  external build at a few GB peak RAM, then fast open with ~0 committed heap (OS page cache
  only), at query speeds matching the in-memory engine (figures: `research/BENCHMARKS.md`).
- **Parsing** — N-Triples, Turtle, N-Quads, TriG (via `oxttl`); parallel and streaming, with
  transparent `.gz` / `.bz2` / `.zst` decompression. Real-Wikidata ingestion builds all six
  permutations out-of-core on a fanless laptop (rate: `research/wikidata-ingestion-benchmark.md`).
- **SPARQL query (`sparq-engine`)** — SELECT/ASK; Basic Graph Patterns, FILTER, OPTIONAL,
  UNION, MINUS, VALUES, BIND, aggregation + GROUP BY, ORDER BY, DISTINCT, LIMIT/OFFSET;
  sort-merge, hash, and worst-case-optimal joins with greedy cardinality-based planning;
  parallel scan / filter / sort / aggregation / serialization.
- **Inference (`sparq-reason`, opt-in)** — RDFS, OWL-RL, and a Notation3 subset with
  saturate-then-sweep single-pass materialization (a large speedup over a naive fixpoint;
  figures in `research/BENCHMARKS.md` / the crate README) and union-find `owl:sameAs`.
- **CLI (`sparq-cli`)** — load/query/bench subcommands, on-disk index build + `query-mmap`,
  `reason`, a per-subsystem parallel-scaling harness, and hardware-tiered release binaries
  (per-ISA prefetch tuning selected per silicon family).
- **HTTP server (`sparq-server`)** — W3C SPARQL 1.1 Protocol query endpoint (GET/POST) and
  Graph Store HTTP Protocol read side; JSON / XML / CSV / TSV results with content
  negotiation; Docker image (distroless, `ghcr.io/sparq-org/sparq-server`).
- **WebAssembly (`sparq-wasm`, unpublished)** — the core engine compiled for the browser with
  a minimal bundle (no threads, compact index); ships via npm later, not crates.io.

- **Python full-text search (`sparq-py` × `sparq-text`)** — the `TextIndex`
  lifecycle follow-up recorded in `crates/sparq-py/TODO.md` is implemented on the
  wrapper: `Graph.text_search(query, any=False, limit=None)` returns BM25-ranked
  `(Term, score)` hits over the default graph's string literals (AND of tokens by
  default, `any=True` for OR, `*`-suffix prefix tokens), and `Graph.query_text`
  runs SELECTs with the `text:` magic predicates (`text:matches` /
  `text:matchesAny` / `text:score`) through `sparq_text::query_text`. The index is
  built lazily on first use, cached on the `Graph`, and invalidated on every
  mutating swap (`update` / `reason` / `reason_n3_with` — the wrapper's mutation
  paths rebuild the graph, so lazy rebuild, not `apply_delta`, is the policy that
  matches); `build_text_index()` builds eagerly (returns the indexed-literal
  count) and `drop_text_index()` releases the cache. Opt-in stays consistent with
  native (full-text is engaged by depending on `sparq-text`; the new edge is on
  the leaf `sparq-py` crate only, so engine/CLI/wasm stay text-free; `sparq-text`
  itself is unchanged). 12 new pytest cases (38 → 50).
- **Concurrent-serving Wave A2 + A3 (`sparq-serve`)** — the single sequenced
  writer with group-commit over the A1 generation ring (`research/concurrent-serving.md`
  §6.5). One writer thread owns the sole right to publish generations; updates
  arriving within a group-commit window (default 3 ms / 256 updates) apply to one
  working copy and publish as ONE generation (one epoch tick), with per-update
  atomicity — a failed update is reported to its submitter and skipped, never
  poisoning its batch (re-fork-and-replay recovery for partial mutation). Opt-in
  `CommitGranularity::CommuteGroup` splits a window into maximal runs of
  provably-commuting pure-data updates via conservative graph-level footprint
  analysis (`Footprint::of_sparql`; same-named-graph opposite-polarity or
  unanalyzable = barrier) and publishes one conflict-free generation per run —
  committed result is byte-identical to serial (FIFO application either way).
  `GraphApplier` is the production `ApplyUpdates` (structural `Graph::fork` +
  delta-overlay apply + threshold compaction). **A3**: `Writer::submit`'s returned
  generation number doubles as a single-node read-your-writes `shard_seq` token;
  `GenerationRing::read_your_writes(token)` pins the current generation iff it
  already reflects that commit (`number >= token`), `None` otherwise (a lagging
  replica must wait/redirect). Readers never block — `current()` stays lock-free.
  Tested: group-commit + FIFO + failed-update isolation, commutativity-batch
  differential correctness (CommuteGroup == Window == serial, + 200-op fuzz),
  50k-triple bulk-update atomicity (a concurrent sampler sees 0-or-all, never a
  partial prefix; never stalls), retention/pinning under sustained writes, and
  read-your-writes token semantics. Benched in `bench/serve/writer_spike`
  (group-commit ~7.8× writer throughput at batch 16 vs 1; readers within ~1.3× of
  idle p99 under load; the too-large-batch regression recorded honestly).
  `sparq-serve` stays out of the `sparq-wasm` dependency graph (server-side only).
- **Concurrent-serving Wave B — read-side scheduler (`sparq-serve`)** — the
  cost-aware query `Scheduler` (`research/concurrent-serving.md` §6.2; goal #4
  requirements 3 + 4: cheap-query prioritisation + no head-of-line blocking). A
  bounded thread pool with two lanes split by a crude cost estimate (Wierman &
  Nuyens: SRPT tolerates crude size errors): **cheap** jobs are prioritised
  (FIFO) and always keep a reserved worker, while **heavy** jobs run under a
  bounded concurrency cap (default `cores/2`, clamped `<= workers-1` so a cheap
  worker is always free). The reserved-cheap-capacity invariant is the structural
  no-head-of-line guarantee — an expensive-query flood can never block a cheap
  query, because at least one worker is always available the instant a cheap job
  arrives. Within the heavy lane, ordering is Umbra-style SRPT-approx + unbounded
  aging (litreview-C: `p0 = 10^4` start, cost lowers priority, wait raises it), so
  the most-postponed heavy job eventually becomes the max-priority pick —
  starvation-free. Readers still pin a generation on entry *inside* the submitted
  closure (A1 snapshot consistency), so scheduling reorders *when/where* work runs
  but never *what* it computes: results are byte-identical to unscheduled
  execution. Library-first: sync, runtime-agnostic (`std::thread` + condvars, no
  HTTP/async types); the estimator and the work are both injected, so the
  scheduler never reaches into the engine itself. Tested (empirical-honesty
  suite): differential result-equality vs direct execution (closure + real-engine
  COUNT queries over the ring), bounded heavy concurrency, head-of-line cheap-p99
  containment under a concurrent expensive query (open-loop,
  coordinated-omission-safe arrival), starvation-freedom under a sustained cheap
  flood, SRPT-orders-cheaper-first + aging-overtakes-a-cheaper-fresh-heavy
  (deterministic), no-regression on an all-cheap workload vs a plain pool,
  panic-isolation, and shutdown shed-don't-hang. Honest scope: true preemption is
  out (the engine has no re-entrant suspend/resume); the cap + reserved capacity
  deliver the no-HoL property without it. Stays out of `sparq-wasm`'s graph.
- **Python bindings parity wave (`sparq-py`)** — the Python `Graph` catches up with
  the engine/reasoner surface: native `ask()` (engine early-exit instead of the
  SELECT-count rewrite; SELECT still accepted), new `construct()` / `describe()`
  (lists of `(s, p, o)` `Term` tuples; DESCRIBE is concise-bounded-description),
  named-graph parity (the stale "named graphs unsupported by update / dropped by
  reason" caveats removed: updates ride engine update v2, and `reason()` /
  `reason_n3_with()` now carry `Graph.named` across the rebuild), new
  `inconsistencies()` (OWL 2 RL clash report from `sparq_reason::inconsistencies`),
  and new `reason_n3_with(rules)` (caller-supplied N3 rules over an already-loaded
  graph, composed exactly like `MaterializedN3Graph`'s fallback: default graph
  rendered as N-Triples under the rules document, run through `reason_n3`; on error
  the graph is unchanged). 18 new pytest cases (20 → 38); README/TODO refreshed.
  Verified non-gap recorded honestly: full-text `text:` predicates do NOT work
  through plain `Graph.query` — `sparq-text` is a deliberately standalone opt-in
  crate, so exposing it needs a `TextIndex` lifecycle on the wrapper (left as a
  documented follow-up in `crates/sparq-py/TODO.md`, not wired in quietly).
- **JS/wasm parity wave (`@sparq-org/sparq` + `sparq-wasm` + `sparq-core`)** — six recorded
  parity gaps closed; wasm bundle 1,593,075 → 1,643,103 B (+50,028 B, +3.14%, all from
  three new wasm capabilities, measured per feature; JS-only features byte-identical):
  - **ASK from JS** (0 B): `queryBoolean()` now uses the engine's native ASK (boolean
    JSON form, first-solution early exit) instead of the SELECT-rewrite + count path;
    `queryJson()` serves ASK too. Plus a test pinning full-text-style matching via plain
    SPARQL string functions (and that `REGEX` stays compiled out of wasm by design —
    the engine's non-default `regex` cargo feature).
  - **Named graphs** (+16,906 B): wasm `Store.loadDataset` (N-Quads/TriG named graphs
    preserved); JS `options.dataset` on `fromString`/`fromQuads`; `GRAPH`/`FROM`/
    `FROM NAMED` queries and full-dataset SPARQL Update (already compiled in) now
    reachable; `match()`/`countQuads()` graph-aware (wildcard spans named graphs via a
    `UNION { GRAPH ?g … }`).
  - **Streaming results** (+4,575 B): wasm `Store.queryChunks` cursor over the engine's
    chunked SPARQL-JSON serialiser (~64 KiB, row-boundary splits, concatenation
    byte-identical to `query()`); JS `queryBindingsStream()` generator (`for…of` and
    `for await…of`) backed by a chunk-boundary-agnostic incremental row parser
    (`SparqlJsonRowsParser`), `queryJsonChunks()` for raw forwarding.
  - **Incremental updates from JS** (+28,547 B: `applyDelta` +14,895, `updateInPlace`
    +13,652): new core API `Graph::apply_delta_nquads` (N-Quads batch, deletes-first,
    routed per graph, named graphs auto-created, bnodes by label); wasm
    `Store.applyDelta` + `Store.updateInPlace` (engine `update_in_place`); JS
    `applyDelta`/`addQuads`/`removeQuads`, and `update()` now applies in place —
    O(batch), no index rebuild.
  - **Compressed ingest in the browser** (0 B, JS-only): `fromCompressed()` /
    `decompress()` — zstd via pure-JS `fzstd` (dynamically imported; decodes the
    multi-frame streams `CompressedSink` emits — re-verified), gzip via `node:zlib`
    (multi-member) / `DecompressionStream` (single-member, browser caveat documented
    per the D4 §3 matrix). `fzstd` is the package's single runtime dependency now.
  - **Dictionary-fetch protocol client** (0 B, JS-only): `SparqDictionaryClient`
    implements D4 §4 — `Sparq-Dictionary`/`Sparq-Dictionary-Current` negotiation,
    content-addressed (truncated-id, prefix-verified) dictionary caching with
    background warm-up from `GET /dictionary/{dict-id}`, pluggable dict-capable
    decoder hook (fzstd has no dictionary API), RFC 8878 frame-header dictID parsing.
  - JS test suite 16 → 42 (`node --test`), +1 native `sparq-core` unit test.

- **Opt-in inference proof trees (`sparq-reason`, non-default `explain` feature)** —
  `why(triple)` on `MaterializedGraph` / `MaterializedOwlGraph` / `MaterializedN3Graph`
  returns a `ProofTree` for any closure triple: which rule fired (W3C spec rule ids —
  `rdfs2..11`, `cax-sco`, `prp-trp`, `scm-*` — or documented engine rules `inv-dom`/
  `inv-rng`/`sym-dif`, `n3-rule-<i>`) from which premises, recursively to asserted facts.
  The shape is flat and ZK-witness-friendly (premises-before-conclusion node list, root
  last, shared sub-proofs deduplicated, deterministic, terms as self-contained strings —
  a planned ZKP module can consume it as a derivation witness); JSON + indented-text
  renderings; depth/size caps (`ExplainOpts`). Proofs are *a witness, not all witnesses*,
  and always reflect the CURRENT base: after a delta, retracted supports are never served
  (an alternative support is found, or the triple no longer explains).
  Design: derivations are *reconstructed* from the counting engines' closed TBox +
  deterministic emission functions (plus raw TBox edge maps and base reverse indexes kept
  under the feature) rather than stored per derivation. OWL fallback mode (recursive/
  equality features) is documented as unexplained; N3 `why()` re-runs the batch engine
  with proof recording per call. Id-level batch N3 proofs bridge via
  `explain::n3_proof_tree`. The feature is cfg'd out entirely by default: zero hot-path
  cost, zero wasm impact (sparq-reason is not in the wasm graph; bundle byte-identical).
  When ON: batch `materialize_*` is unchanged (untouched code); incremental handles pay a
  bounded constant for the base reverse indexes on initial build, and small deltas stay
  ms-scale and far faster than re-materialization (measured cost in the crate README); N3
  unchanged (no extra maintenance state). Design lever if that ever matters: build the
  indexes lazily on first `why()`.

- **Opt-in full-text search over literals (`sparq-text`, new crate)** — a small,
  owned BM25 inverted index over a graph's string literals (UAX #29 tokenizer +
  Unicode lowercasing via `unicode-segmentation`; deliberately no tantivy) where
  the dictionary term id IS the document id, so hits join back to triples through
  the ordinary permutation indexes. `TextIndex::build` scans the dict once
  (rayon-sharded under `parallel`); `apply_delta` mirrors `Graph::apply_delta`
  batches incrementally (pinned equal to a rebuild by a differential test).
  Query surface: AND (`search`), OR (`search_any`), `*`-suffix prefix tokens
  (autocomplete), BM25 scores — and, behind the default-on `engine` feature, the
  `text:` magic predicates (`http://sparq.dev/text#`): `?lit text:matches "q"` /
  `text:matchesAny` / `text:score ?s`, rewritten at the spargebra-algebra level
  into inline `VALUES` over the hits and executed through the engine's existing
  `PreparedQuery: From<spargebra::Query>` seam — zero engine changes, zero wasm
  impact (bundle byte-checked; the crate sits outside every default dependency
  graph, like `sparq-geo`/`sparq-vectors`). Build / index-size / query-latency figures
  on 1M synthetic literals: `crates/sparq-text/README.md` (run its `bench_text` example).
- **Opt-in time-travel queries (`sparq-serve`, `sparq-server`)** — a retained
  generation IS a queryable snapshot. Library: `RingConfig::time_travel`
  (`TimeTravelConfig { max_generations, max_age }`, default `None`) extends ring
  retention beyond the concurrency bound K (K stays a floor — time travel extends,
  never shrinks); `GenerationRing::at(n)` pins a retained generation,
  `Generation::published_at` (stamped by the injectable `RingConfig::clock`) +
  `GenerationRing::as_of(t)` resolve "as of T" to a generation, honest `None` once
  history ages out. Server (non-default `time-travel` cargo feature):
  `?generation=N` on `/sparql` (URL or url-encoded body) serves the store as of
  that generation; every `/sparql` response carries a `Sparq-Generation` header
  (update 204s carry the generation containing the update — the read-your-writes
  token, the horizontal-scaling ADR's shard_seq concept); aged-out → `410 Gone`,
  never-published/unparsable/pinned-update → `400`; retention via
  `--time-travel-generations` [16] / `--time-travel-max-age` [off]. Feature off:
  the parameter handling is compiled out (tests cover both compilations). Memory
  cost recorded honestly: each retained generation is a FULL `Graph` until the
  structural-fork follow-up lands (delta-chain/OSTRICH-style retention is the
  named follow-up; the API needs no change for it). Wasm bundle unchanged.
- **GeoSPARQL function completion (`sparq-geo`)** — the `geof:` registry grows from
  12 to 35 functions: `geof:getSRID` (`xsd:anyURI`), the generic DE-9IM
  `geof:relate`, the full Egenhofer (`geof:eh*`, 8) and RCC8 (`geof:rcc8*`, 8)
  relation families (GeoSPARQL 1.0 Req 25/26 matrix patterns), the set operations
  `geof:intersection`/`union`/`difference`/`symDifference` (polygonal operands via
  geo's `BooleanOps`; other operand types are a clear per-row expression error),
  and `geof:buffer` (unlocked by the geo 0.30→0.33 bump; metric radii buffer in a
  local equirectangular metre frame). All exercised through real SPARQL.
- **GeoIndex: antimeridian, named graphs, incremental updates (`sparq-geo`)** —
  ball queries crossing ±180° split into two longitude windows (merged, deduped;
  brute-force-verified near the seam); `GeoIndex::build` scans every named graph
  and entries record their origin graph + `geo:asWKT` node; new
  `GeoIndex::apply_delta` mirrors a `Graph::apply_delta` batch into the R-tree
  incrementally (rstar insert/remove, O(batch·log n) — no rebuild), including
  `geo:hasGeometry` ownership re-keying.
- **CRS reprojection (`sparq-geo`, opt-in `reproject` feature)** — pure-Rust
  proj4 (`proj4rs`; no C dependency) behind a curated EPSG table (27700 — verified
  against the Ordnance Survey worked example to ~1e-6°, 3857, 2154, 25832/25833,
  UTM 326xx/327xx): `reproject::to_crs84` brings projected literals into the
  geographic machinery (metric distance, GeoIndex).
- **HDT quality-of-life (`sparq-hdt`)** — GZipped containers (`.hdt.gz`) are
  detected by magic bytes (not file names) and decompressed on the fly in every
  entry point; new `header()`/`header_reader()` expose the HDT header (dataset
  metadata triples — VoID statistics, provenance) as a queryable sparq `Graph`.
- **CLI HDT ingestion (`sparq-cli`, opt-in `hdt` feature)** — `--features hdt`
  wires sparq-hdt into the loader dispatch: format argument `hdt` or a
  `.hdt`/`.hdt.gz` extension loads through `sparq_hdt::load`; without the feature
  the CLI exits with a rebuild hint. Off by default (MSRV 1.87 vs the CLI's 1.85
  floor + decode-stack weight; rationale in `crates/sparq-cli/Cargo.toml`).
- **Recorded engine/core API seams (audit of the opt-in crates' TODOs)** — the
  cross-crate seams the "modify no existing crate" waves recorded, now implemented:
  - `sparq-core`: `Graph::load_str_with_base` / `parse_to_triples_with_base`
    (base-IRI resolution for Turtle/TriG — removes sparq-shacl's oxttl+`from_parts`
    workaround); `Dict::iter()` (the official dense-1-based-id term iterator
    sparq-introspect leaned on by hand); `Graph::iter_ids` / `iter_ids_sorted(col)`
    (borrowing canonical-id triple iterator, overlay-merged, zero alloc per row —
    sparq-shacl's term scans, sparq-sim's distinct subject/object enumeration);
    regression test pinning `Graph::save` on a SPARSE numeric cache (the panic
    sparq-py recorded was already fixed by `dense_numerics`; now pinned).
  - `sparq-engine`: **`PreparedQuery`** — parse-once / execute-many entry points
    (`query`/`ask`/`count`/`query_json`/`construct`/`describe`
    `*_prepared(_with_budget)` twins; the string APIs are now thin wrappers), the
    seam sparq-rsp recorded for per-window evaluation without re-parsing; and
    `#[derive(Debug)]` on `QueryResult` (workspace TODO, recorded by sparq-nlq).
  - `sparq-engine` **`cs-planner` feature (opt-in, non-default)** + `sparq-introspect`
    `characteristic_set_ids()`: characteristic-set star-join cardinality estimation
    (Neumann & Moerkotte) injected via `cs::CsTable` / `with_cs_table`; the greedy
    planner scores star candidates by the conditional CS expansion and uses
    `Σ_{C⊇Q} count(C)` as the subject-variable ndv (join order only — results
    identical; zero code in the wasm/default builds). Gate (q-error through the real
    planner recurrence vs true cardinalities, synthetic correlated stars): PredStat
    median 1.83 / gmean 7.02 / max 1283 vs **CS 1.00 / 1.00 / 1.00**.

- **Incremental inference maintenance (`sparq-reason`)** — counting-based incremental
  closure maintenance under base inserts AND deletes (deletion costs the same as
  insertion: exact derivation counts, no overdelete/rederive pass), extending T18's
  RDFS `MaterializedGraph` to two new opt-in, zero-wasm-impact siblings:
  - `MaterializedOwlGraph` (OWL 2 RL): the monotone assertional rules (prp-spo1,
    cax-sco, prp-dom/rng, prp-inv1/2, prp-symp, prp-eqp1/2, cax-eqc1/2) maintained via
    a property-orientation closure mirroring the batch `PropExpand`; `prp-trp` via a
    dedicated exact transitive layer (per-property effective-edge multisets, closure
    recomputed on touch — cost proportional to the transitive subgraph — and diffed
    into the counts). TBox mutations / scm-* and the recursive/equality features
    (sameAs, Functional/InverseFunctional, chains, restrictions, cardinality, hasKey,
    oneOf, intersection/union) take documented re-materialization fallbacks
    (`OwlMode` telemetry + `full_rebuilds()`).
  - `MaterializedN3Graph` (Notation3): a counting fast path for rule sets that
    ANALYSIS proves monotone with input-stratified negation — ground IRI predicates,
    a verified-parity builtin whitelist (log:uri, log:equalTo/notEqualTo,
    string:concatenation/scrape/encodeForUri), `?UNSCOPED log:notIncludes` only over
    predicates no rule derives (guard deltas rebuild), recursion via recursive-SCC
    layers; everything else falls back to the batch engine per mutation. Fallback
    cases include: out-of-whitelist data reached at evaluation (sticky); base
    `log:implies`-family triples (rules-as-data); and rules whose premise has NO plain
    join atom (an empty `{}` premise or a builtin/guard-only premise), since counting
    seeds emissions only from plain premise atoms and would otherwise drop their
    conclusions ([OPUS-4.8] reviews 1868/1884). The sparq-solid WAC rules and ACP
    strata a/b qualify; acp-c does not (variable conclusion predicate) — asserted by test.
  Differential property tests hold every counting-*maintained* profile equal to its
  from-scratch batch closure after every randomized edit batch (RDFS/OWL/N3);
  rule shapes outside the maintained profile (above) take the always-correct batch
  fallback rather than being maintained. Benchmarks
  (`bench/inference/incremental-bench.md`, olympics scale + a 1k-doc WAC pod):
  1-triple deltas maintain in microseconds vs ~1s re-materialization (~10⁵–10⁶x);
  10k-triple deltas 16–500x; live WAC ACL edits 11–162 ms vs the 0.84 s engine re-run,
  with the incremental initial build itself beating the batch engine (anchored
  premise evaluation). Conformance and the batch paths are untouched.

- **Severity-aware conformance + conformance memo (`sparq-shacl`)** —
  `ValidationReport::conforms_violations_only()` (CI-style gating: warnings and
  infos report but don't break conformance) and `results_with_severity(iri)`;
  the spec's `sh:conforms` is untouched and the API stays infallible. Inside
  the validator, `conforms()` now memoises `(focus, shape) → bool` with a
  cycle-soundness rule that leaves the recursion guard unchanged (a result is
  cached only when no guard re-entry escaped below its frame). W3C core suite
  unchanged at 98/98; pinned by new cyclic-shape and severity tests.

- **Neighbor-sparse fallback for `most_similar` (`sparq-sim`)** — entities whose
  signature elements all point at degree-1 neighbors (every event names exactly
  one sport) generated NO candidates in v1. `SimConfig::profile_fallback`
  (default on) fills starved slots with predicate-profile (role) matches, ranked
  below every exactly-scored result; predicate blocks are scanned
  most-selective-first with a `max(4k, 64)` stop. Re-measured on the real
  olympics eval: Sport precision@10 0.000 (0/0) → 1.000 (400/400), City 0.500
  (2/4) → 0.995 (398/400), full 2400/2400 candidate coverage, ~0.3 ms mean
  latency cost. The per-element IDF hub budget was investigated and is
  measured-and-rejected (the eval is saturated).

- **Streaming store builds, weighted RRF, bytes-backed open (`sparq-vectors`)**
  — `StreamingWriter` removes the build-phase RAM ceiling (vectors append
  straight to the `.spqv` data section, the id→slot index spills to a sidecar;
  output byte-identical to the in-RAM builder — no format change; duplicates
  reported at finalize), `fuse_rrf_weighted` (Elasticsearch-style per-list
  weights, unit weights ≡ `fuse_rrf`), and `VectorStore::open_from_bytes`
  (filesystem-less environments; validation identical to `open`, all read paths
  shared). No wasm feature wired (deliberate — the crate stays out of the wasm
  graph); DiskANN-style persistent ANN, quantization and big-endian remain
  deferred with rationale in `sparq-vectors/TODO.md`.

- **Overlay window evaluation, t0, CONSTRUCT/ASK (`sparq-rsp`)** — closed
  windows are no longer rebuilt from scratch: the new `EvalMode` selects the
  R2R materialisation strategy — `PersistentDict` (one dictionary per
  continuous query, terms interned once at push time, per-window graphs from
  already-interned ids; the new default — wins every benchmark scenario,
  1.2–5.3× over the v1 rebuild, biggest on sliding windows), `Delta` (one
  live graph + set-semantic `apply_delta` per slide with churn-driven
  compaction; measured slower everywhere, kept opt-in), and `Rebuild` (the v1
  baseline, still right for unbounded-vocabulary streams). Plus: RSP-QL
  window origin `t0` (`WindowSpec::with_t0`), and continuous CONSTRUCT
  (`ContinuousConstruct` — stream-to-stream transformation with exact
  set-diff ISTREAM/DSTREAM) and ASK (`ContinuousAsk`) query forms. All three
  modes are observationally identical (pinned by tests); README throughput
  table re-measured per mode. Zero wasm-bundle impact (opt-in crate).

### Changed

- [OPUS-5] **N3 incremental maintenance: the base↔layer ownership transfer no longer
  re-materializes (`sparq-reason`, `sq-6tykl.6`)** — a fact that is both asserted and
  derivable by a recursive-SCC layer is charged to the base while asserted, so mutating its
  base copy hands ownership between the base and the layer without changing the closure. The
  sign-homogeneous delta round could not express that hand-off and recovered with a full
  (non-sticky) re-materialization. The affected layer's own local fixpoint — recomputed in
  that round — now decides the hand-off directly: the layer step runs before the counted-rule
  step, a fact the layer re-derives is put straight back and dropped from the round's delta,
  and no derivation count is disturbed. The hand-off is settled whenever the affected layer is
  recomputed, which makes it lazy in the assert direction: retracting the base copy enters the
  round and normalizes ownership immediately, whereas asserting a fact the closure already
  holds contributes nothing to the round, so the layer keeps its copy alongside the new base
  one until a later delta recomputes that layer. The interim double ownership is
  observationally inert — while the base copy exists the layer's entry can never suppress a
  seed, and nothing consults it without the base guard. `full_rebuilds()` no longer
  increments for these deltas. Behaviour-neutral for the closure (the from-scratch
  differential oracle in `tests/incremental_n3_prop.rs` is unchanged and green); the TBox and
  guard-predicate full-rebuild fallbacks are untouched and remain documented.

- [SONNET-4.6] N3 rule-existential blank labels now use a source-fresh numbered
  namespace, so closure output may mint labels such as `_:__sk0_1_e` instead of
  the previous `_:__sk1_e` shape.

- [GPT-5.6] **Breaking (`@sparq-org/sparq`)** — `SparqStore.queryBindings(sparql, context?)` now
  returns `Promise<ResultStream<Bindings>>` instead of `Bindings[]`; await it and consume
  `data` / `end` / `error` events (or use `query()` for synchronous materialisation). Unsupported
  `context.sources` overrides, including an empty array, now reject instead of being ignored.

- **Pipelined streaming N-Triples ingest (`sparq-core`)** — `Graph::load_reader_parallel`
  now fills its 32 MiB block from repeated short `read()`s and overlaps decompression
  with parallel parse (producer thread → bounded channel → rayon parse → dict merge),
  matching the `build_external_ntriples_parallel` pipeline. Streaming ingest of a gzip/zstd
  N-Triples file is now far faster than the pre-fix per-`read()` flush and matches or beats
  decompress-then-parse (figures: `research/custom-parsers-baseline.md`).
  `load_reader_parallel` requires `R: Read + Send`.

- **Inference fixpoint linearization + delta-driven evaluation (`sparq-reason`,
  fixpoint-opt thread)** — the chain-transitivity derivation storms are gone, and
  closure-only callers stop paying for proof bookkeeping:
  * OWL-RL `prp-trp` is evaluated as the LINEAR rule `R(x,y), GEN(y,z) ⊢ R(x,z)` over
    generator edges (edges not derived by prp-trp itself; `TC(GEN) = TC(R)`), with the
    per-round schema rebuild and `prp-fp`/`prp-ifp` moved into the delta sweep —
    owl-bench `owl-transitive` (2k-edge chain, ~2M-pair closure): **54 s → 0.25 s**.
  * The N3 forward chainer detects transitivity-shaped rules
    (`{?x P ?y. ?y P ?z} => {?x P ?z}`) and runs the same linearization, bypassing the
    generic binding machinery — anc500 (500-link `:ancestor` chain): **52 s → 0.18 s**
    engine-internal (closure byte-identical, 125,250).
  * `run_closure` takes a `StepMode`: premise materialization and proof-step interning
    are skipped when the caller discards them (`reason_n3`, the CLI closure path;
    conformance keeps conclusions only) — grid30 closure 1.94 s → 1.02 s (−47%),
    dt100k −18% (engine-internal min-of-5, identical closures).
  Inference conformance unchanged (1637 pass / 0 fail / 17 documented divergences);
  wasm artifact size unchanged; refreshed EYE head-to-head in
  `bench/inference/eye-comparison.md`.

- **`sparq-geo` depends on geo 0.33** (was 0.30; clean API compatibility): brings
  the `Buffer` trait that makes `geof:buffer` implementable.
- **`GeoIndex::entries()` returns an iterator** (was a slice): entry slots are
  tombstoned/reused by incremental deletes.

- **OWL 2 RL rule completion (`sparq-reason`)** — the remaining OWL 2 RL/RDF rules
  (Profiles §4.3): `cls-oo` (oneOf member typing), `cls-maxqc1/2`
  (qualified-cardinality-0 clashes in `inconsistencies()`), the schema-level
  restriction-subsumption family `scm-hv`/`scm-svf1`/`scm-svf2`/`scm-avf1`/`scm-avf2`
  (indexed/guarded joins grouped by onProperty resp. filler — never the naive
  quadratic restriction×restriction pass), and the premise-free
  `cls-thing`/`cls-nothing1` axioms (occurrence-guarded). The rule-coverage table in
  `research/inference-completeness-audit.md` is now fully implemented or explicitly
  by-design (prp-ap, eq-ref, dt-*, reflexive scm-* — each argued). Conformance scores
  and closure throughput unchanged; zero wasm-bundle impact.

- **EXPLAIN / EXPLAIN ANALYZE (`sparq-engine`, `sparq-server`, T22)** — query-plan
  introspection: engine `explain()` renders the algebra tree plus a planning-only dry
  run of the BGP planner (greedy GOO join order with cardinality estimates, per-step
  join strategy — merge/hash/bind/worst-case-optimal — and pushed-down filters) by
  replaying the executor's own planning helpers; `explain_analyze()` (SELECT/ASK)
  executes under a thread-local per-operator trace reporting output rows + wall time
  per operator (zero-cost when off: one flag read per operator entry). Served on
  `/sparql` via `?explain=` / `explain=analyze` or `Accept: text/x-sparq-explain`.
- **Prometheus metrics (`sparq-server`, T22)** — hand-rolled text exposition at
  `GET /metrics` (no new dependencies): request counts by endpoint/status, a `/sparql`
  latency histogram, active-subscription and graph-triple gauges, an update counter.
- **SPARQL CONSTRUCT / DESCRIBE (`sparq-engine`, `sparq-server`)** — RDF-graph query
  results: spec-conformant CONSTRUCT template instantiation (unbound/illegal slots
  skipped, fresh blank nodes per solution, set-deduplicated) and DESCRIBE as concise
  bounded description; engine API `construct` / `describe` / `construct_ntriples`
  (+ `_with_budget` variants); served over HTTP with `application/n-triples` /
  `text/turtle` content negotiation under the existing query budget. W3C construct
  evaluation suites pass 9/9 run (1 skip: `FROM`).
- **Streamed SELECT results (`sparq-server`)** — JSON SELECT bodies are streamed from
  an ordered chunk sequence (engine `query_json_chunks_with_budget`; concatenation
  byte-identical, same `Content-Length`) instead of one giant string: peak server RSS
  for a 1M-row SELECT (202 MB body) drops from ~750 MB to ~405–570 MB.

### Fixed

- **Persisted per-predicate stats never loaded on `open` (`sparq-core`)** —
  `load_pred_stats` read the predicate id as 8 bytes while `save_pred_stats` writes a
  4-byte `Id`, mis-framing every record: the load always failed and `open()` silently
  fell back to recomputing the stats, which paged the ENTIRE POS+PSO permutations into
  RAM (the dominant out-of-core open cost the persisted file exists to avoid). Measured
  on the 10M-triple synthetic dir: open 0.52 s → 0.019 s, RSS after open 236 MB →
  2.3 MB (research/memory-tiering.md). Regression-tested
  (`pred_stats_load_is_some_and_exact`).
- **N3 incremental maintenance: base↔layer ownership transfer (`sparq-reason`)** —
  deleting a fact that is both asserted and derivable by a recursive-SCC layer made the
  fact re-enter the layer's derived set during a delete round (it stops seeding the local
  fixpoint), tripping the sign-homogeneity `debug_assert` (panic in debug builds, a
  needless *sticky* engine fallback in release). Now recovered with a non-sticky full
  re-materialization; the graph stays on the counting fast path. Found by the `explain`
  retraction tests; regression-tested against the from-scratch oracle.

- **Domain/range typing for TBox-orphan properties on the monotone OWL route
  (`sparq-reason`)** — on the batch single-pass path (`rdfs_closure` with the
  property-orientation closure active, i.e. any `owl:inverseOf`/`owl:SymmetricProperty`
  axiom present), a property with an `rdfs:domain`/`rdfs:range` declaration but no
  subPropertyOf/inverseOf/symmetric/equivalentProperty edge emitted NO rdfs2/rdfs3
  typing for its assertions (absent from the orientation map, the emission
  short-circuited) — diverging from the full fixpoint path. Such properties now fall
  through to the plain-RDFS emission (their expansion is the trivial identity).
  Regression-tested; conformance unchanged (1637/0/17 — no suite test hits the
  combination, which is how it survived).

### Performance

Measured against native QLever on the same machine, compute-only, cold, min-of-N. The
methodology, the full per-query tables, and the speedup ranges are single-sourced in
`bench/qlever-baselines.md` (run `bench/qlever-olympics/` / `bench/qlever-synthetic/` to
reproduce):

- Synthetic 10M and 100M join/OPTIONAL queries: faster than QLever, in-memory and
  out-of-core (mmap) alike; the advantage holds from 10M to 100M.
- Real skewed data (DBpedia/Wallscope olympics, 1.78M triples): faster on **every** query.
- Honest caveats: QLever's on-disk index is *compressed* (smaller disk footprint at
  billion-scale); billion-scale real data (Wikidata/WDBench) is untested on this hardware;
  single-pattern/FILTER comparisons short-circuit via index range-counting and are excluded
  from the claims above.

[Unreleased]: https://github.com/sparq-org/sparq/compare/v0.2.2...HEAD
[0.2.2]: https://github.com/sparq-org/sparq/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/sparq-org/sparq/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/sparq-org/sparq/compare/v0.1.10...v0.2.0
[0.1.10]: https://github.com/sparq-org/sparq/compare/v0.1.9...v0.1.10
[0.1.9]: https://github.com/sparq-org/sparq/compare/v0.1.8...v0.1.9
[0.1.8]: https://github.com/sparq-org/sparq/compare/v0.1.7...v0.1.8
[0.1.7]: https://github.com/sparq-org/sparq/compare/v0.1.6...v0.1.7
[0.1.6]: https://github.com/sparq-org/sparq/compare/v0.1.5...v0.1.6
[0.1.5]: https://github.com/sparq-org/sparq/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/sparq-org/sparq/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/sparq-org/sparq/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/sparq-org/sparq/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/sparq-org/sparq/tree/v0.1.1
