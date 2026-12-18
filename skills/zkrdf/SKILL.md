---
name: zkrdf
description: Issue ground RDF credentials and present or verify an open-world SPARQL answer with BBS selective disclosure, hidden joins and integer or date bounds in the opt-in Rust sparq-zkrdf crate. Research grade and externally unaudited.
---

# zkRDF selective disclosure

Research grade and externally unaudited.

The [V5 evaluator](../../zk/sparql-evaluator/README.md#issuer-authenticated-rdf-model)
uses the BBS byte API with accelerated pairings in its guest build. Its
`bbs-2023` credential layout is distinct from zkRDF's term slots.

Use the unpublished `crates/sparq-zkrdf` path dependency for positive answers over
a disclosed view. The verifier sees the issuer indices, statement positions,
predicates, credential types, issuer IRIs, constants, repeated placeholders and
tested bounds. Pin `Profile::Ask` for a contained true ASK. Pin `Profile::Matches`
for authenticated SELECT or CONSTRUCT matches. The holder can omit other
facts and credentials, so the overall answer can change as facts are added.

Run `cargo run -p sparq-zkrdf --example eligibility` for the
[two-issuer join](../../crates/sparq-zkrdf/examples/eligibility.rs).
For a single-issuer existence check, the three roles can use the following flow.

```rust
use sparq_zkrdf::{bbs::SecretKey, declaration, issue, prove, verify, Answer,
                  Error, IssuerKey, Presentation, QueryRequest, ResultKind};

fn example(challenge: [u8; 32]) -> Result<(), Error> {
    let issuer = SecretKey::generate();
    let credential = issue(&issuer,
        r#"<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
        <urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:registry> .
        <urn:person> <urn:age> "29"^^<http://www.w3.org/2001/XMLSchema#integer> ."#)?;

    let request = QueryRequest {
        profile: sparq_zkrdf::Profile::Ask,
        query: "ASK { ?s <urn:age> ?age FILTER (?age >= 18) }".into(),
        trusted_issuers: vec![IssuerKey {
            issuer: "urn:registry".into(),
            verification_method: "urn:registry#key".into(),
            key: issuer.public_key(),
        }],
        domain: "https://verifier.example".into(),
        challenge,
        max_result_size: 1,
        max_presentation_bytes: 1_000_000,
    };
    declaration().admit(&request.query)?;
    let bytes = prove(&request, &[credential])?.encode()?;
    let answer = Presentation::decode(&request, &bytes)?;
    assert_eq!(verify(&request, &answer)?, ResultKind::Contained);
    assert_eq!(answer.result, Answer::Ask(true));
    Ok(())
}
```

- Use `Presentation::encode` for native evidence. For a containing JSON envelope
  use `encode_presentation`, which keeps random digest byte fields at fixed width.
- Use the verifier's original request and independently trusted public keys.
  Import a compressed G2 key with `bbs::PublicKey::from_bytes`. The method IRI is
  `urn:sparq:vcq:method:zkrdf:v1`, signature mode `disclosed`.
- Supply fresh random challenge bytes. The calling service must check expiry
  and atomically consume the challenge once before relying on an answer.
- Use ground N-Triples, canonical signed 64-bit `xsd:integer` or timezone-free
  `xsd:date` in four-digit positive years. ASK needs a basic graph pattern
  without blank nodes, VALUES or modifiers. It shows one complete witness.
  Only matches compare canonical `xsd:unsignedInt` and whole-second zoned
  `xsd:dateTime` and `xsd:dateTimeStamp`. Hidden terms share placeholders.
  Supply exactly one credential root and one issuer IRI on that root. Every
  contributing view discloses both objects and uses the same subject IRI or
  placeholder for both statements. The verifier rejects a hidden type object
  or a `vcq:verifiedIssuer` predicate.
- Sort the key table by verification method IRI. Methods and public keys must
  be unique. The digest includes every issuer, method and key. Regenerate
  earlier key-only requests and presentations.
- Present one to four contributing credentials, at most one per issuer IRI
  across all authorized keys. Unused wallet entries do not count. A fifth
  view returns `Error::Capacity` on proof generation, decoding and verification.
  When contributing credentials share an issuer IRI, `prove` keeps one of
  each. It tries the choices first by issuer IRI, then by the hash of the
  signed N-Triples, and presents the first that proves. A failing choice moves
  to the next. Beyond `MAX_SELECTIONS` choices it returns
  `Error::SelectionLimit`.
- For SELECT issue a separate credential with
  `sparq_zkrdf::Profile::Matches.issue(&issuer, triples)?` on the same
  N-Triples text. Set the request profile to `sparq_zkrdf::Profile::Matches`, admit
  with `request.profile.declaration()`, and expect `ResultKind::AuthenticatedMatches`.
  Use bound variables or `*`, optionally with DISTINCT. Replace the ASK
  query with `SELECT ?s { ?s <urn:age> ?age FILTER (?age >= 18) }`
  and inspect `Answer::Select { variables, rows }`. This reveals the subject
  and keeps the age hidden. Column names omit the question mark. Rows sort
  lexically by N-Triples cells and must fit `max_result_size`. Repeated rows
  require independently distinguishable matches. Only SELECT supports
  GROUP BY, with bound variable keys. Placeholders cannot be answer terms.
  If the full bag cannot be proved, the holder may try one row per tuple
  for SELECT without GROUP BY or LIMIT.
- `prove` returns `Error::ResultNotProvable` when no choice gives a match.
  It is the specification's `RESULT_NOT_PROVABLE_ERROR`. `FalseAsk` remains
  the refusal of a false ASK answer by `Declaration::admit_answer` and `verify`.
- Use the same matches profile for `CONSTRUCT WHERE { ?s <urn:age> ?age }`.
  Expect `Answer::Construct { nquads }` with sorted default-graph triples.
  The verifier sees the entire named projection, including unused bindings.
  Equal named bindings can share a witness for a plain graph. A template
  with blank nodes requires evidence for each fresh instance.
  A positive LIMIT must be filled for either match form. The holder sorts
  N-Triples cells lexically in projection order before slicing, using all
  named bindings for CONSTRUCT.
  A plain engine can choose a different slice. Aggregate functions are refused.
- To omit rows lacking an OPTIONAL witness or a provable FILTER operand,
  explicitly call `sparq_zkrdf::prove_available_matches(&request, &credentials)`.
  Standard `prove` refuses them. Both paths require a nonempty answer,
  respect the original limits and use the ordinary `verify`.
- For matches combine triples with joins, UNION, VALUES, a static term in
  BIND or OPTIONAL with a witnessed right match in each returned row.
  Each row needs a signed triple. Use conjunctive variable-versus-constant
  FILTERs. In addition
  to ordered datatypes, integer constants can use `xsd:int`, `xsd:short`,
  `xsd:byte`, `xsd:unsignedShort`, `xsd:unsignedByte`, `xsd:nonNegativeInteger`
  and `xsd:positiveInteger` in range. String constants can be cast with
  `xsd:integer`, `xsd:date` or `xsd:dateTime`. The
  [profile](../../crates/sparq-zkrdf/README.md) lists the exact operators and limits.
  Handle `AbsenceDependent`, `ResultNotProvable`, `FalseAsk`, `Aggregate`,
  `UnsupportedComparison` and `UnsupportedQuery` as refusals. Never turn one into
  a verified negative answer.
- The draft byte API (`bbs::sign`, `verify`, `proof_gen`, `proof_verify`) is
  separate from the RDF profile. For RDF use `Profile::issue` and the crate-level
  `prove` and `verify` so that all term slots and bounds are bound together.

A signed position projected in one row also reveals its join partners in
other rows. For example, a chain of two edges can expose the first edge
when another match projects its target. An unrelated position holding
the same term stays masked. Statement indices reveal lexical rank among
the sorted N-Triples lines, including undisclosed siblings. Repeated
hidden values share a placeholder across rows. Without DISTINCT, the
witness count and shape are visible. Multiplicities are lower bounds. The
verifier relies on issuers deduplicating triples before signing.

## Shared answer verifier

Use [`sparq_zk_answers::ZkRdf`](../zk-answers/SKILL.md) in the detached
`proof-methods` workspace to offer zkRDF alongside other methods. Put issued
credentials in `Wallet::zkrdf`, pin `Key::Bbs(issuer.public_key())` in an
`IssuerKey` and include `ZkRdf.declaration()` and `Mode::Disclosed` in the request.
Call `sparq_zk_answers::prove` and `sparq_zk_answers::verify` with `&ZkRdf`.
The adapter orders BBS keys by verification method IRI, uses the audience as
the domain and binds the full request digest as the inner challenge. The common
verifier checks expiry and consumes the original challenge through the shared
store. Check `accepted.result_kind == ResultKind::Contained` for true ASK.
For SELECT and CONSTRUCT authorize `Key::BbsMatches(issuer.public_key())`,
offer `ZkRdfMatches.declaration()`, pass `&ZkRdfMatches` at both ends and
check `ResultKind::AuthenticatedMatches`. A holder opting into omissions
passes `&ZkRdfMatches.available()` to `prove` only. The method
`urn:sparq:vcq:method:zkrdf-matches:ordered-v1` requires
`zkrdf-matches-bbs-sha256-ordered-v1`. Legacy ASK issuance and evidence
retain their original encoding.
