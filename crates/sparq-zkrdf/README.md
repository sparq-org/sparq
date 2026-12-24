# sparq-zkrdf

Research-grade, externally unaudited Rust implementation of the view-based design in
*Proving Soundness of SPARQL Query Results Using Selective Disclosure of RDF Datasets
and Zero-Knowledge Proofs* (ESWC 2026).

## 🚀 Quickstart

```sh
cargo run -p sparq-zkrdf --example eligibility
cargo test -p sparq-zkrdf
```

The [adapter](../../proof-methods/answers/README.md#zkrdf) checks offers, audience, expiry, method pins and replay.

## ✨ Features

- Ground N-Triples only. Each profile has its own BBS domain and proof transcript.
- `prove` reveals issuer and type objects, predicates, constants and projected
  terms. A projection can reveal its join partners in other rows.
- `verify` checks signatures, equalities and ranges and recomputes the answer.

### Query and answer limits

Pin `QueryRequest.profile` and its declaration. Both ASK methods return
`ResultKind::Contained` for true ASK over a basic graph pattern without
query blanks, modifiers, VALUES, OPTIONAL, UNION or BIND.

- `Profile::Ask` uses `iri()`, `issue` and `zkrdf-bbs-sha256-v1`. It includes
  every matching witness, uses the first owner of each fact and reveals
  public terms everywhere. Incomparable operands abort evaluation. Compact
  JSON lengths vary. This profile permits a zero result limit.
- `Profile::AskV3` uses `ask_v3_iri()`, `zkrdf-bbs-sha256-v2` and
  `Profile::AskV3.issue`. It skips unsupported operands, proves one witness,
  needs a positive result limit. The
  spec reserves `zkrdf:v2` for listed issuer keys. The PR #7604 header
  fails under v3. Reissue, authorize `Key::BbsAskV3`, replace offers and
  regenerate requests and presentations, including mixed offers.
- `Profile::Matches` uses `matches_iri()` and `zkrdf-matches-bbs-sha256-ordered-v1`.
- `Profile::TypedMatches` adds value-preserving integer and timestamp casts
  of typed constants. Issue separately with `Profile::TypedMatches.issue`.
  Pin `typed_matches_iri()` and `zkrdf-matches-bbs-sha256-typed-v1`.
  This declaration names the hidden signature mode. The others name disclosed.

Only `Profile::Ask` accepts a literal with a base direction. The others refuse
one at issuance, in the query and in a proof.

Both matches profiles return `ResultKind::AuthenticatedMatches` for nonempty SELECT or
CONSTRUCT. Only SELECT supports GROUP BY, with bound keys. CONSTRUCT shows
all named bindings, with unique triples and fresh nodes per solution.

Issuers must deduplicate triples. Multiplicities are lower bounds. Without
DISTINCT, witness count and shape can be visible. Labels alone prove no
inequality. After proof or capacity failure, unsliced SELECT bags without
GROUP BY can retry one row per tuple with the remaining budget minus one
and at least one trial. Full answers win. Equal answers compete on cost.
Fill LIMIT in lexical N-Triples order over all projected terms, including
all named CONSTRUCT variables. `max_result_size` bounds SELECT rows after
modifiers or unique graph triples. It also bounds pairwise witness checks.

ASK v3 and matches group providers by used facts, including possible
inputs to rejected rows on strict retries. Try up to `MAX_SELECTIONS`
issuer choices. Original ASK rejects excess choices. Single-issuer ASK v3
prioritizes complete witnesses. Prefer the wallet answer, then issuer and
document hash order. Rank by views, bytes, then facts. Exclude priced
choices from the draw and its weight. Bounded search can bias ties.
Use up to four views from distinct issuers, two hundred and fifty-six
statements per view and one hundred thousand working rows. A larger join
returns `Error::Capacity`.

Conjunctive FILTERs compare variables with constants (`<`, `<=`, `=`, `>=`, `>`)
on canonical signed 64-bit `xsd:integer` and unzoned `YYYY-MM-DD`. Matches
check visible terms in scope and require ranges for hidden ones.

Matches support joins, UNION, VALUES, static term BIND and OPTIONAL.
Bind projections and keys. Each row needs a signed triple. `prove` refuses
missing OPTIONAL witnesses and unprovable comparisons. `prove_available_matches`
can skip them. `prove_with_separate_masks` gives each signed position one
visibility and separates hidden bindings. It searches exactly for the
smallest view of the chosen answer within its
[limits](../../skills/zkrdf/SKILL.md).
Matches add `xsd:unsignedInt` and zoned whole-second `xsd:dateTime` and
`xsd:dateTimeStamp`. Typed query constants include end-of-day midnight.
Signed terms must round-trip. Query blanks and expanded paths are existential.
Refuse absence, aggregates, ORDER BY, OFFSET, general paths, named graphs and arbitrary expressions.

### Evidence and trust

The `bbs` byte interface implements the BLS12-381-SHA-256 suite from
[BBS draft revision 15](https://datatracker.ietf.org/doc/html/draft-irtf-cfrg-bbs-signatures-15).
Issuers must bind the subject, predicate and object slots to each signed line.
Only fully visible lines reveal the line message. This layout is incompatible
with [bbs-2023](https://www.w3.org/TR/vc-di-bbs/).

Randomized BBS proofs and Pedersen bit proofs for distances to both endpoints
share a Fiat–Shamir challenge. Each placeholder shares a response across its
signed occurrences and weighted bit commitments. Trust rests on issuance,
BBS, discrete logs and the composite proof construction. No trusted setup.
Views reveal issuer indices, graph sizes, visible terms, equality and bounds.
Original ASK reveals lexical rank. Matches and ASK v3 use derived suite keys
for HMAC-SHA-256 order. Verifiers cannot check it. Positions can link views.
Relative order is stable for a signing key and suite. Known lines bound
hidden order. Ranking can signal that no preferred proof was found.
Consider asynchronous delivery to limit exposure of wallet search time.

Sort `QueryRequest.trusted_issuers` by unique method IRI. Pin each key once.
Show exactly one `rdf:type cred:VerifiableCredential` and one `cred:issuer` per view
with the listed issuer and a shared subject IRI or placeholder. Show every type
object. The verifier rejects `vcq:verifiedIssuer` in any filled entry.

Use `Presentation::decode(&request, bytes)`. Upgrade ordered verifiers for
OPTIONAL, FILTER and visible columns exempt from pair checks across issuers.
Upgrade both `typed-v1` endpoints together. Changed public timestamp or integer
counts can cause `WrongAnswer` either way. Regenerate affected presentations.
Reissue `zkrdf-matches:v1` with `Key::BbsMatches`.
Enforce expiry, consume challenges once and keep refusal details local.

## 📚 Learn more

See the [skill](../../skills/zkrdf/SKILL.md) and [spec](../../site/specs/zksparql-answers.typ).

## License

MIT
