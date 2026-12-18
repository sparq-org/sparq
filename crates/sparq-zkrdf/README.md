# sparq-zkrdf

Research-grade, externally unaudited Rust proof method for selective disclosure of RDF.
This standalone, unpublished workspace member implements the view-based design of
*Proving Soundness of SPARQL Query Results Using Selective Disclosure of RDF Datasets
and Zero-Knowledge Proofs* (ESWC 2026).

The [V5 evaluator](../../zk/sparql-evaluator/README.md#issuer-authenticated-rdf-model)
uses the BBS byte API with accelerated pairings in its guest build. Its
`bbs-2023` credential layout is distinct from zkRDF's term slots.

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
  constants and type and issuer objects. Other terms share fresh placeholders
  across the view. A term visible anywhere stays visible throughout.
- `verify` checks issuer proofs, equalities and ranges. It recomputes the
  result over the view with `sparq-engine`, testing visible values directly
  and hidden operands against verified placeholder and variable pairs.

### Query and answer limits

This **open-world** method accepts true ASK and nonempty SELECT results.
A holder can omit facts and credentials. A verified result establishes the
returned matches only. Neither completeness nor absence follows.

SELECT supports bound variables, `*` and DISTINCT. It reveals projected RDF
terms in query column order. The wire order sorts rows by their N-Triples
cells and preserves duplicate solutions unless DISTINCT is requested.
Different placeholders alone cannot establish multiplicity. Repeated rows
need distinguishable matches through visible terms or distinct statements
of the same deduplicated credential. Otherwise the method refuses the bag.
`max_result_size` limits the returned rows after projection.

Use at most one credential per authorized issuer IRI across keys. Only
contributing credentials count toward the view limit. `prove` tries issuer IRI
then signed N-Triples hash order. Exceeding `MAX_SELECTIONS` yields
`Error::SelectionLimit`. No match yields `Error::ResultNotProvable`.

Use one nonempty basic graph pattern with variable joins. Optional conjunctive FILTERs
compare a variable with an integer or date constant using `<`, `<=`, `=`, `>=` or `>`.
Integers use canonical signed 64-bit decimal lexical forms. Dates use valid
timezone-free `YYYY-MM-DD` in years 0001 through 9999, encoded as days from 1970-01-01.
Query blank nodes are existential variables. Fixed
sequences and inverses lowered to triple patterns by the parser are BGPs.
False ASK, MINUS, NOT EXISTS, aggregates, projection expressions, OPTIONAL,
UNION, GRAPH, remaining path operators, SERVICE, FROM, subqueries, ordering,
slicing and other comparisons are outside the fragment.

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

Ordinary terms map to hashed messages. Integers and dates occupy disjoint ordered
scalar intervals. The holder randomizes each signature and uses one Fiat–Shamir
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

There is no additional program key. The request digest covers
the fixed declaration and every request field. The input commitment is SHA-256
of the holder-selected view, including issuer indices and hidden slots. Digests
use compact serde JSON in struct field order. The transcript binds both digests,
the result, range labels and framed proof commitments. Regenerate presentations
made with the earlier key-only format. `Presentation::encode` emits the standalone JSON
envelope with compressed points and big-endian scalars in hex. Decode with the
request's byte bound before verification. The application supplies a fresh
challenge, enforces validity and consumes it once. This API covers the proof
method only and has no service-level validity window or pre-agreed input mode.

## 📚 Learn more

See the [usage skill](../../skills/zkrdf/SKILL.md) and
[answer specification](../../site/specs/zksparql-answers.typ).

## License

MIT
