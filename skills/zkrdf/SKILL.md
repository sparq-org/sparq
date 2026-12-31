---
name: zkrdf
description: Issue ground RDF credentials and present or verify an open-world SPARQL answer with BBS selective disclosure, hidden joins and integer or date bounds in the opt-in Rust sparq-zkrdf crate. Research grade and externally unaudited.
---

# zkRDF selective disclosure

Research grade and externally unaudited.

The [V5 evaluator](../../zk/sparql-evaluator/README.md#issuer-authenticated-rdf-model)
uses the BBS byte API with accelerated curve arithmetic in its guest build. Its
`bbs-2023` credential layout is distinct from zkRDF's term slots. Native builds
use `blst` and need a C compiler.

Use the unpublished `crates/sparq-zkrdf` path dependency for positive answers over
a disclosed view. The verifier sees the issuer indices, statement positions,
predicates, credential types, issuer IRIs, constants, repeated placeholders and
tested bounds. Pin `Profile::Ask` or `Profile::AskV3` for a contained true ASK.
Pin `Profile::Matches` or `Profile::TypedMatches`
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

- Use `Presentation::encode` and `Presentation::decode` for native evidence.
  Decode cached JSON the same way. `Presentation` no longer implements
  `Deserialize`. Framing comes from the pinned request alone.
  Keep the verifier's request and public keys independent. Import a compressed
  G2 key with `bbs::PublicKey::from_bytes`. The adapter
  offers every profile as `Mode::Hidden`. The older native declarations still
  contain the word `disclosed` because their proofs sign those bytes.
- The example uses `iri()`, `urn:sparq:vcq:method:zkrdf:v1` and `issue`.
  This original ASK profile sends all matching witnesses over its chosen
  credentials. It uses the first owner of each shared fact in wallet order.
  A visible term is visible throughout the view. Compact JSON lengths vary.
  A zero result cap is allowed. Any unsupported operand aborts evaluation,
  including issuer IRIs selected by a wildcard comparison. Pin the suite
  yourself. Original native ASK admission checks the method and result kind.
  The detached adapter also checks the suite.
- For one witness, set `profile` to `sparq_zkrdf::Profile::AskV3`, replace
  `issue` with `sparq_zkrdf::Profile::AskV3.issue` and call
  `request.profile.declaration().admit(&request.query)?`. This pins
  `ask_v3_iri()`, `urn:sparq:vcq:method:zkrdf:v3` and `zkrdf-bbs-sha256-v2`.
  Require a positive result limit. Both endpoints skip unsupported
  operands and require a complete witness. For this profile and matches, `encode_presentation`
  also gives a containing JSON envelope fixed-width digest byte fields.
- Supply fresh random challenge bytes. The calling service must check expiry
  and atomically consume the challenge once before relying on an answer.
- Only `Profile::Ask` accepts a literal with a base direction. The other
  profiles refuse one at issuance, in the query and in a proof.
- Use ground N-Triples, canonical signed 64-bit `xsd:integer` or timezone-free
  `xsd:date` in four-digit positive years. ASK needs a basic graph pattern
  without query blank nodes, sequence paths, VALUES or modifiers.
  Only matches compare canonical `xsd:unsignedInt` and whole-second zoned
  `xsd:dateTime` and `xsd:dateTimeStamp`.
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
- For ASK v3 and matches, the holder first checks the profile, signing key
  and mandatory type and issuer statements on the same root. Other documents
  cannot supply a binding, satisfy a join or fill a LIMIT. Identical copies
  from the same signing key count once. Documents of one issuer covering
  the same used facts share a choice, retaining individual sizes and layouts.
  On a strict retry, facts matching any triple pattern can also distinguish
  providers. Repeated variables in one triple require the same RDF term.
  Include possible inputs to rejected rows and OPTIONAL branches.
  When an issuer has alternatives, `prove` prefers the answer obtained from
  all eligible credentials. If no choice proves it, the holder keeps the
  first feasible answer in issuer IRI and signed document hash order.
  If there are more than `MAX_SELECTIONS` choices it tries that many
  and returns `Error::SelectionLimit` if the search fails. Original ASK
  refuses excess choices up front. With a single issuer, ASK v3
  prioritizes documents supporting an entire solution before truncation,
  preserving hash order within each class. Each newer profile has two retry
  budgets of this size per choice. Smaller covers share one with a quota
  per cover at a given size. The full selection has the other.
  Count a successful document set once per answer, even across
  different quotas. A failed search can retry with a larger quota.
  Provider assignment is bounded and scored by overlap. It can miss
  a fitting proof. When many witnesses compete, the holder can check
  up to two additional combinations per cover. It prices
  changes in visibility and hidden responses on reused facts. It splits
  positive statement costs across groups still choosing witnesses.
  As each LIMIT slot fills, it reprices alternatives that use the same
  statements or ranges. Each shared saving counts once. The holder
  revisits choices once in reverse order to account for costs now
  covered by later rows. It keeps the forward and revised choices for
  full view checks. A repeated choice gets no extra vote.
  Ordinary and available holders can also split a range cost across
  rows with the same RDF term, variable and FILTER scope. Sharing a
  range reveals equality. Separate masks do not assume such reuse.
  For a fixed answer rank proofs by fewest views, smallest encoded
  frame, then fewest disclosed facts. A draw from an unvisited group
  enters the sample only after checking the full signed view, answer
  and exact cost. Each visited provider assignment has one vote. A
  previously priced choice contributes no weight to the remaining group.
  A sample from that group uses its first providers and carries
  the estimated group size, capped at `u64::MAX`. Estimated ties can differ in
  cost or feasibility. Separate masks use the search described below.
  Sampling need not be uniform across all feasible combinations.
  Ranking can signal no preferred proof was found. Search time depends
  on the wallet. Consider asynchronous delivery to reduce exposure.
  Strict selection can use positive rows to locate alternative credentials
  when their union has unsupported comparisons or unmatched OPTIONAL rows.
  It runs the original strict query on each choice. A surviving unsupported
  operand still causes refusal. In signed views the engine applies each
  visible comparison in its FILTER or OPTIONAL scope. A hidden comparison
  needs a verified range claim in that scope.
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
  For SELECT without GROUP BY or LIMIT, a failed full bag can retry one
  row per tuple, including after a row or byte overflow. The retry uses
  the remaining full selection budget minus one, with a minimum of
  one trial. It shares this allowance with its smaller covers.
  If the allowance cannot reach every document, the retry first tries
  those known to support all tuples. It still checks the full query.
  Prefer a full answer over a different lower bound. A reduction proving
  the same answer still competes on cost.
  The verifier always checks the original query and both limits.
- `prove` can return `Error::UntrustedIssuer` when an issuer check fails and
  no eligible match remains. With eligible input and no matching rows it
  returns `Error::ResultNotProvable`.
  It is the specification's `RESULT_NOT_PROVABLE_ERROR`. `FalseAsk` remains
  the legacy refusal of a false ASK by `Declaration::admit_answer`, even
  for a foreign method IRI. The matches profile refuses any ASK answer.
  `Answer` implements `Hash` for local caches. Scope byte budgets to one request.
- Use the same matches profile for `CONSTRUCT WHERE { ?s <urn:age> ?age }`.
  Expect `Answer::Construct { nquads }` with sorted default-graph triples.
  The verifier sees the entire named projection, including unused bindings.
  Equal named bindings can share a witness for a plain graph. A template
  with blank nodes requires evidence for each fresh instance.
  A positive LIMIT must be filled for either match form. The holder sorts
  N-Triples cells lexically in projection order before slicing, using all
  named bindings for CONSTRUCT. The verifier checks the graph size
  before comparing duplicate witnesses. Across all groups, it allows
  at most as many pairwise comparisons as there are unordered pairs
  of `max_result_size` rows. Larger checks return `Error::Capacity`
  even when repeated triples collapse to a small graph.
  The verifier slices its signed view by the same projected cells.
  Tied keys may use different witnesses at each endpoint. The verifier takes
  solutions of equal rank in a fixed order: first the arm or row used at each
  UNION and VALUES, then the view position of each matched statement.
  At the slice boundary the holder can try other witnesses with the same
  projected cells. Each occurrence can be selected only once.
  A plain engine can choose a different slice. Aggregate functions are refused.
- To omit rows lacking an OPTIONAL witness or a provable FILTER operand,
  explicitly call `sparq_zkrdf::prove_available_matches(&request, &credentials)`.
  Standard `prove` refuses them. Both paths require a nonempty answer,
  respect the original limits and use the ordinary `verify`.
- To limit disclosure across matches, call
  `sparq_zkrdf::prove_with_separate_masks(&request, &credentials)`.
  This also allows the omissions above. Two rows can use the same signed
  statement only if they agree which of its terms are public. Each
  independent hidden binding gets its own placeholder, even for equal
  terms, so repeated comparisons may need more range proofs. Required joins
  and credential roots remain linked.
  - Without LIMIT the holder adds tuples in projection order. It skips a
    tuple only when it conflicts with every choice of witnesses for the
    earlier ones. If one issuer choice cannot prove that answer it tries
    the others, then an ungrouped SELECT bag with fewer repeated rows.
  - With LIMIT it proves the first full slice in projection order that has
    compatible witnesses and fits the byte cap. It skips a CONSTRUCT slice
    whose own solutions do not, even if another slice has the same graph.
  - For the chosen answer it minimises the views, then the encoded bytes,
    then the shown statements. Ties are drawn at random but not uniformly.
  - A CONSTRUCT shows one solution for each triple. Public statements can
    take fewer bytes than hidden ones, so if that view exceeds the cap the
    holder tries every solution of the answer as well. Under a LIMIT it
    also tries other slices with the same graph.
  - The search is exact within a fixed work allowance and tries at most
    `MAX_SELECTIONS` answers. Past either limit the holder uses the best
    candidate so far or refuses with `Error::Capacity`. If one document per
    issuer allows more than `MAX_SELECTIONS` choices, it can refuse with
    `Error::SelectionLimit`. It never retries with shared masks.
  - Give each credential its own root IRI. Credentials with the same root
    IRI get one visibility for all their roots. The holder can then leave
    out a row or miss the smallest view.
  Signed facts can recombine into a left-only OPTIONAL row. The verifier
  skips such rows. They cannot contribute to the answer or fill a limit.
- For matches combine triples with joins, UNION, VALUES, a static term in
  BIND or OPTIONAL with a witnessed right match in each returned row.
  Each row needs a signed triple. A blank node label belongs to one basic
  graph pattern, so use a variable to join across BIND or VALUES. Use
  conjunctive variable-versus-constant FILTERs. In addition
  to ordered datatypes, integer constants can use `xsd:int`, `xsd:short`,
  `xsd:byte`, `xsd:unsignedShort`, `xsd:unsignedByte`, `xsd:nonNegativeInteger`
  and `xsd:positiveInteger` in range. String constants can be cast with
  `xsd:integer`, `xsd:date` or `xsd:dateTime`.
- For a typed literal inside a FILTER constructor, issue with
  `Profile::TypedMatches.issue(&issuer, triples)?`. Set the request profile
  to `Profile::TypedMatches` and pin `typed_matches_iri()`. The declaration
  uses `zkrdf-matches-bbs-sha256-typed-v1` and `AuthenticatedMatches`.
  With the XML Schema namespace bound to `xsd:`, try
  `FILTER (?age >= xsd:integer("18"^^xsd:unsignedByte))`.
  `xsd:integer` accepts integer constants from the list above after
  checking the source datatype. `xsd:dateTime` accepts a whole-second
  zoned `xsd:dateTime` or `xsd:dateTimeStamp`. A public end-of-day
  midnight compares as the start of the next day in a bound or a VALUES
  or static BIND input absent from signed triples in the active arm.
  Signed timestamp slots still require a spelling that round-trips.
  Query-only integer inputs likewise use the constant rules. This
  preserves the RDF spelling and checks each source datatype.
  Variables, nested calls, fractional inputs and cross-family casts
  are refused. Send the original query at both ends. Use the same
  selection functions and limits as for `Profile::Matches`.
- For expressions over shown terms and shorter range proofs, issue with
  `Profile::CompactMatches.issue(&issuer, triples)?`, set the request profile
  to `Profile::CompactMatches` and pin `compact_matches_iri()`. It accepts the
  queries of `Profile::TypedMatches` too, except a `VERSION` other than `"1.2"`
  and HAVING with a condition on a shown term. See
  [expressions over shown terms](#expressions-over-shown-terms). One proof
  covers all ranges, and its size grows slowly with their number. The sum of
  the widths of all ranges in bits is at most 32768, otherwise `prove` and
  `verify` return `Error::Capacity`. Bounds on both sides of a value make a
  range narrow and the proof smaller and faster.
  Decoding refuses points and scalars with uppercase hexadecimal digits.
- The [profile](../../crates/sparq-zkrdf/README.md) lists operators and limits.
  Handle `AbsenceDependent`, `ResultNotProvable`, `FalseAsk`, `Aggregate`,
  `UnsupportedComparison` and `UnsupportedQuery` as refusals. Never turn one into
  a verified negative answer. Keep the specific error on the holder.
  Return a single generic refusal to remote callers so the reason does
  not disclose missing values, unsupported domains or size limits.
- For a custom carrier, use
  `Selection::Strict.prove_with_budget(&request, &credentials, budget)`.
  Return a native byte limit for each candidate after accounting for your
  frame and encoding. Keep candidate answers local. The signed request
  limit still applies. `Selection::Available` and `Selection::SeparateMasks`
  correspond to the two optional matches policies. ASK v3 and matches
  size candidates before proving. All profiles check actual output bytes.
  Call `Presentation::decode` on the bytes as received. For original ASK
  proofs the typed verifier preserves the compact JSON budget. Re-encoding
  with fixed-width digest fields can exceed that original budget.
- The draft byte API (`bbs::sign`, `verify`, `proof_gen`, `proof_verify`) is
  separate from the RDF profile. For RDF use `Profile::issue` and the crate-level
  `prove` and `verify` so that all term slots and bounds are bound together.

With ordinary or available matches, a projected signed position reveals
its join partners in other rows. On the chain Alice to Bob to Carol to Dave,
projecting both starting points of two-edge paths reveals Alice’s edge to
Bob. With separate masks the holder can return just Alice and hide Bob.
An unrelated position holding
the same term stays masked. Original ASK positions reveal lexical rank.
New matches and ASK v3 issuance deduplicates lines and orders them by
HMAC-SHA-256 of each domain-tagged canonical line. A separate HMAC over
a key derivation label and suite header derives the ordering key from the
issuer secret. The verifier relies on the issuer to follow this procedure.
Relative order is stable for a signing key and suite. Key rotation can
change it. Known lines limit which hidden lines can precede a shown line.
Positions can still link repeated disclosures. Reissue older matches
credentials to replace their lexical ordering. By default,
equal hidden terms share a placeholder across rows. Without DISTINCT, the
witness count and shape are visible. Multiplicities are lower bounds. The
verifier relies on issuers deduplicating triples before signing.

## Expressions over shown terms

With `Profile::CompactMatches` a FILTER, or one conjunct of it, and a BIND can
use an expression that the verifier evaluates on the shown terms. For example:

```sparql
SELECT ?name ?label {
  ?s <urn:name> ?name ; <urn:age> ?age .
  FILTER(?age >= 18 && STRLEN(?name) > 2)
  BIND(CONCAT(LCASE(?name), "@example.org") AS ?label)
}
```

This shows the names and labels. The age stays hidden behind a range proof.

Every term that an expression reads must be in the answer, be a constant of
the query, or be computed from these. For SELECT these are the projected
variables. For CONSTRUCT they are the variables of the template. A GROUP BY key
outside the projection stays hidden, so only a comparison with a constant can
use it. A comparison of a shown variable needs no range proof.

This rule limits what an expression reads. It does not hide anything. The
verifier of a CONSTRUCT still sees every named variable of the pattern, also
those outside the template. To hide such a term, write a blank node in the
pattern instead of the variable, or use a SELECT.

These forms are accepted. Everything else is refused.

- `&&`, `||`, `!`, `=`, `!=`, `<`, `<=`, `>`, `>=`, `sameTerm`, `IF`, and `IN`
  or `NOT IN` with a nonempty list.
- `+`, `-`, `*`, `ABS`, `CEIL`, `FLOOR` and `ROUND`. Division is refused.
- `STR`, `LANG`, `DATATYPE`, `isIRI`, `isURI`, `isLiteral` and `isNumeric`.
- `STRLEN`, `CONTAINS`, `STRSTARTS`, `STRENDS`, `STRBEFORE`, `STRAFTER`,
  `SUBSTR`, `CONCAT` and `ENCODE_FOR_URI`. `UCASE` and `LCASE` take ASCII only.
- `LANGMATCHES(LANG(?x), "en")` with a constant range.
- `REGEX` with a constant pattern and no flags. The pattern can have texts,
  groups, alternatives, anchors, `.`, simple classes and `*`, `+` or `?`. It
  has at most 1024 bytes.
- `REPLACE` of one constant text by another, without a pattern or flags.
- `MD5`, `SHA1`, `SHA256`, `SHA384` and `SHA512`.
- `YEAR`, `MONTH`, `DAY`, `HOURS`, `MINUTES` and `SECONDS` of an `xsd:dateTime`.
- Casts to `xsd:boolean`, `xsd:integer`, `xsd:date` and `xsd:dateTime`, and to
  `xsd:decimal`, `xsd:float` and `xsd:double` unless the input is a float or a
  double. Such an input already compares and computes as a number.

A BIND can return a term, a text, a boolean or an integer. A unary plus gives
an `xsd:integer` for every integer type. A BIND cannot return a
computed decimal, float, double or time, whose spelling differs between
engines. For the same reason `STR`, `DATATYPE` and `sameTerm` refuse them.
An `xsd:dateTimeStamp` counts as an `xsd:dateTime` in `=`, `!=`, `<`, `<=`,
`>` and `>=` only. The order comparisons refuse a text with a language tag.
A literal with an invalid value or another datatype has no value here.

### Errors in an expression

- An error in a FILTER counts as not true, so the row is not in the answer.
- An error in a BIND refuses the row. It never appears with an unbound variable.
  `prove` returns `Error::ResultNotProvable`. The holders that may omit rows
  leave it out.
- If a shown term of a row that passes the FILTER does not meet the conditions
  above, `prove` returns `Error::UnsupportedComparison`. The other holders leave
  the row out.
- A query with an expression over a term that is not in the answer returns
  `Error::UnsupportedQuery` at admission.
- `Error::Capacity` means that the expressions need too much work, or that a
  number is outside the range of the engine. Both stop the whole query, also for
  the holders that may omit rows. One matching row with an integer of 30 digits
  is enough, even if other rows have an answer.
- The work grows with the size of the expressions, the longest term that they
  can read and the number of rows. `REPLACE` with a long new text and long lists
  after `IN` cost most. A condition inside an OPTIONAL is evaluated on pairs of
  rows, so it allows fewer rows. Rows that a FILTER removes count too. Holder
  and verifier apply the same limit.
- This profile refuses a query with a `VERSION` other than `"1.2"`, with or
  without such an expression.
- A query with HAVING and such an expression is refused. A comparison of a shown
  variable counts as such an expression. Move the condition into a FILTER.

### Rows that can be missing

In these cases the engine raises an error where the specification has a value.
A FILTER can then lose a correct row, and a BIND is refused. No wrong row
appears.

- One time has a timezone and the other has none, and they are close enough that
  the timezone could change the result. The specification reads the missing
  timezone as UTC. Give all times a timezone to avoid this.
- The operands of `=` or `!=` are two literals of different kinds, for example
  `1 != "a"`. The kinds are numbers, texts without a language tag, booleans and
  times. The specification finds them unequal, and so does a query that starts
  with `VERSION "1.2"`. Without it, compare `STR(?x)` or `DATATYPE(?x)` if the
  data mixes kinds.
- A cast of an `xsd:date` to `xsd:dateTime`. The specification gives midnight.

## Shared answer verifier

Use [`sparq_zk_answers::ZkRdf`](../zk-answers/SKILL.md) in the detached
`proof-methods` workspace to offer zkRDF alongside other methods. Put issued
credentials in `Wallet::zkrdf`, pin `Key::Bbs(issuer.public_key())` in an
`IssuerKey` and include `ZkRdf.declaration()` and `Mode::Hidden` in the request.
Call `sparq_zk_answers::prove` and `sparq_zk_answers::verify` with `&ZkRdf`.
The adapter orders BBS keys by verification method IRI, uses the audience as
the domain and binds the full request digest as the inner challenge. The common
verifier checks expiry and consumes the original challenge through the shared
store. Check `accepted.result_kind == ResultKind::Contained` for true ASK.
For single-witness ASK, issue with `Profile::AskV3.issue`, authorize
`Key::BbsAskV3(issuer.public_key())`, offer `ZkRdfAskV3.declaration()`
and pass `&ZkRdfAskV3` to both endpoints.
Single-witness credentials from PR #7604 used an earlier header and
cannot verify under ASK v3. Reissue them with `Profile::AskV3.issue`,
authorize `Key::BbsAskV3` and replace the offer with `ZkRdfAskV3`.
Regenerate requests and presentations for any offer that changed,
even when another method answered. Original ASK and matches credentials
need no reissuance for this change.
For SELECT and CONSTRUCT authorize `Key::BbsMatches(issuer.public_key())`,
offer `ZkRdfMatches.declaration()`, pass `&ZkRdfMatches` at both ends and
check `ResultKind::AuthenticatedMatches`. A holder opting into omissions
passes `&ZkRdfMatches.available()` or `&ZkRdfMatches.separate_masks()` to
`prove` only. The method
`urn:sparq:vcq:method:zkrdf-matches:ordered-v1` requires
`zkrdf-matches-bbs-sha256-ordered-v1`. Reissue interim `zkrdf-matches:v1`
credentials with `Profile::Matches.issue` and authorize `Key::BbsMatches`.
For typed constructors use `Key::BbsTypedMatches` with
`ZkRdfTypedMatches.declaration()` and `&ZkRdfTypedMatches` at both ends.
This separately issued profile uses `urn:sparq:vcq:method:zkrdf-matches:typed-v1`.
Its holder can also use `.available()` and `.separate_masks()`.
For expressions over shown terms use `Key::BbsCompactMatches` with
`ZkRdfCompactMatches.declaration()` and `&ZkRdfCompactMatches` in the same way.

Original ASK credentials retain their term encoding. The interim shared
ordered encoding could change integer ranges and unsigned or timestamp
messages. Reissue those ASK credentials with `issue` and `Key::Bbs`.

For `typed-v1`, upgrade both endpoints together and regenerate affected
presentations. Earlier holders could skip a public end-of-day timestamp
or a noncanonical integer in VALUES or BIND. For example, midnight at the
end of a day and at the start of the next can both contribute the same
projected row. Both revisions can decode the other presentation and
then reject it with `WrongAnswer` because their row counts differ.
The credential encoding is unchanged.

Upgrade ordered matches verifiers first. Earlier verifiers under the
same ordered identifier may reject a view whose facts recombine into an
unmatched OPTIONAL row or a public operand eliminated by a FILTER.
Earlier ordered verifiers can also reject a CONSTRUCT view across issuers
when fully visible columns distinguish rows beyond the pair budget.
A newer verifier can reject an older `ordered-v1` proof
even if its CONSTRUCT graph fits. With N = `max_result_size`, all
groups share N(N − 1)/2 pair checks. Skip these checks if a subset of
columns distinguishes all the tuples. Each such column must use one
common credential or fully visible facts throughout the group.
Exceeding the allowance returns `Capacity` at verification.
A query whose algebra has more than 128 levels returns `Capacity` at admission.
Each BIND, VALUES, OPTIONAL or subgroup of a group and each arithmetic operator
of a flat list adds a level. Long lists of FILTER conditions, `&&` and `||` do
not. A list of UNIONs has at most 64 arms and a query at most 128 UNIONs, or
`admit` returns `Capacity`. These limits hold for every profile, also for older
presentations. They apply after parsing, and the parser refuses some long
queries itself (`UnsupportedQuery`), so limit the length of a query from
someone else first. The parser also regroups some joins of more than 256
elements, and these can pass although a shorter list is refused. An admitted
query can still need much time and memory in `prove`, for example a join of
wide UNIONs. Run it with a limit on both if the query comes from someone else.
A failed holder self-check can instead yield `ResultNotProvable`.

Two more changes apply to `ordered-v1`. Solutions of equal rank now follow the
query and the view positions instead of the engine's order. If a LIMIT or a
repeated row leaves a choice between them, an endpoint without this rule can
reject a proof that the other accepts. Terms with a base direction are refused,
also by ASK v3. Upgrade both endpoints together, regenerate stored proofs with
such rows, and reissue credentials that contain directional literals.

A join over more working rows than the engine allows returns `Capacity` in
every profile. Original ASK returned `Evaluation` before.

For ASK v3 and matches the adapter reserves envelope space and reports
wallet-dependent failures as `Rejection::ZkRdf(Error::ResultNotProvable)`.
Original ASK retains the adapter's generic query restrictions and detailed
errors. It admits `-1` and refuses `- 1` and `+ 1`. The other profiles admit
all three. Keep details local.

Both ASK methods refuse a query with a solution modifier, also HAVING without
GROUP BY. Earlier revisions took that HAVING as a filter. Move its condition
into the pattern as a FILTER.
