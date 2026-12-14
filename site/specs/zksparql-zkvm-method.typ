// zkVM proof method for SPARQL query answers over verifiable credentials: the proof method
// risc0-authenticated-rdf:v5 of the main specification (zksparql-answers). One program, run
// inside a zero-knowledge virtual machine, authenticates the credentials, builds the dataset
// and evaluates the query; the verifier checks a receipt against the journal it expects.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "zkVM Proof Method for SPARQL Query Answers")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")
#show heading: heading-anchor
#show table: set par(justify: false)
#set table(align: left)

// A stable requirement identifier, rendered at the normative statement that carries it.
#let rid(id) = context {
  let label-text = "[" + id + "]"
  if target() == "html" {
    html.elem("span", attrs: (class: "req-id", id: "req-" + lower(id)))[#label-text]
  } else {
    text(size: 8pt, weight: "bold", fill: rgb("#555"))[#label-text]
  }
}

// A reference to a requirement identifier of this specification.
#let rref(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "req-ref", href: "#req-" + lower(id)))[#id]
  } else { text(id) }
}

// A section of the main specification, cited by its stable label, and a requirement of the
// main specification, cited by its identifier. All method specifications share this form.
#let msec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-answers/#" + name))[#raw(name)]
  } else [#cite("ZKSPARQL-ANSWERS") #raw("<" + name + ">")]
}
#let mreq(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-answers/#req-" + lower(id)))[#id]
  } else { text(id) }
}

// A row number of the declaration table, with a stable anchor.
#let decl(n) = context {
  if target() == "html" {
    html.elem("span", attrs: (id: "decl-" + n))[#n]
  } else { text(n) }
}

// An open issue (W3C style). Local fallback with the look of `note`, until `_lib/spec.typ`
// provides `issue`. Same form as the main specification.
#let issue(n, body) = context {
  if target() == "html" {
    html.elem("aside", attrs: (class: "note issue", id: "issue-" + str(n)))[
      #html.elem("span", attrs: (class: "note-title"))[Issue #n]
      #body
    ]
  } else {
    block(width: 100%, inset: 8pt, radius: 3pt, stroke: (left: 3pt + rgb("#c80")), fill: rgb("#fff8ec"))[
      #strong[Issue #n.] #body
    ]
  }
}

#spec-head()

#intro-section("abstract", "Abstract")[
  This specification defines the proof method
  `urn:sparq:vcq:method:risc0-authenticated-rdf:v5` for the answer presentations of
  #cite("ZKSPARQL-ANSWERS"). The method proof is a proof that one fixed program ran to its
  end inside a zero-knowledge virtual machine. The program reads the holder's credentials,
  recomputes the message that each issuer signed, builds the dataset and evaluates the
  verifier's SELECT, ASK or CONSTRUCT query. The verifier receives the result, a commitment
  to the credentials used and the proof. In revealed mode it also receives, per credential,
  the signed message and the issuer signature, which it checks itself. An entry of a query
  request selects a configuration: the cryptosuite of the credentials, which is
  `eddsa-rdfc-2022` #cite("VC-DI-EDDSA"), `ecdsa-rdfc-2019` #cite("VC-DI-ECDSA") with a
  P-256 key or `eddsa-sha256-merkle-2026` #cite("ZK-MERKLE-CRYPTOSUITE"), the kind of
  proof object, and the hash function of the digests that the method itself defines. The
  method proves exact answers.
]

#sotd()

This document describes a research prototype. It has had no external security audit.

The text was written against revision `93c687c` of the sparq repository and version 3.0.6 of
the RISC Zero zkVM #cite("RISC0-ZKVM"). @sec-zkvm-status lists where the code of that
revision differs from this document. Some of the differences concern the program that the
method proves, so no program built from that revision meets the approval condition of this
document, and the repository holds no proof object for the program of that revision.

Two features are at risk: the Groth16 backend (@sec-zkvm-backends), which has no
implementation, and CONSTRUCT queries, which are at risk in #cite("ZKSPARQL-ANSWERS"). Open
issues are marked "Issue" with a number. Issue 4 records that the test vectors which
#mreq("VCQ-MTH-7") requires are still to be published.

= Introduction <sec-zkvm-intro>

This section is non-normative.

A verifier lists this method in a query request when it wants an exact answer to a query
with aggregates, property paths, subqueries or `ORDER BY`, over credentials whose issuers
sign RDF, and when it accepts the trust of @sec-zkvm-trust.

The method rests on a #emph[proof system]: a prover's procedure and a verifier's procedure
for claims of the form "a computation, run on an input of which the verifier knows a part,
produced this public output". In this method the computation is the run of an ordinary
program. A #emph[zkVM] is a virtual processor together with a proof system for its
executions. The program that runs on the processor is the #emph[guest program]. It reads a
#emph[guest input] and writes a public output, the #emph[journal]. The guest input holds
values of the request, which the verifier knows, and the credentials and a salt, which stay
with the holder. The proof object is a #emph[receipt]: a journal together with a proof that
a named program ended normally and wrote that journal.

A receipt is verified against an #emph[image ID], the zkVM's own hash of a loaded guest
program, which is the `verificationKey` of the entry. The entry also carries the
#emph[artifact digest], a digest of the file that holds the compiled guest program, by
which a party finds the file among the programs that it has approved. The
zkVM's verifier, which a verifier component contains, holds the parameters of the proof
system, the identifiers of the zkVM's own programs that it accepts and, for a Groth16
receipt of the Groth16 kind, the verification key of a setup that the zkVM's publisher
ran. A party that knew the secret of the setup could prove false claims, so the setup bears
on soundness and leaves untouched what a receipt hides.

== Terminology <sec-zkvm-terms>

This document uses the terms and the prefixes `cred:`, `sec:`, `vcq:`, `rdf:` and `xsd:` of
#cite("ZKSPARQL-ANSWERS"), #msec("sec-terminology"). It uses leaf, Merkle root and tree
salt as #cite("ZK-MERKLE-CRYPTOSUITE") defines them, and canonical N-Quads as
#cite("RDF-CANON") defines it. `dcterms:` is `http://purl.org/dc/terms/`, and `t:` is
`urn:sparq:result-table:v3:`.

/ #dfn[word]: An integer from 0 to $2^32 - 1$. As bytes, a word is its four bytes with the
  least significant byte first.
/ #dfn[tag]: The ASCII bytes of a given string followed by one zero byte.
/ `u32le(v)`, `u64le(v)`, `frame(b)`: The 4 and the 8 bytes of the integer $v$ with the least
  significant byte first, and `u64le` of the length of the byte string $b$ followed by $b$.
  A string is framed as its UTF-8 bytes.
/ #dfn[zkVM]: Version 3.0.6 of the RISC Zero virtual machine #cite("RISC0-ZKVM").
/ #dfn[guest program], #dfn[guest program file]: A program for the zkVM's processor, and
  the byte sequence of its compiled form, in the format that the zkVM loads.
/ #dfn[image ID]: The eight words that the zkVM computes as the identifier of a guest
  program file.
/ #dfn[guest input]: The sequence of words that a guest program reads (@sec-zkvm-journal).
/ #dfn[journal]: The sequence of bytes that a run of a guest program publishes
  (@sec-zkvm-journal).
/ #dfn[receipt]: The zkVM's proof object: a journal, the image ID and the exit status that
  the proof is about, and the proof.
/ #dfn[succinct receipt], #dfn[Groth16 receipt]: Two kinds of receipt. A succinct receipt
  has one proof for the whole execution, which the zkVM obtains by proving the parts of the
  execution and then proving, in further steps, the verification of those proofs. Its
  #dfn[control identifier] names the zkVM's program for the last of these steps. A Groth16
  receipt replaces that proof by a short proof of its verification in the proof system of
  #cite("GROTH16").
/ #dfn[development mode]: A configuration of the zkVM in which a receipt carries a
  placeholder in the place of the proof.
/ #dfn[credential suite], #dfn[backend], #dfn[configuration]: A row of Table 4, a row of
  Table 6, and the triple of a credential suite, a backend and an in-proof hash. The
  #dfn[suite of the entry], the backend of the entry and the in-proof hash of the entry are
  the values that its `parameters` name.
/ #dfn[in-proof digest]: The output of the in-proof hash of the configuration on a byte
  string (@sec-zkvm-hash).
/ #dfn[proof configuration]: The RDF dataset of a credential's proof options: the issuer
  proof without its proof value, with the `@context` of the credential, converted to RDF as
  the credential's cryptosuite specifies.
/ #dfn[configuration hash]: The SHA-256 digest #cite("FIPS180-4") of the canonical N-Quads
  of a proof configuration.
/ #dfn[document hash], #dfn[identity value]: The 32 bytes by which this method orders
  credentials, and the 32 bytes by which it recognizes a repeated credential
  (@sec-zkvm-suites).
/ #dfn[authorization table]: The issuer keys that a guest program accepts for one
  presentation, as a set of #dfn[rows]. A row consists of an issuer IRI, a verification
  method IRI and a public key (Table 5). The #dfn[row of a credential] is the row whose
  verification method the credential's proof configuration names.
/ #dfn[capacity]: A maximum that is fixed in the guest program and holds for every request
  (Table 9).
/ #dfn[evaluation limits]: The eight request limits of an entry (Table 8).
/ #dfn[guest request]: The record of request values that a guest program reads
  (@sec-zkvm-guest-request). Its #dfn[nonce] is a 32-byte member that the request digest
  determines: the request digest under listed keys, and a tagged hash of it under open
  issuers (@sec-zkvm-statement).
/ #dfn[approved guest program]: A guest program file that a party accepts as an
  implementation of #rref("ZKVM-24"), with its artifact digest, its image ID and the one
  in-proof hash that it implements (@sec-zkvm-key).

== Conformance <sec-zkvm-conformance>

The Abstract, the Status of This Document, the sections marked as non-normative, and all
examples, notes and issues in this specification are non-normative. Everything else is
normative, including @sec-zkvm-terms, this section and @sec-zkvm-req-index: the marker of
@sec-zkvm-intro covers the text before @sec-zkvm-terms.

The key word #strong[MUST] in this document is to be interpreted as described in BCP 14
#cite("RFC2119") #cite("RFC8174") when, and only when, it appears in all capitals, as shown
here.

Each requirement is a passage with that key word that begins with its identifier, of the
form `ZKVM-<n>`, in brackets. @sec-zkvm-req-index assigns each identifier to the classes of
products that it binds. A product conforms when it meets every requirement assigned to its
class, relative to the method IRI, an entry, a statement and the representation of
@sec-zkvm-proof (#mreq("VCQ-MTH-9")).

Conformance is demonstrated on the vectors that Issue 4 plans: a verifier component returns
the stated output for each, and `Verify` accepts what a prover returns for a positive one.

/ Conforming entry (E): A proof method entry of a query request.
/ Conforming method proof (MP): A byte sequence for which `Verify` (@sec-zkvm-verify)
  returns ok, relative to a request, an entry and a statement.
/ Conforming prover (P): Software that implements `Supports`, `EstablishKey`, `ResultKind`,
  `Order`, `GraphName`, `Commit`, `EncodeResult`, `DecodeResult`, `Evaluate` and `Prove`.
/ Conforming verifier component (V): Software that implements `Supports`, `EstablishKey`,
  `ResultKind`, `DecodeTrustList`, `EncodeResult`, `DecodeResult` and `Verify`.
/ Conforming guest program (G): A guest program file.

#rid("ZKVM-1")
For every input of `Prove`, a prover #strong[MUST] return a method proof that is conforming
for the given request, entry and statement, or raise the error that @sec-zkvm-prove names.

#rid("ZKVM-2")
A product #strong[MUST] return, for every operation of its class and every input, an output
that the algorithm of this document returns for that input. A verifier component thus
returns ok from `Verify` for exactly the inputs for which @sec-zkvm-verify returns ok.

A #dfn[combination] consists of a configuration, a form of issuer policy, a signature mode
that the suite has for that form (Table 4), and a query form.
#rid("ZKVM-3")
A prover or verifier component #strong[MUST] implement at least one combination with listed
keys and hidden mode. `Supports` of a product #strong[MUST] fail unless the product
implements a combination with the configuration of the entry, the request's form of issuer
policy, a signature mode that the request lists, and the query form of the request.

= Data Model <sec-zkvm-data>

== Declaration <sec-zkvm-declaration>

#table(
  columns: (0.45fr, 1.3fr, 3.4fr),
  table.header[\#][Item][Value],
  [#decl("1")], [IRI], [`urn:sparq:vcq:method:risc0-authenticated-rdf:v5`],
  [#decl("2")], [Kind of proof], [A receipt of the zkVM, of the kind that the backend of the
    entry names (@sec-zkvm-backends).],
  [#decl("3")], [Who can verify], [Anyone who has the request, the statement and the method
    proof. The holder produces the method proof alone.],
  [#decl("4")], [Queries], [SELECT, ASK and CONSTRUCT of SPARQL 1.2 over the default graph,
    under simple entailment: Table 2, with the refused cases of #rref("ZKVM-7")
    (@sec-zkvm-queries).],
  [#decl("5")], [Result kind], [Exact answer (#rref("ZKVM-5")).],
  [#decl("6")], [What the verifier has to trust], [@sec-zkvm-trust and, per configuration,
    @sec-zkvm-pq],
  [#decl("7")], [What the verifier learns beyond the statement], [@sec-zkvm-learns],
  [#decl("8a")], [Compatibility], [Table 3 (@sec-zkvm-suites). The set of context copies is
    empty: the method reads quads.],
  [#decl("8b")], [Dataset], [Whole credentials in ascending order of document hash, with the
    graph names `g0`, `g1` and so on\; a repeated identity value is refused
    (@sec-zkvm-order, @sec-zkvm-dataset).],
  [#decl("8c")], [Issuer policy and modes], [Per credential suite: Table 4.],
  [#decl("8d")], [Credential checks, trust lists, status], [Outside the method: `Supports`
    fails for a request that has one (@sec-zkvm-supports).],
  [#decl("8e")], [Request limits and capacities], [Tables 8 and 9 (@sec-zkvm-entry). The
    capacities are request limits that this version fixes.],
  [#decl("9")], [Entry], [`verificationKey` is the image ID as 32 bytes, and `parameters`
    has the members of Table 7 (@sec-zkvm-entry, @sec-zkvm-key).],
  [#decl("10")], [Fixed choices among permitted results], [The result that the approved
    guest program of the entry computes (#rref("ZKVM-6")).],
  [#decl("11")], [Public inputs and binding], [The image ID and the journal (Tables 10 and
    12, @sec-zkvm-binding).],
  [#decl("12")], [Dataset commitment], [@sec-zkvm-commit],
  [#decl("13")], [`proofValue`], [The byte-string encoding of a JSON text of at most
    16777216 bytes that holds the receipt: at most 22369623 characters (@sec-zkvm-proof).],
  [#decl("14")], [Issuance link], [The guest program recomputes each signed message from the
    quads that the query reads (@sec-zkvm-dataset).],
  [#decl("15")], [Possession], [Not shown: the producer of a method proof need not have held
    the credentials after the request was created, and a presentation can be forwarded.],
  [#decl("16")], [Entry points], [`Evaluate`, `Prove` and `Verify`\; for the implementation,
    @sec-zkvm-status.],
  [#decl("17")], [Soundness and completeness], [@sec-zkvm-soundness],
  [#decl("18")], [Limits before expensive work], [Tables 8 and 9, the size limit of row 13,
    and @sec-zkvm-limits],
  [], [Test vectors], [@sec-zkvm-vectors],
)

Table 1: the declaration of this method.

== Supported queries and results <sec-zkvm-queries>

#rid("ZKVM-4")
`Supports` #strong[MUST] accept a query only when all of the following hold. Its text has at
most 8192 bytes. It is a SELECT, ASK or CONSTRUCT query of #cite("SPARQL12-QUERY") with no
dataset clause. It is built from the constructs of Table 2 alone. Its algebra expression has
at most 1024 nodes, where each graph pattern operator, each expression and each property
path operator is one node.

#table(
  columns: (1.1fr, 3.4fr),
  table.header[Group][Constructs],
  [Query forms], [`SELECT`; `ASK`; `CONSTRUCT` with a template of at most 64 triple
    patterns.],
  [Graph patterns], [Basic graph patterns of at most 64 triple patterns; group and join;
    `OPTIONAL`, also with a filter condition; `UNION`; `MINUS`; `FILTER`; `BIND`; `VALUES`
    with at most 64 variables and 4096 rows; subqueries.],
  [Property paths], [An IRI; a negated property set; inverse; alternative; sequence; `*`,
    `+` and `?`. Each member of a sequence and each operand of `*`, `+` or `?` is a path
    whose every match has at least one step.],
  [Expressions], [The logical, comparison and arithmetic operators; `sameTerm`; `IN`; `IF`;
    `COALESCE`; `BOUND`; every built-in function of #cite("SPARQL12-QUERY") except `NOW`,
    `RAND`, `UUID`, `STRUUID`, `BNODE`, `TRIPLE`, `SUBJECT`, `PREDICATE`, `OBJECT`,
    `isTRIPLE`, `LANGDIR`, `hasLANG`, `hasLANGDIR` and `STRLANGDIR`; the casts to
    `xsd:integer`, `xsd:decimal`, `xsd:float`, `xsd:double`, `xsd:string`, `xsd:boolean` and
    `xsd:dateTime`.],
  [`EXISTS`, `NOT EXISTS`], [One level, with a body built from basic graph patterns, join,
    `UNION`, `FILTER` and `MINUS`. A `BOUND` inside the body names a variable that is out of
    scope at the place of the `EXISTS`.],
  [Aggregates], [`GROUP BY` with the built-in aggregates. Either every aggregate of the
    query is `COUNT`, or the operand of each other aggregate is a constant or a certainly
    bound variable of the grouped pattern, as defined below the table.],
  [Solution modifiers], [Projection of at most 64 variables; `DISTINCT`; `REDUCED`;
    `ORDER BY`; `LIMIT`; `OFFSET`.],
  [Terms], [IRIs, blank nodes and literals. A literal with a language tag has no base
    direction.],
)

Table 2: the supported constructs.

The #dfn[certainly bound variables] of a pattern are defined on its algebra expression. For
a basic graph pattern or a property path pattern they are its variables. For `VALUES` they
are the variables that every row binds. For a join they are the union of those of the two
sides, and for `UNION` the intersection. For `OPTIONAL` and `MINUS` they are those of the
left side. `FILTER`, `ORDER BY`, `DISTINCT`, `REDUCED`, `LIMIT` and `OFFSET` keep those of
their operand, and a projection keeps those that it projects. `BIND` keeps those of its
operand and adds its variable when its expression is a constant or a certainly bound
variable. Every other pattern has none.

#issue(1)[
  Table 2 and the rule above describe the admitted queries more coarsely than two
  implementations need in order to admit the same set. The implementation applies further
  static rules: how it counts nodes, a depth and a variable limit for aggregates, and the
  treatment of a group that is empty for every dataset. The engine alone defines its work
  budgets (#rref("ZKVM-7")) and the counts behind `canonHashCalls` and
  `canonPermutationSteps`, which depend on a traversal that #cite("RDF-CANON") leaves open.
  A normative grammar of the admitted algebra expressions, a definition of each budget and
  count, and vectors for each refusal close this issue.
]

`IN` and `NOT IN` compare with the operator `=`. The datatypes with their value spaces are
those of the operators and functions of Table 2 in #cite("SPARQL12-QUERY"). A guest program
computes with finite number representations. The quotient of two `xsd:integer` or
`xsd:decimal` values is an `xsd:decimal`: the exact quotient when it has at most 18 digits
after the decimal point, and otherwise the quotient rounded half up to 18 such digits, a
precision that #cite("XPATH-FUNCTIONS-31") leaves to the implementation. A value that
leaves a representation in another way is refused (#rref("ZKVM-7")).

#rid("ZKVM-5")
`ResultKind(request, entry, mode)` #strong[MUST] return exact answer when the product
implements a combination (#rref("ZKVM-3")) with the configuration of `entry`, the request's
form of issuer policy, `mode` and the query form of the request. It #strong[MUST] return an
error in every other case.

#rid("ZKVM-6")
A result #strong[MUST] be an answer for the query over the input dataset. Where SPARQL
permits several, as for `LIMIT` without `ORDER BY` or for `SAMPLE`, the method fixes the
choice (#mreq("VCQ-ANS-4")): the result is the one that the approved guest program of the
entry computes for the guest input that `Evaluate` forms (@sec-zkvm-prove). The request,
the entry, the signature mode, $C$ and the salt determine that input. A SELECT result is
#dfn[ordered] when
the algebra expression of the query reaches an `ORDER BY` from the top through at most one
projection and any number of `DISTINCT`, `REDUCED`, `LIMIT`, `OFFSET` and `BIND` operators.
An ordered result is in a canonical row order of #msec("sec-canonical-result"). The order
of the solutions of every other SELECT result carries no meaning.

The #dfn[starting instant] of an `xsd:date` value is the `xsd:dateTime` value at time
00:00:00 on that date, with the timezone of the date, or with the implicit timezone `Z` when
the date has none #cite("XPATH-FUNCTIONS-31"). An operator compares two `xsd:date` values by
their starting instants, as `op:date-equal` and `op:date-less-than` do in the extension of
#msec("sec-answers").

#rid("ZKVM-7")
A guest program #strong[MUST] end abnormally, and `Evaluate` #strong[MUST] raise
`RESULT_NOT_PROVABLE_ERROR`, with the result neither shortened nor altered, in each case of
the following closed list (#mreq("VCQ-ANS-6")):

+ the result exceeds an evaluation limit\;
+ the query has `EXISTS` or `NOT EXISTS` and a credential graph has a blank node\;
+ an arithmetic operation, a cast or an aggregate over integers gives a value outside
  $-2^63$ to $2^63 - 1$\;
+ an arithmetic operation, a cast or an aggregate over `xsd:decimal` values has an operand,
  an intermediate value or a result that needs an unscaled integer outside $-2^127$ to
  $2^127 - 1$, or `SUBSTR` has a numeric argument outside that range\;
+ a date or time value has a year outside 1 to 1000000000\;
+ an operator `=`, `!=`, `<`, `>`, `<=` or `>=`, also inside `IN` or `NOT IN`, compares two
  `xsd:date` values of which exactly one has a timezone, and their starting instants are at
  most 14 hours apart\;
+ the evaluation exceeds a work budget of the guest program's query engine (Issue 1).

Comparisons of numeric literals, also under `ORDER BY`, are exact and outside cases 3 and
4.

Case 6 holds the pairs whose three-way comparison, as less, equal or greater, depends on the
timezone from `-14:00` to `+14:00` that is assumed for the value without one. At exactly
14 hours, one assumed offset gives equality and every other offset gives the same strict
order. Case 6 therefore applies to both `<=` and `>=` even when the particular comparison
has a constant truth value. Ordering dates directly with `ORDER BY` is outside case 6: it places
`xsd:date` values by the value order of #msec("sec-canonical-result") in the direction of
each order condition, and the comparison of the cells decides what that order ties.

== Credential suites, issuer policy and signature modes <sec-zkvm-suites>

Table 3 is the compatibility table (#mreq("VCQ-MTH-8")). "Implemented" describes revision
`93c687c` of the sparq repository, with the entry points of Table 14. "Tests" names the
kinds of test of @sec-zkvm-vectors that cover the row\; no row has a vector on the documents
of #cite("ZKSPARQL-ANSWERS"). For a row that the method leaves unsupported, the last column
gives the reason and the construction that would support it.

#[
#set text(size: 8pt)
#table(
  columns: (3.1fr, 2fr, 1.5fr, 1.4fr, 0.9fr, 2.6fr),
  table.header[Profile][Identifier][Specified, with forms and modes][Implemented][Tests][Reason
    and construction],
  [`vcq:DataIntegrityRdfc`], [`eddsa-rdfc-2022`], [yes: listed keys, hidden and revealed\;
    open issuers, revealed], [yes: every form in the low-level host\; listed keys, hidden,
    in the other entry points], [native, executor], [],
  [`vcq:DataIntegrityRdfc`], [`ecdsa-rdfc-2019`, P-256 key], [yes: listed keys, hidden],
    [yes: low-level host and answers adapter], [native, executor], [],
  [`vcq:DataIntegrityRdfc`], [`ecdsa-rdfc-2019`, P-384 key], [no], [no], [none], [The suite
    registry has no row for the curve. A row with a name of its own, with ECDSA over P-384
    and SHA-384 in the guest program.],
  [`vcq:DataIntegrityJcs`], [`eddsa-jcs-2022`], [no], [no], [none], [The signed message is
    two hashes over JCS forms of JSON, and the guest program reads quads. A guest program
    that parses the JSON document and converts it to RDF with fixed contexts.],
  [`vcq:DataIntegritySd`], [`ecdsa-sd-2023`, `bbs-2023`], [no], [no], [none], [A derived
    proof secures a view, and this method proves exact answers over whole credentials. A
    relation for contained results, with the verification of the suite's derived proof in
    the guest program.],
  [`vcq:JoseCose`], [`EdDSA`, `ES256`, `ES384`], [no], [no], [none], [The issuer signs a
    JWS signing input or a COSE signature structure over a JSON payload, and the guest
    program reads quads. A guest program that verifies the signature over that input,
    parses the payload and converts it to RDF with fixed contexts.],
  [`vcq:MerkleRoot`], [`eddsa-sha256-merkle-2026`], [yes: listed keys, hidden and revealed\;
    open issuers, revealed], [yes: low-level host\; selectable in the answers adapter],
    [native], [],
  [`vcq:MerkleRoot`], [`eddsa-sha256-merkle-salted-2026`], [no], [no], [none], [No suite
    row. The leaf rule of that member and its salts in the guest input.],
  [`vcq:MerkleRoot`], [`schnorr-poseidon2-merkle-2026`], [no], [no], [none], [No suite row.
    The Poseidon2 hash and the Schnorr verification of that member in the guest program.],
  [`vcq:MerkleRoot`], [`mldsa44-sha256-merkle-2026`], [no], [no], [none], [No suite row.
    The leaves and the root are those of the supported member; the row takes ML-DSA-44
    verification in the guest program.],
  [`vcq:MerkleRoot`], [members with index trees], [no], [no], [none], [Pending in
    #cite("ZK-MERKLE-CRYPTOSUITE"), which has yet to fix their identifiers. A row per
    member that recomputes the member's roots from all quads of the credential.],
  [`vcq:VcSdJwt`, `vcq:SdJwtVc`], [reserved], [no], [no], [none],
    [#cite("ZKSPARQL-ANSWERS") defines no conversion for them. A profile there first.],
)
]

Table 3: compatibility with the issuance profiles of #cite("ZKSPARQL-ANSWERS"),
#msec("sec-profile-registry"), and the members of #cite("ZK-MERKLE-CRYPTOSUITE").

=== Credential suites <sec-zkvm-suite-registry>

An entry names one credential suite, and every credential of a presentation under that
entry is secured with it. A credential suite provides:

- its name, by which an entry selects it and which is the cryptosuite name of a proof
  configuration for each suite of Table 4, and its issuance profile\;
- the key type of a row, the bytes of the key, and the rule for a valid key\;
- for a credential with credential graph $G$ and proof configuration $P$, the signed
  message $m$, the document hash $d$ and the identity value $e$\;
- the rule for a valid issuer signature of $m$ under a key\;
- the order and the blank node labels of the quads in a credential record
  (#rref("ZKVM-18"), #rref("ZKVM-30")), and the proof bytes of the record in each mode
  (Table 11)\;
- its string in the policy digest (#rref("ZKVM-15")) and its number in the guest request.

#[
#set text(size: 9pt)
#table(
  columns: (1.5fr, 1.2fr, 1.8fr, 1.3fr, 1.7fr, 0.5fr),
  table.header[Name][Profile][Key of a row][Signature rule][Forms and modes][No.],
  [`eddsa-rdfc-2022`], [`vcq:DataIntegrityRdfc`], [Ed25519, 32 bytes], [#rref("ZKVM-29")],
    [listed keys: hidden, revealed; open issuers: revealed], [0],
  [`eddsa-sha256-merkle-2026`], [`vcq:MerkleRoot`], [Ed25519, 32 bytes],
    [#rref("ZKVM-29")], [listed keys: hidden, revealed; open issuers: revealed], [1],
  [`ecdsa-rdfc-2019`], [`vcq:DataIntegrityRdfc`], [P-256, 33 bytes: the compressed point],
    [ECDSA with SHA-256, below], [listed keys: hidden], [2],
)
]

Table 4: the registered credential suites.

The key bytes of a row are the bytes of the Multikey of #msec("sec-key-conversion") after
its two-byte header. Let $c$ be the configuration hash of $P$.

- With `eddsa-rdfc-2022` and `ecdsa-rdfc-2019`, $d$ is the SHA-256 digest of the canonical
  N-Quads of $G$, $m$ is $c$ followed by $d$, 64 bytes, which is the hash data of
  #cite("VC-DI-EDDSA") and #cite("VC-DI-ECDSA"), and $e$ is $d$.
- With `eddsa-sha256-merkle-2026`, $m$ is the suite's signed message for the tree salt, the
  number of quads of $G$, the Merkle root of the leaves of these quads, and $c$, 32 bytes
  #cite("ZK-MERKLE-CRYPTOSUITE"). $d$ is $m$. $e$ is the in-proof digest of the number of
  quads, as four bytes with the most significant first, followed by the Merkle root, so
  that one content under two tree salts has one identity value.

In each case $m$ is the `signedMessage` of the credential's issuer record. An ECDSA
signature of $m$ is 64 bytes: the integers $r$ and $s$ of #cite("VC-DI-ECDSA"), each from 1
to $n - 1$ for the group order $n$, that verify over the SHA-256 digest of $m$ under a key
whose 33 bytes decode to a point of P-256.

A later version of this document registers a further suite by a new row of Table 4 with
these items. The new row leaves the registered rows and the method IRI unchanged. A change
to a registered row, to an algorithm of @sec-zkvm-algorithms or to #rref("ZKVM-24") takes a
new method IRI (#mreq("VCQ-MTH-1")).

#table(
  columns: (1fr, 0.9fr, 3fr),
  table.header[Form][Modes][Rows of the authorization table],
  [Listed keys], [hidden, revealed], [One row per entry of the authorization set whose key
    has the key type of the suite and whose trust requirement names the profile of the
    suite: the entry's issuer, the `id` of its verification method and its key.],
  [Open issuers], [revealed], [One row per different verification method among the
    credentials of the presentation: `issuer`, the verification method's `id` and its key.
    `Order` and `Commit` read them from the issuer records, and `Verify` reads them from the
    revealed signature records.],
)

Table 5: the supported forms of issuer policy with their signature modes, for the suites
that Table 4 gives them.

#rid("ZKVM-8")
An authorization table #strong[MUST] have from 1 to 16 rows under listed keys and from 1 to
4 under open issuers, with pairwise different verification method IRIs and, under open
issuers, pairwise different keys (#mreq("VCQ-AUT-4")). Each IRI #strong[MUST] have at most
512 bytes. Each key #strong[MUST] be valid for the suite: an Ed25519 key is 32 bytes that
#cite("RFC8032") decodes to a point whose order is greater than 8, and a P-256 key is as
Table 4 says.

#rid("ZKVM-9")
The proof configuration of a credential #strong[MUST] consist of triples in the default
graph with one blank node as their subject, and #strong[MUST] have each of the following
predicates at most once and no other: `rdf:type` with the IRI `sec:DataIntegrityProof`;
`sec:cryptosuite` with the name of the suite of the entry as a literal of datatype
`sec:cryptosuiteString`; `sec:verificationMethod` with an IRI; `sec:proofPurpose` with the
IRI `sec:assertionMethod`; and `dcterms:created` with a literal of datatype `xsd:dateTime`.
Each of the first four occurs once. The lexical form of a `created` value #strong[MUST] have a
year of four digits from 0001 to 9999, an hour below 24, seconds without a fraction, and
the zone `Z`.

A credential whose issuer proof has a further option, such as `expires`, `domain`,
`challenge` or `previousProof`, has a further predicate and fails #rref("ZKVM-9").

#rid("ZKVM-29")
Where this document says that 64 bytes are an Ed25519 signature of a message $m$ under a
key, all of the following #strong[MUST] hold. The key bytes $A$ meet #rref("ZKVM-8"). The
first 32 bytes decode by #cite("RFC8032") to a point $R$ whose order is greater than 8. The
last 32 bytes are, with the least significant byte first, an integer $S$ below the order
$L$ of the base point $B$. Let $k$ be the SHA-512 digest of the 32 bytes of $R$, the 32
bytes of $A$ and $m$, read as an integer with the least significant byte first and reduced
modulo $L$. The encoding of the point $[S]B - [k]A$ equals the first 32 bytes.

A signature that meets #rref("ZKVM-29") satisfies the verification equation of
#cite("RFC8032") that multiplies by the cofactor. The rule is stricter than that equation,
so some signatures that a verifier of #cite("RFC8032") accepts fail it\; in hidden mode
`Order` refuses a credential with such a signature (#rref("ZKVM-19")).

== Backends <sec-zkvm-backends>

The algorithms of @sec-zkvm-algorithms call a backend through four functions.

#rid("ZKVM-31")
A prover and a verifier component #strong[MUST] use the backend of the entry through the
following functions, of which a verifier component needs `ImageId` and `VerifyReceipt`, and
#strong[MUST] treat an identifier outside Table 6 as a backend that they lack.

/ `ImageId(file)`: The image ID of a guest program file, or a failure.
/ `Execute(file, input)`: The journal that the program publishes for a guest input, or the
  information that it ended abnormally. It produces no proof.
/ `ProveRun(file, input)`: A receipt of the backend's kind for that run, or a failure.
/ `VerifyReceipt(imageId, receipt)`: With development mode disabled and the default
  verifier parameters of the pinned zkVM version for the backend's kind of receipt: the
  receipt's journal when the receipt is of that kind and its proof is valid for an
  execution of the program with that image ID which ended normally with the exit code 0
  and published that journal. A failure otherwise.

A row of Table 6 is registered with B1, B3 and B4 stated, each with its assurance
(@sec-zkvm-pq), and with an open issue where B2 lacks an argument.

/ B1, knowledge soundness: Except with a probability that the analysis of the backend
  bounds, whoever produces a receipt that `VerifyReceipt` accepts for an image ID and a
  journal knows a guest input for which that program ends normally and publishes that
  journal. For a Groth16 receipt this rests on B1 of the succinct receipt inside.
/ B2, zero knowledge: A receipt reveals about the guest input what the journal and the
  observables that @sec-zkvm-learns declares reveal, and nothing further.
/ B3, public inputs: `VerifyReceipt` checks the proof against the digest of a claim that
  covers the image ID, the exit status and the SHA-256 digest of the journal. Under the
  collision resistance of these hash functions, an accepted receipt fixes one guest program
  and every byte of the journal.
/ B4, verification: Anyone verifies a receipt without interaction and without a secret.

#table(
  columns: (2.6fr, 2.6fr, 1.4fr, 1.2fr),
  table.header[Identifier][Receipt and proof system][Setup][Status],
  [`urn:sparq:vcq:backend:risc0-zkvm:3.0.6:succinct`], [A succinct receipt: an argument
    built from hash functions alone #cite("STARK"), with the zkVM's recursion.], [Public
    values, derived without a secret.], [Specified and implemented.],
  [`urn:sparq:vcq:backend:risc0-zkvm:3.0.6:groth16`], [A Groth16 receipt: a proof in the
    pairing-based system of #cite("GROTH16") that a succinct receipt verified.], [A
    reference string from the setup that the zkVM's publisher ran, which is sound when one
    participant discarded its secret.], [Specified, at risk. No implementation.],
)

Table 6: the registered backends. A later version of this document registers a further
backend by a new row, on the terms that @sec-zkvm-suite-registry states for a suite.

== In-proof hash <sec-zkvm-hash>

The guest program fixes the in-proof hash of a configuration. Each approved guest program
implements exactly one in-proof hash, which its approval records with its artifact digest
and its image ID (#rref("ZKVM-26")), and `EstablishKey` requires that this hash is the
effective in-proof hash of the entry (#mreq("VCQ-HASH-2")). The guest request carries no
choice of hash.

#rid("ZKVM-33")
The in-proof hash computes the following digests, each over the preimage that this document
gives it (#mreq("VCQ-HASH-1")). A prover and a verifier component #strong[MUST] compute them
with the effective in-proof hash of the entry, and a guest program with the in-proof hash
that it implements, each for the digests that its operations compute:

- the artifact digest (Table 7), which the prover and the verifier component compute in
  `EstablishKey`, and the nonce under open issuers (@sec-zkvm-statement), which both compute
  for the guest request\;
- the identity value of `eddsa-sha256-merkle-2026` (@sec-zkvm-suite-registry) and the
  dataset commitment (#rref("ZKVM-22")), which the prover and the guest program compute\;
- the policy digest (#rref("ZKVM-15")) and the guest request digest (#rref("ZKVM-16")),
  which the prover, the verifier component and the guest program compute.

#rid("ZKVM-34")
Under this method IRI the in-proof hash #strong[MUST] be `urn:sparq:vcq:hash:sha-256`
#cite("FIPS180-4"): `Supports` and `EstablishKey` #strong[MUST] fail for an entry with
another effective in-proof hash, and every approved guest program implements SHA-256.

The other hashes of the method are fixed by other parties. The document hash, the
configuration hash, the hash data of the RDFC suites, the tree hashes of the Merkle suite
and the hashes inside the signature rules belong to the issuer's cryptosuite, and the hashes
of RDFC-1.0 to canonicalization #cite("RDF-CANON"). The request digest $h$ belongs to
#cite("ZKSPARQL-ANSWERS") (#mreq("VCQ-DOC-9")). The image ID, the digests of B3 and the hash
functions inside a receipt belong to the zkVM.

The proof binds the in-proof hash through the image ID and the journal. By B3 the receipt
names the guest program, whose one in-proof hash `EstablishKey` compared with the entry.
`Verify` recomputes the policy digest, the guest request digest and, under open issuers,
the nonce of the expected journal with the effective in-proof hash of the entry, so a guest
program that computed the policy digest and the guest request digest with another hash
writes a journal that fails the comparison of `Verify`, except where the two functions agree
on those digests.

#issue(7)[
  The in-proof hash `urn:sparq:vcq:hash:poseidon2-bn254` is registered in
  #cite("ZKSPARQL-ANSWERS") and not yet specified for this method. A guest program that
  computes the digests of #rref("ZKVM-33") with Poseidon2 #cite("POSEIDON2") is a new guest
  program with its own image ID, and it changes what #rref("ZKVM-24") requires and what
  `Verify` recomputes, so by the rule of @sec-zkvm-suite-registry it takes a new method IRI.
  Such a program costs more to prove, because the zkVM accelerates SHA-256 and has no
  accelerator for Poseidon2, and suits a journal whose digests a later proof recomputes
  inside a circuit. A version of this document under a new method IRI that specifies the
  value, with its rows of Table 13, closes this issue.
]

#note[The trusted-execution method #cite("ZKSPARQL-TEE") reuses the journal of this method
  and so has the SHA-256 in-proof hash, until a revision of that method specifies how an
  entry selects and binds another.]

== Proof method entry <sec-zkvm-entry>

#rid("ZKVM-10")
The `verificationKey` of an entry #strong[MUST] be 32 bytes: the eight words of the image
ID of a guest program, in the order in which the zkVM gives them, each word as four bytes
with the least significant byte first.

#rid("ZKVM-11")
The `parameters` of an entry #strong[MUST] be a JSON object with the first three members of
Table 7, with or without `inProofHash` and `limits`, and with no other member.

#table(
  columns: (1.3fr, 0.8fr, 3.6fr),
  table.header[Member][Type][Value],
  [`backend`], [string], [An identifier of Table 6.],
  [`artifactDigest`], [string], [The in-proof digest of the guest program file, as 32 bytes
    in the byte-string encoding of #mreq("VCQ-DOC-8").],
  [`cryptosuite`], [string], [A name of Table 4.],
  [`inProofHash`], [string], [An identifier of #msec("sec-in-proof-hash"), which
    #rref("ZKVM-34") restricts to `urn:sparq:vcq:hash:sha-256`, the value without the
    member.],
  [`limits`], [object], [The evaluation limits. Without the member, every limit has its
    largest value.],
)

Table 7: the members of `parameters`.

#rid("ZKVM-12")
The value of `limits` #strong[MUST] be an object with exactly the eight members of Table 8,
each an integer from 1 to the largest value that the table gives.

#table(
  columns: (1.5fr, 3.6fr, 0.8fr),
  table.header[Member][What it bounds][Largest],
  [`datasetBytes`], [The bytes of the dataset text of @sec-zkvm-dataset.], [65536],
  [`datasetQuads`], [The lines of the dataset text, which is the number of quads of all
    credential graphs together.], [256],
  [`resultRows`], [The solutions of a SELECT result.], [4096],
  [`canonQuads`], [The triples of a result table or of a CONSTRUCT result
    (@sec-zkvm-statement).], [32768],
  [`canonInputBytes`], [The bytes of those triples as N-Triples lines, where the nodes
    $v_b$ and $r_i$ of a result table have the labels `value` and `row` followed by the
    decimal digits of their index, which for $v_b$ counts the blank nodes of the result by
    first occurrence from 0.], [1048576],
  [`canonHashCalls`], [The runs of the Hash N-Degree Quads algorithm in one RDFC-1.0
    canonicalization #cite("RDF-CANON") of those triples.], [64],
  [`canonPermutationSteps`], [The permutations that those runs examine, in all runs
    together.], [1048576],
  [`canonOutputBytes`], [For a CONSTRUCT result, the bytes of its canonical N-Quads. For a
    SELECT result, the bytes of its variable names, plus 1 per solution, plus the bytes of
    each cell (@sec-zkvm-statement) and 1 per unbound variable of a solution.], [1048576],
)

Table 8: the evaluation limits. A guest program applies all of them. `EncodeResult` applies
`canonHashCalls` and `canonPermutationSteps` to the result table of a SELECT result.

The #dfn[limits text] of an entry is the ASCII string below, on one line and without white
space, in which each name in angle brackets stands for the decimal digits of that member.

```
{"dataset":{"max_dataset_bytes":<datasetBytes>,"max_triples":<datasetQuads>,
"max_rows":<resultRows>,"max_named_graphs":16},"canonicalization":{
"max_quads":<canonQuads>,"max_input_bytes":<canonInputBytes>,
"max_output_bytes":<canonOutputBytes>,"max_hndq_calls":<canonHashCalls>,
"max_permutation_steps":<canonPermutationSteps>},"describe":"OutgoingBlankNodeClosure"}
```

#table(
  columns: (3.4fr, 1fr),
  table.header[Capacity][Value],
  [1. Credentials of a presentation, of which there is at least one], [4],
  [2. Rows of an authorization table], [16],
  [3. Bytes of an issuer IRI or a verification method IRI], [512],
  [4. Bytes of one credential graph as N-Quads], [8192],
  [5. Bytes of one proof configuration as N-Quads], [2048],
  [6. Bytes of all credential graphs and proof configurations together], [32768],
  [7. Quads of one credential graph], [128],
  [8. Quads of one proof configuration], [8],
  [9. Quads of all credential graphs together], [256],
  [10 to 14. Canonicalization of one credential graph or proof configuration: quads, input
    bytes, output bytes, runs of Hash N-Degree Quads, permutations], [128; 16384; 20480; 64;
    1048576],
  [Bytes of the query], [8192],
  [Bytes of the guest input], [65152],
)

Table 9: the capacities. The numbered rows enter the policy digest in this order
(#rref("ZKVM-15")).

== Proof representation <sec-zkvm-proof>

#rid("ZKVM-13")
A method proof #strong[MUST] be the UTF-8 bytes of a JSON text #cite("RFC8259") of at most
16777216 bytes that consists of one object with the single member `receipt`. The value of
`receipt` #strong[MUST] be a receipt of the kind of the entry's backend, in a form that the
zkVM's decoder for its receipt type accepts #cite("RISC0-ZKVM"). `Verify` #strong[MUST]
fail for a text with a further member of the outer object, with a repeated member name, or
with bytes after the object.

For a method proof of $n$ bytes, `proofValue` has the letter `u` and $ceil(4n \/ 3)$
further characters (#mreq("VCQ-DOC-8")). A statement can have several method proofs,
because JSON permits white space and a receipt has a member for metadata that its proof
leaves uncovered\; no step of this document relies on a single one.

== Method-specific encodings <sec-zkvm-encodings>

=== Word encoding <sec-zkvm-words>

#rid("ZKVM-14")
The #dfn[word encoding] of a value #strong[MUST] be the following sequence of words.

- An integer below $2^32$: one word. A boolean: the word 1 for true and 0 for false.
- A byte string of a fixed length: one word per byte.
- A byte string of variable length: its length, then one word per byte.
- A string: the length of its UTF-8 bytes, then these bytes in groups of four, each group as
  one word with the first byte least significant. The last group is filled with zero bytes.
- A list: its number of members, then the encoding of each member in order.
- A value that can be absent: the word 0 when absent, and the word 1 followed by the encoding of the
  value when present.
- A choice among numbered alternatives: the number of the alternative, then the encoding of
  the alternative's members in order.
- A record: the encodings of its members in order.

The bytes of a sequence of words are the bytes of its words in order.

A digest of 32 bytes therefore has three forms in this method. Inside the preimage of
another digest it is its 32 bytes. In the journal and in the guest input it is 32 words, 128
bytes, in which the byte `0xAB` becomes the four bytes `AB 00 00 00`. In a document of
#cite("ZKSPARQL-ANSWERS") it is a string of the letter `u` and 43 further characters.

=== Guest request and its digests <sec-zkvm-guest-request>

The guest request is a record of Table 10. Its evaluation limits are ten words: the first
three limits in the order of the limits text, the constant 16, the five canonicalization
limits in the order of the limits text, and the word 0, which stands for the last member of
that text.

#rid("ZKVM-15")
The #dfn[policy digest] of a guest request #strong[MUST] be the in-proof digest of the
concatenation of:

+ the tag `sparq:proved-evaluator:authenticated-rdf:policy:v5`;
+ `frame` of the suite's string, which is
  `eddsa-rdfc-2022:rdfc-1.0:sha-256:ed25519-strict:assertionMethod` for `eddsa-rdfc-2022`,
  `ecdsa-rdfc-2019:rdfc-1.0:sha-256:p256:assertionMethod` for `ecdsa-rdfc-2019`, and
  `eddsa-sha256-merkle-2026:sha-256-merkle:comparison-keys-v1:ed25519-strict:assertionMethod`
  for `eddsa-sha256-merkle-2026`;
+ `frame` of the string `hashed-canonical-default-graph-union:per-credential-blank-scope`;
+ in revealed mode alone, `frame` of the string `signature-mode:revealed`;
+ `u64le` of each of the fourteen numbered capacities of Table 9, in order;
+ `frame` of the limits text;
+ `u32le` of the number of rows of the authorization table;
+ for each row, in ascending order of the UTF-8 bytes of the verification method IRIs:
  `frame` of the issuer IRI, `frame` of the verification method IRI, and the bytes of the
  key, whose number the suite fixes.

#rid("ZKVM-16")
The #dfn[guest request digest] #strong[MUST] be the in-proof digest of the concatenation of:
the tag `sparq:proved-evaluator:authenticated-rdf:request:v5`; `u32le(5)`; the policy
digest; `frame` of the query text; for an agreed dataset commitment the byte `0x01`
followed by its 32 bytes, and otherwise the byte `0x00`; and the 32 bytes of the nonce.

=== Records, journal and guest input <sec-zkvm-journal>

#table(
  columns: (1.1fr, 1.5fr, 3.2fr),
  table.header[Record][Member, in order][Type and content],
  [Guest input], [guest request], [A record, below.],
  [], [credentials], [A list of credential records.],
  [], [salt], [32 bytes.],
  [Guest request], [version], [The integer 5.],
  [], [query], [A string: the query text.],
  [], [dataset], [A choice: 0, with the 32 bytes of the agreed dataset commitment; or 1,
    for credentials of the holder's choosing.],
  [], [evaluation limits], [The ten words described above.],
  [], [authorization table], [A list of records of issuer IRI (string), verification method
    IRI (string) and key (byte string of variable length), in any order.],
  [], [suite], [A choice: the number of the suite in Table 4.],
  [], [mapping], [The word 0.],
  [], [signature mode], [A choice: 0 for hidden, 1 for revealed.],
  [], [nonce], [32 bytes.],
  [Credential], [document], [A string: the credential graph as N-Quads
    #cite("RDF12-N-QUADS"), one quad per line.],
  [], [proof configuration], [A string: the proof configuration as N-Quads.],
  [], [proof bytes], [A byte string of variable length (Table 11).],
  [Journal], [version], [The integer 5.],
  [], [guest request digest], [32 bytes.],
  [], [dataset commitment], [32 bytes.],
  [], [dataset], [The word 0 when the guest request has an agreed dataset commitment, and 1
    otherwise.],
  [], [result], [A choice: 0 for SELECT, 1 for ASK, 2 for CONSTRUCT, with the members of
    @sec-zkvm-statement.],
  [], [signed messages], [A list of records of verification method IRI (string) and signed
    message (byte string of variable length). Empty in hidden mode.],
)

Table 10: the records of the guest input and of the journal.

#rid("ZKVM-17")
A journal #strong[MUST] be the bytes of the word encoding of the journal record of Table 10.

#table(
  columns: (1.6fr, 2fr, 2fr),
  table.header[Suite][Hidden mode][Revealed mode],
  [`eddsa-rdfc-2022`, `ecdsa-rdfc-2019`], [The 64 bytes of the issuer signature.], [The
    empty byte string, for the suite that has the mode.],
  [`eddsa-sha256-merkle-2026`], [The 64 bytes of the issuer signature, then the 32 bytes of
    the tree salt.], [The 32 bytes of the tree salt.],
)

Table 11: the proof bytes of a credential record.

#rid("ZKVM-18")
A guest input #strong[MUST] be the word encoding of the guest input record of Table 10 with
no further word, and #strong[MUST] have at most 65152 bytes. With
`eddsa-sha256-merkle-2026` the document of a credential record #strong[MUST] hold the quads
with the blank node labels that the cryptosuite's leaves use, in strictly ascending order of
their leaves.

= Algorithms <sec-zkvm-algorithms>

This section defines the operations of #msec("sec-operations") (#mreq("VCQ-MTH-2")), with
the conventions of #msec("sec-alg-conventions"). `request` is the request that Validate
Query Request (#msec("sec-alg-validate")) returns for the stored request, `entry` one of
its entries and $h$ the request digest. The suite and the backend are those of `entry`. A
step that fails ends the operation, and the algorithm of #cite("ZKSPARQL-ANSWERS") that
called it raises the error which that algorithm names.

== Supports <sec-zkvm-supports>

Inputs: `request`; `entry`. Output: ok, or a failure, which is either a failure on a
credential check or another failure (#msec("sec-alg-admit")).

+ If `request` has `holderBinding`, `statusPolicy`, `validityTime` or `earliestCreated`, fail
  on a credential check.
+ If `entry` fails #rref("ZKVM-10"), #rref("ZKVM-11"), #rref("ZKVM-12") or
  #rref("ZKVM-34"), fail.
+ If #rref("ZKVM-3") requires a failure, fail.
+ If the issuer policy is a trust-list reference, fail.
+ If no trust requirement names the profile of the suite, or `cryptosuite` of the request
  lacks the name of the suite, fail.
+ Under listed keys, if the authorization table of Table 5 fails #rref("ZKVM-8"), fail.
+ If `request` has `inputCommitment` and lists more than one signature mode, fail.
+ If the query fails #rref("ZKVM-4"), fail.
+ If `maxPresentationBytes` is 0, or the query is an ASK or CONSTRUCT query and
  `maxResultSize` is 0, fail.
+ Return ok.

Each row of the table of step 6 comes from a trust requirement that names the profile
through which the credential is read, which keeps #mreq("VCQ-AUT-1").

== DecodeTrustList <sec-zkvm-decode>

`DecodeTrustList(request, entry, bytes)` returns an error for every input, because
`Supports` fails for a request with a trust-list reference.

== EstablishKey <sec-zkvm-key>

Inputs: `request`; `entry`. Output: ok, or a failure.

+ If `entry.verificationKey` has another length than 32 bytes, or `entry.parameters` fails
  #rref("ZKVM-11") or #rref("ZKVM-34"), fail.
+ If none of the product's approved guest programs has the artifact digest
  `parameters.artifactDigest`, or the in-proof hash that its approval records differs from
  the effective in-proof hash of `entry`, fail.
+ Obtain the bytes of that guest program file. If they are unavailable, or their in-proof
  digest differs from `artifactDigest`, fail. This comparison precedes any parsing of the
  file.
+ Compute `ImageId` of the file. If the computation fails, or the encoding of the image ID
  (#rref("ZKVM-10")) differs from `entry.verificationKey`, fail.
+ Return ok.

#rid("ZKVM-26")
A prover and a verifier component #strong[MUST] treat a guest program file as approved only
on a decision of their operator that the file conforms to #rref("ZKVM-24") with one
in-proof hash, and #strong[MUST] take the file, its artifact digest, its image ID and that
in-proof hash from one publication.

#rid("ZKVM-27")
A prover #strong[MUST] run `Execute` and `ProveRun` on approved guest programs alone.

An operator bases the decision on the source of the program and on a build that it trusts.
Builds of one source in two environments have produced different image IDs, so the parties
of an exchange use one published file. #rref("ZKVM-27") protects the holder, because a
program of a verifier's choosing could write the credentials to the journal.

== Order <sec-zkvm-order>

Inputs: `request`; `entry`; `credentials` (the admitted credentials, each with its
credential graph and its issuer record). Output: the sequence $C$; or a failure, for which
#msec("sec-alg-dataset") raises `CREDENTIAL_NOT_ADMITTED_ERROR`.

#rid("ZKVM-19")
`Order` #strong[MUST] fail in each of the following cases: there is no credential\; an
issuer record has another profile or another identifier than those of the suite\; two
credentials have the same identity value or the same document hash\; in hidden mode, an
issuer signature fails the rule of the suite\; under open issuers, two issuer records with
one verification method `id` differ in `issuer` or in the key\; the authorization table of
Table 5 fails #rref("ZKVM-8"). Otherwise it #strong[MUST] return the credentials in
ascending order of their document hashes, compared as byte strings.

Two credentials with equal canonical N-Quads have equal identity values: with the two RDFC
suites by the definition of $d$, and with `eddsa-sha256-merkle-2026` because equal content
has equal leaves #cite("ZK-MERKLE-CRYPTOSUITE"). $C$ therefore meets #mreq("VCQ-DAT-5"),
whatever the tree salts. The request limits that #msec("sec-alg-dataset") tests are the
capacities of Table 9 and the evaluation limits.

== GraphName, the dataset text and the issuance link <sec-zkvm-dataset>

#rid("ZKVM-20")
`GraphName(request, entry, i)` #strong[MUST] be the blank node whose label is the letter
`g` followed by the decimal digits of $i$.

#rid("ZKVM-30")
The renaming of blank nodes in step 3 of #msec("sec-alg-dataset") #strong[MUST] give a blank
node of the credential graph $G_i$ the label that consists of the letter `k`, the decimal
digits of $i$, the character `_` and the label $ell$ of the node. With the two RDFC suites,
$ell$ is the node's label in the canonical N-Quads of $G_i$. With
`eddsa-sha256-merkle-2026`, $ell$ is its label in the leaves of the cryptosuite.

The #dfn[dataset text] of $C$ has one line per quad: for each credential in the order of
$C$, and for each quad in the order of the canonical N-Quads, or with
`eddsa-sha256-merkle-2026` in ascending order of the leaves, the line consists of the
subject, the predicate and the object in the canonical form of N-Triples
#cite("RDF12-N-TRIPLES") with the labels of #rref("ZKVM-30"), separated by single spaces
and followed by a space, a full stop and a line feed. A quad that two credentials share has
two lines.

A guest program evaluates the query over the graph whose triples are the lines of the
dataset text. This graph is the default graph of the input dataset
(#msec("sec-input")). A query that passes #rref("ZKVM-4") has no `GRAPH` pattern and no
dataset clause, so its answers over this graph are its answers over the input dataset, and
the method builds neither the named graphs nor the issuer graph (#mreq("VCQ-DAT-1")).

The issuance link (#mreq("VCQ-ISS-4")) follows the rule of #msec("sec-conversion") for
profiles that sign RDF: the guest input holds every quad of a credential, and G5, G6 and
G11 of #rref("ZKVM-24") use the same quads for the signed message and for the query.
#rref("ZKVM-21") states steps 4 to 6 of Convert Payload for these quads. Steps 1 to 3
concern the JSON document, which stays outside the guest program: the holder service runs
them when it obtains the credential graph, and the verifier relies on the issuer for them
(@sec-zkvm-trust).

#rid("ZKVM-21")
`Prove` #strong[MUST] fail for a credential in each of the following cases. Its credential
graph or its proof configuration has a quad in a named graph, a triple term or a literal
with a base direction. Its credential graph has a triple with the predicate `sec:proof`,
`sec:proofValue` or `vcq:verifiedIssuer`. The number of nodes of type
`cred:VerifiableCredential` in its credential graph, or the number of `cred:issuer` values
of that node, is other than one. That node has no `cred:credentialSubject` value. The
`cred:issuer` value differs from the issuer IRI of the row of the credential.

== Commit <sec-zkvm-commit>

Inputs: `request`\; `entry`\; `mode`\; $C$ (the output of `Order`, with the issuer records)\;
`salt` (32 bytes, of which at least one is other than zero). Output: $k$ (32 bytes)\; or a
failure.

#rid("ZKVM-28")
For credentials of the holder's choosing, a prover #strong[MUST] draw a new salt of 32 bytes
for each presentation, uniformly at random from a source fit for generating keys, and
#strong[MUST] draw again when all 32 bytes are zero. For an agreed dataset commitment it
#strong[MUST] use the salt of that commitment. `Commit` #strong[MUST] fail for a salt of 32
zero bytes.

#rid("ZKVM-22")
`Commit` #strong[MUST] return the in-proof digest of the concatenation of: the tag
`sparq:proved-evaluator:authenticated-rdf:eddsa-rdfc-2022:scoped-union:v5`, which is the
same for every suite; the policy digest (#rref("ZKVM-15")) for the authorization table of
Table 5, `mode`, and the suite and limits of `entry`; the salt; `u32le` of the length of
$C$; and, for each credential of $C$ in order, its document hash followed by its
configuration hash.

From the request `Commit` reads the issuer policy alone (#mreq("VCQ-STM-3")). Its value
depends on the signature mode, the suite, the evaluation limits, the authorization table
and the in-proof hash, so a request with an agreed dataset commitment repeats these values
(#mreq("VCQ-REQ-20")). The issuer signatures are outside the commitment.

For the same salt, canonical documents and canonical proof configurations, $k$ equals the
full-disclosure commitment of #cite("ZKSPARQL-DISCLOSURE") under the further conditions of
the section Commit of that document: the suite of the entry is the cryptosuite of the disclosure configuration\; the
mode is hidden\; the two entries have the same effective in-proof hash\; every evaluation limit
has its largest value, which makes the limits text the string `EVALUATION` of that
section\; and both methods derive the
same key table from the request, which holds when every trust requirement that lists a key
of the suite's key type names `vcq:DataIntegrityRdfc`.

== EncodeResult, DecodeResult and the expected journal <sec-zkvm-statement>

`EncodeResult` maps a canonical result to the result member of the journal
(#mreq("VCQ-MTH-10")), and `DecodeResult` maps back. A result member is the alternative 0
with a list of strings, a word and a list of #dfn[tuples], each a list of strings that can
be absent\; the alternative 1 with a boolean\; or the alternative 2 with one string.

`EncodeResult`. Inputs: `request`\; `entry`\; $r$ (the bytes of a canonical result of
#msec("sec-canonical-result")). Output: bytes\; or a failure. A step that cannot read $r$
as the canonical result of the query form fails.

+ If the query of `request` is an ASK query, return the word encoding of the alternative 1
  with the `boolean` of $r$.
+ If it is a CONSTRUCT query, return the word encoding of the alternative 2 with $r$ as a
  string.
+ Otherwise let `vars` be the strings of `head.vars` of $r$, and let the solutions be the
  members of `results.bindings` in order, each value read as the RDF term that it encodes.
+ If a solution binds a blank node, build the #dfn[result table], an RDF graph. It has, for
  each blank node $b$ of the result, a new blank node $v_b$ and the triple ($v_b$, `t:type`,
  `t:Value`). For the solution at position $i$, counted from 0, it has a new blank node
  $r_i$ with the triple ($r_i$, `t:type`, `t:Row`)\; in an ordered result
  (#rref("ZKVM-6")) the triple ($r_i$, `t:index`, the literal of datatype `xsd:integer`
  whose lexical form is the decimal digits of $i$)\; and, for each variable at position $j$
  of `vars`, counted from 0, that the solution binds, the triple ($r_i$, `t:column`
  followed by the decimal digits of $j$, the bound term, with $v_b$ in the place of a blank
  node $b$). Canonicalize the result table with RDFC-1.0 #cite("RDF-CANON"). If that
  exceeds `canonHashCalls` or `canonPermutationSteps` of `entry`, fail.
+ The #dfn[cell] of a bound IRI or literal is the term in the canonical form of N-Triples
  #cite("RDF12-N-TRIPLES"), as a string. The cell of a blank node $b$ is `_:` followed by
  the canonical label of $v_b$. The tuple of a solution has, for each variable of `vars` in
  order, the cell or the absent value.
+ If the result is unordered, sort the tuples in ascending order. Two tuples are compared
  position by position\; an absent value precedes a cell, and two cells are compared as the
  byte strings of their UTF-8 forms.
+ Return the word encoding of the alternative 0 with `vars`, the word 1 for an ordered and
  0 for an unordered result, and the tuples.

`DecodeResult`. Inputs: `request`\; `entry`\; `bytes`. Output: the bytes of a canonical
result\; or a failure.

+ If `bytes` is other than the word encoding of one result member whose alternative is that
  of the query form of `request`, fail.
+ For the alternative 1, return the canonical result of the boolean. For the alternative
  2, return the UTF-8 bytes of the string.
+ If the list of strings differs from the `vars` that #msec("sec-canonical-result") gives
  for the query, the word differs from the one that `EncodeResult` writes for the query, or
  a tuple has another length than `vars`, fail.
+ Read each cell as a term\; a cell that begins with `_:` is the blank node with that label.
  If a cell is no term in the canonical form of N-Triples, fail.
+ For an unordered result, sort the solutions into the canonical row order of
  #msec("sec-canonical-result"), and leave solutions that this order ties in the order of
  their tuples.
+ Label the blank nodes by first occurrence, and return the canonical result with these
  solutions in this order.

#rid("ZKVM-32")
A canonical result $r$ is in #dfn[normal form] for `request` and `entry` when
`DecodeResult(request, entry, EncodeResult(request, entry, r))` equals $r$ in every byte.
`Verify` #strong[MUST] fail for a statement whose result is outside normal form, and
`Evaluate` #strong[MUST] return a result in normal form.

For one request and entry, two normal forms with one encoding are equal, because each
equals `DecodeResult` of that encoding. `EncodeResult` is therefore injective on the results
that `Verify` accepts for one request and entry (#mreq("VCQ-MTH-10")). Assurance: assumed
(Issue 2).


The guest request of `request`, `entry`, a signature mode and an authorization table is
formed in three steps.

+ If the table fails #rref("ZKVM-8"), fail.
+ If $h$ consists of zero bytes, fail. Under listed keys let the nonce be $h$. Under open
  issuers let the nonce be the in-proof digest of the tag
  `sparq:proved-evaluator:authenticated-rdf:open:v5` followed by $h$\; if that digest
  consists of zero bytes, fail.
+ Return the record with the version 5, the query text of `request`, the `inputCommitment`
  of `request` where it has one, the evaluation limits and the suite of `entry`, the table,
  the mode and the nonce.

The #dfn[expected journal] is what a guest program writes for a statement. Inputs:
`request`\; `entry`\; the statement $x$ (#msec("sec-statement")). Output: a journal\; or a
failure.

#rid("ZKVM-23")
The expected journal #strong[MUST] be the output of the following steps.

+ Let the authorization table be that of Table 5, read from `x.policy` under listed keys
  and from `x.revealedRecords` under open issuers. Under open issuers, if two records with
  one verification method `id` differ in `issuer` or in the key, fail.
+ In revealed mode, for each record: if its `securingMechanism` differs from the profile of
  the suite, its `cryptosuite` differs from the cryptosuite name of the suite, or its
  `signedMessage` has another length than the suite's $m$, fail.
+ Form the guest request of `request`, `entry`, `x.signatureMode` and the table. If that
  fails, fail.
+ Let the signed messages be empty in hidden mode. In revealed mode let them be, for each
  record in index order, the IRI of its verification method and its `signedMessage`.
+ If `x.result` is outside normal form (#rref("ZKVM-32")), fail.
+ Return the journal (#rref("ZKVM-17")) with the version 5, the guest request digest
  (#rref("ZKVM-16")), `x.inputCommitment` as the dataset commitment, the dataset member
  that Table 10 gives for the guest request, the result member that
  `EncodeResult(request, entry, x.result)` encodes, and the signed messages.

#table(
  columns: (1.1fr, 4.4fr),
  table.header[Field of the statement][Bound by],
  [`request`], [The nonce, which is $h$ or its tagged hash, inside the guest request
    digest\; the query text is also a direct input of that digest. #cite("ZKSPARQL-ANSWERS")
    compares `requestDigest` with $h$, which covers every property of the request.],
  [`entry`], [The image ID against which `Verify` verifies the receipt\; the suite's string
    and the limits text inside the policy digest. The backend decides which receipts
    `VerifyReceipt` accepts. The image ID fixes the in-proof hash, with which `Verify`
    recomputes the digests of the journal (@sec-zkvm-hash). The entry comes from the stored request
    (#mreq("VCQ-STM-5")).],
  [`policy`], [Under listed keys, the rows inside the policy digest, which are the entries
    of `x.policy` that Table 5 selects\; $h$ binds the other entries. Under open issuers
    `x.policy` is the constant _open_, and the rows come from the records.],
  [`inputCommitment`], [The dataset commitment member of the journal.],
  [`result`], [The result member of the journal, for a result in normal form.],
  [`signatureMode`], [The policy digest, and whether the journal lists signed messages.],
  [`revealedRecords`], [For each index the verification method IRI and the signed message
    in the journal\; the profile and the cryptosuite through step 2\; under open issuers the
    issuer and the key through the rows. `signatureValue` and `controller` are outside the
    statement.],
  [`resultKind`], [Constant: exact answer.],
)

Table 12: how the expected journal binds each field of the statement (#mreq("VCQ-STM-4"),
#mreq("VCQ-STM-6")). @sec-zkvm-soundness names the checks of #cite("ZKSPARQL-ANSWERS") that
the argument adds.

== Evaluate and Prove <sec-zkvm-prove>

`Evaluate` gives the holder service the result and the dataset commitment. In Create
Answer Presentation (#msec("sec-alg-create")) it replaces the choice of $R$ in step 8 and
runs after the salt of step 9 is drawn, so a mismatch with an agreed commitment is reported
before the errors of step 8.

`Evaluate`. Inputs: `request`\; `entry`\; `mode`\; the witness, which is the credentials of
$C$ with their credential graphs, proof configurations, issuer records, issuer signatures
and, with `eddsa-sha256-merkle-2026`, tree salts, and the salt. Output: the bytes of a
canonical result and $k$\; or an error.

+ If `Supports` or `EstablishKey` fails for `request` and `entry`, raise
  `PROOF_CREATION_ERROR`.
+ Let $k$ be `Commit` for `mode`, $C$ and the salt. If `request` has `inputCommitment` and
  $k$ differs from it, raise `INPUT_COMMITMENT_MISMATCH_ERROR`.
+ For each credential of $C$ in order, form its credential record (Tables 10 and 11). If
  the credential fails #rref("ZKVM-9") or #rref("ZKVM-21"), or exceeds a capacity of
  Table 9, raise `PROOF_CREATION_ERROR`.
+ Form the guest input from the guest request of `request`, `entry`, `mode` and the
  authorization table of Table 5, with the rows in ascending order of their verification
  method IRIs\; the credential records in the order of $C$\; and the salt. If that fails,
  or the input fails #rref("ZKVM-18"), raise `PROOF_CREATION_ERROR`.
+ Run `Execute` on the approved guest program of `entry` with the guest input. If the run
  exceeds the prover's bound on its length, raise `PROOF_CREATION_ERROR`. If the program
  ends abnormally, raise `RESULT_NOT_PROVABLE_ERROR`: after steps 1 to 4 and Build Input
  Dataset, #rref("ZKVM-24") leaves the cases of #rref("ZKVM-7") alone.
+ Let $r$ be `DecodeResult` of the result member of the journal. If that fails, $r$ is
  outside normal form, or the dataset commitment of the journal differs from $k$, raise
  `PROOF_CREATION_ERROR`.
+ Return $r$ and $k$.

`Prove`. Inputs: `request`\; `entry`\; the statement $x$\; the witness of `Evaluate`.
Output: a method proof\; or a failure, for which #msec("sec-alg-create") raises
`PROOF_CREATION_ERROR`.

+ Form the guest input by steps 1, 3 and 4 of `Evaluate`, with `x.signatureMode` as the
  mode. If a step raises an error, fail.
+ Run `ProveRun` on the approved guest program of `entry` with the guest input, with
  development mode disabled. If it fails, or exceeds the prover's bound on a run, fail.
+ If the journal of the receipt differs from the expected journal of `request`, `entry`
  and $x$, or `VerifyReceipt` fails for the receipt, fail.
+ Serialize the receipt as #rref("ZKVM-13") specifies. If the method proof exceeds its size
  limit, fail.
+ Return the method proof.

== The conditions on a guest program <sec-zkvm-relation>

#rid("ZKVM-24")
A guest program #strong[MUST] end normally and publish a journal $J$ only when the
conditions G1 to G10 and G12 hold and, for a query that passes #rref("ZKVM-4"), G11 holds.
For such a query it #strong[MUST] end abnormally, publishing nothing, in every other case,
and when the conditions hold it #strong[MUST] publish $J$ unless a case of #rref("ZKVM-7")
applies.

/ G1, input: The input meets #rref("ZKVM-18"), its version is 5, its suite is a row of
  Table 4, and that suite has the signature mode of the input.
/ G2, request: The nonce and the salt each contain a non-zero byte. The evaluation limits
  meet #rref("ZKVM-12"). The authorization table has from 1 to 16 rows and meets the other
  conditions of #rref("ZKVM-8").
/ G3, sizes: There are from 1 to 4 credentials. Each has proof bytes of the length that
  Table 11 gives, and the credentials are within capacities 4 to 14 of Table 9, where the
  quads of a string are counted as its lines that are not empty.
/ G4, proof configuration: Each proof configuration meets #rref("ZKVM-9"), and the
  authorization table has a row with its verification method.
/ G5, signed message: For each credential, $m$, $d$ and $e$ are computed from its quads,
  its proof configuration and, where the suite has one, its tree salt, as
  @sec-zkvm-suite-registry defines.
/ G6, signature: In hidden mode the first 64 proof bytes of each credential are a valid
  issuer signature of $m$ under the key of the row of the credential, by the rule of the
  suite, and $J$ lists no signed message. In revealed mode $J$ lists the verification
  method and $m$ of each credential in the order of $C$.
/ G7, document: No credential is in a case of #rref("ZKVM-21").
/ G8, order: No two credentials have one identity value or one document hash, and $C$ is
  the credentials in ascending order of their document hashes.
/ G9, commitment: The dataset commitment of $J$ is the value of #rref("ZKVM-22") for $C$,
  the salt and the values of the guest request. Where the guest request has an agreed
  dataset commitment, the two are equal.
/ G10, dataset: The dataset text of $C$ is within `datasetBytes` and `datasetQuads`.
/ G11, answer: A result $R$ is an answer for the query over the graph of the dataset text
  (#rref("ZKVM-6")) and is within the evaluation limits.
/ G12, journal: $J$ has the version 5, the digest of the guest request of the input
  (#rref("ZKVM-16")), the dataset member for that request, and a result member. For a query
  that passes #rref("ZKVM-4"), the result member is `EncodeResult` of a canonical result of
  $R$ that is in normal form.

`Evaluate`, `Prove` and `Verify` test #rref("ZKVM-4") before they use a guest program, so
no accepted method proof depends on the result that a guest program computes for another
query.

== Verify <sec-zkvm-verify>

Inputs: `request`; `entry`; the statement $x$ that #msec("sec-alg-verify") builds; the
method proof, a byte sequence. Output: ok; or a failure, for which that algorithm raises
`METHOD_PROOF_ERROR`.

+ If the method proof has more than 16777216 bytes, fail.
+ Parse the method proof. If it fails #rref("ZKVM-13"), fail.
+ If the query of `request` fails #rref("ZKVM-4"), fail.
+ Let $J$ be the expected journal of `request`, `entry` and $x$. If its computation fails,
  fail.
+ Run `VerifyReceipt` of the backend for the image ID that `entry.verificationKey`
  encodes. If it fails, fail.
+ If the journal that step 5 returns differs from $J$ in any byte, fail.
+ Return ok.

#rid("ZKVM-25")
A verifier component #strong[MUST] run step 5 with the verification key of the stored
entry, for which `EstablishKey` returned ok before the request was sent.

= Security Considerations <sec-zkvm-security>

This section is non-normative, except for @sec-zkvm-trust, which is the declaration of row
6 of Table 1. Each claim carries an assurance word of #mreq("VCQ-MTH-6").

== What the verifier has to trust <sec-zkvm-trust>

- The operator's approval of the guest program (#rref("ZKVM-26")): that the file with the
  image ID of the entry meets #rref("ZKVM-24"). No proof covers the program's code.
- The backend: properties B1, B3 and B4 for the pinned zkVM version, its compiler, and its
  receipt verifier with the parameters and control identifiers that it holds, and for the
  Groth16 backend the setup of Table 6.
- SHA-256, and the signature scheme of the suite.
- Each issuer, for the conversion of its JSON document to the quads that it signed
  (@sec-zkvm-dataset), and for the content.
- Its own verifier service, for the checks of #cite("ZKSPARQL-ANSWERS") that
  @sec-zkvm-soundness names.

== Soundness and completeness <sec-zkvm-soundness>

Soundness (#mreq("VCQ-STM-1")). Suppose Verify Answer Presentation
(#msec("sec-alg-verify")) returns `verified` true with an entry of this method, the guest
program of the entry meets #rref("ZKVM-24"), and B1 and B3 hold. Then, except where the
producer found a SHA-256 collision or forged an issuer signature, a witness exists for
which S1 to S4 of #msec("sec-statement") hold.

+ By B1 a guest input exists for which the program published the journal of the receipt.
  Step 6 of `Verify` equates that journal with the expected journal, and by
  @sec-zkvm-binding the guest request of the input is the one of `request`, `entry` and
  the statement $x$.
+ By G1 to G10 the credentials $C$ of the input are ordered, free of repeats and within the
  capacities, each names a row of the authorization table, and `x.inputCommitment` is
  `Commit` of $C$ (S2). In hidden mode G6 gives each credential a valid issuer signature
  over all of its quads. In revealed mode G6 gives the signed message of each record, and
  Check Revealed Signature Records (#msec("sec-alg-records")) verified the signature of the
  record under the key of its row. The rows are entries of the resolved policy or, under
  open issuers, the values that the issuer decision of #msec("sec-alg-accept") accepted
  (S1).
+ By G11 and G12 `x.result` is the canonical result of an answer for the query over the
  input dataset of $C$ (@sec-zkvm-dataset), within the evaluation limits, and Check Result
  (#msec("sec-alg-result")) tested its form and its size (S3, S4). The request has no
  credential check (`Supports` step 1).

Assurance: assumed, for each step (Issue 2). No bound on the probability of the
exception is derived.

Completeness (#mreq("VCQ-STM-2")). For a request that passes `Supports`, a guest program
that both parties approved, and a witness whose credentials pass #rref("ZKVM-9"),
#rref("ZKVM-21"), `Order` and the limits, `Evaluate` returns a result and `Prove` a method
proof that `Verify` accepts, outside the cases of #rref("ZKVM-7") and within the prover's
bound on a run. In hidden mode `Order` excludes a credential whose signature its
cryptosuite accepts and #rref("ZKVM-29") refuses, a declared limit of the method.
Assurance: assumed\; no test covers `EncodeResult`, the normal form, or a receipt for the
guest program of this revision.

#issue(2)[
  The soundness argument and the injectivity of the encodings (@sec-zkvm-binding) have had
  no review outside the project, no machine-checked proof exists, no error bound is
  derived, and the guest program of the implementation differs from #rref("ZKVM-24")
  (@sec-zkvm-status). A reviewed proof of soundness for the service, with a bound that
  adds the knowledge error of B1 to the advantages against SHA-256 and the signature
  scheme, a reviewed proof of the encoding claims, and an audit of a conforming guest
  program against #rref("ZKVM-24") close this issue.
]

Issuer attribution. The query runs over the default graph of the input dataset, the union
of the credential graphs (@sec-zkvm-dataset). A solution therefore attests that each
matched triple comes from a credential of an accepted issuer: under listed keys, an issuer
of the authorization table; under open issuers, an issuer whose record the statement reveals.
Which accepted issuer signed a given triple stays open. G7 binds one triple per credential:
the `cred:issuer` value of its credential node is the issuer of its row. Any other triple
with the predicate `cred:issuer` is content that its issuer chose, so when two or more
issuers are accepted, a credential of one issuer can carry a triple that names another. A
verifier that needs a claim from one particular issuer requests listed keys
(`IssuerKeys`) that name that issuer alone, or uses a method that builds the issuer graph
(#msec("sec-input")).

#issue(6)[
  The method builds neither the named graphs nor the issuer graph, so a query cannot tie a
  triple to the issuer that signed it when several issuers are accepted. A later
  version of the method that builds a named graph per credential and the issuer graph
  `vcq:verifiedIssuers` in the guest program, as #cite("ZKSPARQL-ANSWERS") defines them,
  and whose #rref("ZKVM-4") admits `GRAPH` patterns over them, closes this issue.
]

== Binding, freshness and possession <sec-zkvm-binding>

Binding (#mreq("VCQ-STM-4")) combines injective encodings, from which the input can be
recovered, the collision resistance of SHA-256, and B3, which ties
an accepted receipt to one guest program and one journal. The word encoding is
injective for a record type, because every member of variable length carries its length.
The preimages of #rref("ZKVM-15"), #rref("ZKVM-16") and #rref("ZKVM-22") are injective in
their inputs: each begins with a tag of its own, and each variable part is framed or has a
length that an earlier part fixes, where the suite string fixes the length of a key. The
policy digest sorts the rows, so it stands for the authorization table as a set. The nonce
of open issuers is the digest of a tagged preimage, whose form differs from the preimage of
a request digest, so a journal for one form of issuer policy passes under the other only
with a collision. `EncodeResult` is injective on normal forms (@sec-zkvm-statement). Two statements
that `Verify` accepts with one receipt therefore agree in every field of Table 12, or
exhibit a collision. Assurance: assumed (Issue 2).

Freshness comes from the challenge of the request, whose single use is a duty of the
verifier service (#msec("sec-sec-replay")). The method binds the request through $h$ in the
nonce, and with it the method IRI and the entry, so a receipt for one configuration fails
under another.

== Resource exhaustion <sec-zkvm-limits>

Before it parses a method proof, a verifier component tests its length (`Verify` step 1).
Before it verifies a receipt it computes the expected journal, whose cost the request, the
capacities and the two limits of `EncodeResult` bound. A receipt verification has a cost
that the backend fixes, plus the hashing of the journal, which the size limit of the method
proof bounds. A prover bounds a run by the capacities, by the evaluation limits and by a
bound of its own, and tests the size of the guest input before it starts the zkVM.

== Key and parameter handling <sec-zkvm-keys>

A verifier that took an image ID of a holder's choosing would accept the journal of a program
of that holder's choosing, such as one that writes the expected journal for credentials
that no issuer signed. A product disables development mode in its build where the zkVM
permits.

== Cryptographic agility and lifetime <sec-zkvm-agility>

@sec-zkvm-suite-registry states which changes keep the method IRI\; a new guest program for
the same conditions takes a new entry alone. A receipt carries no time, so a verifier that relies on a method proof later records
when it verified it. When a soundness assumption of Table 13 fails, a receipt that is first
verified afterwards is no evidence. When a hiding assumption fails, recorded presentations
reveal more, and what they proved stands.

== Security against classical and quantum adversaries <sec-zkvm-pq>

The classical and the quantum adversary are those of #msec("sec-adversaries"). A
configuration has a property of Table 13 when every row that it reads has it\; soundness of
an answer needs B1 of the backend, issuer authenticity of the suite, and binding.
#emph[Assumed] is the assurance word of #mreq("VCQ-MTH-6"): the cell rests on the named
assumption, and no analysis covers the parameters in use (Issue 3). #emph[Open] marks a
property that lacks a published argument, and #emph[fails] one that the adversary breaks.

#[
#set text(size: 8.5pt)
#table(
  columns: (2.2fr, 2.4fr, 2.4fr),
  table.header[Property, and what it rests on][Classical adversary][Quantum adversary],
  table.cell(colspan: 3)[#strong[Backend: succinct receipt]],
  [Knowledge soundness (B1): the zkVM's hash functions, the random oracle model and the
    conjectures that its publisher names #cite("RISC0-SECURITY")], [Assumed. #cite("STARK")
    describes the family\; no published statement gives B1 for the pinned parameters.],
    [Assumed, on weaker ground: no attack is known, the results in the quantum random
    oracle model #cite("QROM-ARGS") await application to this construction, and quantum
    collision search #cite("BHT") lowers the margin.],
  [Hiding of the guest input (B2): the zkVM's zero-knowledge construction], [Open
    (Issue 3).], [Open. A recorded receipt stays exposed to an attack that is found later.],
  table.cell(colspan: 3)[#strong[Backend: Groth16 receipt]],
  [Knowledge soundness (B1): the pairing group, the integrity of the setup, the circuit
    that verifies a succinct receipt, and B1 of that receipt], [Assumed. #cite("GROTH16")
    proves soundness of the proof system in the generic bilinear group model\; the setup
    and the circuit lie outside that proof.], [Fails: #cite("SHOR") computes discrete
    logarithms in the group.],
  [Hiding of the guest input (B2): the prover's randomness and a well-formed reference
    string], [Assumed for the proof, which is perfectly zero knowledge #cite("GROTH16"). The
    claim, the verifier parameters and the metadata of the receipt are unanalysed.], [As
    for the classical adversary, also for a recorded proof: perfect zero knowledge uses no
    computational assumption.],
  table.cell(colspan: 3)[#strong[Credential suite]],
  [Issuer authenticity (S1): unforgeability of Ed25519 #cite("ED25519-SEC") or of ECDSA over
    P-256 #cite("VC-DI-ECDSA"), with G6 in hidden mode and the verifier service's check of
    each record in revealed mode], [Assumed.], [Fails for every registered suite
    #cite("SHOR"). The ML-DSA member of #cite("ZK-MERKLE-CRYPTOSUITE") targets this
    adversary and is unregistered here (Table 3).],
  [Hiding of credential content in revealed mode: what the signed message is],
    [`eddsa-rdfc-2022`: fails for content that can be guessed, because the signed message
    holds the unsalted digest $d$. Merkle suite: assumed, for a tree salt that is
    unpredictable and new for each credential, with SHA-256 as a random function.], [As for
    the classical adversary, also for a recorded message, with a lower margin for the tree
    salt under quantum search #cite("GROVER").],
  table.cell(colspan: 3)[#strong[Every configuration, with the in-proof hash SHA-256
    (#rref("ZKVM-34"))]],
  [Binding of the statement to a receipt: B3 and the encodings of @sec-zkvm-binding.
    Binding of the dataset commitment to the canonical documents and proof configurations.
    Both: collision resistance of SHA-256], [Assumed (Issue 2). A generic collision search
    on the 256-bit output takes about $2^128$ evaluations.], [Assumed, with a lower margin:
    a generic collision search takes about $2^85$ oracle queries #cite("BHT")\; no bound is
    derived.],
  [Hiding of the dataset commitment: the salt, with SHA-256 as a random function],
    [Assumed for a salt that is secret and drawn independently with high entropy, as
    #rref("ZKVM-28") draws a salt of the holder's choosing. An agreed salt has this property
    only where the agreement draws it so and keeps it from every other party\; a party that
    has the salt tests candidate credentials. A repeated commitment links the presentations
    that carry it (@sec-zkvm-link).], [As for the classical adversary, also for a recorded
    commitment. For a uniform 256-bit salt against which an adversary can test each guess, a
    generic search takes about $2^128$ oracle queries #cite("GROVER").],
  [Unlinkability in hidden mode with new salts (@sec-zkvm-link): B2 and the hiding of the
    commitment], [Open with a succinct receipt, assumed with a Groth16 receipt.], [As for
    the classical adversary.],
  [Replay resistance, one acceptance per challenge: the challenge store of the verifier
    service (#msec("sec-sec-replay"))], [Holds by that store.], [Holds.],
)
]

Table 13: the security of a configuration against the two adversaries. With every
registered suite, issuer authenticity fails against a quantum adversary, so no registered
configuration as a whole resists one.

#issue(3)[
  The publisher of the zkVM states zero knowledge as a design goal of its succinct
  receipts and has published no complete argument for it #cite("RISC0-SECURITY"), so B2 of
  the succinct backend is open, and a receipt can reveal something about the credentials.
  The cells of Table 13 marked assumed rest on the literature for a family of primitives\;
  an analysis of the pinned zkVM version with its parameters and recursion closes them.
]

= Privacy Considerations <sec-zkvm-privacy>

This section is non-normative.

== What the verifier learns <sec-zkvm-learns>

The statement carries the result, the dataset commitment and, in revealed mode, the
verification method and the signed message of each credential. Beyond it the verifier
learns the following.

- In revealed mode: the issuer signature of each record, the number of records, which
  records share a key and, under open issuers, each issuer, key and controller.
- The length of the method proof and, with a succinct receipt, its control identifier. The
  zkVM's publisher describes the recursion as removing the dependence of a receipt on the
  length of the run #cite("RISC0-SECURITY")\; this document adds no evidence (Issue 3).
- Whether and when an answer arrives. The time can grow with the work of the guest program,
  and a holder service can mask its errors (#mreq("VCQ-ALG-14")).

== What stays hidden, and on what assumption <sec-zkvm-hiding>

In hidden mode the guest input stays with the holder: the quads of the credentials, the
issuer signatures, the number of credentials, the row of each credential and the salt. This
holds under B2 (Table 13, Issue 3), relative to the journal and to the observables above,
with three exceptions: the row, when the authorization table has one\; the salt of an agreed
dataset commitment that the verifier knows\; and, with that salt, whether a guessed set of
credentials is the committed one. The result reveals what the query selects, so a verifier
who writes the query decides how much it learns (#msec("sec-priv-exposed")).

== Linkability <sec-zkvm-link>

A credential recurs when presentations carry a value that depends on it: in revealed mode
the signed message and the signature, and under an agreed dataset commitment the
commitment. Verifiers who compare such values, or results that identify a person, correlate
the holder (#msec("sec-priv-correlation")), and Issue 2 of #cite("ZKSPARQL-ANSWERS") asks
whether releasing them meets the unlinkability requirement that it quotes. In hidden mode
with new salts (#rref("ZKVM-28")), two presentations of one credential share what their
results and the observables of @sec-zkvm-learns carry and no further value, under B2 and
except with the probability of equal salts.

== The holder's choices <sec-zkvm-choices>

The holder service shows the holder the result of `Evaluate` and what the chosen mode
reveals before it calls `Prove` (#msec("sec-priv-consent")).

== The prover and third parties <sec-zkvm-third>

The machine that runs `Execute` and `ProveRun` reads the whole guest input in either mode,
so a holder that proves on a machine of another party trusts that party with everything
that the method hides. Third parties named in a credential are exposed through the result
and, in revealed mode with `eddsa-rdfc-2022`, to the confirmation of a guessed document
through $d$ (#msec("sec-priv-third")).

= Appendix A: Test vectors <sec-zkvm-vectors>

This section is non-normative.

#issue(4)[
  #mreq("VCQ-MTH-7") requires test vectors that cover each operation. None is published on
  the documents of #cite("ZKSPARQL-ANSWERS"): no entry point takes those documents
  (@sec-zkvm-status), and the repository holds no receipt for the guest program of this
  revision. The planned positive vectors are P1, listed keys in hidden mode with
  `eddsa-rdfc-2022`\; P2, the same in revealed mode\; P3, open issuers\; P4,
  `ecdsa-rdfc-2019`\; P5 and P6, `eddsa-sha256-merkle-2026` in each mode\; each with the
  inputs and outputs of every operation and a receipt per registered backend. One negative
  vector is planned per failing step of each operation, per case of #rref("ZKVM-7") and per
  limit of Tables 8 and 9. The vectors for the approval of a guest program include
  `ORDER BY` over `xsd:date` values with equal starting instants, in both directions and
  both input orders, among them `"2025-01-01Z"` with `"2025-01-01+00:00"` and `"2025-01-01"`
  with `"2025-01-01Z"`, and a pair of case 6 inside `FILTER`, `IN` and `NOT IN`, for which
  the guest program publishes no journal and `Evaluate` raises `RESULT_NOT_PROVABLE_ERROR`.
]

Tests of revision `93c687c` exercise parts of this document in two ways, with paths
relative to `zk/sparql-evaluator/`. #emph[Native] tests run the code of the guest program,
of the hosts and of the adapter outside the zkVM, the adapter with the zkVM in development
mode (`model/tests/`, `host/tests/authenticated_rdf.rs`, `host/src/open_issuers.rs`,
`../../proof-methods/answers/tests/answers.rs`). #emph[Executor] tests run the compiled
guest program in the zkVM without proof, on request only
(`host/tests/actual_authenticated_rdf.rs`). No test produces or verifies a receipt in the
default test run. The method register of the repository records one receipt, for a SELECT
query at an earlier revision and under another image ID.

= Appendix B: Implementation status <sec-zkvm-status>

This section is non-normative. It describes revision `93c687c`. The normative text states
the intended method.

#table(
  columns: (1.3fr, 3.2fr),
  table.header[Entry point][Capabilities],
  [Low-level host (`zk/sparql-evaluator/host`)], [All three suites, P-256 in hidden mode\;
    listed keys in both modes\; open issuers with a key table and signatures beside the
    receipt\; succinct receipts, development mode disabled. Has its own request structure
    and nonce, and compares members of the decoded journal, not the whole journal
    (#rref("ZKVM-23")).],
  [Protocol host (`host/src/vcq_authenticated.rs`)], [`eddsa-rdfc-2022`\; listed keys,
    hidden mode\; unordered SELECT, ASK and CONSTRUCT. Its nonce is a hash over the digest
    of its stored request and a descriptor digest.],
  [Answers adapter (`proof-methods/answers`)], [`eddsa-rdfc-2022` and `ecdsa-rdfc-2019`,
    with the Merkle suite selectable\; listed keys, hidden mode\; SELECT and ASK. Takes an
    image ID and a runner, a request digest of its own design and empty `parameters`.],
)

Table 14: the entry points. None takes the documents of #cite("ZKSPARQL-ANSWERS") or
implements the operations of @sec-zkvm-algorithms under their names. Other proof methods of
this set run the code of the guest program natively and in an enclave.

The code implements the in-proof hash SHA-256, the one value of this method IRI. It does
not yet meet every requirement of this draft. Among the differences that Issue 2 tracks, the
query engine of the guest program keeps the input order of `"2025-01-01Z"` and
`"2025-01-01+00:00"` under `ORDER BY`, places an `xsd:date` before an `xsd:string`, gives
false for a case 6 pair inside `FILTER` where #rref("ZKVM-7") requires an abnormal end,
and gives false for `!=` between an `xsd:date` and an `xsd:string` literal, which the
extension of #msec("sec-answers") makes true. The sparq project records each
place where the code differs from this draft as an implementation task, named by the
requirement identifiers of this document.

= Appendix C: Requirement index <sec-zkvm-req-index>

Table 15 assigns each requirement to the classes of products that it binds: E (entry), MP
(method proof), P (prover), V (verifier component) and G (guest program).

#table(
  columns: (1fr, 3.4fr),
  table.header[Classes][Requirements `ZKVM-<n>`, by $n$],
  [E], [10, 11, 12],
  [MP, P, V], [13],
  [P], [1, 20, 27, 28],
  [V], [25],
  [G], [24],
  [P, V], [2, 3, 4, 5, 23, 26, 31, 32, 34],
  [P, G], [6, 7, 9, 18, 19, 21, 22, 29, 30],
  [P, V, G], [8, 14, 15, 16, 17, 33],
)

Table 15: the requirements by class.

= Appendix D: Revision history <sec-zkvm-revisions>

This section is non-normative.

- 14 December 2026: first version, written as a proof method specification of
  #cite("ZKSPARQL-ANSWERS"). The method was a row of an informative implementation
  companion before.
- 14 December 2026, later: comparisons of two `xsd:date` values without a timezone, for
  which a guest program publishes where the first version required an abnormal end. No
  guest program was approved against the first version, so the method IRI and guest input
  version 5 stay, with this version as the baseline of #rref("ZKVM-24")\; an image is
  checked against this version before its approval.

= References <sec-zkvm-refs>

== Normative references <sec-zkvm-refs-normative>

#references((
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
  ("RDF-CANON", [Longley, D.; Kellogg, G.; Yamamoto, D. (eds). #emph[RDF Dataset
    Canonicalization]. W3C Recommendation, 21 May 2024.
    https://www.w3.org/TR/2024/REC-rdf-canon-20240521/.]),
  ("RDF12-N-QUADS", [W3C RDF & SPARQL Working Group. #emph[RDF 1.2 N-Quads]. W3C work in
    progress. https://www.w3.org/TR/rdf12-n-quads/.]),
  ("RDF12-N-TRIPLES", [W3C RDF & SPARQL Working Group. #emph[RDF 1.2 N-Triples]. W3C work
    in progress. https://www.w3.org/TR/rdf12-n-triples/.]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997. https://www.rfc-editor.org/rfc/rfc2119.]),
  ("RFC8032", [Josefsson, S.; Liusvaara, I. #emph[Edwards-Curve Digital Signature Algorithm
    (EdDSA)]. RFC 8032, IETF, January 2017. https://www.rfc-editor.org/rfc/rfc8032.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174.]),
  ("RFC8259", [Bray, T. (ed). #emph[The JavaScript Object Notation (JSON) Data Interchange
    Format]. RFC 8259, IETF, December 2017. https://www.rfc-editor.org/rfc/rfc8259.]),
  ("RISC0-ZKVM", [RISC Zero. #emph[RISC Zero zkVM], version 3.0.6. Source code, as the sparq
    repository vendors it under `vendor/zk-sdk`. https://github.com/risc0/risc0.]),
  ("SPARQL12-QUERY", [Hartig, O.; Seaborne, A.; Taelman, R.; Williams, G.; Pellissier Tanon, T.
    (eds). #emph[SPARQL 1.2 Query Language]. W3C Working Draft, 8 October 2026.
    https://www.w3.org/TR/2026/WD-sparql12-query-20261008/.]),
  ("VC-DI-ECDSA", [Sporny, M.; Longley, D.; Bernstein, G. (eds). #emph[Data Integrity ECDSA
    Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-ecdsa-20250515/.]),
  ("VC-DI-EDDSA", [Sporny, M.; Bernstein, G.; Thibodeau Jr, T. (eds). #emph[Data Integrity
    EdDSA Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-eddsa-20250515/.]),
  ("XPATH-FUNCTIONS-31", [Kay, M. (ed). #emph[XPath and XQuery Functions and Operators 3.1].
    W3C Recommendation, 21 March 2017.
    https://www.w3.org/TR/2017/REC-xpath-functions-31-20170321/.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 2026. Published on this site as
    `zk-merkle-cryptosuite`.]),
  ("ZKSPARQL-ANSWERS", [The sparq project. #emph[SPARQL Query Answers over Verifiable
    Credentials]. Unofficial Proposal Draft, 2026. Published on this site as
    `zksparql-answers`.]),
))

== Informative references <sec-zkvm-refs-informative>

#references((
  ("BHT", [Brassard, G.; Høyer, P.; Tapp, A. Quantum cryptanalysis of hash and claw-free
    functions. #emph[ACM SIGACT News] 28(2), 1997. https://doi.org/10.1145/261342.261346.]),
  ("ED25519-SEC", [Brendel, J.; Cremers, C.; Jackson, D.; Zhao, M. The Provable Security of
    Ed25519: Theory and Practice. #emph[IEEE Symposium on Security and Privacy], 2021.
    https://doi.org/10.1109/SP40001.2021.00042.]),
  ("GROTH16", [Groth, J. On the Size of Pairing-Based Non-interactive Arguments.
    #emph[EUROCRYPT 2016]. https://doi.org/10.1007/978-3-662-49896-5_11.]),
  ("GROVER", [Grover, L. K. A fast quantum mechanical algorithm for database search.
    #emph[STOC 1996]. https://doi.org/10.1145/237814.237866.]),
  ("POSEIDON2", [Grassi, L.; Khovratovich, D.; Schofnegger, M. #emph[Poseidon2: a faster
    version of the Poseidon hash function]. AFRICACRYPT 2023.
    https://eprint.iacr.org/2023/323.]),
  ("QROM-ARGS", [Chiesa, A.; Manohar, P.; Spooner, N. Succinct Arguments in the Quantum
    Random Oracle Model. #emph[TCC 2019]. https://doi.org/10.1007/978-3-030-36033-7_1.]),
  ("RISC0-SECURITY", [RISC Zero. #emph[Security model]. Documentation of version 3.0 of
    the RISC Zero zkVM. https://dev.risczero.com/api/3.0/security-model.]),
  ("SHOR", [Shor, P. W. Polynomial-Time Algorithms for Prime Factorization and Discrete
    Logarithms on a Quantum Computer. #emph[SIAM Journal on Computing] 26(5), 1997.
    https://doi.org/10.1137/S0097539795293172.]),
  ("STARK", [Ben-Sasson, E.; Bentov, I.; Horesh, Y.; Riabzev, M. Scalable, transparent, and
    post-quantum secure computational integrity. Cryptology ePrint Archive, Paper 2018/046.
    https://eprint.iacr.org/2018/046.]),
  ("ZKSPARQL-DISCLOSURE", [The sparq project. #emph[Disclosure Proof Methods for SPARQL
    Query Answers]. Proof method specification of this set. Published on this site as
    `zksparql-disclosure-methods`.]),
  ("ZKSPARQL-TEE", [The sparq project. #emph[Trusted Execution Proof Method for SPARQL
    Query Answers]. Proof method specification of this set. Published on this site as
    `zksparql-tee-method`.]),
))
