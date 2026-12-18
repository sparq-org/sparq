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

The example checks a hidden age across issuers. The detached
[adapter](../../proof-methods/answers/README.md#zkrdf) binds the offer
and checks audience, expiry, method pins and replay.

## ✨ Features

- `iri()` returns `urn:sparq:vcq:method:zkrdf:v1`. `declaration()` specifies
  disclosed signature mode with `zkrdf-bbs-sha256-v1` and trusted issuer keys.
- `issue` signs ground N-Triples for ASK. Use `Profile::Matches.issue` for
  SELECT and CONSTRUCT. The profiles use separate BBS API identifiers,
  signing headers and proof transcripts. Issuers sort and deduplicate
  statements. Source blank nodes, named graphs and triple terms are refused.
- `prove` shows issuer and type objects, predicates, constants and projected
  terms. Visibility spreads along joins, including when another row projects
  the same signed position. Equal hidden terms share a placeholder.
- `verify` checks issuer proofs, equalities and ranges. It recomputes the
  result over the view with `sparq-engine`, testing visible values directly
  and hidden operands against proofs for the placeholder, variable and branch.

### Query and answer limits

Choose `QueryRequest.profile` before issuing a challenge. The request digest
binds the method and result kind. Both profiles allow omissions.

- `Profile::Ask` returns `ResultKind::Contained` for true ASK only. Use a
  basic graph pattern of IRIs, literals and variables with optional integer
  or date comparisons. The holder proves one complete witness. Solution
  modifiers, VALUES, OPTIONAL, UNION and BIND are refused.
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
A positive LIMIT must be filled. The holder sorts N-Triples cells lexically
in projection order before slicing, including all named CONSTRUCT variables.
The engine may choose another slice. `max_result_size` counts a true ASK
as one, SELECT rows after modifiers and unique graph triples.

Use up to four views with distinct issuer IRIs. Each credential holds at most
two hundred and fifty-six statements. The engine permits one hundred thousand
working rows. Exceeding `MAX_SELECTIONS` issuer choices gives
`Error::SelectionLimit`. The same budget bounds retries per choice.

Both profiles allow conjunctive variable-versus-constant FILTERs with
`<`, `<=`, `=`, `>=` or `>` on canonical signed 64-bit `xsd:integer`
and timezone-free `YYYY-MM-DD` dates. A type error drops that solution.

For matches, combine triples with joins, UNION, VALUES, static RDF term BIND
and OPTIONAL. Each row needs a signed triple, bound projection and key terms.
`prove_available_matches` can omit rows missing an OPTIONAL witness or a
provable operand. Default `prove` refuses these. Verification stays strict.
Matches also support `xsd:unsignedInt` and whole-second zoned
`xsd:dateTime` and `xsd:dateTimeStamp`. Comparisons use the instant while
signed terms retain offsets and datatypes. Query blank nodes and fixed paths
lowered to triples are existential matches. Absence, aggregates, ordering,
offsets, general paths, named graphs and arbitrary expressions are refused.

### Evidence and trust

The `bbs` byte interface implements the BLS12-381-SHA-256 suite from
[BBS draft revision 15](https://datatracker.ietf.org/doc/html/draft-irtf-cfrg-bbs-signatures-15).
The RDF profiles add signed subject, predicate and object slots to each
canonical statement message. Issuance must construct these consistently.
Only fully visible lines reveal the line message. This layout is incompatible
with [bbs-2023](https://www.w3.org/TR/vc-di-bbs/).

Ordinary terms map to hashed messages. In matches, integer bounds hide the
subtype. The holder randomizes each signature and shares a Fiat–Shamir
challenge across the BBS proofs and Pedersen bit proofs for both distances to
the endpoints. Each placeholder shares one hidden-message response across all
its signed occurrences and the weighted bit commitments. The verifier relies on
trusted issuance, the BBS and discrete-log assumptions and the composite proof
construction. There is no trusted setup. The verifier learns issuer indices,
graph sizes, visible terms, equality and bounds. Positions reveal lexical rank
among sorted lines, even relative to hidden siblings. Views may be linkable.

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
Existing ASK credentials retain their original encoding.
The application must enforce expiry and consume each fresh challenge once.

## 📚 Learn more

See the [usage skill](../../skills/zkrdf/SKILL.md) and
[answer specification](../../site/specs/zksparql-answers.typ).

## License

MIT
