# sparq-zkrdf

Research-grade, externally unaudited Rust implementation of the view-based design in
*Proving Soundness of SPARQL Query Results Using Selective Disclosure of RDF Datasets
and Zero-Knowledge Proofs* (ESWC 2026).

## 🚀 Quickstart

```sh
cargo run -p sparq-zkrdf --example eligibility
cargo test -p sparq-zkrdf
```

The [adapter](../../proof-methods/answers/README.md#zkrdf) checks the
offer, audience, expiry, method pins and replay.

## ✨ Features

- Supply ground N-Triples without source blanks, named graphs or triple terms.
  Each profile has a dedicated BBS signing domain and proof transcript.
- `prove` reveals issuer and type objects, predicates, constants and projected
  terms. A projection can reveal its join partners in other rows.
- `verify` checks signatures, equalities and ranges. It recomputes the
  answer from visible facts and authenticated hidden comparisons.

### Query and answer limits

Pin `QueryRequest.profile` and its declaration. Both ASK methods return
`ResultKind::Contained` for true ASK over a basic graph pattern without
query blanks, modifiers, VALUES, OPTIONAL, UNION or BIND.

- `Profile::Ask` uses `iri()`, `issue` and `zkrdf-bbs-sha256-v1`. It includes
  every matching witness, uses the first owner of each fact and reveals
  public terms everywhere. Incomparable operands abort evaluation. Compact
  JSON lengths vary. This profile permits a zero result limit.
- `Profile::AskV2` uses `ask_v2_iri()` and `zkrdf-bbs-sha256-v2`. Issue with
  `Profile::AskV2.issue`. It skips unsupported operands, proves one witness,
  requires a positive result limit and refuses directional query literals.
- `Profile::Matches` uses `matches_iri()` and its own declaration for nonempty
  SELECT and CONSTRUCT. Its suite is `zkrdf-matches-bbs-sha256-ordered-v1`.
  `ResultKind::AuthenticatedMatches` authenticates individual matches.
  SELECT sorts bound rows by N-Triples cells in column order. Only SELECT
  supports GROUP BY, with bound keys. CONSTRUCT reveals all named bindings
  and returns sorted unique triples with fresh template nodes per solution.

Multiplicities are lower bounds. Without DISTINCT the number and shape of
witness statements can be visible. Distinct labels alone prove no inequality.
Issuers must deduplicate triples. The holder tries smaller covers and can
choose different issuers for overlapping triples. If a SELECT bag cannot
be proved, it may try one row per tuple without GROUP BY or LIMIT.
Both endpoints fill LIMIT in lexical N-Triples projection order, with all
named CONSTRUCT variables. Count SELECT rows after modifiers and unique
graph triples for `max_result_size`.

ASK v2 and matches check key and root eligibility, then group providers by
used facts. Strict retries also distinguish potential inputs to rejected rows.
The overlap heuristic gives each tried cover a quota and can miss solutions.
Prefer the eligible wallet's answer, then the first feasible answer in issuer
and document hash order. Rank by view count, encoded bytes and revealed facts.
Random draws among ties need not reach every feasible combination.
Use up to four views with distinct issuer IRIs, two hundred and fifty-six
statements each and one hundred thousand working rows. `MAX_SELECTIONS` bounds
issuer choices and separate retries for smaller covers and the full selection.

All profiles allow conjunctive variable-versus-constant FILTERs with
`<`, `<=`, `=`, `>=` or `>` on canonical signed 64-bit `xsd:integer`
and timezone-free `YYYY-MM-DD` dates. Matches evaluate visible operands in
their FILTER scope and require range proofs for hidden operands.

Matches support joins, UNION, VALUES, static term BIND and OPTIONAL. Each row needs a signed triple, bound projection and key terms.
`prove` refuses missing OPTIONAL witnesses and unprovable comparisons.
`prove_available_matches` can skip these rows. `prove_with_separate_masks`
also skips rows with conflicting visibility for a shared position and
separates independent hidden bindings. This can require more range proofs.
Verification ignores left-only combinations in the view. They prove no match.
Matches also support `xsd:unsignedInt` and whole-second zoned
`xsd:dateTime` and `xsd:dateTimeStamp`. Comparisons use the instant while
signed terms retain offsets and datatypes. Query blank nodes and fixed paths
lowered to triples are existential matches. Absence, aggregates, ordering,
offsets, general paths, named graphs and arbitrary expressions are refused.

### Evidence and trust

The `bbs` byte interface implements the BLS12-381-SHA-256 suite from
[BBS draft revision 15](https://datatracker.ietf.org/doc/html/draft-irtf-cfrg-bbs-signatures-15).
Issuers must bind the subject, predicate and object slots to each signed line.
Only fully visible lines reveal the line message. This layout is incompatible
with [bbs-2023](https://www.w3.org/TR/vc-di-bbs/).

The holder randomizes each signature and shares a Fiat–Shamir
challenge across the BBS proofs and Pedersen bit proofs for both distances to
the endpoints. Each placeholder shares one hidden-message response across all
its signed occurrences and the weighted bit commitments. The verifier relies on
trusted issuance, the BBS and discrete-log assumptions and the composite proof
construction. There is no trusted setup. The verifier learns issuer indices,
graph sizes, visible terms, equality and bounds. Original ASK indices reveal
lexical rank. Matches and ASK v2 issuers use HMAC-SHA-256 order with a derived
suite key. Verifiers cannot check this order. Stable positions can link views.

Supply `QueryRequest.trusted_issuers` as `IssuerKey` entries sorted by
verification method IRI. Each binds an issuer IRI to a unique method and key.
Every signed view must show exactly one `rdf:type cred:VerifiableCredential`
and one `cred:issuer` with the listed issuer IRI. Their subject must be the same
IRI or the same placeholder. Every filled type entry must show its object.
The verifier rejects `vcq:verifiedIssuer` in any filled entry.

Use `Presentation::decode(&request, bytes)` even for cached JSON. The request
sets the encoding and cap. Upgrade matches verifiers first for OPTIONAL rows
and public operands eliminated by a FILTER. Reissue interim
`zkrdf-matches:v1` credentials and authorize `Key::BbsMatches`.
Enforce expiry, consume challenges once and keep refusal details local.

## 📚 Learn more

See the [usage skill](../../skills/zkrdf/SKILL.md) and
[answer specification](../../site/specs/zksparql-answers.typ).

## License

MIT
