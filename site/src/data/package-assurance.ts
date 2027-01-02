// Why each package is correct (#2477): one short argument for each package, what it does not
// show, and where the evidence is. The page /assurance/packages renders this file.
//
// - The list of packages is not kept here. `src/lib/package-evidence.ts` reads it from the
//   repository when the site is built, so a package without an argument shows up on the page.
// - No numbers here. Counts of official tests, proofs, planted faults and covered lines come
//   from the files that CI enforces.
// - Every path in `evidence` must exist: test/repo-links.test.mjs checks it.
// - Before you change an argument, let somebody who doubts it compare each sentence with the
//   code. Most first versions claimed a little too much.
// - Packages for proofs and private computation keep the caveat that they are not externally
//   audited (scripts/check-privacy-claims.sh scans this directory).

export type EvidenceKind = "proof" | "official" | "compare" | "simple" | "examples" | "hostile";

export interface Evidence {
  kind: EvidenceKind;
  /** What the link shows, as the link's text. */
  text: string;
  /** Path from the root of the repository. */
  at: string;
}

export interface PackageArgument {
  /** The name in Cargo.toml or package.json. */
  name: string;
  /** Packages that only pass calls on to this one, covered by the same argument. */
  also?: string[];
  does: string;
  why: string;
  gap: string;
  evidence: Evidence[];
  /** Labels in bench/conformance-scoreboard.generated.json. */
  suites?: string[];
}

export interface PackageGroup {
  id: string;
  title: string;
  /** Shown above the group. */
  note?: string;
  packages: PackageArgument[];
}

const e = (kind: EvidenceKind, text: string, at: string): Evidence => ({ kind, text, at });

const RDF_SUITES = [
  "W3C N-Triples syntax (rdf11 rdf-n-triples)",
  "W3C N-Quads syntax (rdf11 rdf-n-quads)",
  "W3C TriG syntax + eval (rdf11 rdf-trig)",
  "W3C RDF 1.1 Turtle (EARL)",
  "W3C RDF 1.1 RDF/XML",
  "W3C RDF 1.2 N-Triples syntax",
  "W3C RDF 1.2 N-Quads syntax",
  "W3C RDF 1.2 TriG syntax",
  "W3C RDF 1.2 TriG eval",
  "W3C RDF 1.2 Turtle syntax",
  "W3C RDF 1.2 Turtle eval",
  "W3C RDF 1.2 RDF/XML",
];

const NOT_AUDITED =
  "Research software. Nobody outside the project has audited it, and it gives no security guarantee.";

export const PACKAGE_GROUPS: PackageGroup[] = [
  {
    id: "store",
    title: "Store and queries",
    packages: [
      {
        name: "sparq-core",
        does: "Reads RDF and keeps it in indexes, in memory or on disk.",
        why: "The W3C tests for each format pass. Loading in parallel must give the same graph as loading line by line, and a changed shared copy must equal a new graph after random changes. Random updates are cut off at random places, as in a crash: opening the store again gives a whole update or none of it. Damaged files must never crash the program.",
        gap: "The index files on disk have no checksum, so a changed byte can go unnoticed. TriG, RDF/XML and most Turtle are read with Oxigraph's parsers. The proofs cover only the numbering of terms and the check of very short dictionary files. A simulated crash is not a real power cut.",
        suites: RDF_SUITES,
        evidence: [
          e("proof", "Term numbers and the dictionary check", "crates/sparq-core/src/dict.rs"),
          e("official", "W3C syntax tests", "crates/sparq-conformance/tests/rdf_line_syntax_ratchet.rs"),
          e("simple", "Parallel against serial loading", "crates/sparq-core/tests/parallel_serial_load_differential.rs"),
          e("simple", "Changed copies against a new graph", "crates/sparq-core/tests/fork_differential.rs"),
          e("hostile", "Updates cut off at random places", "crates/sparq-core/src/journal_tests.rs"),
          e("hostile", "Damaged files", "crates/sparq-core/tests/mmap_corruption_oracle.rs"),
        ],
      },
      {
        name: "sparq-engine",
        does: "Answers SPARQL queries and runs updates.",
        why: "It passes the W3C tests for SPARQL 1.0, 1.1 and 1.2, except a few where the project holds that the expected answer is wrong or left open. New random queries run in sparq, Oxigraph and Apache Jena, and new random updates in sparq and Oxigraph; an unexplained difference fails the run. Many faster ways to run a query are compared with the ordinary way.",
        gap: "Random queries come from a fixed set of categories, and a mistake that all three engines share can stay hidden. That comparison uses a simpler query planner than the server and the command line do; theirs is compared with a naive evaluator.",
        suites: [
          "W3C SPARQL (1.0 / 1.1 / 1.2, query+update+syntax)",
        ],
        evidence: [
          e("official", "How the W3C tests are counted", "crates/sparq-conformance/README.md"),
          e("compare", "Random queries against Oxigraph and Jena", ".github/workflows/differential.yml"),
          e("compare", "Random updates against Oxigraph", ".github/workflows/differential-update.yml"),
          e("simple", "Random queries against a naive evaluator", "crates/sparq-engine/tests/proptest_eval.rs"),
          e("simple", "Queries split in parts that must add up", ".github/workflows/metamorph.yml"),
          e("proof", "Sums and counts in an optional mode that is off by default", "crates/sparq-engine/src/reduce.rs"),
        ],
      },
      {
        name: "sparq-substrate",
        does: "Compares and sorts values, and joins rows, for the engine and the reasoner.",
        why: "Sorting needs an order without contradictions: if a comes before b and b before c, a comes before c. Machine-checked proofs show this for every combination of a set of difficult values, including numbers that a floating-point type can't tell apart. Random tests repeat it for other values.",
        gap: "The proofs cover the comparison rule on those values, and a join step on short lists. They don't cover the engine's code that reads values, decimals, or texts with a language. Dates and times are tested, not proved.",
        evidence: [
          e("proof", "The order of terms", "crates/sparq-substrate/src/compare.rs"),
          e("proof", "A join step misses no match", "crates/sparq-substrate/src/join.rs"),
          e("simple", "Random numbers and orders", "crates/sparq-substrate/tests/proptest_order_numeric.rs"),
        ],
      },
      {
        name: "sparq-engine-serialize",
        does: "Writes graphs as Turtle, TriG, N-Quads and JSON-LD.",
        why: "Random graphs with quotation marks, line breaks and blank nodes are written as Turtle, TriG and N-Quads and read again, and must come back unchanged. Random lists go through JSON-LD in the same way. The W3C tests for canonical N-Quads compare every byte.",
        gap: "N-Quads and JSON-LD are read back with sparq's own parsers, which could share a misunderstanding.",
        suites: ["W3C RDF 1.2 N-Quads C14N"],
        evidence: [
          e("official", "Canonical output, byte for byte", "crates/sparq-conformance/tests/rdf12_syntax.rs"),
          e("simple", "Random graphs, written and read", "crates/sparq-engine-serialize/tests/proptest_roundtrip.rs"),
        ],
      },
      {
        name: "sparq-engine-service",
        does: "Sends parts of a query to other SPARQL servers (SERVICE).",
        why: "The W3C tests for SERVICE run over the real network code, against sparq's own server on the same machine. Random result tables in JSON and XML are read and compared value by value. Tests check that requests to private network addresses are refused.",
        gap: "W3C has only a handful of tests for SERVICE. One of them is left out, because sparq can't yet take the server's address from the data. No test calls servers of other vendors.",
        suites: ["W3C SPARQL 1.1 sparql11/service evaluation"],
        evidence: [
          e("official", "W3C SERVICE tests", "crates/sparq-conformance/tests/service_eval_suite.rs"),
          e("simple", "Random results in JSON and XML", "crates/sparq-engine-service/tests/proptest_srj_srx.rs"),
          e("hostile", "Private addresses stay out of reach", "crates/sparq-engine-service/src/service.rs"),
        ],
      },
      {
        name: "sparq-hdt",
        does: "Reads and writes HDT, a compressed file format for RDF.",
        why: "Generated graphs are turned into HDT files by a separate HDT library, and loading them must give the same triples as loading the text. That library also reads the files that sparq writes. Files that are cut off give an error, and a changed byte must never crash the reader.",
        gap: "The separate library is the Rust `hdt` crate. It writes texts with quotation marks differently, so those are left out of the comparison. No test file is known to come from the C++ or Java tools.",
        evidence: [
          e("compare", "Files made by the hdt library", "crates/sparq-hdt/tests/roundtrip.rs"),
          e("compare", "Written files, read by the hdt library", "crates/sparq-hdt/tests/write_roundtrip.rs"),
          e("simple", "Generated graphs against their text", "crates/sparq-hdt/tests/load_differential.rs"),
          e("hostile", "Files cut off at any point", "crates/sparq-hdt/tests/error_paths.rs"),
        ],
      },
      {
        name: "sparq-arrow",
        does: "Converts query results to and from Apache Arrow, Parquet and CSV.",
        why: "Generated results are written and read again and must be identical; for CSV they contain commas, quotation marks and line breaks. A separate check compares two queries with the results of pyoxigraph. A Parquet file that is cut short gives an error.",
        gap: "The comparison with pyoxigraph is started by hand. Reading back uses the same Arrow library that wrote the data.",
        evidence: [
          e("compare", "Two queries against pyoxigraph", "bench/arrow-interop/README.md"),
          e("simple", "Generated results through Arrow", "crates/sparq-arrow/tests/proptest_ipc.rs"),
          e("simple", "Generated results through Parquet", "crates/sparq-arrow/tests/proptest_parquet.rs"),
          e("simple", "Generated results through CSV", "crates/sparq-arrow/tests/proptest_csv.rs"),
          e("hostile", "A cut-off Parquet file", "crates/sparq-arrow/tests/parquet_error_paths.rs"),
        ],
      },
      {
        name: "sparq-codec",
        does: "Recognises, reads and writes gzip, bzip2 and zstd files.",
        why: "The compression itself is done by widely used libraries. The tests cover what this package adds: files are recognised by content, joined files are read to the end, any size of read works, and a file that is cut off is an error, never a shorter answer.",
        gap: "The libraries are trusted, not tested again. A joined file that ends exactly between two parts looks complete.",
        evidence: [e("examples", "Formats, joined and cut files", "crates/sparq-codec/tests/codec.rs")],
      },
      {
        name: "sparq-parse",
        does: "Compresses and decompresses query results piece by piece.",
        why: "Random pieces of data, empty ones too, are compressed in every mode and must come out unchanged.",
        gap: "Compression and decompression use the same libraries. Only a benchmark uses this package so far, and an answer without any piece gives an empty gzip file that the reader refuses.",
        evidence: [
          e("simple", "Random data in and out", "crates/sparq-parse/tests/proptest_roundtrip.rs"),
          e("examples", "Empty pieces", "crates/sparq-parse/tests/empty_chunk_codecs.rs"),
        ],
      },
      {
        name: "sparq-wrapper",
        does: "Lets Rust programs walk through a graph with typed values.",
        why: "Tests add, read and remove values in a real store and check what is there afterwards. A live view must show its own changes at once. Numbers that don't fit their type give an error.",
        gap: "The expected results were written by the project itself. There is no standard or second implementation to compare with.",
        evidence: [
          e("examples", "Reading and changing a store", "crates/sparq-wrapper/tests/wrapper.rs"),
          e("examples", "Live views", "crates/sparq-wrapper/tests/cardinality.rs"),
          e("examples", "Values that go through the store", "crates/sparq-wrapper/tests/codecs.rs"),
        ],
      },
    ],
  },
  {
    id: "formats",
    title: "JSON-LD, SHACL syntax and canonical form",
    packages: [
      {
        name: "sparq-jsonld",
        does: "Reads and writes JSON-LD 1.1: expand, compact, flatten, frame, and to and from RDF.",
        why: "It passes nearly all W3C tests for every operation. Its compact and framed output is also read back by pyld, an independent JSON-LD library, because sparq reading its own output could hide a mistake made in both directions.",
        gap: "A few W3C tests don't pass; the JSON-LD page counts them. Differences from pyld that were judged not to be sparq's mistake are in a list.",
        suites: [
          "W3C JSON-LD 1.1 toRdf",
          "W3C JSON-LD 1.1 fromRdf",
          "W3C JSON-LD 1.1 compact",
          "W3C JSON-LD 1.1 frame",
          "W3C JSON-LD 1.1 expand",
          "W3C JSON-LD 1.1 flatten",
          "W3C JSON-LD 1.1 html",
          "W3C JSON-LD 1.1 remote-doc",
        ],
        evidence: [
          e("official", "W3C JSON-LD tests", "crates/sparq-conformance/tests/jsonld_suite.rs"),
          e("compare", "Output read back by pyld", "crates/sparq-jsonld/tests/pyld/compare.py"),
          e("hostile", "Documents from strangers", "crates/sparq-core/tests/jsonld_untrusted.rs"),
        ],
      },
      {
        name: "sparq-jsonld-registry",
        does: "Holds short versions of a few well-known JSON-LD contexts, so that no download is needed.",
        why: "A test expands a document through every stored context and checks the result. An unknown address is refused, not fetched.",
        gap: "These are not the published contexts. Each has only the terms that the examples need, and other terms in the data can be lost without an error.",
        evidence: [
          e("examples", "Every context in use", "crates/sparq-jsonld-registry/tests/context_semantics.rs"),
          e("examples", "Unknown addresses are refused", "crates/sparq-jsonld-registry/tests/registry_loader.rs"),
        ],
      },
      {
        name: "sparq-canon",
        does: "Gives a dataset its canonical form (RDFC-1.0), which signatures and hashes need.",
        why: "It passes the complete W3C test suite. Renaming the blank nodes of random datasets must never change the result, which is the whole point of a canonical form. The algorithm is the `rdf-canon` library; the renaming test found a mistake in it, which is repaired here.",
        gap: "No test compares random datasets with a second, independent program. RDF 1.2 triple terms are outside the W3C standard, and the option for them has only the project's own tests.",
        evidence: [
          e("official", "The W3C suite", "crates/sparq-canon/tests/rdf_canon_suite.rs"),
          e("simple", "Random renaming of blank nodes", "crates/sparq-canon/tests/proptest_canon_determinism.rs"),
          e("hostile", "Datasets built to take forever", "crates/sparq-canon/tests/bounded_canonicalization.rs"),
        ],
      },
      {
        name: "sparq-shaclc",
        does: "Reads and writes the compact syntax for SHACL shapes.",
        why: "The test files, most of them from the JavaScript library shaclc-js, must give the same graph as their Turtle versions, which Oxigraph's parser reads. Wrong documents must be refused. Documents drawn from the grammar can be written and read again.",
        gap: "The compact syntax is a draft. The extended form comes from shaclc-js and is no standard.",
        evidence: [
          e("compare", "Test files against Turtle", "crates/sparq-shaclc/tests/conformance.rs"),
          e("simple", "Against an older parser of this project", "crates/sparq-shaclc/tests/differential_scs.rs"),
          e("simple", "Documents drawn from the grammar", "crates/sparq-shaclc/tests/random_documents.rs"),
        ],
      },
      {
        name: "sparq-n3-patch",
        does: "Reads N3 Patch, the way Solid clients change a document.",
        why: "The tests go through the rules of the Solid Protocol. Documents that break one must be refused, and the changes read from correct ones are checked.",
        gap: "The expected results are the project's own reading of the text. The N3 itself is read by Oxigraph's parser.",
        evidence: [e("examples", "Rule by rule", "crates/sparq-n3-patch/tests/patch.rs")],
      },
    ],
  },
  {
    id: "reasoning",
    title: "Reasoning and validation",
    packages: [
      {
        name: "sparq-reason",
        also: ["sparq-reason-wasm", "sparq-reason-diff"],
        does: "Derives new facts with RDFS, OWL 2 RL, Notation3 rules, RIF and Datalog.",
        why: "The W3C tests for RDF semantics pass when the test program adds a few general RDF and RDFS rules that the package leaves out on purpose. For OWL 2 RL and the N3 community's tests, a report names each test with a different result. OWL results are compared with the Python library owlrl, N3 results with examples from the EYE reasoner and Datalog results with Soufflé. After every random change, the updated result must equal one computed from the start.",
        gap: "Most W3C tests for RIF Core are skipped, because they use parts that are not supported. The answers of owlrl were recorded earlier for chosen cases. EYE itself is not run: some expected answers come from its own files, others were written in this project, and they show only that nothing is missing.",
        suites: [
          "Inference (rdf-mt / OWL 2 RL / N3 / entailment / rdf-turtle)",
          "W3C RDF 1.2 Semantics",
          "W3C RIF WG Core test suite",
          "N3 parser (EARL)",
          "N3 extended (EARL)",
        ],
        evidence: [
          e("official", "Report of the inference tests", "inference-conformance-report.md"),
          e("compare", "OWL 2 RL against owlrl", "crates/sparq-reason-diff/tests/rl_differential.rs"),
          e("compare", "N3 against examples from EYE", "crates/sparq-reason/tests/eye_cases.rs"),
          e("compare", "Datalog against Soufflé", ".github/workflows/datalog-souffle.yml"),
          e("simple", "Random changes against a new start", "crates/sparq-reason/tests/incremental_owl_prop.rs"),
        ],
      },
      {
        name: "sparq-reason-el",
        does: "Sorts the classes of large OWL 2 EL ontologies into a hierarchy.",
        why: "For a set of small ontologies the complete hierarchy was derived by hand: every relation must be found, and no other. W3C test cases for OWL 2 EL run too, and each known miss is listed with a reason. Running in parallel or after a change must give the same hierarchy.",
        gap: "The Java reasoner ELK uses the same rules, but the tests don't run it. Parts of OWL 2 EL are not supported; the package counts what it skipped.",
        suites: ["OWL 2 EL classification (sparq-reason-el)"],
        evidence: [
          e("official", "W3C cases for OWL 2 EL", "crates/sparq-conformance/tests/el_suite.rs"),
          e("examples", "Complete hierarchies, by hand", "crates/sparq-reason-el/tests/differential.rs"),
          e("simple", "Parallel against serial", "crates/sparq-reason-el/tests/par_differential.rs"),
          e("simple", "After changes against a new start", "crates/sparq-reason-el/tests/incremental.rs"),
        ],
      },
      {
        name: "sparq-reason-ql",
        does: "Rewrites a query so that a plain store answers it under an OWL 2 QL ontology.",
        why: "On random ontologies and data, the rewritten query must give the same answers as deriving all facts first with a small, separate program. Rewritten queries for chosen cases were also worked out by hand.",
        gap: "Experimental. Only simple queries are accepted, and the data must be free of contradictions. Part of OWL 2 QL is not supported, and the package reports what it skipped.",
        suites: ["OWL 2 QL (DL-Lite_R) certain-answer oracle", "OWL 2 QL entailment-regime graduated subset"],
        evidence: [
          e("simple", "Random cases against derived facts", "crates/sparq-reason-ql/tests/chase.rs"),
          e("examples", "Rewritings worked out by hand", "crates/sparq-reason-ql/tests/oracle.rs"),
        ],
      },
      {
        name: "sparq-reason-dl",
        also: ["sparq-dl-wasm"],
        does: "Checks OWL 2 ontologies for contradictions and tells which profile they fit.",
        why: "On random ontologies its answers must equal those recorded from HermiT, an established reasoner. A second check lists every small model of random ontologies: where a model exists, the reasoner may not report a contradiction. It is allowed to answer “unknown”, and the tests never count that as correct.",
        gap: "HermiT's answers are recorded, not computed in each run. Hard ontologies, unsupported parts of OWL 2 and imports can end in “unknown”. Some W3C test cases end that way, and a few give another result than expected; each is listed with a reason. The list of small models covers only a simple part of the language.",
        suites: [
          "OWL 2 DL profile identification (Direct arm)",
          "OWL 2 Direct-Semantics consistency + entailment (scoped fragment)",
        ],
        evidence: [
          e("official", "W3C OWL 2 test cases", "crates/sparq-conformance/tests/dl_suite.rs"),
          e("compare", "Random ontologies against HermiT", "crates/sparq-reason-dl/tests/owl2dl_reasoner.rs"),
          e("simple", "Against a list of all small models", "crates/sparq-reason-dl/tests/tableau_crosscheck.rs"),
        ],
      },
      {
        name: "sparq-shacl",
        also: ["sparq-shacl-wasm"],
        does: "Validates data against SHACL shapes.",
        why: "It passes the W3C tests for SHACL Core and SHACL-SPARQL. Random shapes and data are also validated by pySHACL, Apache Jena and a JavaScript validator, and all must agree on what is wrong and where.",
        gap: "The random shapes use a part of SHACL Core and stay the same from run to run. SHACL 1.2 is still a draft, so its tests can change.",
        suites: ["W3C SHACL core", "W3C SHACL-SPARQL"],
        evidence: [
          e("official", "W3C SHACL Core tests", "crates/sparq-shacl/tests/w3c_core.rs"),
          e("official", "SHACL 1.2 draft tests", "crates/sparq-shacl/tests/w3c_core_full_shacl12.rs"),
          e("compare", "Against three other validators", "crates/sparq-shacl/tests/diff_fuzz.rs"),
        ],
      },
      {
        name: "sparq-forms",
        also: ["sparq-forms-wasm"],
        does: "Turns SHACL shapes into forms, and edits into SPARQL updates.",
        why: "Random edits are turned into an update and run: the data must then hold exactly the edited values, and everything else must be untouched. Each form for a set of example shapes is compared with a reviewed file.",
        gap: "The random edits use one simple form; nested forms are tested with examples. Which input field fits a property is a choice of the DASH vocabulary and this project, and no official tests exist for it.",
        evidence: [
          e("simple", "Random edits change nothing else", "crates/sparq-forms/tests/proptest_diff_update.rs"),
          e("examples", "Reviewed forms", "crates/sparq-forms/tests/golden.rs"),
        ],
      },
      {
        name: "sparq-introspect",
        does: "Describes what is in a dataset: classes, properties and how often they occur.",
        why: "On a small example and a generated graph, its counts must equal those of plain SPARQL queries with GROUP BY. Adding a filter may never increase a count.",
        gap: "This comparison covers the counts used for filters; the full description is tested with examples. Suggestions that are guesses, such as the likely type of a property, have no right answer to test against.",
        evidence: [
          e("simple", "Counts against SPARQL", "crates/sparq-introspect/tests/facets.rs"),
          e("simple", "Laws that counts must follow", "crates/sparq-introspect/tests/facets_metamorph.rs"),
        ],
      },
      {
        name: "sparq-prov",
        also: ["sparq-prov-wasm"],
        does: "Records where derived data came from, in the W3C vocabulary PROV-O.",
        why: "On random data, the record must link to every source that the caller names, and hold exactly one link from the result to the operation that made it. For small examples, the record of a conclusion is built from the reasoner's own proof and compared with it.",
        gap: "The package does not find out by itself which sources were used. The random tests don't look for links that should not be there. The record is not signed.",
        evidence: [
          e("simple", "Random data", "crates/sparq-prov/tests/proptest_derivation.rs"),
          e("examples", "From a proof to a record", "crates/sparq-prov/tests/reason_prov.rs"),
        ],
      },
    ],
  },
  {
    id: "search",
    title: "Search, maps, streams and graph analysis",
    packages: [
      {
        name: "sparq-text",
        also: ["sparq-text-wasm"],
        does: "Finds words in the texts of a graph and ranks the hits.",
        why: "Hits on random documents must equal those of a plain scan of every text. Each score must equal, to the last bit, one from a separate program that applies the published BM25 formula. After random changes the index must equal a new one.",
        gap: "The separate programs were written in this project. They split texts into words with the same code as the index, so a mistake there would go unseen. Lucene is not part of the tests.",
        suites: ["text-search differential oracle"],
        evidence: [
          e("simple", "Hits against a plain scan", "crates/sparq-text/tests/oracle.rs"),
          e("simple", "Scores against the formula", "crates/sparq-text/tests/bm25_oracle.rs"),
          e("simple", "After changes against a new index", "crates/sparq-text/tests/delta.rs"),
        ],
      },
      {
        name: "sparq-vectors",
        also: ["sparq-vectors-wasm"],
        does: "Stores embeddings and finds the nearest ones.",
        why: "Exact search must find nearly all neighbours that numpy found; a small difference is allowed for ties. Approximate search may miss some, so the tests measure how many true neighbours it finds, and it may be only slightly worse than hnswlib. Proofs show that checking a damaged vector file never reads outside it.",
        gap: "The answers of numpy and hnswlib were recorded earlier for one set of random vectors. The proofs cover short vector files, not the file of the search index. How many neighbours are found depends on the data.",
        evidence: [
          e("proof", "Damaged files are refused safely", "crates/sparq-vectors/src/store.rs"),
          e("compare", "Against numpy and hnswlib", "crates/sparq-vectors/tests/ref_lib_verify.rs"),
          e("simple", "Approximate against exact search", "crates/sparq-vectors/tests/diskann.rs"),
          e("simple", "After changes against a new store", "crates/sparq-vectors/tests/delta.rs"),
        ],
      },
      {
        name: "sparq-sim",
        does: "Finds things in a graph that are described alike.",
        why: "The similarity must behave like one: the same both ways, highest for a thing and itself, never outside its range. Random graphs test this. For small graphs the score was also worked out by hand.",
        gap: "The search skips links that very many things share, so it can miss a match, and the random tests run without that limit. Whether two things feel similar to a person can't be tested this way.",
        evidence: [
          e("simple", "Laws of a similarity", "crates/sparq-sim/tests/proptest_metric.rs"),
          e("examples", "Scores by hand", "crates/sparq-sim/src/lib.rs"),
          e("examples", "Missing and excluded things", "crates/sparq-sim/tests/absent_and_excluded.rs"),
        ],
      },
      {
        name: "sparq-algos",
        does: "PageRank, centrality, communities and order in a graph.",
        why: "Results for small graphs were computed by hand. On random graphs, ranks must add up to one and must not change when nodes are renamed. Order and connected groups are compared with a simple search.",
        gap: "The tests don't compare with a graph library such as NetworkX. Communities are found by a rule of thumb, so there is no single right answer.",
        evidence: [
          e("simple", "Rules on random graphs", "crates/sparq-algos/tests/proptest_metamorph.rs"),
          e("simple", "Order and groups against a simple search", "crates/sparq-algos/tests/topology.rs"),
          e("examples", "Known answers", "crates/sparq-algos/tests/topology_oracles.rs"),
          e("examples", "Centrality by hand", "crates/sparq-algos/tests/centrality_extended.rs"),
        ],
      },
      {
        name: "sparq-geo",
        also: ["sparq-geo-wasm"],
        does: "Compares places and shapes, following OGC GeoSPARQL.",
        why: "Relations and flat distances for a set of shapes must equal the answers recorded from GEOS, the library behind PostGIS. For buffers, chosen points must lie inside or outside as in GEOS. On random points, the search index must find what a check of every point finds.",
        gap: "The official test program of OGC is not run, and only part of the community's GeoSPARQL benchmark passes. Distances in metres are not compared with GEOS, and between lines and areas they are approximations.",
        suites: [
          "GeoSPARQL Compliance Benchmark",
          "OGC GeoSPARQL topology compliance",
          "OGC GeoSPARQL query-rewrite extension",
        ],
        evidence: [
          e("compare", "Against GEOS", "crates/sparq-conformance/tests/geo_function_differential.rs"),
          e("examples", "The community's GeoSPARQL benchmark", "crates/sparq-geo/tests/geosparql_benchmark.rs"),
          e("simple", "Index against every point", "crates/sparq-geo/tests/index.rs"),
          e("examples", "Published coordinates", "crates/sparq-geo/tests/reproject.rs"),
        ],
      },
      {
        name: "sparq-rsp",
        also: ["sparq-rsp-wasm"],
        does: "Runs SPARQL queries over windows of a data stream.",
        why: "For each window, the streamed answer must equal the answer of the ordinary engine over exactly the data of that window. One short stream was also compared with a recording from RSP4J, a library from the research community.",
        gap: "The comparison with RSP4J covers one query and is started by hand. Sliding windows and windows by count are compared with sparq's own engine only.",
        suites: ["RSP expressivity / SRBench correctness"],
        evidence: [
          e("simple", "Stream against the ordinary engine", "crates/sparq-rsp/tests/window_oracle.rs"),
          e("simple", "Random streams", "crates/sparq-rsp/tests/proptest_window.rs"),
          e("compare", "One stream against RSP4J", "bench/rsp-window-differential/README.md"),
        ],
      },
      {
        name: "sparq-gpu",
        does: "An experiment with three calculations on a graphics card. Nothing uses it.",
        why: "Each calculation must equal the ordinary one on random data. A test fails if another package starts to depend on this one.",
        gap: "CI machines have no graphics card, so there the comparison is skipped.",
        evidence: [
          e("simple", "Card against processor", "crates/sparq-gpu/tests/correctness.rs"),
          e("examples", "Nothing depends on it", "crates/sparq-gpu/tests/deferral_premise.rs"),
        ],
      },
    ],
  },
  {
    id: "servers",
    title: "Servers, command line and federation",
    packages: [
      {
        name: "sparq-server",
        does: "Serves SPARQL and graphs over HTTP.",
        why: "Tests start the real server and talk to it over HTTP. They follow the W3C protocols for queries and graphs. Results in XML and TSV, and graphs in Turtle and RDF/XML, are read back by Oxigraph's parsers and must be unchanged.",
        gap: "The protocol tests are the project's version of W3C's, and known differences are listed. They run on one machine, without proxies or slow networks. Nobody outside the project has audited it.",
        suites: ["W3C SPARQL 1.1 Protocol (HTTP)", "SPARQL 1.1 Service Description + Graph Store Protocol"],
        evidence: [
          e("examples", "SPARQL Protocol, after W3C's tests", "crates/sparq-conformance/tests/http_protocol_suite.rs"),
          e("compare", "Results read by Oxigraph's parser", "crates/sparq-server/tests/serializer_oracle.rs"),
          e("compare", "Graphs read by Oxigraph's parsers", "crates/sparq-server/tests/graph_serializer_oracle.rs"),
          e("hostile", "Limits, overload and panics", "crates/sparq-server/tests/hardening.rs"),
          e("examples", "The documented contract", "crates/sparq-server/tests/wire_contract.rs"),
        ],
      },
      {
        name: "sparq-serve",
        does: "Lets many readers use the data while one writer changes it.",
        why: "Several threads read while a writer publishes as fast as it can. Every snapshot carries a number that would show a mix of two states, and none may appear. A bulk update is seen completely or not at all.",
        gap: "Such tests make a race likely to show, not certain.",
        evidence: [
          e("hostile", "Readers and a fast writer", "crates/sparq-serve/tests/stress.rs"),
          e("examples", "All or nothing", "crates/sparq-serve/tests/batch_atomicity.rs"),
          e("simple", "With and without the scheduler", "crates/sparq-serve/tests/scheduler.rs"),
        ],
      },
      {
        name: "sparq-http3",
        does: "Adds HTTP/3 to the servers.",
        why: "The protocol comes from the libraries quinn and h3. Tests with a real client cover what this package adds: requests arrive complete, and the limits on connections and requests hold.",
        gap: "The client uses the same libraries. Browsers are not part of the tests.",
        evidence: [e("examples", "A real client over HTTP/3", "crates/sparq-http3/tests/h3_round_trip.rs")],
      },
      {
        name: "sparq-cli",
        does: "The command line.",
        why: "Tests start the built program and check its output and exit code for the commands people use daily, also for wrong input. The recorded terminal sessions on this website run in a test, and their output must match.",
        gap: "Some commands for measuring speed have no test, and the command that compacts a store is only tested with wrong input. The work itself happens in the packages above.",
        evidence: [
          e("examples", "Commands and exit codes", "crates/sparq-cli/tests/cli_contract.rs"),
          e("examples", "The terminal sessions on this website", "crates/sparq-cli/tests/site_walkthrough.rs"),
        ],
      },
      {
        name: "sparq-mcp",
        does: "Gives AI assistants access to a graph through the Model Context Protocol.",
        why: "Tests start the shipped program and hold a complete conversation with it. Changing data is off unless the operator turns it on: a test tries to change data anyway and must be refused.",
        gap: "The tests speak the protocol themselves and use no assistant.",
        evidence: [
          e("examples", "A conversation with the program", "crates/sparq-mcp/tests/bin.rs"),
          e("examples", "Changes are refused by default", "crates/sparq-mcp/tests/roundtrip.rs"),
        ],
      },
      {
        name: "sparq-fedplan",
        also: ["sparq-fedplan-wasm"],
        does: "Decides which sources a query needs and in which order to ask them.",
        why: "A plan may be slow, but it must never lose answers. Tests check that a source is left out only when its own description rules it out, and is kept when the description is incomplete. In small examples, changing the plan halfway gives the same answer.",
        gap: "A source that describes itself wrongly can still lead to missing answers.",
        evidence: [
          e("examples", "When a source may be left out", "crates/sparq-fedplan/src/selection.rs"),
          e("examples", "Changing the plan halfway", "crates/sparq-fedplan/src/adaptive.rs"),
          e("examples", "Written against planted faults", "crates/sparq-fedplan/tests/mutation_kill_assertions.rs"),
        ],
      },
      {
        name: "sparq-fedclient",
        also: ["sparq-fedclient-wasm"],
        does: "Runs one query over several remote sources.",
        why: "However the data is divided over the sources, the answer must equal that of the ordinary engine over all data together. This is tried with random data in memory, and with fixed queries against real servers on the same machine.",
        gap: "Only part of SPARQL is supported; the rest gives an error. The sources in the tests are sparq servers or stand-ins, not public endpoints. The WebAssembly package only makes plans and runs nothing.",
        evidence: [
          e("simple", "Divided data against all data", "crates/sparq-fedclient/tests/federate.rs"),
          e("simple", "Real local servers", "crates/sparq-fedclient/tests/endpoint_loopback_result_equals_local.rs"),
          e("hostile", "Private addresses are refused", "crates/sparq-fedclient/tests/egress_classifier_table.rs"),
        ],
      },
    ],
  },
  {
    id: "assistants",
    title: "Questions in plain language",
    packages: [
      {
        name: "sparq-nlq",
        does: "Asks a language model to turn a question into SPARQL, and runs it.",
        why: "The model is not trusted. Whatever it writes, the package only runs a query that parses, reads data only, stays within a budget and calls no other server unless the operator allows it. Tests play a hostile model and hostile data. The query is always returned with the answer.",
        gap: "Whether the query means what the person asked can't be guaranteed. The tests use scripted models, so they don't show how often a real model is right.",
        evidence: [
          e("hostile", "A hostile model", "crates/sparq-nlq/tests/injection.rs"),
          e("examples", "The measuring tool, with a scripted model", "crates/sparq-nlq/tests/exec_accuracy.rs"),
        ],
      },
      {
        name: "sparq-terse",
        does: "A short notation for queries that is turned into ordinary SPARQL.",
        why: "The result is plain SPARQL that anyone can read. For random choices of abbreviations, each must be replaced by the right address and the result must be valid SPARQL. An unknown abbreviation is refused, and so is a phrase whose words point to different things.",
        gap: "The notation is this project's own, so nothing else can check it. If a word is part of several names, or two things have the same name, one can be chosen without a warning.",
        evidence: [
          e("simple", "Random abbreviations", "crates/sparq-terse/tests/proptest_keyword.rs"),
          e("examples", "Unclear words are refused", "crates/sparq-terse/tests/v_resolution.rs"),
        ],
      },
      {
        name: "sparq-kb",
        does: "This project's own notes, sources and tasks as a graph.",
        why: "Not part of the product. SHACL shapes check every entry, and fixed questions must keep their answers.",
        gap: "The shapes check the form of a note, not whether it is true.",
        evidence: [
          e("examples", "Entries against the shapes", "crates/sparq-kb/tests/ingest_shacl.rs"),
          e("examples", "Fixed questions", "crates/sparq-kb/tests/query_canned.rs"),
        ],
      },
    ],
  },
  {
    id: "access",
    title: "Access control",
    note: "These packages decide who may read what. They must refuse when anything is unclear.",
    packages: [
      {
        name: "sparq-solid",
        does: "Decides access to Solid pods (WAC and ACP) and limits queries to what a person may read.",
        why: "On a fixed set of situations three deciders must agree: the engine, a second program written separately from the standard, and a table made by hand. On a small pod, every way to place the rule files is tried. The Solid community's tests and two JavaScript libraries add outside opinions. When single statements are hidden, random queries must answer as if they were deleted.",
        gap: "The proofs cover two small functions, not a whole decision. The JavaScript libraries judge recorded decisions, and known differences are listed. Nobody outside the project has audited it.",
        suites: [
          "Solid WAC upstream tests",
          "Solid WAC upstream tests, as ACP",
          "Solid ACP upstream examples",
          "Solid WAC decision parity",
          "Solid ACP decision parity",
          "Solid SPARQL query semantics",
        ],
        evidence: [
          e("official", "Tests of the Solid community", "crates/sparq-solid/tests/conformance_solid_specification_tests.rs"),
          e("compare", "Against two JavaScript libraries", "js/test/solid-differential.test.mjs"),
          e("simple", "Three deciders", "crates/sparq-solid/tests/differential_oracle.rs"),
          e("simple", "Every case of a small pod", "crates/sparq-solid/tests/container_walk_exhaustive.rs"),
          e("simple", "Hidden equals deleted", "crates/sparq-solid/tests/pattern_scope_fuzz.rs"),
          e("proof", "A refusal carries no permission", "crates/sparq-solid/src/decide.rs"),
        ],
      },
      {
        name: "sparq-policy",
        also: ["sparq-policy-wasm"],
        does: "Evaluates ODRL policies: permissions, prohibitions, duties and limits.",
        why: "It is measured with the test suite of SolidLab. A condition that can't be decided never grants access, and a prohibition with such a condition applies; tests cover each kind of condition. Statements about two policies are checked by trying requests against both.",
        gap: "One test of the suite doesn't pass. ODRL itself leaves some meanings open, and the documentation says which reading was chosen.",
        suites: ["SolidLab ODRL Test Suite"],
        evidence: [
          e("official", "SolidLab's test suite", "crates/sparq-policy/tests/odrl_test_suite.rs"),
          e("simple", "Random policies against requests", "crates/sparq-policy/tests/odrl_compare_witness.rs"),
          e("examples", "What can't be decided", "crates/sparq-policy/tests/odrl_degraded_prohibition.rs"),
        ],
      },
      {
        name: "sparq-wac-oracle",
        does: "A table of access decisions, made to test Solid servers with.",
        why: "Each row is a request and the decision that the standard asks for, with refusals included. sparq's own engine must match every row.",
        gap: "It is a set of examples written by hand, not a second implementation. So far only sparq has been tested with it.",
        evidence: [
          e("examples", "Every row against sparq", "crates/sparq-wac-oracle/src/lib.rs"),
          e("examples", "Edge cases", "crates/sparq-wac-oracle/tests/oracle_edges.rs"),
        ],
      },
      {
        name: "sparq-control-name",
        does: "Recognises the names of access control documents, also in disguised spellings.",
        why: "A missed spelling would let someone create access rules without permission. The tests cover capital letters, trailing dots and encoded characters, also encoded many times, and a name that never settles is refused.",
        gap: "People thought up the list of spellings, so it can be incomplete.",
        evidence: [e("examples", "Spellings", "crates/sparq-control-name/src/lib.rs")],
      },
      {
        name: "sparq-trust",
        does: "A research prototype: accepts a signed statement only from a source trusted for it.",
        why: "Tests change one thing at a time in a valid case (the issuer, the signature, the subject, the time) and each change must lead to a refusal.",
        gap: NOT_AUDITED,
        evidence: [
          e("hostile", "One wrong thing at a time", "crates/sparq-trust/tests/age_over_18_e2e.rs"),
          e("hostile", "Forged certificates", "crates/sparq-trust/tests/certification_graph_e2e.rs"),
        ],
      },
      {
        name: "sparq-acbench",
        does: "Makes data and rules for benchmarks of access control.",
        why: "The rules and the right answers come from the same table, and a small separate decider computes the answers. It uses no sparq package, so a mistake in the engine's code is not copied into it.",
        gap: "The separate decider can make its own mistakes. For ODRL it lets a permission win over a prohibition, unlike sparq-policy. The generated rules look like four chosen situations, not like all real ones.",
        evidence: [
          e("simple", "The separate decider", "crates/sparq-acbench/src/oracle.rs"),
          e("examples", "What no rule covers is refused", "crates/sparq-acbench/tests/oracle_behavioral.rs"),
        ],
      },
    ],
  },
  {
    id: "solid-server",
    title: "Solid and Linked Web Storage server",
    note: "Experimental.",
    packages: [
      {
        name: "sparq-lws-core",
        also: ["sparq-lws-wasm"],
        does: "A server for Solid pods and Linked Web Storage.",
        why: "Two outside test suites for Linked Web Storage talk to the running server, and no test that passes today may fail tomorrow. Its own tests kill the server at bad moments and check what is left, and send floods of requests, forged tokens and tricky names.",
        gap: "The Solid community's test program needs an account server and is started by hand. For Solid, a separate library checks sign-ins. The version for JavaScript is not tested by the outside suites. Nobody outside the project has audited it.",
        evidence: [
          e("official", "Linked Web Storage suites", ".github/workflows/lws-conformance.yml"),
          e("official", "Solid test program", "crates/sparq-lws-core/conformance/README.md"),
          e("hostile", "Killed and started again", "crates/sparq-lws-core/tests/durable_restart.rs"),
          e("hostile", "Attacks", "crates/sparq-lws-core/tests/suite/adversarial_invariants.rs"),
        ],
      },
      {
        name: "sparq-lws-authn",
        also: ["sparq-lws-authn-openid", "sparq-lws-authn-ssi"],
        does: "Checks who signs in to Linked Web Storage: OpenID Connect, Solid-OIDC and keys of the person's own.",
        why: "The tests take a valid token and break one thing: the key, the audience, the time, the signature, or a proof used twice. Each must be refused. An outside test suite tries wrong sign-ins against the running server.",
        gap: "The identity providers in the tests are stand-ins. Nobody outside the project has audited it.",
        evidence: [
          e("official", "Wrong sign-ins, outside suite", "crates/sparq-lws-core/conformance/lws/floor.json"),
          e("hostile", "Broken ID tokens", "crates/sparq-lws-authn-openid/src/lib.rs"),
          e("hostile", "Broken self-issued tokens", "crates/sparq-lws-authn-ssi/src/lib.rs"),
          e("examples", "Signatures with a fixed key", "crates/sparq-lws-authn/tests/es256_compat.rs"),
        ],
      },
      {
        name: "sparq-lws-authn-saml",
        does: "Checks SAML 2.0 sign-ins from providers the server trusts.",
        why: "The tests sign valid assertions, then change the audience, the times or the document around them, or leave out the recipient, and each must be refused. Hostile XML must not take much time or memory.",
        gap: "The assertions are signed by the tests, not by a real provider. SAML is off by default. Nobody outside the project has audited it.",
        evidence: [e("hostile", "Changed assertions and hostile XML", "crates/sparq-lws-authn-saml/src/lib.rs")],
      },
      {
        name: "sparq-lws-blob-fs",
        also: ["sparq-lws-blob-key", "sparq-lws-blob-object"],
        does: "Stores the files of a pod on disk or in object storage.",
        why: "A stored file never changes. Tests show that a name can't be used twice, also when two writers race, that leftovers of a crash are cleaned up, and that a name can't point outside the folder.",
        gap: "Object storage is tested with a local folder and with MinIO, a server that works like Amazon's storage, not with a cloud service itself.",
        evidence: [
          e("hostile", "Races, leftovers and bad names", "crates/sparq-lws-blob-fs/tests/filesystem.rs"),
          e("examples", "Object storage", "crates/sparq-lws-blob-object/tests/local.rs"),
        ],
      },
      {
        name: "sparq-lws-crypt",
        does: "Encrypts the files of a pod in storage, when switched on.",
        why: "The encryption is AES-GCM from an established library. Tests change every single byte of an encrypted file and of a wrapped key, and move files and keys to another place: opening them must fail each time.",
        gap: "The index, which holds the linked data itself, is not encrypted; that needs an encrypted disk. The cloud key services are tested with stand-ins. Nobody outside the project has audited it.",
        evidence: [
          e("hostile", "Every byte changed", "crates/sparq-lws-crypt/tests/contract.rs"),
          e("examples", "Logs show no secrets", "crates/sparq-lws-crypt/tests/refusal_logs.rs"),
        ],
      },
      {
        name: "sparq-lws-ysync",
        does: "Passes on edits when several people change a document at once (Yjs).",
        why: "The merging itself is done by yrs, the Rust version of Yjs. Tests lose, delay and repeat log entries and let the storage fail, and no edit may be lost while the server runs.",
        gap: "Edits are shown to others just before they are stored, so after a crash the server may need the author's copy to get the last ones back. The test with real JavaScript clients is started by hand.",
        evidence: [
          e("hostile", "Lost and failing storage", "crates/sparq-lws-ysync/src/tests.rs"),
          e("compare", "Real Yjs clients", "crates/sparq-lws-core/tests/fixtures/crdt-interop/README.md"),
        ],
      },
    ],
  },
  {
    id: "sync",
    title: "Working offline and in sync",
    packages: [
      {
        name: "sparq-crdt",
        does: "Merges changes from several devices, so that all end with the same data.",
        why: "That everyone ends with the same data, in whatever order changes arrive, is proved by machine for a model of the method. Random tests run the real code next to a second, simpler model through edits, losses, repeats and restarts, and compare them after each step.",
        gap: "The proof is not about the Rust code, and nothing checks that the two models agree.",
        evidence: [
          e("proof", "All replicas end equal (model)", "formal/sparql-crdt-lean/README.md"),
          e("simple", "Real code against a simple model", "crates/sparq-crdt/tests/convergence/differential.rs"),
          e("examples", "Cases for any implementation", "crates/sparq-crdt/tests/fixtures/README.md"),
        ],
      },
      {
        name: "sparq-e2ee-ng",
        also: ["sparq-e2ee-ng-broker", "sparq-e2ee-sync"],
        does: "Encrypted sync through a server that can't read the data.",
        why: "Every edit is encrypted, and its author signs the record that names it, with standard methods from established libraries. Tests play a server that lies, reorders, repeats and withholds messages; no client in them accepted a changed or invented edit. Expected outcomes were worked out by hand from the specification.",
        gap: "Research software with no security proof and no external audit. The server sees who syncs, when and how much. If it hides an edit that nobody mentions, no one can tell.",
        evidence: [
          e("hostile", "A server that lies", "crates/sparq-e2ee-sync/tests/liar.rs"),
          e("hostile", "Changed and cut objects", "crates/sparq-e2ee-ng/tests/object.rs"),
          e("examples", "Outcomes worked out by hand", "crates/sparq-e2ee-ng/tests/fixtures/README.md"),
        ],
      },
    ],
  },
  {
    id: "credentials",
    title: "Credentials, proofs and private computation",
    note: "These are research packages. They have not been audited by outside experts and give no security guarantee: passing tests show that the answers are right, not that an attacker can't cheat.",
    packages: [
      {
        name: "sparq-vc",
        does: "Signs and checks W3C Verifiable Credentials.",
        why: "Examples that W3C publishes for the supported signature methods must verify. A changed fact, signature or key must make the check fail. W3C's own test suites run against it after changes.",
        gap: "A valid signature does not show that the signer can be trusted or that the credential is still valid. One of the methods is still a draft. Nobody outside the project has audited it.",
        evidence: [
          e("official", "W3C examples, Ed25519", "crates/sparq-vc/tests/w3c_eddsa_rdfc.rs"),
          e("official", "W3C examples, ECDSA", "crates/sparq-vc/tests/w3c_ecdsa_rdfc.rs"),
          e("official", "W3C examples, ML-DSA (draft)", "crates/sparq-vc/tests/w3c_mldsa44_rdfc.rs"),
          e("official", "W3C test suites", ".github/workflows/vc-api-interop.yml"),
          e("hostile", "Changed credentials", "crates/sparq-vc/tests/proptest_sign_verify.rs"),
        ],
      },
      {
        name: "sparq-attest",
        does: "Checks that a program runs in protected hardware (AWS Nitro, Google Confidential Space).",
        why: "Tests build documents under a test authority and break one rule at a time: signature, certificate, age, contents. Each must be refused.",
        gap: "The caller must decide which program is allowed to run. CI has no such machines, so the tests use documents that they made themselves. Nobody outside the project has audited it.",
        evidence: [
          e("hostile", "Nitro documents", "crates/sparq-attest/tests/nitro.rs"),
          e("hostile", "Confidential Space tokens", "crates/sparq-attest/tests/confidential_space.rs"),
        ],
      },
      {
        name: "sparq-zk-exact",
        also: ["sparq-zk-exact-wasm"],
        does: "Proves that an answer is exact for the credentials that were shown.",
        why: "Random queries and credentials are answered twice, by the circuit and by the ordinary engine, and must agree. Other tests give the circuit a wrong answer, which it must reject.",
        gap: `The holder can leave a credential out, and that can change the answer. ${NOT_AUDITED}`,
        evidence: [
          e("simple", "Circuit against the engine", "crates/sparq-zk-exact/tests/differential/mod.rs"),
          e("examples", "Limits and what is not shown", "crates/sparq-zk-exact/README.md"),
        ],
      },
      {
        name: "sparq-whir",
        does: "The optional post-quantum proof system of sparq-zk-exact, adapted from ProveKit.",
        why: "One change to ProveKit rewrites equations into cheaper ones. On random equations, the rewritten form must accept exactly what the first form accepts. Changed proofs must be refused.",
        gap: `The other changes rest on arguments in the README, not on a proof. ${NOT_AUDITED}`,
        evidence: [
          e("simple", "Rewritten against original equations", "crates/sparq-whir/tests/rewrite.rs"),
          e("hostile", "Changed proofs", "crates/sparq-whir/tests/proofs.rs"),
        ],
      },
      {
        name: "sparq-zk-query",
        also: ["sparq-zk-query-wasm"],
        does: "Compiles a SPARQL query into a Noir program that proves its answer.",
        why: "Lean proofs show, for a model of part of SPARQL, that the checks of each step together give the right answer. Tests run the compiled programs on small generated data and compare with the ordinary engine. When a row is changed, the program must refuse it.",
        gap: `The Lean model was written by hand and is not tied to the Noir code by a proof. ${NOT_AUDITED}`,
        evidence: [
          e("proof", "The steps add up to SPARQL (model)", "formal/zk-sparql-lean/README.md"),
          e("simple", "Programs against the engine", "crates/sparq-zk-query/tests/execution.rs"),
        ],
      },
      {
        name: "sparq-query-protocol",
        does: "Compares what a verifier asks for with what a proof method offers.",
        why: "Tests offer something weaker, another version, an unknown program or two matching offers at once, and each must be refused. Changing any field of a request must change the value that an answer is tied to, and a challenge can be used only once.",
        gap: "It checks declarations and contains no proofs. Its rules are a draft of this project.",
        evidence: [
          e("hostile", "Offers that don't match", "crates/sparq-query-protocol/tests/negotiation.rs"),
          e("hostile", "Changed requests and used challenges", "crates/sparq-query-protocol/tests/request_binding.rs"),
        ],
      },
      {
        name: "sparq-zk-acir",
        does: "Makes the same kind of proof without the Noir compiler, for fewer queries.",
        why: "Both compilers get the same queries and credentials, and their proofs are checked by the same unchanged verifier. Changed proofs must be refused.",
        gap: NOT_AUDITED,
        evidence: [e("simple", "Same cases, same verifier", "crates/sparq-zk-acir/tests/direct.rs")],
      },
      {
        name: "sparq-zk",
        does: "Turns signed credentials into the commitments that proofs work with.",
        why: "On fixed inputs, the hash function must give the same values as the one in Noir. W3C's signed examples must be accepted. Tests check that each fact used by a query is traced to the right graph.",
        gap: NOT_AUDITED,
        evidence: [
          e("official", "W3C signed examples", "crates/sparq-zk/tests/vc_bridge_w3c_vectors.rs"),
          e("compare", "Hash values against Noir", "crates/sparq-zk/tests/poseidon2_noir_cross.rs"),
          e("examples", "Facts traced to their graph", "crates/sparq-zk/tests/trace_named_graph.rs"),
        ],
      },
      {
        name: "sparq-zk-compose",
        also: ["sparq-zk-result-wasm"],
        does: "Proves the answer of a small query over signed credentials with one circuit, and checks it.",
        why: "Real proofs must be accepted, and changed answers, statements or signatures must be refused. Tests compare the signed message that the circuit rebuilds with the one the issuer signs.",
        gap: NOT_AUDITED,
        evidence: [
          e("compare", "Signed message, circuit against issuer", "crates/sparq-zk-compose/tests/result_scheme_pin.rs"),
          e("hostile", "Changed proofs and statements", "crates/sparq-zk-compose/src/result/proof_bindings.rs"),
        ],
      },
      {
        name: "sparq-zkrdf",
        does: "Shows chosen facts of a signed graph and proves conditions on hidden ones.",
        why: "The person who checks computes the answer again from the facts shown. Tests put proofs together from real signatures in ways an honest holder never would, and they must be refused.",
        gap: `It shows that the answers given are true, not that there are no others. ${NOT_AUDITED}`,
        evidence: [
          e("hostile", "Dishonest holders", "crates/sparq-zkrdf/src/tests.rs"),
          e("simple", "Two proof forms, same answers", "crates/sparq-zkrdf/tests/compact.rs"),
        ],
      },
      {
        name: "sparq-merkle-suite",
        does: "Signs a credential fact by fact, so that single facts can be shown.",
        why: "The signatures of its first form must match an older version, kept unchanged, bit for bit. The form used in proofs is compared with Noir. Changing any single input of the check must make it fail.",
        gap: NOT_AUDITED,
        evidence: [
          e("simple", "Against the frozen version", "crates/sparq-merkle-suite/tests/sha_parity.rs"),
          e("compare", "Against Noir", "crates/sparq-merkle-suite/tests/live_noir.rs"),
          e("hostile", "Each input changed", "crates/sparq-merkle-suite/tests/verify_guards.rs"),
        ],
      },
      {
        name: "sparq-mpc",
        does: "Lets several parties compute an answer together without showing their data.",
        why: "A fixed list of queries over random divided data must give the answer of the ordinary engine over all data together. Tests also show where protection ends, for example that the basic method doesn't notice a party that changes its share.",
        gap: `Most methods assume that parties follow the rules and are only curious, and that most of them don't work together to learn more. ${NOT_AUDITED}`,
        evidence: [
          e("simple", "Divided data against the engine", "crates/sparq-mpc/src/three_party/sparql/tests.rs"),
          e("hostile", "What is and isn't noticed", "crates/sparq-mpc/src/adversarial_tests.rs"),
        ],
      },
      {
        name: "sparq-fedplan-mpc",
        does: "Plans such a computation and has every party agree to what it reveals.",
        why: "Tests claim a changed plan, for example one that leaves out a party or reveals a hidden sum, and every party must refuse it.",
        gap: `It checks what the plan declares, not what the computation really reveals. ${NOT_AUDITED}`,
        evidence: [e("hostile", "Another plan is refused", "crates/sparq-fedplan-mpc/tests/signed_plan.rs")],
      },
      {
        name: "sparq-secprop-vocab",
        does: "The words that the packages above use to describe their security.",
        why: "A test parses the published vocabulary and compares it with the constants in the code.",
        gap: "It says what a word means, not that a package deserves it.",
        evidence: [e("examples", "Vocabulary against code", "crates/sparq-secprop-vocab/tests/secprop_ttl.rs")],
      },
    ],
  },
  {
    id: "languages",
    title: "JavaScript, Python and the apps",
    packages: [
      {
        name: "@sparq-org/sparq",
        also: ["sparq-wasm"],
        does: "sparq for JavaScript, in Node and in the browser.",
        why: "It is the same Rust code, compiled to WebAssembly. A set of queries must give the same answers there as in the native program. The JavaScript side is compared with the library @rdfjs/dataset. It also passes a suite that this project wrote from the RDF/JS standard; N3.js passes the parts on terms and datasets.",
        gap: "The official SPARQL tests run on the native program only.",
        evidence: [
          e("compare", "Against @rdfjs/dataset", "js/test/dataset-conformance.test.mjs"),
          e("simple", "WebAssembly against native", "crates/sparq-wasm/tests/conformance_parity.rs"),
          e("examples", "The shared RDF/JS suite", "js/test/rdfjs-conformance.test.mjs"),
        ],
      },
      {
        name: "@rdfjs-test/conformance",
        does: "Tests that any RDF/JS library can run.",
        why: "N3.js passes the parts on terms and datasets, and @rdfjs/dataset the core dataset part. Both were written by others, so those parts test the shared standard and not sparq's habits.",
        gap: "The part on streams has run only on sparq. No test shows that the suite notices a broken library.",
        evidence: [e("compare", "N3.js and @rdfjs/dataset", "packages/rdfjs-conformance/test/n3-parity.test.mjs")],
      },
      {
        name: "@sparq-org/eyereasoner-compat",
        does: "Replaces the eyereasoner package for N3 rules.",
        why: "The example in eye-js's documentation runs and gives the expected facts. Tests cover the output modes, and input as text and as RDF/JS quads.",
        gap: "It is not compared with the original package. A rule that uses a missing EYE function gives no result and no error.",
        evidence: [
          e("examples", "The example of eye-js", "packages/eyereasoner-compat/test/socrates.test.mjs"),
          e("examples", "Output modes and input", "packages/eyereasoner-compat/test/api.test.mjs"),
        ],
      },
      {
        name: "@sparq-org/solid-server",
        does: "A Solid server for development, started from JavaScript.",
        why: "It runs the Solid server above as WebAssembly or as the native program. Tests cover the part in between: requests and answers pass unchanged, sign-in works, and after a crash of the WebAssembly part the server answers again.",
        gap: "For development only. By default everyone is treated as the owner. A crash or restart of the WebAssembly part loses the data.",
        evidence: [
          e("examples", "Requests to a running server", "packages/solid-server/test/smoke.test.mjs"),
          e("hostile", "After a crash", "packages/solid-server/test/trap-recovery.test.mjs"),
        ],
      },
      {
        name: "@sparq/client",
        does: "The code that this website and the workbench share.",
        why: "Tests write terms with awkward characters into queries and read them back. They also try hostile values, which must not break out of their place in a query.",
        gap: "Internal, with the project's own tests only.",
        evidence: [
          e("hostile", "Values that try to break out", "packages/sparq-client/test/nt-writer.test.mjs"),
          e("examples", "Compressed files", "packages/sparq-client/test/decompress.test.mjs"),
        ],
      },
      {
        name: "@sparq-org/zk-query",
        does: "Proofs of query answers in JavaScript.",
        why: "A proof made with the native tools must be accepted. With another answer or request, or shown a second time, it must be refused. The package's compiler must build the same programs and keys as the native one.",
        gap: `The holder chooses which credentials to show. ${NOT_AUDITED}`,
        evidence: [
          e("compare", "Programs and keys against the native tools", "zk/noir-query/compiler-agreement/README.md"),
          e("hostile", "Changed answers and requests", "js/zk-query/test/api.test.js"),
        ],
      },
      {
        name: "@sparq-org/zk-result",
        does: "Proves in JavaScript that the rows shown are true.",
        why: "Tests make real proofs and check them, then change the query, the issuer or the answer, and each must be refused.",
        gap: `It does not show that there are no other rows. ${NOT_AUDITED}`,
        evidence: [
          e("hostile", "Proofs, then changed ones", "js/zk-result/test/result.test.js"),
          e("hostile", "Other issuers", "js/zk-result/test/issuer.test.js"),
        ],
      },
      {
        name: "sparq-py",
        does: "sparq for Python.",
        why: "It is the same Rust code. Tests read every kind of value in Python and check that a mistake raises a Python error and never ends the program. The examples on this website run in a test.",
        gap: "The official SPARQL tests run on the Rust program only.",
        evidence: [
          e("examples", "Every kind of value", "crates/sparq-py/tests/test_parity.py"),
          e("examples", "The examples on this website", "crates/sparq-py/tests/test_site_walkthrough.py"),
        ],
      },
      {
        name: "sparq-gui-app",
        does: "The workbench, as a desktop app and in the browser.",
        why: "A browser goes through complete tasks as a person would: import a file, query, validate, export. The engine in these tests is the real one.",
        gap: "The tests of the desktop version replace the desktop's own functions with stand-ins. The real desktop app gets only a short test, whose failure stops nothing.",
        evidence: [
          e("examples", "Complete tasks", "gui/e2e-playwright/README.md"),
          e("examples", "In the real desktop app", "gui/e2e/README.md"),
        ],
      },
      {
        name: "sparq-site",
        does: "This website.",
        why: "A browser opens every page, and an error there fails the test. The live demos have tests of their own. Another test scans every page for serious accessibility problems.",
        gap: "Whether a text on the website is right is checked by people, apart from the examples that run in tests.",
        evidence: [
          e("examples", "Every page", "site/e2e/surface-sweep.spec.ts"),
          e("examples", "Accessibility of every page", "site/e2e/nightly/a11y-full-inventory.spec.ts"),
        ],
      },
    ],
  },
  {
    id: "tools",
    title: "The tools that test the others",
    note: "If these were wrong, the rest of this page would mean little. So we also test the tests: with wrong answers and planted mistakes that they must find.",
    packages: [
      {
        name: "sparq-conformance",
        also: ["sparq-conformance-floors"],
        does: "Runs the official test suites and counts what passes.",
        why: "By our rule, the number of tests that must pass may only go up. A test compares the list on the scoreboard with what the runners really demand, and the comparison of parsers is shown to notice a planted mistake.",
        gap: "The runner decides which tests apply to sparq, and the report of each run lists those left out and why. For SPARQL the number includes tests where sparq gives another answer and the report explains the reason.",
        evidence: [
          e("examples", "Scoreboard against runners", "crates/sparq-conformance/tests/scoreboard_floors.rs"),
          e("hostile", "A planted mistake is noticed", "crates/sparq-conformance/tests/parser_differential.rs"),
        ],
      },
      {
        name: "sparq-difftest",
        does: "Decides whether two engines gave the same answer.",
        why: "It uses no sparq package and calculates with exact numbers from other libraries, so a mistake of the engine is unlikely to be repeated in it. Tests cover the hard cases: repeated rows, blank nodes and times without a zone.",
        gap: "Differences that were judged acceptable are left out by rules, which people wrote. When a query leaves open which rows to return, only their number and columns are compared.",
        evidence: [
          e("examples", "Repeated rows and order", "crates/sparq-difftest/src/multiset.rs"),
          e("examples", "Blank nodes", "crates/sparq-difftest/src/iso.rs"),
          e("examples", "Dates and times", "crates/sparq-difftest/src/temporal.rs"),
        ],
      },
      {
        name: "sparq-metamorph",
        does: "Finds wrong answers without a second engine, by asking the same thing in two ways.",
        why: "A test gives it an engine that drops one row on purpose. Each of its methods must notice.",
        gap: "It can't see a mistake that is the same in both ways of asking. The runs on new input use two of its methods.",
        evidence: [
          e("hostile", "An engine that drops a row", "crates/sparq-metamorph/tests/oracle_self_tests.rs"),
          e("simple", "Runs on new input", ".github/workflows/metamorph.yml"),
        ],
      },
      {
        name: "sparq-bench",
        does: "Measures speed, and runs the random comparisons with Oxigraph and Jena.",
        why: "The random comparison checks the answers themselves, and tests check that a wrong answer, a missing engine or a crash ends it with an error. Speed runs also check the number of rows.",
        gap: "A speed run doesn't compare the values in the rows. Speeds depend on the machine.",
        evidence: [
          e("examples", "Failures are reported", "crates/sparq-bench/tests/query_oracles.rs"),
          e("compare", "The random comparison", "crates/sparq-bench/src/fuzz.rs"),
        ],
      },
    ],
  },
];
