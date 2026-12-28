== zkVM Proof Method for SPARQL Query Answers

=== From Appendix A of the zkVM method: test-vector plan and implementation tests <impl-zkvm-vectors>

The planned positive cases run SELECT, ASK and CONSTRUCT for each of P1 to P7 on each
registered backend with SHA-256. Each case with one query form on one backend assumes one
combination (#link("../zksparql-zkvm-method/#sec-zkvm-conformance")[Conformance]).

+ *P1.* `eddsa-rdfc-2022`, listed keys, hidden.
+ *P2.* `eddsa-rdfc-2022`, listed keys, revealed.
+ *P3.* `eddsa-rdfc-2022`, open issuers, revealed.
+ *P4.* `ecdsa-rdfc-2019`, P-256, listed keys, hidden.
+ *P5.* `eddsa-sha256-merkle-2026`, listed keys, hidden.
+ *P6.* `eddsa-sha256-merkle-2026`, listed keys, revealed.
+ *P7.* `eddsa-sha256-merkle-2026`, open issuers, revealed.

Each case gives each operation's inputs and outputs, including the request
bytes, canonical N-Quads and $h$, entry and approval data, credentials and
keys, ordered graphs, the values $m$, $d$ and $e$ of each credential (G5), salts, policy digest, commitment, guest request and
input, result before and after encoding, journal, receipt for each registered
backend, `proofValue`, presentation and verification outcome. The receipt and
`proofValue` are examples for every backend, and fixed inputs of the vectors of `Verify`
(#link("../zksparql-zkvm-method/#sec-zkvm-conformance")[Conformance]).

Negative cases cover every failing step of every operation, each case of
#link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7] and each limit in Tables 8 and 9. They give the expected
error and the first step at which it occurs. They include the following cases, grouped by
operation.

- *Direct calls of `Prove`.*
  - `SELECT ?x WHERE { ?x <urn:p> "v" }` over two blank-node subjects with
    `canonHashCalls` 1 covers refusal at step 2. The `LIMIT 2` case over two
    IRI subjects and two blank-node subjects covers step 3 result checks at
    the same limit.
  - `SELECT ?x ?y WHERE { ?x <urn:p> ?y } LIMIT 2` covers both row orders
    with `canonQuads` 7. The matches are two IRI pairs and $(a, a)$ and $(a, b)$
    for distinct blank nodes $a$ and $b$. In both `LIMIT` cases the approved
    guest selects the IRIs. Expect `PROOF_CREATION_ERROR` for inconsistent
    results at step 3.
  - `ASK { ?s ?p ?o }` over one credential and
    `SELECT ?x WHERE { VALUES ?x { <urn:ex:a> } }` with `limits.resultRows` 1
    cover the Boolean and row multiplicity checks. Expect failure at step 3
    for incorrect results.
  - The following query covers date comparison with ample limits.
    ```sparql
    PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
    SELECT (IF(?d = "2025-01-01Z"^^xsd:date, <urn:ex:a>, <urn:ex:b>) AS ?x)
    WHERE {
      { SELECT ?d WHERE {
          VALUES ?d { "2025-01-02Z"^^xsd:date "2025-01-01"^^xsd:date }
        } LIMIT 1 }
    }
    ```
    Where the approved guest keeps January 2, it compares two zoned dates and
    returns `<urn:ex:b>`. A result mismatch gives `PROOF_CREATION_ERROR` at
    step 3. Where it keeps January 1, case 6 of
    #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7] applies. Expect refusal
    at step 2 with `RESULT_NOT_PROVABLE_ERROR` before result comparison.
  - The next query runs with ample limits over a credential graph whose only triples
    with the predicate `<urn:ex:p>` are `_:a <urn:ex:p> _:a .` and `_:a <urn:ex:p> _:b .`
    for distinct blank nodes, where the approved guest keeps January 2.
    ```sparql
    PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
    SELECT ?x ?y WHERE {
      { SELECT ?d WHERE {
          VALUES ?d { "2025-01-02Z"^^xsd:date "2025-01-01"^^xsd:date }
        } LIMIT 1 }
      ?x <urn:ex:p> ?y .
      FILTER (?d = "2025-01-01Z"^^xsd:date)
    }
    ```
    The approved guest compares two zoned dates and returns no solutions.
    The January 1 choice falls under case 6. The negative cases cover both row
    orders, normal form and journal agreement. Expect `PROOF_CREATION_ERROR`
    at step 3 for either a normal-form failure or a journal mismatch.
- *`Verify`.* Expect rejection at step 3 for invalid revealed record indices
  and request mismatches.
- *Build Input Dataset and `Order`.*
  - Expect `Order` to reject fractional seconds in `created` at step 2 and
    inconsistent signed messages or duplicate credentials at step 3.
    The duplicate cases cover language-tag normalization.
  - Expect `CREDENTIAL_NOT_ADMITTED_ERROR` at Build step 1 for failed signature
    verification under the language-tag rules and for unsupported contexts.
    Context cases cover document and scoped contexts.
  - For `eddsa-sha256-merkle-2026`, expect admission and ordering of conforming
    credentials. Negative cases expect `CREDENTIAL_NOT_ADMITTED_ERROR` at Build
    step 1 (MRK-62) and refusal at direct `Order` step 2
    (#link("../zksparql-zkvm-method/#req-zkvm-21")[ZKVM-21]).
  - An `eddsa-sha256-merkle-2026` credential under listed keys, with ample other limits,
    whose graph has the four triples of `<urn:ex:vc>` with the predicates `rdf:type` (object
    `VerifiableCredential` of the credentials vocabulary), `issuer` (object
    `<https://example.org/i>`), `credentialSubject` (object `<https://example.org/é>`) and
    `<https://example.org/p>` (a string of $n$ characters `a`): with $n$ 7850 its document
    of #link("../zksparql-zkvm-method/#req-zkvm-18")[ZKVM-18] takes 8192 bytes and Build Input Dataset succeeds\; with $n$ 7851,
    `BOUND_EXCEEDED_ERROR` at step 3 of Build Input Dataset.
- *The guest program.* The positive controls expect a journal. Negative cases
  for document format (G1), issuer limits (G2), proof configuration (G4),
  hidden signatures (G6), profile conditions (G7) and distinctness and order
  (G8) expect no journal.
- *`DecodeResult`.*
  - Expect acceptance of canonical language tags in CONSTRUCT results and
    rejection of noncanonical tags.
  - For the unordered
    `SELECT ?v WHERE { VALUES ?v { <https://example.org/z> <https://example.org/é> } }`,
    expect alternative 0 to accept the tuple for `<https://example.org/z>`
    before that for `<https://example.org/é>`. Noncanonical IRI spellings fail.
  - For `SELECT ?x WHERE { VALUES ?x { <urn:ex:a> <urn:ex:b> } } ORDER BY ?x`,
    expect alternative 0 to accept ascending order and reject incorrect row order.
- *The test of the result limits.* One canonical SELECT result that binds a blank node,
  whose result table counts $N$ bytes under Table 8: with `canonInputBytes` $N$ the test
  succeeds, and with $N - 1$ it gives a limit failure.
- *Create Answer Presentation.*
  - A CONSTRUCT whose result has no triple: no guest journal, and
    `RESULT_NOT_PROVABLE_ERROR` at step 8.
  - A run of `Evaluate` that reaches the prover's bound: `PROOF_CREATION_ERROR` at step 8.
  - A query with `EXISTS` over a credential graph that contains a blank node, whose answer
    fits every limit: no guest journal, and `RESULT_NOT_PROVABLE_ERROR` at step 8.
  - `SELECT (1e308 * 1e308 AS ?x) WHERE {}` (case 9 of #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7]):
    `RESULT_NOT_PROVABLE_ERROR` at step 8.
  - `CONSTRUCT { <urn:ex:s> <urn:ex:p> <urn:ex:o> } WHERE {}`, whose one line
    `<urn:ex:s> <urn:ex:p> <urn:ex:o> .` with its line feed counts 35 bytes, with ample
    other limits: with `canonInputBytes` 34, `Evaluate` raises `RESULT_NOT_PROVABLE_ERROR`
    at its step 5 and Create Answer Presentation at step 8, before consent\; with 35 the
    result reaches the consent decision.
  - `CONSTRUCT { <urn:ex:s> <urn:ex:p> <https://example.org/é> } WHERE {}`, whose one triple,
    written as a line of the dataset text with `é` as itself, counts 49 bytes with its line
    feed, with ample
    other limits: with `canonInputBytes` 48, `RESULT_NOT_PROVABLE_ERROR` at step 8, before
    consent\; with 49 the result reaches the consent decision.
- *`ResultKind`.* A request for ASK that lists hidden and revealed mode, beside a verifier
  component that implements revealed ASK and hidden SELECT alone, gives at that component
  an error of `ResultKind` for hidden mode, so its service may not list the entry
  (#link("../zksparql-answers/#req-vcq-req-15")[VCQ-REQ-15]). With a component that also implements hidden ASK, a prover that
  implements hidden ASK alone obtains acceptance. For an `eddsa-rdfc-2022` entry under listed
  keys with no agreed commitment, that prover's `Supports` returns `ok`, its `ResultKind`
  returns exact answer for hidden mode, and its `ResultKind` returns an error for revealed
  mode.
- *Support.* A verifier component that implements, on one backend, the combination of P1
  for ASK alone, given the request and entry of the positive P7 ASK case on that backend:
  `Supports` fails at step 3, and `ResultKind` returns an error for revealed mode.

Guest approval cases include the following.

- *`ORDER BY` on `xsd:date`.* Values with equal starting instants, in both input orders and
  both directions: for `"2025-01-01Z"^^xsd:date` with `"2025-01-01+00:00"^^xsd:date`, and
  for `"2025-01-01"^^xsd:date` with `"2025-01-01Z"^^xsd:date`, the value order ties and the
  comparison of terms decides. In each direction the row with `"2025-01-01+00:00"` precedes
  the row with `"2025-01-01Z"`, and the row with `"2025-01-01"` precedes the row with
  `"2025-01-01Z"`.
- *Case 6 in a filter.* A pair of case 6 inside `FILTER`, `IN` and `NOT IN`: no journal,
  and `Evaluate` raises `RESULT_NOT_PROVABLE_ERROR`.
- *Numeric order.* `ORDER BY` over `9007199254740993` and `9007199254740992e0`, which `=`
  finds equal, in both input orders: the row with the double first in ascending direction
  and last in descending direction. `FILTER(?a = ?b)` over the two keeps the pair.
- *ASK encoding.* For `ASK {}`, `EncodeResult` maps `{"boolean":true,"head":{}}` to
  `01 00 00 00 01 00 00 00`. Given those eight bytes, `DecodeResult` returns the original
  JSON bytes.
- *Infinite operand.*
  `PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT ("INF"^^xsd:double * 2e0 AS ?x) WHERE {}`:
  the result `"INF"^^xsd:double`, outside case 9.
- *Result table.* An unordered SELECT with one variable and one solution that binds a
  blank node: the result table `_:row0 t:type t:Row`, `_:value0 t:type t:Value` and
  `_:row0 t:column0 _:value0`, and the cell `_:c14n1`.
- *Credential and issuer graphs.* Two credentials of two issuers, each with one triple of
  the predicate `<urn:ex:p>`: `SELECT ?g ?i WHERE { GRAPH ?g { ?s <urn:ex:p> ?o } GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer ?i } }`
  gives two rows with distinct blank nodes and the issuer of each row, and
  `ASK { ?g vcq:verifiedIssuer ?i }` returns false.
- *Merkle timezone grammar.* With the Merkle suite, an ASK whose `FILTER` compares a
  credential value `"2000-02-29T00:00:00+05:30"^^xsd:dateTime` by `=` with the constant
  `"2000-02-29T00:00:00Z05:30"^^xsd:dateTime`, which is ill-typed under the timezone grammar
  of #link("https://www.w3.org/TR/2012/REC-xmlschema11-2-20120405/#nt-timezoneFrag")[XMLSCHEMA11-2]: the filter drops the solution and ASK returns false.
- *Identity and numeric equality.* With
  `PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>`,
  `ASK { FILTER("NaN"^^xsd:double = "NaN"^^xsd:double) }` returns false. The same query
  with `!=` in place of `=` returns true, and with
  `FILTER(sameTerm("NaN"^^xsd:double, "NaN"^^xsd:double))` returns true
  (#link("../zksparql-zkvm-method/#req-zkvm-36")[ZKVM-36]).
- *Merkle integer values.* With the Merkle suite, `"01"^^xsd:integer` and
  `"1"^^xsd:integer` as two values of one property: `FILTER(?a = ?b)` keeps the pair and
  `SELECT DISTINCT` returns both.
- *Ties up to labels.* An unordered SELECT whose solutions tie up to blank-node labels: the
  accepted bytes (#link("../zksparql-zkvm-method/#req-zkvm-32")[ZKVM-32]).
- *Dataset choice and row order.* For `SELECT ?x ?y WHERE { ?x <urn:p> ?y } ORDER BY ?x`
  over two solutions $(a, a)$ and $(a, b)$ for distinct blank nodes $a$ and $b$,
  expect byte-identical result members across dataset choices and authorization
  table orders. For `LIMIT` without `ORDER BY`, expect the same slice across
  authorization table orders even when several slices are possible.
- *Agreed commitment.*
  `SELECT ?x WHERE { VALUES ?x { <https://a.example/> <https://a.example/long> } } LIMIT 1`
  with `canonOutputBytes` 22, run with each dataset choice and a matching agreed commitment:
  both runs refuse, or both publish the same result member.
- *Result limits on $f$ and $r$.* `SELECT ?p ?x WHERE { <urn:ex:s> ?p ?x }` over a
  credential that gives `<urn:ex:s>` the predicates `urn:ex:p0` to `urn:ex:p8`, each with
  its own blank node, `urn:ex:p9` with two further blank nodes $a$ and $b$, and `urn:ex:pz`
  with $a$, where the approved guest lists $a$ before $b$ and the round trip of G12 lists
  $b$ first, so that the result table of $r$ counts one byte more than that of $f$. With
  `canonInputBytes` equal to the count for $r$, both dataset choices publish. With one less,
  both end in `RESULT_NOT_PROVABLE_ERROR` at step 8 of Create Answer Presentation, before
  consent.

*Implementation tests.* At `4b18f3d58`, paths are relative to `zk/sparql-evaluator/`.
Native tests cover `model/tests/`, `host/tests/authenticated_rdf.rs` and
`host/src/open_issuers.rs`. The adapter tests compare full disclosure commitments with
those from `ZkVm::development()` under `urn:sparq:vcq:method:development-replay:v5`.
`../../proof-methods/answers/tests/answers.rs` covers P-256 and expects
`BackendUnavailable` in the separate runner case.
`../../proof-methods/answers/tests/issuance.rs` covers all seven suites.
The opt-in executor tests in `host/tests/actual_authenticated_rdf.rs` include P-256,
ML-DSA-44, ES256, ECDSA SD (`ecdsa-sd-2023`) and baseline BBS (`bbs-2023`).
They stop at journal production. The recorded SELECT receipt belongs to an earlier
image. Guest approval remains pending.

=== Implementation status of the zkVM method <impl-zkvm-status>

The following table covers sparq on 16 December 2026 (`4b18f3d58`). For ECDSA SD and baseline BBS,
private evaluation verifies the issuer’s original proof, the base proof (#link("../zksparql-answers/#req-vcq-iss-1")[VCQ-ISS-1]).
Native development replay verifies derived views. Under the current definitions, BBS uses hidden mode and the other suites use revealed mode. For ECDSA SD, evidence covers
contained positive ASK answered `true`. The other six suites give exact answers.

#table(
  columns: (163pt, 1fr),
  table.header([*Entry point*], [*Capabilities*]),
  [Low-level host \ `zk/sparql-evaluator/host`],
  [Hidden mode supports `eddsa-rdfc-2022`, P-256 `ecdsa-rdfc-2019`, `mldsa44-rdfc-2024`,
    `eddsa-sha256-merkle-2026`, `vc+jwt` ES256, `ecdsa-sd-2023` and baseline `bbs-2023`.
    The first four also support revealed mode with detached signatures and listed or open issuers.
    The host checks succinct receipts with development mode disabled, uses its own nonce
    and compares journal members.],
  [Protocol host \ `host/src/vcq_authenticated.rs` under `zk/sparql-evaluator/`],
  [Hidden `eddsa-rdfc-2022` and `mldsa44-rdfc-2024` with listed keys. Unordered SELECT, ASK and CONSTRUCT. The nonce hashes the stored-request digest and a descriptor digest.],
  [Answers adapter \ `proof-methods/answers`],
  [All seven suites via `ZkVm::with_suite`. With a runner and image ID it uses listed keys, hidden mode and default-graph SELECT or ASK within the suite restriction. Without a runner it uses development replay. It has a local request digest and empty `parameters`.],
)
The entry points use local requests. The code implements SHA-256 as its in-proof hash.
At that snapshot, `site/public/ns/vcq/vectors/index.json` lists P1 to P7 and the
negative and guest approval cases as unpublished. The plan also covers the
following cases by operation.

- `Supports`: a failure at step 8 for each rule of
  #link("../zksparql-zkvm-method/#req-zkvm-4")[ZKVM-4] (node count, with the normalized
  initial join and transparent ToList and ToMultiSet, capacities of aggregate domains,
  statically empty patterns, `GRAPH` together with `EXISTS`, and the path restriction on the query as written:
  `ASK { ?s <urn:p>*/<urn:q> ?o }`), which Admit Proof Method Entry maps to
  `PROOF_METHOD_NOT_ADMITTED_ERROR`\; and `ok` for the control
  `ASK { ?s <urn:p>* ?v . ?v <urn:q> ?o }`.
- `Evaluate` and direct `Prove` calls: a refusal for each budget of
  #link("../zksparql-zkvm-method/#req-zkvm-35")[ZKVM-35] exceeded during evaluation,
  `RESULT_NOT_PROVABLE_ERROR`\; limit failures for both canonicalization counts of Table 8\;
  `=` between different literal terms per recognized datatype, among them one that tells a
  false comparison from an error under negation, and the `NaN` comparisons of the guest
  approval cases (#link("../zksparql-zkvm-method/#req-zkvm-36")[ZKVM-36])\; the
  error-precedence vector for `EXISTS` over a credential with a blank node, with the guest
  program file no longer obtainable, through `Evaluate` and through a direct `Prove`, both
  refused with no `Execute` and no `decide`\; runs that reach the bound of
  #link("../zksparql-zkvm-method/#req-zkvm-37")[ZKVM-37]\; `SUM` over
  $[-2^62, 2^62, 2^62]$ and $[2^62, 2^62, -2^62]$\; and the direct `Prove` calls above,
  with the outcomes of the fixed-evaluation reading.
- Planned vectors cover Merkle credential admission and the G7 profile conditions
  of #link("../zksparql-zkvm-method/#req-zkvm-24")[ZKVM-24].
- `EncodeResult` and `DecodeResult`: both orders of tied solutions with blank nodes.
- `Prove`: for one fixed Groth16 receipt, the bytes of its method proof under
  #link("../zksparql-zkvm-method/#req-zkvm-38")[ZKVM-38].

At sparq revision `941bc2de2`:

- The guest evaluates with the general SPARQL engine `sparq-engine`, which compares
  datatypes outside the set of #link("../zksparql-zkvm-method/#req-zkvm-36")[ZKVM-36]
  (#link(<impl-answers-code-status>)[code status of Answers]).
- Guest conformance to #link("../zksparql-zkvm-method/#req-zkvm-24")[ZKVM-24],
  #link("../zksparql-zkvm-method/#req-zkvm-21")[ZKVM-21] and MRK-62 remains unestablished.
- The host fixes one bound on the session cycle count per credential suite, which is one
  choice of the bound of #link("../zksparql-zkvm-method/#req-zkvm-37")[ZKVM-37] for every
  configuration with that suite.
- Test coverage of `EncodeResult` and the normal-form test remains unestablished.

Version 6 of the method is implemented at `2fb1160db` (pull request 7565, not merged). Main implements the default graph of version 5. In `zk/sparql-evaluator/` at that revision:

- `model/src/authenticated_rdf/dataset.rs` builds the input dataset of #link("../zksparql-zkvm-method/#sec-zkvm-dataset")[the dataset section] with the names of #link("../zksparql-zkvm-method/#req-zkvm-20")[ZKVM-20] and the labels of #link("../zksparql-zkvm-method/#req-zkvm-30")[ZKVM-30]. The tests `credential_graphs_can_be_named_and_enumerated`, `graph_names_are_not_nodes_of_a_credential`, `issuer_statements_inside_a_credential_are_not_issuer_links`, `duplicates_reject_and_shared_triples_collapse_in_the_default_graph` and `issuer_graph_does_not_use_the_credential_capacity` in `model/tests/authenticated_rdf_dataset.rs` cover it.
- `check_dataset_query` refuses `DESCRIBE`, `FROM`, `FROM NAMED`, `MINUS` inside `EXISTS` and `GRAPH` together with `EXISTS` from the query alone (#link("../zksparql-zkvm-method/#req-zkvm-4")[ZKVM-4]). Evaluation applies cases 2 and 10 of #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7]. The tests `exists_is_admitted_only_when_no_blank_node_can_reach_it`, `minus_is_admitted_outside_exists_only` and `concatenation_never_uses_a_dataset_label` cover these rules.
- The policy digest frames the version 6 string of #link("../zksparql-zkvm-method/#req-zkvm-15")[ZKVM-15] step 3. The version word 5 and the tags of #link("../zksparql-zkvm-method/#req-zkvm-15")[ZKVM-15], #link("../zksparql-zkvm-method/#req-zkvm-16")[ZKVM-16] and #link("../zksparql-zkvm-method/#req-zkvm-22")[ZKVM-22] are those of version 5. The commitment pinned in `appendix_a_signatures_preserve_the_v5_commitment` (`model/tests/authenticated_rdf.rs`) was recomputed from the text of #link("../zksparql-zkvm-method/#req-zkvm-15")[ZKVM-15] and #link("../zksparql-zkvm-method/#req-zkvm-22")[ZKVM-22].
- The full disclosure and trusted execution adapters use the same relation and therefore frame the version 6 string too.
- `ORDER BY` compares two blank nodes by their labels in the dataset, and rows that tie on every key keep the order of evaluation (#link("../zksparql-zkvm-method/#req-zkvm-6")[ZKVM-6]). The adapter `host/src/vcq.rs` refuses ordered SELECT requests.
- The protocol host `host/src/vcq_authenticated.rs` names the mapping `urn:sparq:vcq:map:v5-verified-issuer-graphs`. It admits `GRAPH` only for requests that ask for credential named graphs.
- The adapter in `proof-methods/answers` uses `urn:sparq:vcq:method:risc0-authenticated-rdf:v6` with a runner and `urn:sparq:vcq:method:development-replay:v6` without one.

At `4b18f3d58`, the opt-in host control in `host/tests/vcq_authenticated_genuine.rs`
covers concurrent use of one in-memory challenge store per case. Restart persistence
lies outside that evidence (STORE, #link("../zksparql-answers/#prem-store")[premises of Answers]).
