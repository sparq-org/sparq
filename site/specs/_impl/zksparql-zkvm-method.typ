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
    `canonHashCalls` 1, with its result supplied as `x.result`: refusal at step 2.
  - The same query with `LIMIT 2` over two IRI subjects and two blank-node subjects with
    `canonHashCalls` 1, whose approved guest keeps the IRIs, with the pair of blank nodes
    supplied as `x.result`: failure at step 3, `PROOF_CREATION_ERROR`.
  - `SELECT ?x ?y WHERE { ?x <urn:p> ?y } LIMIT 2` over two matches of IRIs alone and the
    matches $(a, a)$ and $(a, b)$ for distinct blank nodes $a$ and $b$, with `canonQuads` 7
    and ample other limits, whose approved guest keeps the IRIs, with the blank-node slice
    supplied as `x.result`: failure at step 3, `PROOF_CREATION_ERROR`, in each of its two
    row orders.
  - `ASK { ?s ?p ?o }` over one credential with the canonical result of `false` supplied
    as `x.result`: failure at step 3.
  - `SELECT ?x WHERE { VALUES ?x { <urn:ex:a> } }` with `limits.resultRows` 1 and two
    copies of `<urn:ex:a>` supplied as `x.result`, which no evaluation gives: failure at
    step 3.
  - The following query, with ample limits.
    ```sparql
    PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
    SELECT (IF(?d = "2025-01-01Z"^^xsd:date, <urn:ex:a>, <urn:ex:b>) AS ?x)
    WHERE {
      { SELECT ?d WHERE {
          VALUES ?d { "2025-01-02Z"^^xsd:date "2025-01-01"^^xsd:date }
        } LIMIT 1 }
    }
    ```
    Where the approved guest keeps January 2, it compares two dates with timezones and
    returns `<urn:ex:b>` normally, so a supplied `<urn:ex:a>` fails at step 3,
    `PROOF_CREATION_ERROR`. Where it keeps January 1, the comparison meets case 6 of
    #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7] and the guest ends abnormally, so
    with `<urn:ex:c>` supplied `Prove` refuses at step 2, `RESULT_NOT_PROVABLE_ERROR`,
    before any comparison with the supplied result.
  - The following query, with ample limits, over a credential graph whose only triples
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
    The approved guest compares two dates with timezones, keeps no solution and ends
    normally. The two solutions would follow from keeping January 1, which meets case 6 of
    #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7]. Supplied as `x.result` with the
    bindings of `?x` and `?y` in the order `(b0, b0), (b0, b1)`, whose round trip returns
    other bytes: failure at step 3, at the normal-form test, `PROOF_CREATION_ERROR`.
    Supplied in the order `(b0, b1), (b0, b0)`, whose result member differs from that of
    the journal: failure at step 3, `PROOF_CREATION_ERROR`.
- *`Verify`.*
  - A direct call with the receipt of a revealed-mode presentation over one credential
    whose record has `credentialIndex` 1 in place of 0: failure at step 3.
  - A call with the statement of one request and a second request that differs from it in
    the challenge alone: failure at step 3.
- *Build Input Dataset and `Order`.*
  - A credential whose `created` value has a fraction of a second: `Order` fails at step 2.
  - A credential whose issuer record has a `signedMessage` other than $m$: `Order` fails
    at step 3.
  - Two otherwise identical valid credentials whose source documents spell a language tag
    `en-US` and `en-us`: `Order` rejects the repeat at step 3.
  - A credential whose issuer signed N-Quads that keep the tag `@en-US`, whose signature
    fails in the profile's Verify Proof: Obtain Credential Graph raises
    `CREDENTIAL_NOT_ADMITTED_ERROR` at step 1 of Build Input Dataset.
  - A credential that names a context other than the two protocol contexts, which the
    context loader refuses, so that Obtain Credential Graph raises
    `CREDENTIAL_NOT_ADMITTED_ERROR`: as a further element of its `@context` after
    `https://www.w3.org/ns/credentials/v2`, refused at the profile's Verify Proof before
    Convert Payload runs, and, separately, only in a scoped context.
  - An `eddsa-sha256-merkle-2026` credential with a literal that contains U+0009: Obtain
    Credential Graph raises `CREDENTIAL_NOT_ADMITTED_ERROR` at step 1 of Build Input
    Dataset, because Verify Proof of the suite fails under MRK-62. Given directly to
    `Order` with its graph and issuer record, it fails at step 2
    (#link("../zksparql-zkvm-method/#req-zkvm-21")[ZKVM-21]). The same credential with
    U+000A in place of U+0009, signed over its recomputed root with its issuer record
    updated, passes both.
  - An `eddsa-sha256-merkle-2026` credential under listed keys, with ample other limits,
    whose graph has the four triples of `<urn:ex:vc>` with the predicates `rdf:type` (object
    `VerifiableCredential` of the credentials vocabulary), `issuer` (object
    `<https://example.org/i>`), `credentialSubject` (object `<https://example.org/é>`) and
    `<https://example.org/p>` (a string of $n$ characters `a`): with $n$ 7850 its document
    of #link("../zksparql-zkvm-method/#req-zkvm-18")[ZKVM-18] takes 8192 bytes and Build Input Dataset succeeds\; with $n$ 7851,
    `BOUND_EXCEEDED_ERROR` at step 3 of Build Input Dataset.
- *The guest program.* Each of the following gives no journal: guest inputs that each fail
  one of G4, G7 and G8 alone\; a hidden-mode guest input whose only defect is a signature
  that fails the rule of the suite (G6)\; a guest input whose RDFC document has a language
  tag in mixed case (G1)\; a guest input with an issuer IRI of 513 bytes and every
  other value valid (G2)\; and guest inputs whose verification method is
  `https://example.org:70000/key` or `https://user@example.org/key` (G7). With the guest
  input of P7 changed so that a literal of the document contains U+0009, written `\t`, and
  the leaf order, the root, the signed message and the signature recomputed for the changed
  literal: no journal (G7, #link("../zksparql-zkvm-method/#req-zkvm-21")[ZKVM-21]). The
  same change with U+000A, written `\n`, in place of U+0009, with the same recomputation: the
  journal.
- *`DecodeResult`.*
  - A CONSTRUCT result member whose N-Quads write a language tag as `@en-US` fails. The
    same member with `@en-us` succeeds.
  - For the unordered
    `SELECT ?v WHERE { VALUES ?v { <https://example.org/z> <https://example.org/é> } }`,
    alternative 0 with the tuples `<https://example.org/z>` then `<https://example.org/é>`
    succeeds. The same member with a cell that writes `é` as `\u00E9` fails.
  - For `SELECT ?x WHERE { VALUES ?x { <urn:ex:a> <urn:ex:b> } } ORDER BY ?x`, alternative
    0 with `vars` `["x"]` and order word 1: with the tuples `<urn:ex:a>` then `<urn:ex:b>`,
    in ascending order, `DecodeResult` succeeds. With the tuples reversed, it fails at the
    row-order check.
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
- *Dataset choice and row order, ordered.* `SELECT ?x ?y WHERE { ?x <urn:p> ?y } ORDER BY ?x`
  over two solutions $(a, a)$ and $(a, b)$ for distinct blank nodes $a$ and $b$, run with
  each dataset choice and with the rows of the authorization table in different orders:
  result members equal byte for byte.
- *Row order, slice.* A query with `LIMIT` and no `ORDER BY` that permits more than one
  slice, run with the rows of the authorization table in different orders: one result.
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

*Implementation tests.* Relative to `zk/sparql-evaluator/`, native tests run
guest, host and adapter code outside the zkVM (`model/tests/`,
`host/tests/authenticated_rdf.rs`, `host/src/open_issuers.rs`,
`../../proof-methods/answers/tests/answers.rs`). The adapter tests use its
disclosed witness replay, which declares the IRI
`urn:sparq:vcq:method:development-replay:v5`, serializes the witness and
evaluates it again, and construct the runner-backed method alongside. The
opt-in executor tests in `host/tests/actual_authenticated_rdf.rs` run the
compiled guest in the zkVM up to journal production. Receipt generation and
verification are outside the default run. The method register records a
SELECT receipt for an earlier revision with a different image ID.

=== From Appendix B of the zkVM method: implementation status <impl-zkvm-status>

Table 14 describes the sparq entry points at revision `93c687c`. The normative text states
the intended method.

#table(
  columns: (163pt, 1fr),
  table.header([*Entry point*], [*Capabilities*]),
  [Low-level host \ `zk/sparql-evaluator/host`],
  [All three suites. Listed keys in both modes for Ed25519, hidden only for P-256. Open issuers with a key table and signatures alongside the receipt. Succinct receipts with development mode disabled. Its own request structure and nonce. Member-wise journal comparison.],
  [Protocol host \ `host/src/vcq_authenticated.rs` under `zk/sparql-evaluator/`],
  [`eddsa-rdfc-2022` with listed keys and hidden mode. Unordered SELECT, ASK and CONSTRUCT. The nonce hashes the stored-request digest and a descriptor digest.],
  [Answers adapter \ `proof-methods/answers`],
  [`eddsa-rdfc-2022` and `ecdsa-rdfc-2019`, with `eddsa-sha256-merkle-2026` selectable. With a configured runner and an image ID: listed keys, hidden mode, SELECT and ASK. Without a runner it performs disclosed witness replay under another method IRI. Uses its own request digest and empty `parameters`.],
)
Table 14: implementation entry points. Their interfaces use local request
types and operation names. Related methods run the evaluation code natively
and in a trusted execution environment.

The code implements the in-proof hash SHA-256, the one value of this method IRI. It does
not yet meet every requirement of this draft. The project
tracks differences from this specification as implementation tasks keyed by
requirement identifier.

The vector index of the vocabulary, `site/public/ns/vcq/vectors/index.json` in the sparq
working tree after revision `941bc2de2`, lists P1 to P7 and the negative and guest approval
cases of this method, each with the status "not yet published". The plan also covers the
following cases by operation.

- `Supports`: a failure at step 8 for each rule of
  #link("../zksparql-zkvm-method/#req-zkvm-4")[ZKVM-4] (node count, with the normalized
  initial join and transparent ToList and ToMultiSet, capacities of aggregate domains,
  statically empty patterns, and the path restriction on the query as written:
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
- The guest program: negative vectors for each profile check of G7 of
  #link("../zksparql-zkvm-method/#req-zkvm-24")[ZKVM-24], among them the verification
  methods `https://example.org:70000/key`, on which the URL parser fails, and
  `https://user@example.org/key`, on which it reports a validation error, and the Merkle
  literal pair of the guest program cases.
- `EncodeResult` and `DecodeResult`: both orders of tied solutions with blank nodes.
- `Prove`: for one fixed Groth16 receipt, the bytes of its method proof under
  #link("../zksparql-zkvm-method/#req-zkvm-38")[ZKVM-38].

At sparq revision `941bc2de2`:

- The guest evaluates with the general SPARQL engine `sparq-engine`, which compares
  datatypes outside the set of #link("../zksparql-zkvm-method/#req-zkvm-36")[ZKVM-36]
  (#link(<impl-answers-code-status>)[code status of the main specification]).
- The guest does not perform the URL check of the verification method in G7 of
  #link("../zksparql-zkvm-method/#req-zkvm-24")[ZKVM-24]: `zk/sparql-evaluator/model` parses no URL.
  It does not refuse the code points of MRK-62 in literals of the Merkle suite
  (#link("../zksparql-zkvm-method/#req-zkvm-21")[ZKVM-21]).
- The host fixes one bound on the session cycle count per credential suite, which is one
  choice of the bound of #link("../zksparql-zkvm-method/#req-zkvm-37")[ZKVM-37] for every
  configuration with that suite.
- `EncodeResult` and the normal-form test have no tests.
- There is no receipt for the guest program of revision `93c687c` and no audit of a
  conforming guest. The challenge-store tests of the host run one concurrent race on stores
  held in memory\; no test covers persistence across restarts (STORE,
  #link("../zksparql-answers/#prem-store")[premises of the main specification]).
