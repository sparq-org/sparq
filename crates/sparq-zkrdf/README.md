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
- `Profile::AskV3` uses `ask_v3_iri()` and `zkrdf-bbs-sha256-v2`. Issue with
  `Profile::AskV3.issue`. It skips unsupported operands, proves one witness,
  requires a positive result limit and refuses directional query literals.
  The specification reserves `urn:sparq:vcq:method:zkrdf:v2` for a different
  successor that binds listed issuer keys; this crate does not implement it.
- `Profile::Matches` uses `matches_iri()` and its own declaration for nonempty
  SELECT and CONSTRUCT. Its suite is `zkrdf-matches-bbs-sha256-ordered-v1`.
  `ResultKind::AuthenticatedMatches` authenticates individual matches.
  Only SELECT supports GROUP BY, with bound keys. CONSTRUCT reveals all named
  bindings and returns sorted unique triples with fresh template nodes per solution.

Issuers must deduplicate triples. Multiplicities are lower bounds. Without
DISTINCT, witness count and shape can be visible. Labels alone prove no
inequality. After proof or capacity failure, unsliced SELECT bags without
GROUP BY can retry one row per tuple with the remaining budget minus one
and at least one trial. Full answers win. Equal answers compete on cost.
Fill LIMIT in lexical N-Triples order over all projected terms, including
all named CONSTRUCT variables. `max_result_size` bounds SELECT rows after
modifiers or unique graph triples. It also bounds pairwise witness checks.

ASK v3 and matches group eligible providers by used facts. Strict retries
include potential inputs to rejected rows. Try up to `MAX_SELECTIONS`
issuer choices. Original ASK refuses excess choices up front. Prefer the
wallet answer, then issuer and document hash order. Try larger covers as
needed. Rank proofs of that answer by fewest views, bytes, then disclosed
facts. Estimate shared costs across rows. Weight successful document sets
once by estimated group size. Search can miss solutions and sample unevenly.
Use up to four views from distinct issuers, two hundred and fifty-six
statements per view and one hundred thousand working rows.

All profiles allow conjunctive variable-versus-constant FILTERs with
`<`, `<=`, `=`, `>=` or `>` on canonical signed 64-bit `xsd:integer`
and timezone-free `YYYY-MM-DD` dates. Matches evaluate visible operands in
their FILTER scope and require range proofs for hidden operands.

Matches support joins, UNION, VALUES, static term BIND and OPTIONAL.
Rows need a signed triple and bound projection and key terms. `prove`
refuses missing OPTIONAL witnesses and unprovable comparisons.
`prove_available_matches` can skip them. `prove_with_separate_masks` also
skips visibility conflicts and separates independent hidden bindings,
which can require more range proofs. Left-only rows never prove a match.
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

Randomized BBS proofs and Pedersen bit proofs for distances to both endpoints
share a Fiat–Shamir challenge. Each placeholder shares a response across its
signed occurrences and weighted bit commitments. Trust rests on issuance,
BBS, discrete logs and the composite proof construction. No trusted setup.
Views reveal issuer indices, graph sizes, visible terms, equality and bounds.
Original ASK reveals lexical rank. Matches and ASK v3 use derived suite keys
for HMAC-SHA-256 order. Verifiers cannot check it. Positions can link views.
Issuance order is fixed per issuer and suite, so known lines constrain
which hidden lines can precede a disclosed line.
Ranking can signal that no preferred proof was found. Consider asynchronous
delivery to limit exposure of wallet-dependent search time.

Supply `QueryRequest.trusted_issuers` as `IssuerKey` entries sorted by
verification method IRI. Each binds an issuer IRI to a unique method and key.
Every signed view must show exactly one `rdf:type cred:VerifiableCredential`
and one `cred:issuer` with the listed issuer IRI. Their subject must be the same
IRI or the same placeholder. Every filled type entry must show its object.
The verifier rejects `vcq:verifiedIssuer` in any filled entry.

Rust callers must now set `QueryRequest.profile`, handle `Answer::Construct`
and `ResultKind::AuthenticatedMatches`, and use `Presentation::decode(&request, bytes)`
in place of `Deserialize`. Upgrade matches verifiers first for OPTIONAL and
FILTER. Reissue interim `zkrdf-matches:v1` credentials with `Key::BbsMatches`.
Enforce expiry, consume challenges once and keep refusal details local.

## 📚 Learn more

See the [usage skill](../../skills/zkrdf/SKILL.md) and
[answer specification](../../site/specs/zksparql-answers.typ).

## License

MIT
