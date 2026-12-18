# sparq-zkrdf

Research-grade, externally unaudited Rust proof method for selective disclosure of RDF.
This standalone, unpublished workspace member implements the view-based design of
*Proving Soundness of SPARQL Query Results Using Selective Disclosure of RDF Datasets
and Zero-Knowledge Proofs* (ESWC 2026).

## 🚀 Quickstart

```sh
cargo run -p sparq-zkrdf --example eligibility
cargo test -p sparq-zkrdf
```

The example joins issuers' statements and checks a hidden age. The detached
[`ZkRdf` adapter](../../proof-methods/answers/README.md#zkrdf) also checks the
audience, validity window and method pins, consumes challenges across methods
and uses the outer request digest as the challenge for the standalone proof.

## ✨ Features

- `iri()` returns `urn:sparq:vcq:method:zkrdf:v1`. `declaration()` describes publicly
  verifiable, selectively disclosed credentials in **disclosed** signature mode.
  The method requires trusted issuer keys and uses `zkrdf-bbs-sha256-v1`.
- `issue` accepts one ground N-Triples graph per credential. Canonicalization here
  means parsed terms, one N-Triples line per statement, sorted and deduplicated.
  Source blank nodes, named graphs and triple terms are outside this profile.
- `prove` traces bindings to signed statements in the union. It shows each
  contributing credential's type and issuer, projected terms, predicates,
  constants and type and issuer objects. Visibility follows the positions
  required by the query and issuer root. Equal hidden terms share a fresh
  placeholder across rows, even when the term is public elsewhere.
- `verify` checks issuer proofs, equalities and ranges. It recomputes the
  result over the view with `sparq-engine`, testing visible values directly
  and hidden operands against proofs for the placeholder, variable and branch.

### Query and answer limits

Choose `QueryRequest.profile` before issuing a challenge. The request digest
binds the method and result kind. Both profiles allow omissions.

- `Profile::Ask` uses `iri()` and `declaration()` for true ASK only. It
  returns `ResultKind::Contained`.
- `Profile::Matches` uses `matches_iri()` and its own declaration for nonempty
  SELECT and CONSTRUCT. `ResultKind::AuthenticatedMatches` authenticates
  individual matches. Further credentials can change the overall answer.
  SELECT returns bound columns in query order, with rows sorted by N-Triples
  cells. CONSTRUCT reveals the full named projection and applies the template
  to it. The graph contains sorted unique default-graph triples.

Multiplicities are lower bounds. Without DISTINCT the number and shape of
witness statements can be visible. Distinct labels alone prove no inequality.
The verifier trusts issuers to deduplicate triples before signing. GROUP BY
supports keys only. LIMIT must be positive and filled for matches.
`max_result_size` counts a true ASK as one, SELECT rows after modifiers and
unique graph triples. For matches the holder tries fewer views first.

Use up to four views with distinct issuer IRIs. Each credential holds at most
two hundred and fifty-six statements. The engine permits one hundred thousand
working rows. `MAX_SELECTIONS` bounds issuer choices and the search for
smaller covers per choice. No match yields
`Error::ResultNotProvable`. An excessive choice count yields `Error::SelectionLimit`.

Combine triples with joins, UNION, VALUES, static RDF term BIND and OPTIONAL
with a witnessed right match. A match needs at least one signed triple and
all projected and grouping variables bound. An unmatched OPTIONAL is refused.
Use conjunctive variable-versus-constant FILTERs
with `<`, `<=`, `=`, `>=` or `>`. Ordered terms include canonical signed 64-bit `xsd:integer`
and `xsd:unsignedInt`, timezone-free `YYYY-MM-DD` dates and whole-second zoned
`xsd:dateTime` and `xsd:dateTimeStamp`. Comparisons use the instant while
signed terms retain offsets and datatypes. Query blank nodes and fixed paths
lowered to triples are existential matches. Absence, aggregates, ordering,
offsets, general paths, named graphs and arbitrary expressions are refused.

### Evidence and trust

The `bbs` module implements Sign, Verify, ProofGen and ProofVerify for the
[BBS draft revision 15](https://datatracker.ietf.org/doc/html/draft-irtf-cfrg-bbs-signatures-15)
BLS12-381-SHA-256 byte interface. Tests use sections 8.2 and 8.4, including partial
disclosure. The RDF interface has its own API identifier and header. It borrows
one message per canonical statement from [bbs-2023](https://www.w3.org/TR/vc-di-bbs/)
and adds three fixed signed slots for its subject, predicate and object. Issuance
must construct these slots consistently. Only wholly visible lines disclose the
line message. This method defines a separate profile without JSON-LD or Data
Integrity wire compatibility.

Ordinary terms map to hashed messages. Integer bounds cover both ordered
integer datatypes without disclosing the subtype. The holder randomizes each
signature and uses one Fiat–Shamir
challenge across the BBS proofs and Pedersen bit proofs for both distances to
the endpoints. Each placeholder shares one hidden-message response across all
its signed occurrences and the weighted bit commitments. The verifier relies on
trusted issuance, the BBS and discrete-log assumptions and the composite proof
construction. There is no trusted setup. The verifier learns issuer key indices,
graph sizes, statement positions, visible terms, equality patterns and bounds.
Randomization does not prevent linkage through distinctive disclosed data.

The verifier supplies `QueryRequest.trusted_issuers` as `IssuerKey` entries
with an issuer IRI, a verification method IRI and a BBS public key. Sort entries
by increasing verification method IRI. Methods and keys must be unique.
Every signed view must show exactly one `rdf:type cred:VerifiableCredential`
and one `cred:issuer` with the listed issuer IRI. Their subject must be the same
IRI or the same placeholder. Every filled type entry must show its object.
The verifier rejects `vcq:verifiedIssuer` in any filled entry.
See [eligibility.rs](examples/eligibility.rs) for a complete request.

The transcript binds the original request, view, result, range labels and proof
commitments. Use `Presentation::encode` and decode within the request byte bound.
Reissue credentials with newly ordered terms and regenerate range presentations.
The application must enforce expiry and consume each fresh challenge once.

## 📚 Learn more

See the [usage skill](../../skills/zkrdf/SKILL.md) and
[answer specification](../../site/specs/zksparql-answers.typ).

## License

MIT
