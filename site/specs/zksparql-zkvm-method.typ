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

// A citation that only the HTML form prints, next to a `msec` that prints it in PDF.
#let hcite(key) = context {
  if target() == "html" { cite(key) }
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
  #cite("ZKSPARQL-ANSWERS"). The method proof shows that a fixed program completed
  execution inside a zero-knowledge virtual machine (zkVM). The program reads the holder's credentials,
  recomputes the message that each issuer signed, builds the dataset and evaluates the
  verifier's SELECT, ASK or CONSTRUCT query. The verifier receives the result, a commitment
  to the credentials used and the proof. In revealed mode it also receives, per credential,
  the signed message and the issuer signature, which it checks itself. An entry of a query
  request selects a configuration: the cryptosuite of the credentials, the kind of proof
  object and the hash function of the digests that the method itself defines. The
  registered cryptosuites are `eddsa-rdfc-2022` #cite("VC-DI-EDDSA"), `ecdsa-rdfc-2019`
  #cite("VC-DI-ECDSA") with a P-256 key and `eddsa-sha256-merkle-2026`
  #cite("ZK-MERKLE-CRYPTOSUITE"). The method proves exact answers.
]

#sotd()

This document describes a research prototype. It has had no external security audit.

The text was written against revision `93c687c` of the sparq repository and version 3.0.6 of
the RISC Zero zkVM #cite("RISC0-ZKVM"). The code of that revision differs from this
document in places that the sparq project tracks as implementation tasks (@sec-zkvm-status). Some of the differences concern the program that the
method proves, so no program built from that revision meets the approval condition of this
document, and the repository holds no proof object for the program of that revision.

Two features are at risk: Groth16 receipts, a kind of proof object of the zkVM
(@sec-zkvm-backends), which no sparq entry point
at that revision implements for this method, and CONSTRUCT queries, which are at risk in #cite("ZKSPARQL-ANSWERS"). Open
issues are marked "Issue" with a number. Issue 4 records that the test vectors which
#mreq("VCQ-MTH-7") requires are still to be published.

= Introduction <sec-zkvm-intro>

This section is non-normative.

A verifier lists this method in a query request when it wants an exact answer to a query
with aggregates, property paths, subqueries or `ORDER BY`, over credentials whose issuers
sign RDF, and when it accepts the assumptions in @sec-zkvm-trust.

A #dfn[proof system] provides a procedure for proving a statement and a
procedure for checking the proof. A #emph[zero-knowledge virtual machine (zkVM)]
applies a proof system to the execution of a computer program. Its goal is to let
the verifier check what the program published while keeping the rest of its
execution private. @sec-zkvm-pq gives the evidence for that goal.

The #emph[guest program] runs inside the zkVM. Here it evaluates SPARQL. Its
#emph[guest input] combines request values known to the verifier with credentials
kept by the holder and a salt for the dataset commitment. The program
reconstructs the message each issuer signed. In hidden mode the program checks
the signatures. In revealed mode the verifier service checks them against the
messages the program publishes.

The program writes its public output to a #emph[journal]. A #emph[receipt] carries
the journal and a proof. Checked against the identity of a program, the proof shows
that this program finished normally and wrote those bytes. The verifier component
supplies that identity, checks the proof and compares the journal byte for byte
with the one it computes from the statement.

The entry's `verificationKey` is the #emph[image ID], a digest that identifies
the program to the zkVM. The #dfn[artifact digest] locates the corresponding
file among those the operator has approved. The entry also selects how the
issuers signed, which kind of receipt to check and which hash function to use
for this method's digests.

The zkVM's receipt verifier holds the proof system's public parameters and the
identifiers of the programs it accepts for combining proofs. For a Groth16
receipt it also holds a verification key from a #dfn[setup], a ceremony that
generates public parameters using temporary secrets. Knowledge of the combined
secret lets a party forge proofs. This breaks #dfn[soundness], the assurance
that an accepted statement is true up to a stated error probability. For honestly
generated parameters and a fixed statement, the distribution of Groth16 proofs is independent
of which private inputs establish the statement, so knowledge of the setup secret discloses nothing through the proof itself. Table 13 states what holds for the information outside the
proof (@sec-zkvm-pq).

== Terminology <sec-zkvm-terms>

This document uses the terms and the prefixes `cred:`, `sec:`, `vcq:`, `rdf:` and `xsd:` of
the _main specification_ #hcite("ZKSPARQL-ANSWERS") #msec("sec-terminology"). It uses leaf, Merkle root, tree
salt, comparison key and key profile as #cite("ZK-MERKLE-CRYPTOSUITE") defines them, and canonical N-Quads as
#cite("RDF-CANON") defines it. `dcterms:` is `http://purl.org/dc/terms/`, and `t:` is
`urn:sparq:result-table:v3:`.

/ #dfn[hash collision]: Two different inputs with the same digest under one
  hash function. #dfn[Collision resistance] means that finding such a pair is
  computationally infeasible under the stated adversary model.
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
/ #dfn[expected journal]: The byte sequence against which both parties check the receipt
  (#rref("ZKVM-23")).
/ #dfn[receipt]: The zkVM's proof object. It has three members: an inner receipt, which
  holds the proof together with the claim that the proof establishes, in full or as a
  digest\; the journal\; and metadata that the proof leaves uncovered. The claim names an
  image ID, an exit status and the SHA-256 digest of the journal. A verifier supplies the
  image ID, and the receipt verifies when the proof establishes the claim of a normal end
  with exit code 0 for that image ID and that journal.
/ #dfn[public inputs]: The values against which a verifier checks a proof\; for a receipt,
  the image ID and the journal.
/ #dfn[succinct receipt], #dfn[Groth16 receipt]: Two kinds of receipt. A succinct receipt
  has one proof for the whole execution, which the zkVM obtains by proving the parts of the
  execution and then proving, in further steps, the verification of those proofs. Its
  #dfn[control identifier] names the zkVM's program for the last of these steps. A Groth16
  receipt replaces that proof by a short proof of its verification in the proof system of
  #cite("GROTH16").
/ #dfn[development mode]: A configuration of the zkVM. The zkVM then inserts a
  placeholder in the receipt's inner member.
/ #dfn[credential suite], #dfn[backend], #dfn[configuration]: A row of Table 4, a row of
  Table 6, and the triple of a credential suite, a backend and an in-proof hash. The
  #dfn[suite of the entry], the backend of the entry and the in-proof hash of the entry are
  the values that its `parameters` name, including defaults.
/ #dfn[in-proof digest]: The output of the in-proof hash of the configuration on a byte
  string (@sec-zkvm-hash).
/ #dfn[proof configuration]: The RDF dataset of a credential's proof options: the issuer
  proof without its proof value, with the `@context` of the credential, converted to RDF as
  the credential's cryptosuite specifies.
/ #dfn[configuration hash]: The SHA-256 digest #cite("FIPS180-4") of the canonical N-Quads
  of a proof configuration.
/ #dfn[document hash], #dfn[identity value]: The 32 bytes by which this method orders
  credentials, and the 32 bytes by which it recognizes a repeated credential
  (@sec-zkvm-suite-registry).
/ #dfn[authorization table]: The issuer keys that a guest program accepts for one
  presentation, as a set of #dfn[rows]. A row consists of an issuer IRI, a verification
  method IRI and a public key (Table 5). The #dfn[row of a credential] is the row whose
  verification method the credential's proof configuration names.
/ #dfn[capacity]: A maximum that is fixed in the guest program and holds for every request
  (Table 9).
/ #dfn[evaluation limits]: The eight request limits of an entry (Table 8): `datasetBytes`
  and `datasetQuads`, the four #dfn[result limits] `resultRows`, `canonQuads`,
  `canonInputBytes` and `canonOutputBytes`, and the two #dfn[work limits] `canonHashCalls`
  and `canonPermutationSteps`.
/ #dfn[policy digest]: The in-proof digest of the suite, the signature mode, the
  capacities, the evaluation limits and the rows of the authorization table
  (#rref("ZKVM-15")).
/ #dfn[result table]: The RDF graph that `EncodeResult` builds from a SELECT result to
  record which of its bound variables hold the same blank node (@sec-zkvm-statement).
/ #dfn[result member], #dfn[tuple], #dfn[cell]: The member of a journal that carries the
  result\; the encoding of one solution of a SELECT result in it, a list with one optional
  string per variable\; and the string at the position of a bound variable
  (@sec-zkvm-statement).
/ #dfn[round trip]: For a fixed request and entry, `EncodeResult` of a canonical result
  followed by `DecodeResult` of the bytes that it returns (@sec-zkvm-statement).
/ #dfn[normal form]: A canonical result $r$ is in normal form when its round trip
  succeeds and the bytes that `DecodeResult` returns equal $r$ byte for byte.
/ #dfn[limit failure]: A failure by which an operation reports that a bound of Table 8 is
  exceeded (@sec-zkvm-statement).
/ #dfn[credential record]: The guest's input for one credential, comprising
  the graph, proof configuration and proof bytes of Table 11.
/ #dfn[dataset text]: The lines, one per quad and in the order of the credentials, over
  whose triples a guest program evaluates the query (@sec-zkvm-dataset).
/ #dfn[guest request]: The record of request values that a guest program reads
  (@sec-zkvm-guest-request). Its #dfn[nonce] is a 32-byte member that the request digest
  determines: the request digest under listed keys, and a tagged hash of it under open
  issuers (@sec-zkvm-statement). Its #dfn[guest request digest] is the in-proof digest of
  its version, the policy digest, its query text, any agreed dataset commitment and its
  nonce (#rref("ZKVM-16")).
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
for the given request, entry and statement, or the refusal or failure that @sec-zkvm-prove
names for that input.

#rid("ZKVM-2")
A product #strong[MUST] return, for every operation of its class and every input, an output
that the algorithm of this document returns for that input.

A #dfn[combination] consists of a configuration, a form of issuer policy, a signature mode
that the suite has for that form (Table 4), and a query form.
#rid("ZKVM-3")
A prover or verifier component #strong[MUST] implement at least one combination with listed
keys and hidden mode. `Supports` of a product #strong[MUST] fail unless the product
implements a combination with the configuration of the entry, the request's form of issuer
policy, a signature mode that the request lists, and the query form of the request.

Conformance is demonstrated on the vectors that Issue 4 plans. Each vector names the
operation that it tests, the combination that it assumes and its approval data: the approved
guest program file, its artifact digest, its image ID and its in-proof hash
(#rref("ZKVM-26")). A vector of the guest program tests class G, and a vector of an
algorithm of the main specification tests the operations of this document that the
algorithm calls. A product returns the stated output for each vector of an operation of its
class whose combination it implements with that approval data. For each listed mode whose
combination the product does not implement, the applicable vectors test that `ResultKind`
returns an error. For a request and entry that pass every other step of `Supports`, they
test that `Supports` returns `ok` if the product implements the combination of at least one
listed mode, and fails at step 3 if it implements none. For a positive vector of `Prove`,
the prover forms the intermediate values that the vector states, the expected journal
included, and the bytes that it returns pass `Verify` for the request, entry, statement and
approval data of the vector\; the receipt and `proofValue` that the vector records are
examples, and fixed inputs of the vectors of `Verify`. Refusals and failures are compared
exactly. `Verify` accepts what a prover returns for a positive vector of a combination that
both implement.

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
  [#decl("8a")], [Compatibility], [Table 3 (@sec-zkvm-suites). The guest program reads
    RDF quads. The holder service obtains each credential graph with the whole
    of Obtain Credential Graph (#mreq("VCQ-ISS-1")): the profile steps, whose Verify Proof
    converts the document to RDF, and Convert Payload (@sec-zkvm-dataset). Both load
    every context through the context loader (#msec("sec-issuance-model")), which holds the
    two protocol contexts with the digests of #mreq("VCQ-DOC-3"), among them
    `https://www.w3.org/ns/credentials/v2` with the digest that #msec("sec-vocab-defs")
    gives. This version declares no further context copy, so the first attempt to load any
    other context, whether the `@context` of the credential, a node object, a scoped
    context or `@import` names it, fails, and Obtain Credential Graph raises
    `CREDENTIAL_NOT_ADMITTED_ERROR`.],
  [#decl("8b")], [Dataset], [Whole credentials in ascending order of document hash, with the
    graph names `g0`, `g1` and so on\; a repeated identity value is refused
    (@sec-zkvm-order, @sec-zkvm-dataset).],
  [#decl("8c")], [Issuer policy and modes], [Per credential suite: Table 4.],
  [#decl("8d")], [Credential checks, trust lists, status], [`Supports` fails for a request
    with `holderBinding`, `statusPolicy`, `validityTime`, `earliestCreated` or a trust-list
    reference (@sec-zkvm-supports).],
  [#decl("8e")], [Request limits and capacities], [Tables 8 and 9 (@sec-zkvm-entry). The
    capacities are request limits that this version fixes.],
  [#decl("9")], [Entry], [`verificationKey` is the image ID as 32 bytes, and `parameters`
    has the members of Table 7 (@sec-zkvm-entry, @sec-zkvm-key).],
  [#decl("10")], [Fixed choices among permitted results], [The result that the approved
    guest program of the entry computes, with the order of its solutions
    (#rref("ZKVM-6")). Of the canonical forms of that result, the accepted form is the
    round trip of the form that keeps the guest's order among tied solutions (G12 of
    #rref("ZKVM-24")), which has to be in normal form (#rref("ZKVM-32"), Issue 9).],
  [#decl("11")], [Public inputs and binding], [The image ID and the journal (Tables 10 and
    12, @sec-zkvm-binding).],
  [#decl("12")], [Dataset commitment], [@sec-zkvm-commit],
  [#decl("13")], [`proofValue`], [The byte-string encoding of a JSON text of at most
    16777216 bytes that holds the receipt: at most 22369623 characters (@sec-zkvm-proof).],
  [#decl("14")], [Issuance link], [The guest program recomputes each signed message from the
    quads that the query reads (@sec-zkvm-dataset).],
  [#decl("15")], [Possession], [Acceptance establishes that a witness exists. The producer
    of a method proof need not hold the credentials after the request was created, and a
    recipient can forward a presentation. In hidden mode acceptance entails access to the
    issuer signatures through B1, the assumption that a procedure can extract the guest
    input from a successful producer except with a bounded probability of failure
    (@sec-zkvm-binding).],
  [#decl("16")], [Entry points], [`Evaluate`, `Prove` and `Verify`\; for the implementation,
    @sec-zkvm-status.],
  [#decl("17")], [Soundness and completeness], [@sec-zkvm-soundness],
  [#decl("18")], [Limits before expensive work], [Tables 8 and 9, the size limit of row 13,
    and @sec-zkvm-limits],
  [], [Test vectors], [@sec-zkvm-vectors],
)

Table 1: the declaration of this method.

== Supported queries and results <sec-zkvm-queries>

#rid("ZKVM-4") A prover or verifier component #strong[MUST] admit as a query
only a SPARQL 1.2 #cite("SPARQL12-QUERY") SELECT, ASK or CONSTRUCT of at most
8192 UTF-8 bytes, with the input dataset supplied by the method. It #strong[MUST]
reject a dataset clause, any construct outside Table 2 (including `GRAPH`), or an
algebra expression of more than 1024 nodes. Count each graph-pattern operator,
expression and property-path operator as one node.

A pattern's #dfn[certainly bound variables] are those given by the following
rules on its algebra.

- A basic graph pattern or path pattern contributes its variables. `VALUES`
  contributes the variables bound in every row.
- Join takes the union of the two sets, `UNION` their intersection. `OPTIONAL`
  and `MINUS` take the left set.
- `FILTER`, `ORDER BY`, `DISTINCT`, `REDUCED`, `LIMIT` and `OFFSET` preserve
  the operand's set. Projection retains its projected members.
- `BIND` preserves the operand's set and adds the target variable if the
  expression is a constant or a variable in that set.
- Every other case gives the empty set.

#table(
  columns: (1fr, 4fr),
  table.header([*Group*], [*Constructs*]),
  [Template], [CONSTRUCT template with at most 64 triple patterns.],
  [Patterns], [Basic graph patterns of at most 64 triple patterns each, group, join, `OPTIONAL` including a filter, `UNION`, `MINUS`, `FILTER`, `BIND`, `VALUES` of at most 64 variables and 4096 rows, subqueries.],
  [Paths], [IRI, negated property set, inverse, alternative, sequence, `*`, `+`, `?`. Every match of each sequence member and of each operand of `*`, `+` or `?` takes at least one step.],
  [Expressions], [Logical, comparison and arithmetic operators, `sameTerm`, `IN`, `NOT IN`, `IF`, `COALESCE`, `BOUND` and the SPARQL 1.2 built-ins except `NOW`, `RAND`, `UUID`, `STRUUID`, `BNODE`, `TRIPLE`, `SUBJECT`, `PREDICATE`, `OBJECT`, `isTRIPLE`, `LANGDIR`, `hasLANG`, `hasLANGDIR` and `STRLANGDIR`. The next two rows constrain casts and existence tests.],
  [Casts], [`xsd:integer`, `xsd:decimal`, `xsd:float`, `xsd:double`, `xsd:string`, `xsd:boolean`, `xsd:dateTime`.],
  [`EXISTS` and `NOT EXISTS`], [One level. The body uses basic graph patterns, join, `UNION`, `FILTER` and `MINUS`. Each `BOUND` in it names a variable outside the scope at the `EXISTS`.],
  [Grouping], [`GROUP BY` and built-in aggregates. Each aggregate other than `COUNT` has a constant or a certainly bound variable of the grouped pattern as operand.],
  [Modifiers], [Projection of at most 64 variables, `DISTINCT`, `REDUCED`, `ORDER BY`, `LIMIT`, `OFFSET`.],
  [Terms], [IRIs, blank nodes and literals. Language tags are permitted only on literals with no base direction.],
)
Table 2: supported constructs. The rules apply within subqueries as well.

#issue(1)[
  Table 2 and the rule above describe the admitted queries more coarsely than two
  implementations need in order to admit the same set. The implementation applies further
  static rules: how it counts nodes, a depth and a variable limit for aggregates, and the
  treatment of a group that is empty for every dataset. The engine alone defines its work
  budgets (#rref("ZKVM-7")) and the counts behind `canonHashCalls` and
  `canonPermutationSteps`, which depend on a traversal that #cite("RDF-CANON") leaves open,
  and the blank-node labels with which `canonInputBytes` counts a CONSTRUCT graph that has
  blank nodes, before its canonicalization. A normative grammar of the admitted algebra expressions, a
  definition of each budget and count, and vectors for each refusal close this issue.
]

The datatypes and value spaces are those of the corresponding SPARQL 1.2
operators. `IN` and `NOT IN` use `=`, including its error rules. Where the
operator mapping calls `sameValue`, equality of well-typed literals in handled
datatypes compares their values. For different literal terms an ill-typed
literal or an unhandled datatype there gives a type error. Numeric pairs follow
numeric equality. Joins (including with `VALUES`), `DISTINCT`, grouping and `MINUS`
use RDF term equality.

Division of integers or decimals produces an `xsd:decimal`. Use the exact
quotient if it takes at most 18 fractional digits. Otherwise round half up
to 18 fractional digits. This is the precision choice left to implementations
by #cite("XPATH-FUNCTIONS-31"). The #dfn[unscaled integer] of a decimal value $v$ is
$v dot 10^s$ for the least nonnegative integer $s$ for which $v dot 10^s$ is an integer\;
for a quotient it is taken after this rounding. Other finite-representation overflows are
refusals under #rref("ZKVM-7"): integer and decimal values under cases 3 and 4, and
`xsd:float` and `xsd:double` arithmetic under case 9. An operation on an infinite operand
gives the result of #cite("XPATH-FUNCTIONS-31").

#issue(11)[
  The rules above refer to the datatypes that the guest's evaluation handles, and this
  document does not list them. Whether, for example, a literal of `xsd:int` or of
  `rdf:langString` takes part in `sameValue` by its value or gives a type error depends on
  that list. Issue 7 of the main specification (#msec("sec-answers")) leaves the same set
  open for its Definition 2. A normative list of the handled datatypes with their value
  spaces, the same as the set that closes that issue, and a vector per datatype for `=`
  between literals that are different terms, close this issue.
]

#rid("ZKVM-5") `ResultKind(request, entry, mode)` #strong[MUST] return _exact
answer_ if the product implements the combination of the entry's configuration,
the request's issuer-policy form, `mode` and the query form. Otherwise it
#strong[MUST] return an error. Check Result maps that error to
`SIGNATURE_MODE_ERROR` (#msec("sec-alg-result")).

#rid("ZKVM-6") The result #strong[MUST] be an answer over the input dataset
as defined in #msec("sec-answers"). Where several answers are permitted
(#mreq("VCQ-ANS-4")), including for `SAMPLE` and `LIMIT` without `ORDER BY`,
the prover #strong[MUST] use the result of the entry's approved guest program
on the guest input `Evaluate` forms from the request, entry, mode, ordered
credentials $C$ and salt. By #rref("ZKVM-24") that result, with the order of
its solutions, and whether the guest refuses it depend on the guest input only through
the query, the dataset text (@sec-zkvm-dataset) and the evaluation limits. Of the canonical forms of that result
the prover #strong[MUST] present the one that G12 of #rref("ZKVM-24") derives from it.

A SELECT is #dfn[ordered] if a traversal from the root of its algebra reaches
`ORDER BY` through at most one projection and any number of `DISTINCT`,
`REDUCED`, `LIMIT`, `OFFSET` and `BIND` operators alone. An ordered result
#strong[MUST] have a canonical row order of #msec("sec-canonical-result").
For other SELECT results only the solutions and their multiplicities have
meaning.

The #dfn[starting instant] of an `xsd:date` is the `xsd:dateTime` at
`00:00:00` on that date in its timezone, taking `Z` as the implicit timezone.
The extension in #msec("sec-answers") compares dates by their starting instants
using `op:date-equal` and `op:date-less-than` #cite("XPATH-FUNCTIONS-31").

#rid("ZKVM-7") For an admitted query and otherwise valid input the guest
#strong[MUST] end abnormally in exactly the following cases. `Evaluate`
#strong[MUST] raise `RESULT_NOT_PROVABLE_ERROR` for them. The prover
#strong[MUST] refuse the result in full (#mreq("VCQ-ANS-6")).

+ Let $f$ be the canonical bytes of the result with its order preserved among solutions
  tied in the canonical row order. If the round trip of $f$ succeeds, let $r$ be the bytes
  that it returns. Case 1 applies on a
  limit failure in that round trip or in the test of the result limits
  (@sec-zkvm-statement) on either form.
+ The query uses `EXISTS` or `NOT EXISTS` and a credential graph contains a blank node.
+ Integer arithmetic, a cast or an aggregate requires an integer operand,
  intermediate value or result outside $-2^63$ through $2^63 - 1$.
+ Decimal arithmetic, a cast or an aggregate requires an operand, intermediate
  value or result with an unscaled integer outside $-2^127$ through
  $2^127 - 1$, or a numeric argument of `SUBSTR` lies outside that range.
+ A date or time requires a year outside 1 through 1000000000.
+ An operator `=`, `!=`, `<`, `>`, `<=` or `>=`, including one used by `IN`
  or `NOT IN`, compares two `xsd:date` values of which exactly one has a
  timezone and whose starting instants are at most 14 hours apart.
+ The guest's evaluation engine exceeds a work budget (Issue 1).
+ The query is a CONSTRUCT whose result has no triple, which `resultGraph`
  cannot carry (#msec("sec-alg-create"), step 8).
+ An arithmetic operator, including one that an aggregate applies, has finite
  `xsd:float` or `xsd:double` operands and overflows the type of its result in the sense
  of #cite("XPATH-FUNCTIONS-31") §4.2.

Cases 3, 4, 5, 7 and 9 concern the intermediate values and the work of the one evaluation
that the guest performs (Issue 13). Case 2 is the case of this list on credentials, and the
method assigns it to step 8 of #msec("sec-alg-create"), where `Evaluate` tests it
(#mreq("VCQ-STM-2"), @sec-zkvm-prove).

An operator that compares numeric values applies the numeric type promotion of
#cite("SPARQL12-QUERY") §17.3 and the arithmetic of the promoted type
#cite("XPATH-FUNCTIONS-31"). For example, `9007199254740993 = 9007199254740992e0`
promotes the integer to `xsd:double` and is true. `ORDER BY` uses the main
specification's value order in each condition's direction, which compares numeric
literals by their exact values and dates by their starting instants, then the
column-by-column comparison of terms with which its canonical row order ends
(#msec("sec-canonical-result")). In ascending direction `9007199254740992e0`
therefore precedes `9007199254740993`. A comparison alone, by an operator or under
`ORDER BY`, never falls under cases 3 and 4.

#note[
  Case 6 identifies the pairs for which changing the assumed timezone from
  `-14:00` through `+14:00` can change the three-way comparison (less, equal,
  greater). At exactly 14 hours one endpoint gives equality. The rule therefore
  includes that boundary even when the truth of `<=` or `>=` stays the same.
]

== Credential suites, issuer policy and signature modes <sec-zkvm-suites>

"Implemented" names the entry points of Table 14 at revision `93c687c` of the sparq
repository, with their forms of issuer policy and signature modes. "Tests" names the kinds
of implementation test of @sec-zkvm-vectors that cover the row: _native_ tests run the code
outside the zkVM, and _executor_ tests run the compiled guest program in the zkVM up to the
journal. "Vector" states whether a published test vector on the documents of the main
specification covers the row\; none does yet (Issue 4). For a row that the method leaves
unsupported, the last column gives the construction that would support the row, with the
reason where the construction alone does not show it. Several rows use the Elliptic Curve
Digital Signature Algorithm (ECDSA) #cite("VC-DI-ECDSA").

#[
#set text(size: 7.5pt)
#table(
  columns: (auto, 2.45fr, 1.6fr, 2.2fr, 1.15fr, 0.95fr, 3fr),
  table.header[Profile][Identifier][Specified: forms and modes][Implemented: entry points,
    forms and modes][Tests][Vector][Reason and construction],
  [`vcq:DataIntegrityRdfc`], [`eddsa-rdfc-2022`], [listed keys: hidden, revealed\; open
    issuers: revealed], [Low-level host: listed keys, hidden and revealed\; open issuers,
    revealed. Protocol host and answers adapter: listed keys, hidden.], [native, executor],
    [none], [],
  [`vcq:DataIntegrityRdfc`], [`ecdsa-rdfc-2019`, P-256 key], [listed keys: hidden],
    [Low-level host and answers adapter: listed keys, hidden.], [native, executor], [none],
    [],
  [`vcq:DataIntegrityRdfc`], [`ecdsa-rdfc-2019`, P-384 key], [none], [none], [none],
    [none], [A suite row with a name of its own whose guest program verifies ECDSA over
    P-384 with SHA-384 would support the row.],
  [`vcq:DataIntegrityJcs`], [`eddsa-jcs-2022`], [none], [none], [none], [none], [The issuer
    signs two hashes over JSON Canonicalization Scheme (JCS) forms of JSON, and the guest
    program reads quads. A guest program that parses the JSON document and converts it to
    RDF with fixed contexts would support the row.],
  [`vcq:DataIntegritySd`], [`ecdsa-sd-2023`], [none], [none], [none], [none], [A derived
    proof secures a view, and this method proves exact answers over whole credentials. A
    relation for contained results, with verification of the suite's derived proof in the
    guest program, would support the row.],
  [`vcq:DataIntegritySd`], [`bbs-2023`], [none], [none], [none], [none], [As for
    `ecdsa-sd-2023`, with verification of a derived BBS proof in the guest program.],
  [`vcq:JoseCose`], [`EdDSA`], [none], [none], [none], [none], [The issuer signs a JSON Web
    Signature (JWS) signing input or, in Concise Binary Object Representation (CBOR), a
    CBOR Object Signing and Encryption (COSE) signature structure over a JSON payload, and the guest program reads quads. A guest program that
    verifies an Ed25519 signature over that input, parses the payload and converts it to
    RDF with fixed contexts would support the row.],
  [`vcq:JoseCose`], [`ES256`], [none], [none], [none], [none], [As for `EdDSA`, with ECDSA
    over P-256 and SHA-256.],
  [`vcq:JoseCose`], [`ES384`], [none], [none], [none], [none], [As for `EdDSA`, with ECDSA
    over P-384 and SHA-384.],
  [`vcq:MerkleRoot`], [`eddsa-sha256-merkle-2026`], [listed keys: hidden, revealed\; open
    issuers: revealed], [Low-level host: listed keys, hidden and revealed\; open issuers,
    revealed. Answers adapter: listed keys, hidden.], [native], [none], [],
  [`vcq:MerkleRoot`], [`eddsa-sha256-merkle-salted-2026`], [none], [none], [none], [none],
    [The member derives a salt for each leaf from the tree salt by HMAC-SHA-256 (MRK-16 of
    #cite("ZK-MERKLE-CRYPTOSUITE")). A suite row whose guest program computes those salts
    and leaves would support the row.],
  [`vcq:MerkleRoot`], [`schnorr-poseidon2-merkle-2026`], [none], [none], [none], [none],
    [A suite row whose guest program computes the member's Poseidon2 hashes and verifies
    Schnorr signatures over Baby Jubjub would support the row.],
  [`vcq:MerkleRoot`], [`mldsa44-sha256-merkle-2026`], [none], [none], [none], [none], [A suite
    row whose guest program recomputes the leaves and root under the original SHA-256
    profile with the base key profile and the timezone reading of #cite("XMLSCHEMA11-2"),
    and verifies ML-DSA-44 signatures, would support the row. Its leaves can differ from
    those of `eddsa-sha256-merkle-2026` where the legacy reading of MRK-11 changes the key of
    a literal, as for the first of the two contrasting date-times of Appendix A.4 of
    #cite("ZK-MERKLE-CRYPTOSUITE").],
  [`vcq:MerkleRoot`], [`schnorr-poseidon2-merkle-pos-2026`], [none], [none], [none],
    [none], [An indexed suite row whose guest program computes the member's Poseidon2
    hashes, verifies Schnorr signatures over Baby Jubjub, rebuilds both roots from all quads
    of the credential and checks MRK-53 (`sec-mrk-index`) of
    #cite("ZK-MERKLE-CRYPTOSUITE") would support the row.],
  [`vcq:VcSdJwt`], [reserved], [none], [none], [none], [none], [Support requires a
    main-specification profile that converts the authenticated claims into a credential
    graph.],
  [`vcq:SdJwtVc`], [reserved], [none], [none], [none], [none], [As for `vcq:VcSdJwt`.],
)
]

Table 3: compatibility (#mreq("VCQ-MTH-8")) with the issuance profiles of #hcite("ZKSPARQL-ANSWERS")
#msec("sec-profile-registry") and the members of #cite("ZK-MERKLE-CRYPTOSUITE").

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
#set text(size: 8.5pt)
#table(
  columns: (auto, auto, 1.3fr, 1fr, 1.6fr, auto),
  table.header[Name][Profile][Key of a row][Signature rule][Forms and modes][No.],
  [`eddsa-rdfc-2022`], [`vcq:DataIntegrityRdfc`], [Ed25519, 32 bytes], [#rref("ZKVM-29")],
    [listed keys: hidden, revealed; open issuers: revealed], [0],
  [`eddsa-sha256-merkle-2026`], [`vcq:MerkleRoot`], [Ed25519, 32 bytes],
    [#rref("ZKVM-29")], [listed keys: hidden, revealed; open issuers: revealed], [1],
  [`ecdsa-rdfc-2019`], [`vcq:DataIntegrityRdfc`], [P-256, 33 bytes: the compressed point],
    [ECDSA with SHA-256, below], [listed keys: hidden], [2],
)
]

Table 4: the registered credential suites. The signature column governs the
guest's check in hidden mode. In revealed mode the verifier service applies
Check Revealed Signature Records (#msec("sec-alg-records")).

The key bytes of a row are the bytes of the Multikey of #msec("sec-key-conversion") after
its two-byte header. Let $c$ be the configuration hash of $P$.

- With `eddsa-rdfc-2022` and `ecdsa-rdfc-2019`, the #dfn[RDFC suites], $d$ is the SHA-256 digest of the canonical
  N-Quads of $G$, $m$ is $c$ followed by $d$, 64 bytes, which is the hash data of
  #cite("VC-DI-EDDSA") and #cite("VC-DI-ECDSA"), and $e$ is $d$. The profile's Verify
  Proof writes every language tag in lower case before canonicalization
  (#msec("sec-profile-rdfc")), as Convert Payload does for $G$ (#msec("sec-conversion")),
  so for a credential that Obtain Credential Graph admits this $m$ is the hash data of the
  issuer, and an issuer signature over a tag in another case fails there.
- With `eddsa-sha256-merkle-2026`, the #dfn[Merkle suite], $m$ is the suite's signed message for the tree salt, the
  number of quads of $G$, the Merkle root of the leaves of these quads, and $c$, 32 bytes
  #cite("ZK-MERKLE-CRYPTOSUITE"). $d$ is $m$. $e$ is the in-proof digest of the number of
  quads, as four bytes with the most significant first, followed by the Merkle root, so
  that the same credential graph under two tree salts has one identity value.

`Order` requires that $m$ equals the `signedMessage` of the credential's issuer record
(#rref("ZKVM-19")), in both signature modes.

With the Merkle suite, when an operator needs the value of a literal, the guest program
derives it from the lexical form, the datatype and any language tag (MRK-9 of
#cite("ZK-MERKLE-CRYPTOSUITE")). It uses comparison keys only to reconstruct leaves, under
the key profile of the member with the legacy timezone reading (MRK-11). For literals supplied outside leaves, such as
query constants and computed values, this method names the base key profile with the
timezone grammar of #cite("XMLSCHEMA11-2") (MRK-9). It
establishes the configuration digest $c$ by a checked configuration (MRK-50, MRK-52): G4
of #rref("ZKVM-24") requires a proof configuration that meets #rref("ZKVM-9"), whose
conditions include those of MRK-29 and MRK-30.

An ECDSA signature of $m$ is 64 bytes: the integers $r$ and $s$ of #cite("VC-DI-ECDSA"),
each a 32-byte unsigned integer, most significant byte first. The 33 key bytes decode to a
point of P-256. Both integers lie from 1 to $n - 1$, where $n$ is the number of points in the P-256
group, and the pair
verifies over the SHA-256 digest of $m$ under that point.

A later version of this document registers a further suite by a new row of Table 4 with
these items. The new row leaves the registered rows and the method IRI unchanged. A change
to a registered row, to an algorithm of @sec-zkvm-algorithms or to #rref("ZKVM-24") takes a
new method IRI (#mreq("VCQ-MTH-1")).

#table(
  columns: (1fr, 0.9fr, 3fr),
  table.header[Form][Modes][Rows of the authorization table],
  [Listed keys], [hidden, revealed], [One row per entry of the authorization set that
    Resolve Issuer Policy (#msec("sec-alg-policy")) returns, where the entry's key has the
    key type of the suite and its profiles include the profile of the suite: the entry's
    issuer, the `id` of its verification method and its key.],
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
512 bytes. The #dfn[order of a point] is the least positive number of copies of it that
sum to the group identity, the point whose addition to any point leaves that point
unchanged. Each key #strong[MUST] be valid for the suite: an Ed25519 key is 32 bytes that
#cite("RFC8032") decodes to a point whose order is greater than 8, and a P-256 key is as
Table 4 says.

#rid("ZKVM-9")
The proof configuration of a credential #strong[MUST] consist of triples in the default
graph with one blank node as their subject, and #strong[MUST] have each of the following
predicates at most once and no other: `rdf:type` with the IRI `sec:DataIntegrityProof`;
`sec:cryptosuite` with the name of the suite of the entry as a literal of datatype
`sec:cryptosuiteString`; `sec:verificationMethod` with an IRI; `sec:proofPurpose` with the
IRI `sec:assertionMethod`; and `dcterms:created` with a literal of datatype `xsd:dateTime`.
Each of the first four occurs once. The lexical form of a `created` value #strong[MUST] be
in the lexical space of `xsd:dateTimeStamp` #cite("XMLSCHEMA11-2") and #strong[MUST] have a
year of four digits from 0001 to 9999, an hour below 24, seconds without a fraction, and the
zone `Z`.

A credential whose issuer proof has a further option, such as `expires`, `domain`,
`challenge` or `previousProof`, has a further predicate and fails #rref("ZKVM-9").

#rid("ZKVM-29")
Where this document says that 64 bytes are an Ed25519 signature of a message $m$ under a
key, all of the following #strong[MUST] hold. The key bytes $A_"enc"$ meet #rref("ZKVM-8"),
and $A$ is the point to which they decode. The first 32 bytes $R_"enc"$ decode by
#cite("RFC8032") to a point $R$ whose order is greater than 8. The last 32 bytes are, with
the least significant byte first, an integer $S$ below the order $L$ of $B$, the fixed Ed25519 base point of
#cite("RFC8032") §5.1.
Let $u$ be the SHA-512 digest of $R_"enc"$, $A_"enc"$ and $m$, read as an integer with the
least significant byte first and reduced modulo $L$ (#cite("RFC8032"), §5.1.7). The
encoding of the point $[S]B - [u]A$ equals $R_"enc"$.

#note[A signature that meets #rref("ZKVM-29") also satisfies the equation of §5.1.7 of
  #cite("RFC8032"), which multiplies both sides of the group equation by 8. The rule is
  stricter than that equation, so some signatures that a verifier of #cite("RFC8032") accepts fail it\; in
  hidden mode `Order` refuses a credential with such a signature (#rref("ZKVM-19")).]

== Backends <sec-zkvm-backends>

The backend connects a guest program file to a public claim about its execution. The
prover obtains a proposed result with `Execute`. After the holder approves the release,
the prover proves a run that publishes the same result member.

#rid("ZKVM-31") The prover and verifier component #strong[MUST] use the selected
backend through the following interface. The verifier component needs only
`ImageId` and `VerifyReceipt`. Both products #strong[MUST] treat a backend
identifier outside Table 6 as unavailable.

/ `ImageId(file)`: Compute the zkVM image ID of the guest program file, or fail.
/ `Execute(file, input)`: Run the file with the guest input. Return the journal
  on normal completion, otherwise report abnormal end.
/ `ProveRun(file, input)`: Prove the run on this input. Return a receipt of
  the backend's kind, or fail.
/ `VerifyReceipt(imageId, receipt)`: Disable development mode. Use the default
  verifier parameters of version 3.0.6 for the selected kind. Return the
  journal exactly when the receipt has that kind and verifies for this image,
  a normal halt with exit code 0 and publication of that journal. Otherwise fail.

A backend registration supplies these operations, states how it meets B1, B3
and B4 below, and gives the assurance for each property in @sec-zkvm-pq.
An open issue records any missing argument for B2.

/ *B1. #dfn[Knowledge soundness].*:
  For any successful producer there is a procedure that can extract a guest
  input on which the named program completed the claimed run, except with a
  probability called the #dfn[knowledge error]. The backend's analysis bounds
  this probability. For Groth16 the extracted evidence is first a verified
  succinct receipt. B1 for that receipt then gives the guest input.
/ *B2. #dfn[Zero knowledge].*:
  Given the journal, the other public inputs and the observations of
  @sec-zkvm-learns, a procedure can
  simulate what the verifier sees of the proof.
/ *B3. Binding of public inputs.*:
  The proof is checked against a #dfn[claim digest] covering the image ID,
  exit status and SHA-256 of the journal. Under collision resistance, one
  accepted receipt fixes one program and every byte of its journal.
/ *B4. Public verification.*:
  By construction the producer sends a self-contained receipt. Any party
  can check it with public parameters in a single verification.

#table(
  columns: (159pt, 1.45fr, 1.4fr, 1fr),
  table.header([*Identifier*], [*Receipt and proof system*], [*Setup*], [*Status*]),
  [`urn:sparq:vcq:backend:risc0-zkvm:3.0.6:succinct`],
  [Succinct receipt. A hash-based argument combines proofs by zkVM recursion.],
  [Public values alone.], [Specified and implemented.],
  [`urn:sparq:vcq:backend:risc0-zkvm:3.0.6:groth16`],
  [Groth16 receipt. A proof based on #dfn[pairings], maps that combine elements of two groups in a third group and preserve multiplication by scalars in either argument, establishes verification of a succinct receipt.],
  [Public reference string from the publisher's ceremony #cite("RISC0-CEREMONY"). Soundness requires that at least one participant discarded its secret.],
  [Specified, at risk. No sparq entry point at revision `93c687c` implements it for this method.],
)
Table 6: registered backends. Each can be paired with each suite in Table 4
under @sec-zkvm-hash. A further backend takes a new row on the same registration
and versioning terms as a further suite.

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
Under open issuers, `Verify` derives the guest request nonce with the entry's effective
in-proof hash. It uses that hash to recompute the policy digest and the guest request
digest, and the expected journal contains the latter digest. A difference in the guest
request digest makes `Verify` fail at step 6.

#issue(7)[
  The in-proof hash `urn:sparq:vcq:hash:poseidon2-bn254` is registered in
  #cite("ZKSPARQL-ANSWERS") and not yet specified for this method. A guest program that
  computes the digests of #rref("ZKVM-33") with Poseidon2 #cite("POSEIDON2") is a new guest
  program with its own image ID, and it changes what #rref("ZKVM-24") requires and what
  `Verify` recomputes, so by the rule of @sec-zkvm-suite-registry it takes a new method IRI.
  Version 3.0.6 of the zkVM provides Poseidon2 over the Baby Bear field and has no direct
  support for the construction over BN254 that the identifier registers. A version of this document under a new method IRI that specifies the
  value, with its rows of Table 13, closes this issue.
]

#note[The trusted-execution method #cite("ZKSPARQL-TEE") reuses the journal of this method
  and so has the SHA-256 in-proof hash, until a revision of that method specifies how an
  entry selects and binds another.]

== Proof method entry <sec-zkvm-entry>

#rid("ZKVM-10") The decoded `verificationKey` #strong[MUST] be the 32 bytes of
the eight image-ID words in zkVM order, each least significant byte first.

#rid("ZKVM-11") The JSON object `parameters` #strong[MUST] contain `backend`,
`artifactDigest` and `cryptosuite`. Its only optional members are `inProofHash`
and `limits`. Each member #strong[MUST] have the type and value in Table 7.

#table(
  columns: (1.2fr, 0.7fr, 3.4fr),
  table.header([*Member*], [*Type*], [*Value*]),
  [`backend`], [String], [An identifier in Table 6.],
  [`artifactDigest`], [String], [The in-proof digest of the entire guest program file, 32 bytes encoded per #mreq("VCQ-DOC-8").],
  [`cryptosuite`], [String], [A name in Table 4.],
  [`inProofHash`], [String], [An identifier of #msec("sec-in-proof-hash") subject to #rref("ZKVM-34"). Absence selects SHA-256.],
  [`limits`], [Object], [The eight evaluation limits. Absence sets each to its largest value.],
)
Table 7: entry parameters and defaults.

#rid("ZKVM-12") A present `limits` object #strong[MUST] have exactly the
eight members in Table 8. Each value #strong[MUST] be an integer from 1
through the largest value in its row.

#table(
  columns: (1.65fr, 3.05fr, auto),
  table.header([*Member*], [*What it bounds*], [*Largest*]),
  [`datasetBytes`], [Bytes of dataset text (@sec-zkvm-dataset).], [65536],
  [`datasetQuads`], [Lines of dataset text, counting quads across all credential graphs.], [256],
  [`resultRows`], [Solutions in a SELECT result, including repeats.], [4096],
  [`canonQuads`], [Triples of the SELECT result table (@sec-zkvm-statement) or CONSTRUCT graph.], [32768],
  [`canonInputBytes`], [Bytes of those triples, each written in the form of a line of the dataset text (@sec-zkvm-dataset), with the result-table labels `value<n>` and `row<n>`. Number value nodes from 0 by first occurrence and row nodes by solution index from 0. A SELECT result without a result table counts 0 triples and 0 bytes.], [1048576],
  [`canonHashCalls`], [Invocations of Hash N-Degree Quads during one RDFC-1.0 canonicalization, including recursive invocations.], [64],
  [`canonPermutationSteps`], [Permutations considered across all those invocations.], [1048576],
  [`canonOutputBytes`], [CONSTRUCT canonical N-Quads bytes. For SELECT, the sum of variable-name bytes, one per solution, the bytes of all bound cells and one per unbound variable in each solution.], [1048576],
)
Table 8: evaluation limits. The guest applies all eight, the result limits to the forms $f$
and $r$ of case 1 of #rref("ZKVM-7"). On the verifier side
`EncodeResult` applies the two work limits `canonHashCalls` and
`canonPermutationSteps` to the SELECT result table, and `DecodeResult` to the
CONSTRUCT graph. `Prove` also tests a supplied result against the result limits
(@sec-zkvm-statement).

The #dfn[limits text] is the following string. Concatenate the lines, omit
line breaks and replace each angle-bracketed name, including its brackets,
with the decimal digits of the effective limit.

#text(size: 9pt)[
```
{"dataset":{"max_dataset_bytes":<datasetBytes>,
"max_triples":<datasetQuads>,"max_rows":<resultRows>,
"max_named_graphs":16},"canonicalization":{"max_quads":<canonQuads>,
"max_input_bytes":<canonInputBytes>,"max_output_bytes":<canonOutputBytes>,
"max_hndq_calls":<canonHashCalls>,
"max_permutation_steps":<canonPermutationSteps>},
"describe":"OutgoingBlankNodeClosure"}
```
]

#table(
  columns: (auto, 1fr, auto),
  table.header([*\#*], [*Capacity*], [*Value*]),
  [1], [Credentials per presentation, at least one], [4],
  [2], [Authorization-table rows], [16],
  [3], [Bytes of one issuer IRI or verification method IRI], [512],
  [4], [N-Quads bytes of one credential graph], [8192],
  [5], [N-Quads bytes of one proof configuration], [2048],
  [6], [N-Quads bytes of all credential graphs and configurations together], [32768],
  [7], [Quads in one credential graph], [128],
  [8], [Quads in one proof configuration], [8],
  [9], [Quads across all credential graphs], [256],
  [10], [Quads for canonicalizing one graph or configuration], [128],
  [11], [Input bytes for that canonicalization], [16384],
  [12], [Output bytes for that canonicalization], [20480],
  [13], [Hash N-Degree Quads invocations for that canonicalization], [64],
  [14], [Permutations for that canonicalization], [1048576],
  [], [Query bytes], [8192],
  [], [Guest input bytes], [65152],
)
Table 9: capacities. The numbered values enter the policy digest in row order.

== Proof representation <sec-zkvm-proof>

#rid("ZKVM-13")
A method proof #strong[MUST] be the UTF-8 bytes of a JSON text #cite("RFC8259") of at most
16777216 bytes that consists of one object with the single member `receipt`. The value of
`receipt` #strong[MUST] be a receipt of the kind of the entry's backend, as a JSON value
that the `Receipt` type of version 3.0.6 of the zkVM #cite("RISC0-ZKVM") accepts through
its Serde implementation when version 1.0.151 of the JSON decoder #cite("SERDE-JSON") reads
the whole method proof with its default options. These fix the members `inner`, `journal`
and `metadata` of the receipt, the encoding of the nested values, the nesting depth that
the decoder accepts, counted from the outer object, and the treatment of repeated and
unknown nested member names. `Verify`
#strong[MUST] fail for a text with a further member of the outer object, with a repeated
member name in the outer object, or with bytes after the object.

For a method proof of $n$ bytes, `proofValue` has the letter `u` and $ceil(4n \/ 3)$
further characters (#mreq("VCQ-DOC-8")). A statement can have several method proofs,
because JSON permits white space and the `metadata` member of a receipt lies outside the
proof\; no step of this document relies on a single one. `VerifyReceipt` takes the image ID
from the entry and the journal digest from the journal. Of the metadata it compares only the
digest of verifier parameters, which has to equal the one in the inner receipt, so no other
value of the metadata enters a decision of `Verify`.

== Method-specific encodings <sec-zkvm-encodings>

The guest exchanges records in words. Hash inputs use the byte constructions
below. Both computations start from the same typed values.

=== Word encoding <sec-zkvm-words>

#rid("ZKVM-14") The #dfn[word encoding] of a value #strong[MUST] be the sequence
of words that the following rules give for its type. The prover, verifier
component and guest #strong[MUST] use these rules. To obtain bytes, concatenate
the four bytes of each successive word.

/ Integer: One word for a non-negative value below $2^32$.
/ Boolean: One word, 1 for true, 0 for false.
/ Fixed-length bytes: One word per byte, each word equal to the byte's value.
/ Variable-length bytes: One word giving the byte length, then one word per byte.
/ String: One word giving the UTF-8 byte length. Pack the bytes four per word,
  first byte least significant. Fill unused high bytes of the last word with zeros.
/ List: One word giving the member count, then the encodings of the members in order.
/ Optional value: The word 0 for absence, or the word 1 followed by the value.
/ Choice: One word giving the alternative number, then its members in order.
/ Record: The encodings of the members in the order given for that record.

#note[
  A digest contributes 32 raw bytes to another digest's input. As a fixed
  byte array in the journal or guest input it occupies 32 words (128 bytes),
  so the byte `AB` in hexadecimal becomes `AB 00 00 00`. As a byte string
  in the main specification's documents it occupies `u` and 43 characters.
]

=== Guest request and its digests <sec-zkvm-guest-request>

The evaluation limits in a guest request occupy ten words, in this order.

+ `datasetBytes`, `datasetQuads`, `resultRows`, then 16.
+ `canonQuads`, `canonInputBytes`, `canonOutputBytes`, `canonHashCalls`,
  `canonPermutationSteps`.
+ The word 0 for `OutgoingBlankNodeClosure`.

The policy digest uses the following suite strings, indexed by the number in Table 4.

#text(size: 9pt)[
  *0* `eddsa-rdfc-2022:rdfc-1.0:sha-256:ed25519-strict:assertionMethod` \
  *1* `eddsa-sha256-merkle-2026:sha-256-merkle:comparison-keys-v1:ed25519-strict:assertionMethod` \
  *2* `ecdsa-rdfc-2019:rdfc-1.0:sha-256:p256:assertionMethod`
]

#rid("ZKVM-15") The policy digest #strong[MUST] be the in-proof digest of
this concatenation.

+ The tag of `sparq:proved-evaluator:authenticated-rdf:policy:v5`.
+ `frame` of the suite string.
+ `frame` of `hashed-canonical-default-graph-union:per-credential-blank-scope`.
+ In revealed mode only, `frame` of `signature-mode:revealed`.
+ `u64le` of each of the fourteen numbered capacities of Table 9, in order.
+ `frame` of the limits text.
+ `u32le` of the authorization-table row count.
+ For each row in ascending UTF-8 byte order of verification method IRI,
  `frame` of the issuer IRI, `frame` of the verification method IRI and
  the key bytes of the length fixed by Table 4.

#rid("ZKVM-16") The guest request digest #strong[MUST] be the in-proof
digest of the following concatenation.

+ The tag of `sparq:proved-evaluator:authenticated-rdf:request:v5`.
+ `u32le(5)`.
+ The 32 bytes of the policy digest.
+ `frame` of the request's query text.
+ For an agreed commitment, byte `0x01` followed by its 32 bytes.
  For holder-chosen credentials, byte `0x00`.
+ The 32 bytes of the nonce.

=== Records, journal and guest input <sec-zkvm-journal>

#table(
  columns: (1fr, 1.4fr, 3.2fr),
  table.header([*Record*], [*Member in order*], [*Type and content*]),
  [Guest input], [Guest request], [Guest request record.],
  [], [Credentials], [List of credential records.],
  [], [Salt], [32 bytes for the dataset commitment.],
  [Guest request], [Version], [Integer 5.],
  [], [Query], [String, the query text.],
  [], [Dataset], [Choice 0 with 32 agreed commitment bytes, or choice 1 with no members for holder-chosen credentials.],
  [], [Evaluation limits], [Ten words of @sec-zkvm-guest-request.],
  [], [Authorization table], [List in any order. Each record contains issuer IRI string, verification method IRI string and key as variable-length bytes.],
  [], [Suite], [Choice numbered by Table 4, with no members.],
  [], [Mapping], [Word 0.],
  [], [Signature mode], [Choice 0 hidden or 1 revealed, with no members.],
  [], [Nonce], [32 bytes.],
  [Credential], [Document], [String, the credential graph as N-Quads, one quad per line.],
  [], [Proof configuration], [String, N-Quads.],
  [], [Proof bytes], [Variable-length bytes from Table 11.],
  [Journal], [Version], [Integer 5.],
  [], [Guest request digest], [32 bytes.],
  [], [Dataset commitment], [32 bytes.],
  [], [Dataset], [Word 0 for an agreed commitment, 1 otherwise.],
  [], [Result], [Choice 0 SELECT, 1 ASK or 2 CONSTRUCT, with the members in @sec-zkvm-statement.],
  [], [Signed messages], [List of records, each a verification method IRI string then a signed message as variable-length bytes. Empty in hidden mode.],
)
Table 10: record layouts. The dataset choice number in a record and the
presence byte in #rref("ZKVM-16") have opposite conventions.

#rid("ZKVM-17") The journal #strong[MUST] consist of the bytes of the word
encoding of one journal record.

#table(
  columns: (1.1fr, 2.3fr, 1.1fr),
  table.header([*Suite*], [*Hidden*], [*Revealed*]),
  [RDFC suites], [64-byte issuer signature], [Empty],
  [Merkle suite], [64-byte issuer signature followed by 32-byte tree salt], [32-byte tree salt],
)
Table 11: proof bytes in a credential record. Table 4 restricts the usable modes.

#rid("ZKVM-18") The guest input #strong[MUST] consist of exactly the word
encoding of one guest input record, occupying at most 65152 bytes. Each proof
configuration, and each document of an RDFC suite, #strong[MUST] be the canonical
N-Quads of its dataset #cite("RDF-CANON"), and every language tag in a document of an
RDFC suite #strong[MUST] be in lower case. Each document of the Merkle suite
#strong[MUST] hold its quads in strictly ascending leaf order with the blank-node
labels used in the leaves, one quad per line in the canonical form of N-Quads
#cite("RDF12-N-QUADS") with no `UCHAR` escape in any IRI, a datatype IRI or an IRI inside a
triple term included, each line ended by a line feed. Step 3 of
#msec("sec-alg-dataset") and G3 of #rref("ZKVM-24") count the lines and bytes of these
document and proof configuration strings against Table 9.

= Algorithms <sec-zkvm-algorithms>

This section defines the operations of #msec("sec-operations") (#mreq("VCQ-MTH-2")), with
the conventions of #msec("sec-alg-conventions"). `request` is the request that Validate
Query Request (#msec("sec-alg-validate")) returns for the stored request, `entry` one of
its entries and $h$ the request digest. The suite and the backend are those of `entry`. A
step that fails ends the operation, and the algorithm of #cite("ZKSPARQL-ANSWERS") that
called it raises the error which that algorithm names. The method works over whole
credentials and defines no `Derive`, so step 6 of #msec("sec-alg-create") passes the
selected credentials to Build Input Dataset unchanged, and step 1 of
#msec("sec-alg-dataset") refuses a secured view.

== Supports <sec-zkvm-supports>

`Supports(request, entry)` tests the offer before the holder selects
credentials. It returns `ok`, a failure on a credential check, or another
failure. Admit Proof Method Entry (#msec("sec-alg-admit")) raises
`UNSUPPORTED_CREDENTIAL_CHECK_ERROR` for the first kind of failure and
`PROOF_METHOD_NOT_ADMITTED_ERROR` for the second.

+ If the request includes `holderBinding`, `statusPolicy`, `validityTime` or
  `earliestCreated`, fail on a credential check.
+ If the entry fails #rref("ZKVM-10"), #rref("ZKVM-11"), #rref("ZKVM-12")
  or #rref("ZKVM-34"), fail.
+ If the implemented combinations fail the test in #rref("ZKVM-3"), fail.
+ If the policy is a trust-list reference, fail.
+ If no trust requirement names the suite's profile or the request's
  `cryptosuite` list omits the suite's name, fail.
+ Under listed keys, build the authorization table as Table 5 specifies. If it
  fails #rref("ZKVM-8"), fail. Under either form of issuer policy, if $h$ or the nonce
  of the request (@sec-zkvm-statement) consists of 32 zero bytes, fail.
+ If the request has `inputCommitment` and lists more than one signature mode,
  fail (#mreq("VCQ-REQ-20")).
+ If the query fails #rref("ZKVM-4"), fail.
+ If `maxPresentationBytes` is 0, or the query is ASK or CONSTRUCT and
  `maxResultSize` is 0, fail.
+ Return `ok`.

The profile test in Table 5 limits authorization to keys listed for the profile
of the actual credentials (#mreq("VCQ-AUT-1")).

== DecodeTrustList <sec-zkvm-decode>

`DecodeTrustList(request, entry, bytes)` returns an error for every input, because
`Supports` fails for a request with a trust-list reference.

== EstablishKey <sec-zkvm-key>

Inputs: `request`; `entry`. Output: ok, or a failure. Admit Proof Method Entry
(#msec("sec-alg-admit")) raises `VERIFICATION_KEY_MISMATCH_ERROR` on failure.

+ If `entry.verificationKey` has a length other than 32 bytes, or `entry.parameters` fails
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

#note[
  An operator bases the decision on the source of the program and on a build that it trusts.
  Builds of one source in two environments have produced different image IDs, so the parties
  of an exchange use one published file. #rref("ZKVM-27") protects the holder, because a
  program of a verifier's choosing could write the credentials to the journal.
]

== Order <sec-zkvm-order>

Inputs: `request`\; `entry`\; `mode` (the selected signature mode)\;
`credentials` (the admitted credentials, each with the credential graph and the issuer
record that Obtain Credential Graph returns, its proof configuration and, for the Merkle
suite, its tree salt). Output: the sequence $C$\; or a failure. At step 1 of Build Input
Dataset (#msec("sec-alg-dataset")), for each credential on which Obtain Credential Graph
succeeds, the holder service keeps the proof configuration that the Verify Proof algorithm
of the credential's cryptosuite computed #cite("VC-DI-EDDSA") #cite("VC-DI-ECDSA")
#cite("ZK-MERKLE-CRYPTOSUITE") and, for the Merkle suite, the tree salt that step 5 of
MRK-44 split from the proof bytes. It carries these values beside the issuer record into
`Order` and into the witness of `Evaluate` and `Prove`. Build Input Dataset calls `Order`
at step 2, with the mode that it holds, and raises `CREDENTIAL_NOT_ADMITTED_ERROR` on
failure.

#rid("ZKVM-19") `Order` #strong[MUST] apply the following tests and return
the credentials in the indicated order.

+ Fail for an empty collection or an issuer record whose `profile` or
  `identifier` differs from the profile or cryptosuite of the suite.
+ Fail for a credential whose proof configuration fails #rref("ZKVM-9") or
  that is in a case of #rref("ZKVM-21").
+ Compute $m$, $d$ and $e$ for each credential as in @sec-zkvm-suite-registry.
  Fail if $m$ differs from the `signedMessage` of the credential's issuer record.
  Fail if two credentials have equal identity values or equal document hashes.
+ In hidden mode fail if any signature fails the suite's rule on $m$ under
  the key of the corresponding issuer record.
+ Under open issuers fail if records with the same verification method `id`
  differ in `issuer` or key.
+ Form the authorization table by Table 5. Fail if it fails #rref("ZKVM-8").
+ Return $C$ in ascending lexicographic order of the document hashes, compared
  as unsigned byte strings.

#note[For an RDFC suite, the comparison of $m$ with the signed message admits a
  credential only when the issuer signed the canonical N-Quads of its credential graph,
  whose language tags are in lower case, so a credential record that the holder service
  forms from the converted graph keeps the signed bytes that G5 and G6 of
  #rref("ZKVM-24") recompute. Isomorphic credential graphs, which name one issuer
  (#rref("ZKVM-21")), then give equal canonical N-Quads under RDFC-1.0 with SHA-256, the
  byte comparison of #mreq("VCQ-DAT-5"), and so equal $e$. For the Merkle suite, whose
  leaves write language tags in lower case and blank nodes with the labels of RDFC-1.0,
  isomorphic graphs give the same increasing sequence of quad
  hashes and count (MRK-35), hence the same root and $e$ for any tree salts. The repeat
  test thus enforces #mreq("VCQ-DAT-5"). The second test
  makes the eligibility of a credential part of `Order`: a credential whose
  `created` value has a fraction of a second, which its cryptosuite accepts,
  ends in `CREDENTIAL_NOT_ADMITTED_ERROR` before `Evaluate` runs. Build Input
  Dataset applies the relevant limits of Tables 8 and 9 at its next step.]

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

The dataset text of $C$ has one line per quad: for each credential in the order of
$C$, and for each quad in the order of the canonical N-Quads, or with
`eddsa-sha256-merkle-2026` in ascending order of the leaves, the line consists of the
subject, the predicate and the object in the canonical form of N-Triples
#cite("RDF12-N-TRIPLES") with no `UCHAR` escape in any IRI, a datatype IRI or an IRI
inside a triple term included, and with the labels of #rref("ZKVM-30"), separated by single spaces
and followed by a space, a full stop and a line feed. A quad that two credentials share has
two lines. The canonical form of N-Triples writes every language tag in lower case, as
step 4 of Convert Payload (#msec("sec-conversion")) does.

A guest program evaluates the query over the graph whose triples are the lines of the
dataset text. This graph is the default graph of the input dataset
(#msec("sec-input")). A query that passes #rref("ZKVM-4") has no `GRAPH` pattern and no
dataset clause, so its answers over this graph are its answers over the input dataset, and
the method builds neither the named graphs nor the issuer graph (#mreq("VCQ-DAT-1")).

The issuance link (#mreq("VCQ-ISS-4")) follows the rule of #msec("sec-conversion") for
profiles that sign RDF: the guest input holds every quad of a credential, and G5, G6 and
G11 of #rref("ZKVM-24") use the same quads for the signed message and for the query.
#rref("ZKVM-21") states steps 4 to 6 of Convert Payload for these quads. The profile steps
and steps 1 to 3 concern the JSON document, which stays outside the guest program: the
holder service runs them, with the whole of Obtain Credential Graph, when it obtains the
credential graph, and the verifier relies on the issuer for them (@sec-zkvm-trust).

#rid("ZKVM-21")
`Order` and `Prove` #strong[MUST] fail for a credential in each of the following cases. Its credential
graph or its proof configuration has a quad in a named graph, a triple term or a literal
with a base direction. Its credential graph has a triple with the predicate `sec:proof`,
`sec:proofValue` or `vcq:verifiedIssuer`. The number of nodes of type
`cred:VerifiableCredential` in its credential graph, or the number of `cred:issuer` values
of that node, is other than one. That node has no `cred:credentialSubject` value. The
`cred:issuer` value differs from the issuer IRI of the row of the credential.

== Commit <sec-zkvm-commit>

Inputs: `request`\; `entry`\; `policy` (the resolved policy of #msec("sec-alg-policy"))\;
`mode`\; $C$ (the output of `Order`, with the issuer records)\; `salt` (32 bytes, of which
at least one is other than zero). Output: $k$ (32 bytes)\; or a failure.

#rid("ZKVM-28")
For credentials of the holder's choosing, a prover #strong[MUST] draw a new salt of 32 bytes
for each presentation, uniformly at random from a source fit for generating keys, and
#strong[MUST] draw again when all 32 bytes are zero. For an agreed dataset commitment it
#strong[MUST] use the salt of that commitment. `Commit` #strong[MUST] fail for a salt of 32
zero bytes.

#rid("ZKVM-22")
`Commit` #strong[MUST] return the in-proof digest of the concatenation of: the tag
`sparq:proved-evaluator:authenticated-rdf:eddsa-rdfc-2022:scoped-union:v5`, which is the
same for every suite; the policy digest (#rref("ZKVM-15")) for the authorization table
that Table 5 forms from `policy` and the issuer records, `mode`, and the suite and limits of
`entry`; the salt; `u32le` of the length of
$C$; and, for each credential of $C$ in order, its document hash followed by its
configuration hash.

The #dfn[committed data] of $C$ (#mreq("VCQ-STM-3")) are, for each credential in the
order of $C$, its credential graph as the input of its document hash $d$ and its proof
configuration as the input of its configuration hash $c$: the canonical N-Quads of the
graph with an RDFC suite, and with the Merkle suite its quads: MRK-15 and MRK-17 compute
the root from the ordered quad hashes, and MRK-18 computes $m$ from the member name, the
tree salt, the number of quads, the root and $c$. They cover whole credentials
and, through `cred:issuer` (#rref("ZKVM-21")), the issuer IRI of each. Of an issuer
record they fix the signed message and, through the proof configuration, the verification
method\; the key enters through the authorization table of the policy digest. The
commitment omits the issuer signatures and the JSON documents from which the profile
obtained the graphs. The hashes that encode or digest the committed data are the in-proof
hash of #rref("ZKVM-22"), SHA-256 as the configuration hash, and for $d$ SHA-256 with an
RDFC suite and with the Merkle suite the quad hash, the inner-node hash and the
signed-message hash of MRK-15, MRK-17 and MRK-18 of #cite("ZK-MERKLE-CRYPTOSUITE").

Of the values that derive from the request, `Commit` reads the resolved policy and the
`parameters` of `entry` alone (#mreq("VCQ-STM-3")). Its value
depends on the signature mode, the suite, the evaluation limits, the authorization table
and the in-proof hash, so a request with an agreed dataset commitment repeats these values
(#mreq("VCQ-REQ-20")).

For the same salt, canonical documents and canonical proof configurations, $k$ equals the
full-disclosure commitment of #cite("ZKSPARQL-DISCLOSURE") under the further conditions of
the section Commit of that document: the suite of the entry is the cryptosuite of the disclosure configuration\; the
mode is hidden\; the two entries have the same effective in-proof hash\; every evaluation limit
has its largest value, which makes the limits text the string `EVALUATION` of that
section\; and both methods derive the
same key table from the request, which holds when every trust requirement that lists a key
of the suite's key type names `vcq:DataIntegrityRdfc`.

== EncodeResult, DecodeResult and the expected journal <sec-zkvm-statement>

The statement $x$ is the record in #msec("sec-statement"). Its `result` holds
the bytes of `CanonicalResult` from #msec("sec-canonical-result"). For ASK
and SELECT these are canonical JSON bytes. For CONSTRUCT they are canonical
N-Quads of the result as a default graph.

The result member of a journal is one of three alternatives. Alternative 0
carries a list of strings `vars`, an order word and a list of tuples,
each a list of optional strings with one position per variable. Alternative 1
carries one boolean. Alternative 2 carries one string.

*EncodeResult.* `EncodeResult(request, entry, r)` returns the bytes of the word
encoding of one result member. Fail if the canonical-result bytes $r$ cannot
be read for the query form.

+ For ASK return alternative 1 with the value of `boolean` in $r$.
+ For CONSTRUCT return alternative 2 with the UTF-8 string of $r$.
+ For SELECT take `vars` from `head.vars`. Read `results.bindings` in order as
  solutions binding variables to RDF terms.
+ If any solution binds a blank node, build the result table.
  - For each distinct such blank node $b$ create a fresh blank node $v_b$.
    Add the triple ($v_b$, `t:type`, `t:Value`). Allocate the `value<n>`
    labels of Table 8 in solution order, then `vars` order within a solution.
  - Number the solutions $i = 0, 1, ...$ in the order read and the positions
    $j = 0, 1, ...$ in `vars`. Write $i$ and $j$ in decimal digits without
    leading zeros, in labels, in IRIs and in literals.
  - For each solution $i$, including each occurrence of a repeated solution,
    create a fresh blank node $r_i$ labelled `row<i>`. Add ($r_i$, `t:type`,
    `t:Row`). For an ordered SELECT add ($r_i$, `t:index`, $i$ as an
    `xsd:integer` literal).
  - For each binding at position $j$, add a triple with subject $r_i$,
    predicate the IRI `t:column` extended by $j$, and object the bound term,
    replacing a blank node $b$ by $v_b$.
  - Canonicalize by RDFC-1.0, retaining the issued blank-node labels. If
    `canonHashCalls` or `canonPermutationSteps` is exceeded, fail with a limit
    failure.
+ Form a tuple per solution in `vars` order. An unbound variable gives an
  absent string. A bound variable gives a cell, the canonical N-Triples
  string of its term with no `UCHAR` escape in any IRI, a datatype IRI or an IRI
  inside a triple term included, using `_:` followed by the canonical label of $v_b$
  for a blank node $b$.
+ For an unordered SELECT sort the tuples in ascending order, comparing
  positions in turn. Absence comes first, then cells in UTF-8 byte order.
  Preserve multiplicities.
+ Return alternative 0 with `vars`, word 1 for ordered or 0 for unordered,
  and the tuples.

*DecodeResult.* `DecodeResult(request, entry, bytes)` returns canonical-result
bytes or fails.

+ Read exactly one word-encoded result member. Fail on a malformed encoding
  or an alternative other than the one for the query form.
+ For alternative 1 return `CanonicalResult` of the ASK boolean. For
  alternative 2 read the string as N-Quads #cite("RDF12-N-QUADS"), and fail
  unless it holds at least one triple, all in the default graph. Compute
  `CanonicalResult` of that graph (#msec("sec-canonical-result")), with its
  language tags in lower case, and fail with a limit failure if
  `canonHashCalls` or `canonPermutationSteps` is exceeded. Fail unless the
  UTF-8 bytes of the string equal that canonical result. Return them.
+ For alternative 0 fail if `vars` differs from the main specification's
  list for the query, the order word differs from the one `EncodeResult`
  writes or any tuple length differs from the number of variables.
+ Read each tuple as a solution. An absent position leaves its variable
  unbound. Read each cell as a term, treating `_:` cells with the same label
  as the same blank node. Fail if any cell differs from its canonical
  N-Triples spelling with no `UCHAR` escape in any IRI.
+ For an ordered SELECT whose order conditions are all variables of `vars`, fail unless
  the solutions are in a canonical row order of #msec("sec-canonical-result"), the row-order
  test of Check Result (#msec("sec-alg-result")). For another ordered SELECT keep the order
  of the tuples: G11 and G12 of #rref("ZKVM-24") fix it for an accepted journal.
+ For an unordered SELECT sort the solutions into the canonical row order
  of #msec("sec-canonical-result"), preserving tuple order on ties.
+ Label the blank nodes `b0`, `b1`, … by first occurrence in solution order
  and then `vars` order. Return `CanonicalResult` of the resulting SELECT form.

The normal-form test of a result $r$ runs its round trip and compares the returned bytes
with $r$.

*Test the result limits.* Given `request`, `entry` and a canonical result $r$, report a
limit failure if $r$ exceeds `resultRows`, `canonQuads`, `canonInputBytes` or
`canonOutputBytes`, counted as Table 8 states. For SELECT the counts are taken on the
solutions of $r$ in their order, on the result table that `EncodeResult` builds from them
and on the cells that it writes\; for CONSTRUCT they are `canonQuads`, `canonInputBytes`
and `canonOutputBytes`, taken on the triples of the graph of $r$, on those triples written
as lines of the dataset text, each with its line feed, and on the bytes of $r$ (Issue 1
leaves open the labels of those lines for a graph with blank nodes).

Both tests propagate failures of `EncodeResult` and `DecodeResult`, preserving the
distinction between a limit failure and any other failure.

A failure of `EncodeResult` or `DecodeResult` raises `PROOF_CREATION_ERROR` where the
evaluation calls it, in step 6 of `Evaluate`. Where `Prove` calls
it at step 3, in the test of the result limits, in the normal-form test or through
#rref("ZKVM-23"), a limit failure
on the supplied result raises `RESULT_NOT_PROVABLE_ERROR` where that step refuses and
`PROOF_CREATION_ERROR` where it fails, and any other failure raises
`PROOF_CREATION_ERROR`.
If either operation fails at step 4 of `Verify`, `Verify` fails and the service raises
`METHOD_PROOF_ERROR` (#mreq("VCQ-MTH-10")).

#rid("ZKVM-32") `Evaluate` #strong[MUST] return on success only the normal form $r$ that
G12 of #rref("ZKVM-24") gives for the result.
`Verify` #strong[MUST] fail for a result outside normal form.

Two normal forms with the same encoding both equal the output of decoding
that encoding. Thus for a fixed request and entry `EncodeResult` is
#dfn[injective] on accepted results, meaning distinct accepted results have
distinct encodings (#mreq("VCQ-MTH-10")). Assurance is _assumed_ (Issue 2).

*Nonce.* The nonce of a request is $h$ under listed keys, and under open
issuers the in-proof digest of the tag of
`sparq:proved-evaluator:authenticated-rdf:open:v5` followed by $h$.

*Form the guest request.* Given `request`, `entry`, `mode` and an authorization
table, return a guest request record or failure.

+ Fail if the table fails #rref("ZKVM-8") or $h$ consists of 32 zero bytes.
+ Take the nonce of the request. Fail if it consists of 32 zero bytes.
+ Return the guest request of Table 10 with version 5, the query text, the
  dataset choice from `request.inputCommitment` and its presence, the entry's
  evaluation limits, the table, the entry's suite, mapping 0, `mode` and the nonce.

*Check the statement.* Given `request`, `entry` and $x$, fail if the query fails
#rref("ZKVM-4"), and fail unless $x$ is consistent with `request` and `entry`:
`x.request` has the digest $h$, `x.entry` is `entry`, the one entry of `request` whose
`method` is this method's IRI (#mreq("VCQ-REQ-14")), `x.policy` is the resolved policy of
`request` (#msec("sec-alg-policy")), `x.resultKind` is
`ResultKind(request, entry, x.signatureMode)`, in hidden mode `x.revealedRecords` is
empty, and in revealed mode the record at position $i$ of `x.revealedRecords`, counting
from 0, has `credentialIndex` $i$.

*Compute the expected journal.*

#rid("ZKVM-23") Given `request`, `entry` and $x$, the prover and verifier
component #strong[MUST] compute the expected journal by these steps. Failure
here or in result encoding or decoding propagates to the calling operation, a
limit failure as a limit failure.

+ Form the authorization table from `x.policy` under listed keys, or from
  `x.revealedRecords` under open issuers. In the latter case fail if records
  for one method `id` differ in `issuer` or key.
+ In revealed mode fail if any record's `securingMechanism` differs from the
  suite's profile, its `cryptosuite` differs from the suite's name or its
  `signedMessage` length differs from the length of $m$ for that suite.
+ Form the guest request with `x.signatureMode` and the table. Fail on error.
+ Set the signed messages to the empty list in hidden mode. In revealed mode
  take, in increasing `credentialIndex` order, each record's verification method
  IRI and `signedMessage`.
+ Fail if `x.result` is outside normal form.
+ Return the word-encoded journal of Table 10 with version 5, the guest
  request digest, `x.inputCommitment`, the dataset word for the guest
  request's dataset choice, the result member given by
  `EncodeResult(request, entry, x.result)` and the signed messages.

#table(
  columns: (1.3fr, 4fr),
  table.header([*Field of the statement*], [*Bound by*]),
  [`request`], [The guest request digest covers the nonce derived from $h$ and the query text itself. The service compares `requestDigest` with $h$, and step 3 of `Verify` compares `x.request` by its digest.],
  [`entry`], [The service takes the entry from the stored request (#mreq("VCQ-STM-5")), and step 3 of `Verify` requires `x.entry` to be that entry. The image ID selects a program and its hash. The backend selects the receipt check. The policy digest covers the suite string and limits text.],
  [`policy`], [Step 3 of `Verify` requires the resolved policy of the request. Listed keys — selected rows in the policy digest, remaining policy data through $h$. Open issuers — constant _open_ and rows derived from the records. The nonce construction distinguishes the forms.],
  [`inputCommitment`], [The dataset commitment in the journal. An agreed value also enters the guest request digest.],
  [`result`], [The journal result member and the normal-form test.],
  [`signatureMode`], [The mode in the policy digest and the presence of signed messages in the journal.],
  [`revealedRecords`], [Check the statement fixes the index of each record to its position. List length, method IRI and signed message in the journal. Step 2 of #rref("ZKVM-23") fixes profile and cryptosuite. Under open issuers the rows bind issuer and key. In hidden mode step 3 of `Verify` requires the empty list. Check Revealed Signature Records supplies the checked records. `signatureValue` and `controller` lie outside the statement.],
  [`resultKind`], [Step 3 of `Verify` requires the value that `ResultKind` returns, _exact answer_.],
)
Table 12: binding by field (#mreq("VCQ-STM-4"), #mreq("VCQ-STM-6")).
@sec-zkvm-binding gives the argument and its assurance.

== Evaluate and Prove <sec-zkvm-prove>

*Evaluate.* The holder service uses this additional operation to obtain the
result for consent. Its inputs are `request`, `entry`, `policy` (the resolved
policy), `mode`, the ordered credentials $C$ with their graphs, proof configurations, issuer records,
signatures and any Merkle tree salts, and the dataset salt. These credential
values and the dataset salt constitute the witness. Its outputs are canonical
result bytes $r$ and, where `Commit` succeeds, the commitment $k$\; or an error.

The #dfn[input conditions] of a guest input are G1 to G5, G7, G8 and G10 of
#rref("ZKVM-24"), in hidden mode the signature test of G6, and, where the guest request
has an agreed dataset commitment, the equality of G9.

In Create Answer Presentation (#msec("sec-alg-create")), use `Evaluate` for
the choice of result at step 8, with the salt of step 9, which step 8 permits.
Step 8 applies its result checks to $r$, including the size bound and the
requirement that `resultGraph` can carry a CONSTRUCT result, and raises the error that
`Evaluate` returns: `RESULT_NOT_PROVABLE_ERROR` for a refusal under #rref("ZKVM-7"), such
as a CONSTRUCT without triples, and `PROOF_CREATION_ERROR` for any other failure. Step 9 alone compares $k$
with an agreed commitment, and raises `INPUT_COMMITMENT_MISMATCH_ERROR` also
where `Evaluate` returned no $k$. The run of step 5 below therefore carries no
agreed commitment in its guest request: G9 of #rref("ZKVM-24") checks the computed
commitment against an agreed value only in the proving run. Where the agreed commitment matches, a run with it also passes the input
conditions, so by #rref("ZKVM-24") and G12 the two runs both refuse, or both publish the
same result member.

+ Run `Supports` and `EstablishKey`. On failure raise `PROOF_CREATION_ERROR`.
+ Let $k$ be `Commit` for `policy`, `mode`, $C$ and the salt, and leave $k$
  absent when `Commit` fails.
+ Form the Table 10 credential records with Table 11 proof bytes. For RDFC
  documents and proof configurations use canonical N-Quads. For Merkle
  documents use the leaf order, labels and IRI spelling of #rref("ZKVM-18"). On failure,
  a violation of #rref("ZKVM-9") or #rref("ZKVM-21"), or an exceeded
  capacity, raise `PROOF_CREATION_ERROR`.
+ Form the guest request as in @sec-zkvm-statement with the Table 5 rows
  sorted by verification method IRI in ascending UTF-8 byte order and the
  dataset choice for holder-chosen credentials, also where the request has
  `inputCommitment`. Encode the guest request, credential records in $C$
  order and salt as the guest input. Where `Commit` failed at step 2, encode instead a
  temporary salt of 32 bytes, drawn uniformly at random with at least one byte other than
  zero, and leave $k$ absent for step 9 of Create Answer Presentation. On failure or violation of #rref("ZKVM-18")
  raise `PROOF_CREATION_ERROR`.
+ Call `Execute` on the approved file and this input. If execution exceeds
  the prover's local bound for a run, raise `PROOF_CREATION_ERROR`. For an
  abnormal end raise `RESULT_NOT_PROVABLE_ERROR`. After Build Input Dataset
  and steps 1 to 4, the remaining refusals of an approved guest are the cases
  of #rref("ZKVM-7").
+ Let $r$ be `DecodeResult` of the journal's result member for this request
  and entry. On failure, a result outside normal form, one that fails the test of the
  result limits, which G12 of #rref("ZKVM-24") excludes, or a journal dataset
  commitment different from a present $k$, raise `PROOF_CREATION_ERROR`.
+ Return $r$, with $k$ where it is present.

*Prove.* Create Answer Presentation calls `Prove(request, entry, x, witness)`
after the consent decision. It returns method proof bytes, a refusal or a
failure. Create Answer Presentation raises `RESULT_NOT_PROVABLE_ERROR` for a
refusal and `PROOF_CREATION_ERROR` for a failure (#msec("sec-alg-create"),
step 12). The method takes no release approval (#msec("sec-operations")).

+ Check the statement (@sec-zkvm-statement). Fail on error. Recreate the guest
  input by steps 1, 3 and 4 of `Evaluate` with the witness, `x.policy`
  and `x.signatureMode`, with the salt of the witness encoded unchanged, and with the
  dataset choice that `request.inputCommitment` gives (@sec-zkvm-statement). Fail on error. Fail if
  the guest input fails one of the input conditions.
+ Call `Execute` on the approved file and this input. Fail if the run exceeds
  the prover's bound. On an abnormal end, which after the previous step is a case of
  #rref("ZKVM-7"), apply #mreq("VCQ-ANS-6") to the result of $x$ by this rule: refuse
  where $C$ meets case 2, where some evaluation of the query over the graph of the dataset
  text gives that result or where every evaluation meets a case of #rref("ZKVM-7"), and
  fail otherwise.
+ Test the result limits of `x.result` (@sec-zkvm-statement). On a limit failure, which is
  case 1 of #rref("ZKVM-7") for the result of $x$, apply the rule of step 2\; fail on any
  other failure. Run the normal-form test of `x.result`. On a limit failure, also case 1
  for that result, or where its round trip succeeds and returns other bytes, apply the
  rule of step 2\; fail on any other failure. Compute the expected journal $J$ by
  #rref("ZKVM-23"), and fail on error. Fail if the journal differs from $J$ in a byte
  outside the result member. Where the result member differs, the approved program
  completed its evaluation with another result: apply the rule of step 2.
+ With development mode disabled, call `ProveRun` on the approved file and this
  input. Fail on error or if the run exceeds the prover's bound.
+ Call `VerifyReceipt` with the image ID in the entry and the receipt. Fail on
  error or on any byte difference between the receipt journal and $J$.
+ Serialize the receipt according to #rref("ZKVM-13"). Fail on serialization
  error or if the result exceeds the size limit.
+ Return the serialized bytes.

#issue(14)[
  *Error precedence.* This document does not fix which error a step reports where a case
  of #rref("ZKVM-7") on credentials and another failure hold at once. Case: an admitted
  query with `EXISTS` or `NOT EXISTS`, a credential graph of $C$ with a blank node (case 2),
  ample limits, and a guest program file that the prover obtains at step 3 of
  #msec("sec-alg-create") and can no longer obtain after step 7. Step 1 of `Evaluate`
  repeats `EstablishKey`, whose step 3 fails, so step 8 raises `PROOF_CREATION_ERROR`
  where case 2 is assigned `RESULT_NOT_PROVABLE_ERROR`\; a direct call of `Prove` with an
  otherwise valid statement and that witness fails at step 1 where #mreq("VCQ-ANS-6")
  refuses. Vector: both calls with access to the file lost, with no `Execute` call and, in
  Create Answer Presentation, no `decide` call. Either a test of case 2 at the start of
  step 1 of both operations, before `EstablishKey`, or a statement that the failure of
  `EstablishKey` comes first, with this vector, closes this issue.
]

== The conditions on a guest program <sec-zkvm-relation>

#rid("ZKVM-24")
A guest program #strong[MUST] end normally and publish a journal $J$ only when the
conditions G1 to G10 and G12 hold for its input and $J$ and, for a query that passes
#rref("ZKVM-4"), G11 holds. For an input whose query passes #rref("ZKVM-4") it
#strong[MUST] decide in the following order.

+ If one of the input conditions (@sec-zkvm-prove) fails, end abnormally and publish
  nothing.
+ Otherwise, if a case of #rref("ZKVM-7") applies, end abnormally and publish nothing.
+ Otherwise end normally and publish the journal $J$ that G6, G9, G11 and G12 describe.

Once the input conditions hold, the guest program #strong[MUST] choose the candidate
result $R$ and the order of its solutions, and decide whether a case of #rref("ZKVM-7")
applies, by one evaluation procedure of its own that it applies to the query, the dataset
text and the evaluation limits alone.

/ G1, input: The input meets #rref("ZKVM-18"), its version is 5, its suite is a row of
  Table 4, and that suite has the signature mode of the input.
/ G2, request: The nonce and the salt each contain a non-zero byte. The evaluation limits
  meet #rref("ZKVM-12"). The authorization table has from 1 to 16 rows with pairwise
  different verification method IRIs, the issuer IRI and the verification method IRI of
  each row have at most 512 bytes in UTF-8, and each key is valid for the suite
  (#rref("ZKVM-8")). The conditions of #rref("ZKVM-8") that depend on the form of
  issuer policy are tested where that form is known, in `Order`, in forming the guest
  request and in #rref("ZKVM-23"), and the policy digest in the guest request digest fixes
  the rows that they tested.
/ G3, sizes: There are from 1 to 4 credentials. Each has proof bytes of the length that
  Table 11 gives, and the credentials are within capacities 4 to 14 of Table 9, where the
  quads of a string are counted as its lines.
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
  (#rref("ZKVM-6")). $R$, with the order of its solutions, is the one that the evaluation
  procedure above gives.
/ G12, journal: $J$ has the version 5, the digest of the guest request of the input
  (#rref("ZKVM-16")), the dataset member for that request, and a result member. For a query
  that passes #rref("ZKVM-4"), with $f$ and $r$ as case 1 of #rref("ZKVM-7") defines them
  for $R$, $r$ is in normal form, $f$ and $r$ pass the test of the result limits
  (@sec-zkvm-statement), and the result member is
  `EncodeResult` of $r$, so that it too depends on the input only through the query, the
  dataset text and the evaluation limits.

`Evaluate`, `Prove` and `Verify` test #rref("ZKVM-4") before they use a guest program, so
no accepted method proof depends on the result that a guest program computes for another
query.

== Verify <sec-zkvm-verify>

Verify Answer Presentation (#msec("sec-alg-verify")) calls
`Verify(request, entry, x, proof)` with the statement and decoded method proof
bytes. The operation returns `ok` or failure. The service raises
`METHOD_PROOF_ERROR` on failure. `Verify` takes no verifier environment
(#msec("sec-operations")): the image ID comes from the entry, and the verifier parameters
of the backend are those of its pinned version (Table 6).

+ If `proof` exceeds 16777216 bytes, fail before parsing.
+ Parse `proof`. Fail for any violation of #rref("ZKVM-13").
+ Check the statement (@sec-zkvm-statement). Fail on error.
+ Compute the expected journal $J$ by #rref("ZKVM-23"). Fail on error.
+ Call `VerifyReceipt` for the selected backend with the image ID encoded
  by `entry.verificationKey` and the parsed receipt. Fail on error.
+ If the returned journal differs from $J$ in length or in any byte, fail.
+ Return `ok`.

#rid("ZKVM-25") At step 5 the verifier component #strong[MUST] use the key of
the entry in the stored request for which `EstablishKey` returned `ok` before
the verifier service sent the request.

= Security Considerations <sec-zkvm-security>

This section is non-normative, except for @sec-zkvm-trust, which is the declaration of row
6 of Table 1. Each claim carries an assurance word of #mreq("VCQ-MTH-6").

== What the verifier has to trust <sec-zkvm-trust>

The verifier relies on the following parties and properties.

- The operator approving the guest program establishes that the code implements
  #rref("ZKVM-24"), including the order of its decision and the refusals of
  #rref("ZKVM-7"). A receipt covers execution of the identified program.
- The selected backend provides B1, B3 and B4 for the pinned version. The
  compiler, receipt verifier, parameters and accepted control identifiers
  are trustworthy. For Groth16, the verification circuit implements the
  succinct receipt check and the setup meets the condition in Table 6.
- SHA-256 resists collisions and the issuer's signature scheme resists
  #dfn[forgery], the creation of a valid signature on a new message by a party
  lacking the signing key.
  The image ID identifies the approved program.
- Each #dfn[accepted issuer] signs a credential graph and a proof configuration only
  when they come from a secured credential for which Obtain Credential Graph
  (#mreq("VCQ-ISS-1")) succeeds under the profile of the suite. An accepted issuer is the
  issuer of a row of the resolved policy under listed keys, and under open issuers an
  issuer that the issuer decision of #mreq("VCQ-AUT-5") accepts, at step 14 of Verify
  Answer Presentation (#msec("sec-alg-verify")). This #dfn[issuer premise] supplies, for
  each graph and configuration authenticated under the key of an accepted issuer, a
  secured credential that the profile admits, with its issuer record. Under open issuers
  it says nothing about a key before that decision. Each accepted issuer is also trusted
  for the content that the verifier uses.
- The verifier's service performs the checks in @sec-zkvm-soundness, including
  its own decision on open issuers.

Privacy additionally depends on B2 and the salt conditions in @sec-zkvm-pq.

== Soundness and completeness <sec-zkvm-soundness>

*Soundness.* Suppose Verify Answer Presentation returns `verified` true, the
program meets #rref("ZKVM-24") and B1 and B3 hold. Except in the event of a knowledge
error, a SHA-256 collision or a signature forgery, the following argument gives
a witness satisfying S1 through S4 of #msec("sec-statement")
(#mreq("VCQ-STM-1")).

+ *Recover the run (assumed).* The service selected the stored entry and
  `Verify` succeeded. B1 gives a guest input for that image. B3 and step 6 of
  `Verify` give equality with the expected journal. By @sec-zkvm-binding the
  input uses the intended guest request, up to table order.
+ *Authenticate the credentials and identify the commitment (assumed).*
  G1 through G10 give the graphs and configurations, their order, distinctness,
  limits and association with rows. G5 and G7 connect every credential's quads
  to its issuer and signed message. In hidden mode G6 supplies the signature
  check. In revealed mode G6 matches each record by index and the service
  verified the signature on that message in Check Revealed Signature Records
  (#msec("sec-alg-records")) before it called `Verify`. Under the issuer
  premise of @sec-zkvm-trust each authenticated graph and configuration comes
  from a secured credential for which Obtain Credential Graph succeeds under the
  profile of the suite. Step 5 of `Supports` found that profile named by a trust
  requirement and the name of the suite in the request's `cryptosuite` list. G8 makes the
  credentials pairwise different (@sec-zkvm-order). Under listed keys G4 and G6
  give each credential a row of the resolved policy with its issuer,
  verification method and key (#mreq("VCQ-AUT-1")). In revealed mode the records
  that Check Revealed Signature Records checked, and that step 2 of
  #rref("ZKVM-23") and the journal fix as Table 12 shows, are the projections of
  those issuer records\; in hidden mode step 3 of `Verify` requires the empty
  list. This gives S1. G9 identifies the commitment as `Commit` for that same
  $C$ and salt, giving S2.
+ *Identify the answer and bounds (assumed).* Step 3 of `Verify` makes G11
  applicable. The graph of G10 gives the input dataset's answers for this
  query. G11, G12 and the normal-form test make the presented result a
  canonical result of the exact answer (S3). The guest's limits and Check
  Result (#msec("sec-alg-result")) give S4, including `maxResultSize`.
  Step 1 of `Supports` excludes requests for further credential checks.

*The method claim at step 13.* #mreq("VCQ-MTH-3") asks that `Verify`, with the service
checks before it, establish the relation, at step 13 of Verify Answer Presentation. Under
listed keys the argument above holds there, because the issuer premise covers every row of
the resolved policy. Under open issuers each signature has verified at step 13 under a key
that the holder supplies, and G7 applies steps 4 to 6 of Convert Payload
(#rref("ZKVM-21")) to the quads from which G5 computes the signed message. The authenticated-quads shortcut of
#msec("sec-conversion") starts from the quads of a secured credential and so does not show
that one exists, and the issuer premise does not yet cover the key. Under open issuers
this method therefore claims at step 13 the parts of S1 to S4 that the argument above
derives from the quads, the configurations and the records, and leaves open that a secured
credential gives those quads under that key, which #mreq("VCQ-AUT-1") needs (Issue 2).

Under open issuers the service accepts a presentation only after the issuer decision
of #mreq("VCQ-AUT-5"), which it makes after `Verify` and before Accept
(#msec("sec-alg-verify"), #msec("sec-alg-accept")). That decision is a further condition
for accepting an open-issuer presentation, beyond S1 to S4 and what `Verify` establishes
(#mreq("VCQ-MTH-3")). From it on, the issuer premise covers the key, and the argument
above gives S1 in full.

*#dfn[Completeness].* An honest holder can obtain acceptance for an admitted
answer under the following conditions. Consider a statement and a witness under the
premises of #mreq("VCQ-STM-2"), among them, where the request has `inputCommitment`, that
`x.inputCommitment` equals it, which G9 makes a direct `Prove` compare. Both parties
approve the same program, the selected mode is listed, and the prover and the verifier
component both implement the combination of #rref("ZKVM-3") with that mode, so that
`ResultKind` returns _exact answer_ at both (#rref("ZKVM-5"), #mreq("VCQ-REQ-15")). The approved program alone evaluates the query, so
its handled datatypes and comparison rules are those of both parties, as the premise of
#mreq("VCQ-STM-2") on recognized datatypes requires\; this document does not list them
(Issue 11). This argument reads the premise that $R$ has an evaluation outside the closed
list as one about the evaluation of the approved program (Issue 13). Each
credential passes `Order`, which tests #rref("ZKVM-9") and #rref("ZKVM-21"). In
particular the strict signature test of #rref("ZKVM-29") limits hidden mode
even where the issuing cryptosuite accepts a wider class of signatures. The
canonical form that the method accepts is the normal form of G12 (Table 1, row 10),
and the declared limits on execution are the capacities and evaluation limits
of Tables 8 and 9 and the prover's local bound on a run, whose declaration this
document leaves open (Issue 12).

+ *Obtain the answer (assumed).* Within the capacities, evaluation limits and
  prover's run bound and outside #rref("ZKVM-7"), the input of `Evaluate`
  gives a normal run and a normal-form result. Its commitment is
  `x.inputCommitment`, which by the premise equals any agreed commitment.
+ *Obtain acceptance (assumed).* For that result and witness `ProveRun`
  produces a verifying receipt with the expected journal. Within the proof
  and presentation size bounds, `Verify` accepts. Under the service premises of
  #mreq("VCQ-STM-2"), the service accepts.

Testing of `EncodeResult` and the normal-form test, and production of a receipt
for this revision's program, remain outstanding.

#issue(2)[
  The soundness and injectivity arguments await independent review and
  machine checking. The service-level error bound is open and conformance of
  the guest remains an implementation task. Closing this issue requires a
  reviewed proof for the service with a bound adding the B1 knowledge error
  to the advantages for SHA-256 collision finding and signature forgery,
  reviewed proofs for the encodings, reviewed arguments for the two assumed
  steps of completeness and for commitment hiding, and an audit of a
  conforming guest. Replay resistance (Table 13, note (n)) rests on a challenge store
  shared by all instances of the verifier service that performs Accept as one indivisible
  operation (#mreq("VCQ-ALG-13")). A reviewed argument that a store does so under
  concurrent calls, and raises `CHALLENGE_STORE_ERROR` for an unconfirmed outcome, closes
  that part. Under open issuers the implication from acceptance at step 13 of Verify
  Answer Presentation to a secured credential for which Obtain Credential Graph succeeds
  under the key that the holder supplies is missing (@sec-zkvm-soundness), and
  #mreq("VCQ-MTH-3") lets no trust assumption rest on the issuer decision of step 14. G4, G5 and
  G7 admit configurations that the profile refuses: a verification method
  `https://example.org:70000/key`, whose port the IRI grammar admits and a URL parser
  rejects, passes all three. An argument that every input that passes the checks through
  step 13 comes from such a credential, naming the check that enforces each condition of
  the profile, with negative vectors that those checks reject, among them that
  verification method, closes that part. Where the implication fails, a version that
  requires further evidence for the affected combinations, or removes them, closes it.
]

#issue(9)[
  #mreq("VCQ-STM-2") takes as premise the canonical form that the method accepts, here the
  normal form $r$ of G12 of #rref("ZKVM-24"). Take `SELECT ?x ?y WHERE { ?x <urn:p> ?y }`
  with two solutions, one binding the same blank node to both variables and one binding that
  node and a second blank node. Both orders of the two solutions are canonical row orders
  with first-occurrence labels, and only one of them is in normal form. With `ORDER BY ?x`
  both are in normal form, and G12 selects the one that keeps the guest's order. The
  completeness argument needs that for every answer the form $r$ of G12 is in normal form,
  for which this document gives no argument. Case 1 of #rref("ZKVM-7") counts the result
  limits on both $f$ and $r$, whose orders of tied solutions can differ, so $r$ need not fit
  where $f$ fits\; the open question is the round trip alone. That
  argument, and vectors with both orders of tied solutions, close this issue.
]

#issue(12)[
  The prover's local bound on a run decides between a result and `PROOF_CREATION_ERROR`
  in `Evaluate` and `Prove`, and it is a premise of completeness. This document leaves
  open which resource of an execution the bound counts, by which rule, and whether one
  bound covers both `Execute` and `ProveRun`, so a reader cannot tell whether a failed run
  falls inside the premise. A requirement that a prover declare the resource, the counting
  rule and the scope before it runs `Evaluate`, with vectors at the bound, closes this
  issue.
]

#issue(13)[
  #mreq("VCQ-ANS-6") requires a refusal when some evaluation of the query gives the result
  and every such evaluation meets a listed case, and #mreq("VCQ-STM-2") covers each result that has an
  evaluation outside the list. Cases 3, 4, 5, 7 and 9 of #rref("ZKVM-7") are tested on the one
  evaluation that the approved program performs, and this document leaves the order of that
  evaluation open. Let $a$ be $2^62$. #cite("SPARQL12-QUERY") §18.6.1.3 adds the first
  member of a list to the sum of the rest. Over the list $[-a, a, a]$ this computes
  $a + a$, which leaves the integer range of case 3, and over $[a, a, -a]$ it computes
  $a + (-a)$ and stays within it. A `SUM` over these three values thus succeeds or is
  refused according to the order in which the guest lists them, so the method can refuse a
  result that another evaluation reaches, and the completeness argument does not cover it.
  Steps 2 and 3 of `Prove` refuse or fail a supplied result by whether some evaluation of
  the query gives it or every evaluation meets a case, and this document gives no
  procedure that decides these over the evaluations that #cite("SPARQL12-QUERY") permits.
  A procedure for those decisions, and either a definition of these cases
  that holds for every evaluation giving the result, or a reading of #mreq("VCQ-ANS-6"),
  decided in the main specification, under which a method that fixes its evaluation
  (#mreq("VCQ-ANS-4")) lists cases of that evaluation and decides a direct call of `Prove`
  by it, together with a statement of the guest's order of evaluation, vectors for the two
  lists and the direct calls of Appendix A with the outcomes that reading gives, close this
  issue. Step 2 of `Prove` in #cite("ZKSPARQL-TEE") applies the same rule to a supplied
  result (its Issue 6), so one procedure for those decisions serves both methods.
]

*Issuer attribution.* Under the S1 argument (assumed), each matched triple
comes from a credential of some accepted issuer. For listed keys this is an
issuer in the table. For open issuers it is an issuer revealed in the statement.
The default graph merges their triples. G7 authenticates `cred:issuer` on the
credential root alone. Elsewhere the predicate expresses issuer-supplied
content. With several accepted issuers, one can name another in such a triple,
and a join can combine their claims. A verifier requiring one issuer's claim
can use `IssuerKeys` naming that issuer alone or choose a method supporting
the issuer graph of #msec("sec-input").

#issue(6)[
  Attribution of a match to a particular credential remains open. A version
  that builds a named graph per credential and the `vcq:verifiedIssuers`
  graph in the guest, and admits `GRAPH` patterns over them in
  #rref("ZKVM-4"), would let a query join a match to its verified issuer.
]

== Binding, freshness and possession <sec-zkvm-binding>

Binding asks whether one accepted receipt could serve two different
statements. Each step below is _assumed_ (Issue 2).

+ B3 fixes the image and the entire journal under collision resistance.
  At each declared type the word encoding has a unique reading. The type
  fixes member order and widths, and words for lengths, alternatives and
  presence delimit the remaining members.
+ Each digest input of #rref("ZKVM-15"), #rref("ZKVM-16") and
  #rref("ZKVM-22") has its own tag. A fixed width, a frame or a preceding
  count delimits each part. The suite string fixes key length. The optional
  mode frame is distinguishable from the first fixed capacity. Sorting by
  distinct verification method IRIs encodes exactly the table as a set.
  Thus equal digests give equal inputs at those types unless SHA-256 collides.
+ The open-issuer nonce input starts with the open-issuer tag, a byte form
  distinct from the canonical N-Quads hashed to compute $h$. Obtaining the
  same nonce across the two policy forms requires a collision. Within one
  form the nonce fixes $h$ under the same assumption.
+ The normal-form test fixes the canonical result for this request and
  entry. Check Revealed Signature Records orders the records, and the policy
  and journal fix the values of their statement fields as shown in Table 12.

Consequently two statements accepted with one receipt agree on every field
in Table 12 or yield a collision. The request digest covers the method IRI
and the entry as received, including the configuration. Changing the selected
configuration therefore invalidates the binding to the stored request.

Freshness comes from the challenge and its single use at Accept
(#msec("sec-sec-replay")). The nonce is determined by $h$. A recipient can
forward a presentation, and a party can arrange for another party to prove
the run. Acceptance establishes the existence of a witness subject to
@sec-zkvm-soundness. Possession by the presenter after the request and the
presenter's identity remain outside that conclusion. In hidden mode acceptance entails
access to each issuer signature: B1 extracts from a successful producer a guest input that
meets G6, whose proof bytes hold a valid issuer signature for each credential, except with
the knowledge error (assumed, Issue 2). In revealed mode the presentation shows the
signatures.

== Resource exhaustion <sec-zkvm-limits>

`Verify` bounds the proof length before parsing. The request's presentation
bound, the capacities and the two work limits, which `EncodeResult` applies to a SELECT
result table and `DecodeResult` to a CONSTRUCT graph, bound the work for the expected
journal, subject to Issue 1. Each call makes at most one
receipt check. For a fixed backend its work comprises a backend-specific
constant and hashing the journal, whose length the proof limit bounds.

The prover checks the guest input length before starting, applies the capacities
and evaluation limits and sets its own bound on a run (Issue 12). These limits bound
individual inputs and operations. Operators also need a policy for repeated
requests.

== Key and parameter handling <sec-zkvm-keys>

A holder allowed to supply an unapproved image ID could select a program
that writes the expected journal for unsigned credentials. `EstablishKey` ties the key to the operator's approval before the
request goes out. Disabling development mode at build time, where supported,
also keeps placeholder receipts out of the production verifier.

== Cryptographic agility and lifetime <sec-zkvm-agility>

@sec-zkvm-suite-registry and @sec-zkvm-backends give the version rules.
A new guest satisfying the same conditions needs a new approval and entry.
Its image ID can change with the build even for unchanged source.

Record the time of verification separately. A receipt carries evidence of
execution alone. If a soundness assumption fails, receipts first verified
afterwards lose their assurance. If a hiding assumption fails, a recorded
presentation may disclose more while its proof remains valid.

== Security against classical and quantum adversaries <sec-zkvm-pq>

Table 13 uses the adversaries of #msec("sec-adversaries"), including a party
that records receipts now and analyzes them later with a quantum computer.
Read the panel of the selected backend and the column pair of the selected
suite. A property holds for a configuration only to the extent that
every step it needs holds. In particular, soundness of the answer needs B1,
issuer authenticity and binding.

Each cell of Table 13 gives an outcome and a note. _Holds_ marks a consequence of the
specified procedures, _Assumed_ a step that rests on a stated assumption, _Open_ a missing
argument, _Fails_ a known way to defeat the property, and _n/a_ a signature mode that the
suite lacks (Table 4). Each note gives the reason, the references and, where the cell
claims the property, the assurance word of #mreq("VCQ-MTH-6") with the issue that records
the step. The analysis of the selected parameters is outstanding (Issue 3), and Issue 2
covers a bound on the method's error.

A #dfn[random oracle] models a hash as a random function that gives the same
answer each time it receives the same input. In the quantum version the
adversary can query it on a superposition of inputs. The #dfn[generic bilinear group model] gives the adversary
access to group operations and the pairing through abstract interfaces, hiding
details of the representation of group elements. A #dfn[discrete logarithm]
is the scalar that generates a given group element from a known base.

#[
#set text(size: 8.5pt)
#table(
  columns: (2.3fr, 1fr, 1fr, 1fr, 1fr, 1fr, 1fr),
  inset: 3pt,
  table.header([*Property*],
    table.cell(colspan: 2)[*Suite 0*], table.cell(colspan: 2)[*Suite 1*],
    table.cell(colspan: 2)[*Suite 2*],
    [], [Classical], [Quantum], [Classical], [Quantum], [Classical], [Quantum]),

  table.cell(colspan: 7)[*Backend: succinct receipt*],
  [B1. Knowledge soundness], [Assumed (a)], [Assumed (b)], [Assumed (a)], [Assumed (b)],
    [Assumed (a)], [Assumed (b)],
  [B2. Privacy of the execution], [Open (c)], [Open (c)], [Open (c)], [Open (c)],
    [Open (c)], [Open (c)],
  [Issuer authenticity], [Assumed (d)], [Fails (e)], [Assumed (d)], [Fails (e)],
    [Assumed (d)], [Fails (e)],
  [Content hiding in revealed mode], [Fails (f)], [Fails (f)], [Assumed (g)],
    [Assumed (g)], [n/a (h)], [n/a (h)],
  [Statement and commitment binding], [Assumed (i)], [Assumed (j)], [Assumed (i)],
    [Assumed (j)], [Assumed (i)], [Assumed (j)],
  [Commitment hiding], [Assumed (k)], [Assumed (l)], [Assumed (k)], [Assumed (l)],
    [Assumed (k)], [Assumed (l)],
  [Unlinkability, hidden mode, fresh salts], [Open (m)], [Open (m)], [Open (m)],
    [Open (m)], [Open (m)], [Open (m)],
  [Replay resistance], [Holds (n)], [Holds (n)], [Holds (n)], [Holds (n)], [Holds (n)],
    [Holds (n)],
  [Answer soundness, S1 to S4], [Assumed (o)], [Fails (p)], [Assumed (o)], [Fails (p)],
    [Assumed (o)], [Fails (p)],

  table.cell(colspan: 7)[*Backend: Groth16 receipt*],
  [B1. Knowledge soundness], [Assumed (q)], [Fails (r)], [Assumed (q)], [Fails (r)],
    [Assumed (q)], [Fails (r)],
  [B2. Privacy of the execution], [Assumed (s)], [Assumed (t)], [Assumed (s)],
    [Assumed (t)], [Assumed (s)], [Assumed (t)],
  [Issuer authenticity], [Assumed (d)], [Fails (e)], [Assumed (d)], [Fails (e)],
    [Assumed (d)], [Fails (e)],
  [Content hiding in revealed mode], [Fails (f)], [Fails (f)], [Assumed (g)],
    [Assumed (g)], [n/a (h)], [n/a (h)],
  [Statement and commitment binding], [Assumed (i)], [Assumed (j)], [Assumed (i)],
    [Assumed (j)], [Assumed (i)], [Assumed (j)],
  [Commitment hiding], [Assumed (k)], [Assumed (l)], [Assumed (k)], [Assumed (l)],
    [Assumed (k)], [Assumed (l)],
  [Unlinkability, hidden mode, fresh salts], [Assumed (u)], [Assumed (u)], [Assumed (u)],
    [Assumed (u)], [Assumed (u)], [Assumed (u)],
  [Replay resistance], [Holds (n)], [Holds (n)], [Holds (n)], [Holds (n)], [Holds (n)],
    [Holds (n)],
  [Answer soundness, S1 to S4], [Assumed (o)], [Fails (p)], [Assumed (o)], [Fails (p)],
    [Assumed (o)], [Fails (p)],
)
]
Table 13: security by configuration, in one panel per backend. Suites 0, 1 and 2 are the
rows of Table 4, each with the in-proof hash SHA-256 (#rref("ZKVM-34")). A quantum
adversary can defeat issuer authenticity in every registered configuration and hence
soundness of the answer as a whole.

/ (a): The hash-based argument relies on a random oracle and the conjectures of
  #cite("RISC0-SECURITY"). #cite("STARK") treats the family, and the pinned parameters
  await analysis. Assurance: assumed (Issue 3).
/ (b): As (a), on weaker grounds: quantum random-oracle techniques #cite("QROM-ARGS")
  remain to be applied to this recursion, and quantum collision finding #cite("BHT")
  reduces the margin. Assurance: assumed (Issue 3).
/ (c): The publisher describes zero knowledge of succinct receipts as a design goal, and
  no argument covers the recursive proof (Issue 3). Recorded receipts remain available for
  later analysis.
/ (d): Ed25519 #cite("ED25519-SEC") for suites 0 and 1, and ECDSA over P-256
  #cite("VC-DI-ECDSA") for suite 2, resist forgery. G6 checks the signature in hidden mode
  and the verifier service in revealed mode. Assurance: assumed (Issue 2).
/ (e): A quantum adversary can recover the signing key of every registered suite
  #cite("SHOR"). The ML-DSA-44 member targets this adversary and would need its own row
  of Table 4.
/ (f): The signed message exposes the unsalted document hash $d$, so a verifier can test
  guessed content by direct comparison. The comparison needs no quantum computation.
/ (g): The argument assumes a fresh, unpredictable tree salt for each credential and
  models SHA-256 as a random function (MRK-18, MRK-26 of #cite("ZK-MERKLE-CRYPTOSUITE")).
  Against a quantum adversary the search margin is reduced #cite("GROVER"). Assurance:
  assumed (Issue 2).
/ (h): Suite 2 has hidden mode alone.
/ (i): B3, the injective encodings of @sec-zkvm-binding and the collision resistance of
  SHA-256. Generic collision search takes about $2^128$ evaluations. Assurance: assumed
  (Issue 2).
/ (j): As (i). Generic quantum collision finding takes about $2^85$ oracle queries
  #cite("BHT"). Assurance: assumed (Issue 2).
/ (k): Random-function model for an independent, secret, high-entropy salt
  (#rref("ZKVM-28")). For an agreed salt the agreement has to draw and guard the salt in
  the same way. A salt holder can test guesses (@sec-zkvm-hiding), and a repeated $k$
  links presentations. Assurance: assumed (Issue 2).
/ (l): As (k). For a uniform, independently testable 256-bit salt, generic quantum search
  takes about $2^128$ queries #cite("GROVER"). Assurance: assumed (Issue 2).
/ (m): Unlinkability rests on B2, which is open (c), on commitment hiding and on the
  observations of @sec-zkvm-link.
/ (n): Accept consumes the challenge as one indivisible operation of a store that all
  instances of the verifier service share (#msec("sec-alg-accept")), and the store enforces
  single use against either adversary. Assurance: assumed (Issue 2).
/ (o): The argument of @sec-zkvm-soundness from B1, issuer authenticity and binding in
  the same column. Assurance: assumed (Issue 2, and Issue 3 for B1).
/ (p): Issuer authenticity fails (e), and with the Groth16 receipt B1 fails too (r).
/ (q): #cite("GROTH16") uses the generic bilinear group model. The setup (Table 6), the
  correctness of the verification circuit and B1 of the inner succinct receipt are
  separate assumptions. Assurance: assumed (Issue 3).
/ (r): A quantum adversary can recover discrete logarithms in the pairing groups
  #cite("SHOR").
/ (s): Perfect zero knowledge in #cite("GROTH16") means that simulated and real proofs have
  identical distributions. The claim, the verifier parameters and the metadata outside the
  proof await analysis. Assurance: assumed for the proof (Issue 3).
/ (t): As (s): equality of distributions holds for a quantum observer too, and the
  information outside the proof awaits the same analysis. Assurance: assumed (Issue 3).
/ (u): Unlinkability rests on B2 (s, t), on commitment hiding and on the observations of
  @sec-zkvm-link. Assurance: assumed (Issue 3).

#issue(3)[
  The publisher identifies zero knowledge of succinct receipts as a design
  goal #cite("RISC0-SECURITY"). A receipt may reveal information beyond the
  declared observations. B2 for that backend remains open, and the assumed
  cells rely on analyses of families of constructions. An analysis covering
  the pinned version, its parameters and recursion, including the information
  in a recorded receipt, would close this issue.
]

= Privacy Considerations <sec-zkvm-privacy>

This section is non-normative.

== What the verifier learns <sec-zkvm-learns>

- *Fields of the statement.* In every case the result, the dataset commitment, the
  signature mode and the resolved policy. In revealed mode also the revealed signature
  records without their signatures and controllers (#msec("sec-statement")): for each
  credential its index, profile, cryptosuite, verification method IRI and signed message,
  and under open issuers also its issuer and key.
- *Consequences of the statement.* In revealed mode the number of credentials and which
  of them share a key, and under listed keys the issuer and key of each record, which the
  verifier finds in the resolved policy by the verification method. Under listed keys the
  rows of the authorization table, which the request determines, form a public list of
  candidate keys\; in hidden mode the row that each credential uses stays private
  (@sec-zkvm-hiding).
- *Further observations.* In revealed mode the issuer signature of each record and, under
  open issuers, the controller that the holder states for each key. In every mode the
  length of the method proof, the metadata of the receipt
  and, with a succinct receipt, its control identifier. The zkVM's publisher describes the
  recursion as removing the dependence of a receipt on the length of the run
  #cite("RISC0-SECURITY")\; this document adds no evidence (Issue 3). The verifier can also
  observe whether and when an answer arrives: the time can grow with the work of the guest
  program, and a holder service can mask its errors (#mreq("VCQ-ALG-14")).

For the Merkle suite, the following list gives the classification that MRK-51 of
#cite("ZK-MERKLE-CRYPTOSUITE") requires for the values of its second and third groups
(MRK-34), in hidden and in revealed mode. The member uses $c$ whole and has no halves of it.

/ Signed message $m$: Hidden: private, computed inside the guest program (G5). Revealed: a public input, which the
  journal lists and the verifier takes from `signedMessage` of the record.
/ Issuer signature: Hidden: private, a guest input. Revealed: a further observation,
  `signatureValue` of the record, which the verifier service checks
  (#msec("sec-alg-records")).
/ Public key: Under listed keys, public as a candidate row of the request and bound through
  the policy digest\; in hidden mode the row that a credential uses is private. Under open
  issuers, public as the key of the record and bound through the policy digest.
/ Configuration digest $c$: Private in both modes. In revealed mode it is bound to the
  public $m$ through the hash of MRK-18.
/ Creation time: Private in both modes, as part of the proof configuration. In revealed
  mode it is bound to $m$ through $c$, and a party that knows the dataset salt can test a
  guessed value against the commitment when it also has the configuration hashes of the
  other credentials (@sec-zkvm-hiding).
/ Verification method: Hidden: a private choice among the public rows. Revealed: a public
  input, which the journal lists with $m$.

== What stays hidden, and on what assumption <sec-zkvm-hiding>

In hidden mode the following stay hidden from the verifier: the quads of the credentials,
the issuer signatures, the number of credentials, the row of each credential and the salt.
This holds under B2 (Table 13, Issue 3) and under the hiding of the commitment with an
independent, secret salt (#rref("ZKVM-28")), relative to the journal and to the
observations above. The row is visible when the authorization table has one row. Given
the salt and the policy digest, a verifier, such as one with an agreed commitment, can test
a guessed set of credentials with guessed proof configurations by recomputing
#rref("ZKVM-22") with its credential count and the ordered pairs of document and
configuration hashes.
With the Merkle suite the document hash is the signed message $m$. A test of guessed quads
then also needs the tree salt of each credential: the verifier computes the Merkle root
from the ordered quad hashes, and recomputes $m$ from the tree salt, the number of quads,
that root and the configuration hash by MRK-18 of #cite("ZK-MERKLE-CRYPTOSUITE"). In revealed mode the journal gives each $m$, so a verifier with the dataset
salt and the policy digest can test a joint guess of the ordered proof configurations,
including their `created` values, by recomputing #rref("ZKVM-22") with the revealed
messages, without guessing the quads. A test of one configuration requires the
configuration hashes of all the others. The hiding concerns
the verifier: a delegated prover reads the whole witness (@sec-zkvm-third). The result
reveals what the query selects, so a verifier who writes the query decides how much it
learns (#msec("sec-priv-exposed")).

== Linkability <sec-zkvm-link>

A revealed signed message and signature recur when the same secured
credential is presented again. An agreed commitment recurs whenever the
agreement is used. Either can link the appearances of a credential set or
a credential. A recipient can check a forwarded signature on the signed
message. Producing a proof for another request digest still requires a
credential witness.

In hidden mode with independent fresh salts, subject to B2 and commitment
hiding, the links available from the presentations are the released results
and observable information, except for a salt collision. An identifying
result can correlate holders even across different credentials.
#cite("VC-DATA-MODEL-2.0") §5.7 requires that a securing mechanism leak no
information that would enable a verifier to correlate a holder across
presentations to different verifiers. The recurring values above, under revealed
mode or an agreed commitment, are such information whenever they reach two
verifiers. Whether that requirement applies to this method is open as Issue 2
of the main specification (#msec("sec-priv-correlation")).

== The holder's choices <sec-zkvm-choices>

The holder can select eligible credentials where the input is free, and an
offered entry and mode. These choices can themselves reveal information.
The guest fixes the result for the chosen inputs. At step 11 of Create Answer
Presentation the holder service shows the result obtained from `Evaluate` and, for the
form of issuer policy and the selected mode, the statement fields and consequences of
@sec-zkvm-learns. It describes the further observations that the presentation can give,
such as the length of the method proof, the metadata of the receipt and the time of the
answer, and obtains an approval or a rule that covers that evidence (#mreq("VCQ-ALG-8"),
#msec("sec-priv-consent")). At step 14 it checks the actual presentation against that
approval and withholds a presentation outside it.

== The prover and third parties <sec-zkvm-third>

The proving machine reads the entire guest input. A holder who delegates
proving entrusts that party with the credential graphs, proof configurations
and salts in both modes, and the signatures in hidden mode. In revealed mode
the holder service supplies the signatures to the verifier separately.

A result can disclose information about other people named in a credential.
In revealed mode with `eddsa-rdfc-2022`, a verifier who can guess the rest of
a graph can also try candidate values for a third party's data against $d$
(#msec("sec-priv-third")).

= Appendix A: Test vectors <sec-zkvm-vectors>

This section is non-normative.

#issue(4)[
  The vectors covering each operation required by #mreq("VCQ-MTH-7") remain
  to be published. The entry points of Table 14 use their own inputs. A
  receipt for the program of that revision is also outstanding. Publishing
  the following positive, negative and guest approval cases on the main
  specification's documents would close this issue.
]

The planned positive cases run SELECT, ASK and CONSTRUCT for each of P1 to P7 on each
registered backend with SHA-256. Each case with one query form on one backend assumes one
combination (@sec-zkvm-conformance).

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
(@sec-zkvm-conformance).

Negative cases cover every failing step of every operation, each case of
#rref("ZKVM-7") and each limit in Tables 8 and 9. They give the expected
error and the first step at which it occurs. They include the following cases, grouped by
operation.

- *Direct calls of `Prove`.*
  - `SELECT ?x WHERE { ?x <urn:p> "v" }` over two blank-node subjects with
    `canonHashCalls` 1, with its result supplied as `x.result`: refusal at step 2.
  - The same query with `LIMIT 2` over two IRI subjects and two blank-node subjects with
    `canonHashCalls` 1, whose approved guest keeps the IRIs, with the pair of blank nodes
    supplied as `x.result`: refusal at step 3.
  - `SELECT ?x ?y WHERE { ?x <urn:p> ?y } LIMIT 2` over two matches of IRIs alone and the
    matches $(a, a)$ and $(a, b)$ for distinct blank nodes $a$ and $b$, with `canonQuads` 7
    and ample other limits, whose approved guest keeps the IRIs, with the blank-node slice
    supplied as `x.result`: refusal at step 3 in each of its two row orders.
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
    Where the approved guest keeps January 2 and `<urn:ex:a>` is supplied, which only the
    evaluation that keeps January 1 gives, under case 6 of #rref("ZKVM-7"): refusal at
    step 3. Where it keeps January 1 and `<urn:ex:c>` is supplied, which no evaluation
    gives: failure at step 2.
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
    Only the evaluation that keeps January 1 gives the two solutions, under case 6 of
    #rref("ZKVM-7"). Supplied as `x.result` with the bindings of `?x` and `?y` in the order
    `(b0, b0), (b0, b1)`, whose round trip returns other bytes: refusal at step 3, at the
    normal-form test. Supplied in the order `(b0, b1), (b0, b0)`, whose result member
    differs from that of the journal: refusal at step 3.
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
  - An `eddsa-sha256-merkle-2026` credential under listed keys, with ample other limits,
    whose graph has the four triples of `<urn:ex:vc>` with the predicates `rdf:type` (object
    `VerifiableCredential` of the credentials vocabulary), `issuer` (object
    `<https://example.org/i>`), `credentialSubject` (object `<https://example.org/é>`) and
    `<https://example.org/p>` (a string of $n$ characters `a`): with $n$ 7850 its document
    of #rref("ZKVM-18") takes 8192 bytes and Build Input Dataset succeeds\; with $n$ 7851,
    `BOUND_EXCEEDED_ERROR` at step 3 of Build Input Dataset.
- *The guest program.* Each of the following gives no journal: guest inputs that each fail
  one of G4, G7 and G8 alone\; a hidden-mode guest input whose only defect is a signature
  that fails the rule of the suite (G6)\; a guest input whose RDFC document has a language
  tag in mixed case (G1)\; and a guest input with an issuer IRI of 513 bytes and every
  other value valid (G2).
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
  - A run of `Evaluate` that exceeds the prover's bound: `PROOF_CREATION_ERROR` at step 8.
  - A query with `EXISTS` over a credential graph that contains a blank node, whose answer
    fits every limit: no guest journal, and `RESULT_NOT_PROVABLE_ERROR` at step 8.
  - `SELECT (1e308 * 1e308 AS ?x) WHERE {}` (case 9 of #rref("ZKVM-7")):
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
  (#mreq("VCQ-REQ-15")). With a component that also implements hidden ASK, a prover that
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
  of #cite("XMLSCHEMA11-2"): the filter drops the solution and ASK returns false.
- *Merkle integer values.* With the Merkle suite, `"01"^^xsd:integer` and
  `"1"^^xsd:integer` as two values of one property: `FILTER(?a = ?b)` keeps the pair and
  `SELECT DISTINCT` returns both.
- *Ties up to labels.* An unordered SELECT whose solutions tie up to blank-node labels: the
  accepted bytes (Issue 9).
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

= Appendix B: Implementation status <sec-zkvm-status>

This section is non-normative.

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

= Appendix C: Requirement index <sec-zkvm-req-index>

#table(
  columns: (1fr, 4.3fr),
  table.header([*Classes*], [*Requirements by number*]),
  [E], [#rref("ZKVM-10"), #rref("ZKVM-11"), #rref("ZKVM-12")],
  [MP, P, V], [#rref("ZKVM-13")],
  [P], [#rref("ZKVM-1"), #rref("ZKVM-20"), #rref("ZKVM-27"), #rref("ZKVM-28")],
  [V], [#rref("ZKVM-25")],
  [G], [#rref("ZKVM-24")],
  [P, V], [#rref("ZKVM-2"), #rref("ZKVM-3"), #rref("ZKVM-4"), #rref("ZKVM-5"), #rref("ZKVM-23"), #rref("ZKVM-26"), #rref("ZKVM-31"), #rref("ZKVM-32"), #rref("ZKVM-34")],
  [P, G], [#rref("ZKVM-6"), #rref("ZKVM-7"), #rref("ZKVM-9"), #rref("ZKVM-18"), #rref("ZKVM-19"), #rref("ZKVM-21"), #rref("ZKVM-22"), #rref("ZKVM-29"), #rref("ZKVM-30")],
  [P, V, G], [#rref("ZKVM-8"), #rref("ZKVM-14"), #rref("ZKVM-15"), #rref("ZKVM-16"), #rref("ZKVM-17"), #rref("ZKVM-33")],
)
Table 15: requirements by class of product. Each class in the left column
is subject to every requirement in the same row. A guest program meets
#rref("ZKVM-8") by the checks that G2 of #rref("ZKVM-24") lists\; the checks
that depend on the form of issuer policy bind P and V. P runs `Order` and `Prove`, which
#rref("ZKVM-19") and #rref("ZKVM-21") command. A guest program meets these two
requirements through the conditions of #rref("ZKVM-24") that apply to its input, G4 to
G8\; the comparison with the issuer record and the steps that read the form of issuer
policy bind P alone.

= Appendix D: Revision history <sec-zkvm-revisions>

This section is non-normative.

/ 14 December 2026: First version as a proof method specification for
  #cite("ZKSPARQL-ANSWERS"). The method previously appeared as a row in an
  informative implementation companion.
/ 14 December 2026, later revision: For a comparison of two `xsd:date`
  values both lacking a timezone, the guest now uses the implicit timezone
  and publishes the result where the first version required abnormal
  termination. The change precedes the first approval of a guest program,
  so the method IRI and guest input version 5 are retained.
/ 15 December 2026: #rref("ZKVM-24") orders the guest's decision and includes
  the refusals of #rref("ZKVM-7"), which gain the empty CONSTRUCT result and the overflow
  of `xsd:float` and `xsd:double` arithmetic. The
  guest input carries canonical N-Quads for RDFC documents and proof
  configurations, with language tags in lower case in RDFC documents, and
  canonical quad lines in leaf order for Merkle documents (#rref("ZKVM-18")).
  Create Answer Presentation reports a refusal of `Evaluate` as
  `RESULT_NOT_PROVABLE_ERROR`. The
  lexical form of a `created` value of `xsd:dateTime` is restricted
  (#rref("ZKVM-9")), and the chosen result depends on the query, the dataset text
  and the evaluation limits alone (G11). `Order` takes the signature mode, tests
  #rref("ZKVM-9") and #rref("ZKVM-21") and compares each signed message with the
  issuer record, which closes Issue 10. `Commit` takes the resolved policy, and
  `Prove` checks the statement and distinguishes a refusal from a failure. The
  indices of the result table count from 0. `ORDER BY` compares numeric literals
  by their exact values, and `Evaluate` leaves the comparison with an agreed
  commitment to step 9 of Create Answer Presentation, which closes Issue 8. G12 fixes
  the canonical form that the guest publishes, `DecodeResult` compares a CONSTRUCT graph
  with its canonical result, and no cell, line of the dataset text or Merkle document writes
  an IRI with a `UCHAR` escape. One evaluation procedure of the guest decides both
  the refusal and the result, the statement check fixes the index of each revealed record,
  and `Prove` encodes the salt of the witness unchanged and applies the rule of its step 2
  (#mreq("VCQ-ANS-6")) to the supplied result where the guest ends abnormally, where the
  supplied result meets a limit failure or is outside normal form, and where the journal
  holds another result. The guest tests both $f$ and $r$ of case 1 of #rref("ZKVM-7")
  against the result limits, `canonInputBytes` included for CONSTRUCT, and `DecodeResult` tests the row order of an
  ordered SELECT whose order conditions are variables of `vars`. These changes precede the first approval of a guest program, so
  the method IRI and guest input version 5 are retained. This revision sets
  the #rref("ZKVM-24") baseline against which each image is checked before
  approval.

= References <sec-zkvm-refs>

== Normative references <sec-zkvm-refs-normative>

#references((
  ("FIPS180-4", [National Institute of Standards and Technology.
    #link("https://doi.org/10.6028/NIST.FIPS.180-4")[_Secure Hash Standard (SHS)_].
    FIPS Publication 180-4, August 2015.]),
  ("RDF-CANON", [W3C.
    #link("https://www.w3.org/TR/2024/REC-rdf-canon-20240521/")[_RDF Dataset Canonicalization_].
    W3C Recommendation, 21 May 2024.]),
  ("RDF12-N-QUADS", [W3C.
    #link("https://www.w3.org/TR/rdf12-n-quads/")[_RDF 1.2 N-Quads_].
    RDF & SPARQL Working Group. Work in progress.]),
  ("RDF12-N-TRIPLES", [W3C.
    #link("https://www.w3.org/TR/rdf12-n-triples/")[_RDF 1.2 N-Triples_].
    RDF & SPARQL Working Group. Work in progress.]),
  ("RFC2119", [S. Bradner.
    #link("https://www.rfc-editor.org/rfc/rfc2119")[_Key words for use in RFCs to Indicate Requirement Levels_].
    IETF, BCP 14, RFC 2119, March 1997.]),
  ("RFC8032", [S. Josefsson and I. Liusvaara.
    #link("https://www.rfc-editor.org/rfc/rfc8032")[_Edwards-Curve Digital Signature Algorithm (EdDSA)_].
    IRTF, RFC 8032, January 2017.]),
  ("RFC8174", [B. Leiba.
    #link("https://www.rfc-editor.org/rfc/rfc8174")[_Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words_].
    IETF, BCP 14, RFC 8174, May 2017.]),
  ("RFC8259", [T. Bray, ed.
    #link("https://www.rfc-editor.org/rfc/rfc8259")[_The JavaScript Object Notation (JSON) Data Interchange Format_].
    IETF, STD 90, RFC 8259, December 2017.]),
  ("RISC0-ZKVM", [RISC Zero.
    #link("https://github.com/risc0/risc0/tree/v3.0.6")[_RISC Zero zkVM_].
    Release v3.0.6, as distributed in `vendor/zk-sdk` of sparq revision `93c687c`.]),
  ("SERDE-JSON", [E. Tryzelaar and D. Tolnay.
    #link("https://docs.rs/serde_json/1.0.151/")[_serde\_json: a JSON serialization file format for Serde_].
    Rust crate, version 1.0.151, as locked with version 3.0.6 of the zkVM in
    `zk/sparql-evaluator/Cargo.lock` of sparq revision `93c687c`.]),
  ("SPARQL12-QUERY", [W3C.
    #link("https://www.w3.org/TR/2026/WD-sparql12-query-20261008/")[_SPARQL 1.2 Query Language_].
    W3C Working Draft, 8 October 2026.]),
  ("VC-DI-ECDSA", [W3C.
    #link("https://www.w3.org/TR/2025/REC-vc-di-ecdsa-20250515/")[_Data Integrity ECDSA Cryptosuites v1.0_].
    W3C Recommendation, 15 May 2025.]),
  ("VC-DI-EDDSA", [W3C.
    #link("https://www.w3.org/TR/2025/REC-vc-di-eddsa-20250515/")[_Data Integrity EdDSA Cryptosuites v1.0_].
    W3C Recommendation, 15 May 2025.]),
  ("XMLSCHEMA11-2", [W3C.
    #link("https://www.w3.org/TR/2012/REC-xmlschema11-2-20120405/")[_W3C XML Schema Definition Language (XSD) 1.1 Part 2: Datatypes_].
    W3C Recommendation, 5 April 2012.]),
  ("XPATH-FUNCTIONS-31", [W3C.
    #link("https://www.w3.org/TR/2017/REC-xpath-functions-31-20170321/")[_XPath and XQuery Functions and Operators 3.1_].
    W3C Recommendation, 21 March 2017.]),
  ("ZK-MERKLE-CRYPTOSUITE", [sparq project.
    #link("../zk-merkle-cryptosuite/")[_Merkle-Root Cryptosuites for RDF Verifiable Credentials_].
    Unofficial Proposal Draft, 14 December 2026. `zk-merkle-cryptosuite`.]),
  ("ZKSPARQL-ANSWERS", [sparq project.
    #link("../zksparql-answers/")[_SPARQL Query Answers over Verifiable Credentials_].
    Unofficial Proposal Draft, 14 December 2026. `zksparql-answers`.]),
))

== Informative references <sec-zkvm-refs-informative>

This section is non-normative.

#references((
  ("BHT", [G. Brassard, P. Høyer and A. Tapp.
    #link("https://doi.org/10.1145/261342.261346")[_Quantum Cryptanalysis of Hash and Claw-Free Functions_].
    ACM SIGACT News 28(2), 1997.]),
  ("ED25519-SEC", [J. Brendel, C. Cremers, D. Jackson and M. Zhao.
    #link("https://doi.org/10.1109/SP40001.2021.00042")[_The Provable Security of Ed25519: Theory and Practice_].
    IEEE Symposium on Security and Privacy, 2021.]),
  ("GROTH16", [J. Groth.
    #link("https://eprint.iacr.org/2016/260")[_On the Size of Pairing-Based Non-interactive Arguments_].
    EUROCRYPT 2016. IACR Cryptology ePrint Archive, report 2016/260.]),
  ("GROVER", [L. K. Grover.
    #link("https://doi.org/10.1145/237814.237866")[_A Fast Quantum Mechanical Algorithm for Database Search_].
    Proceedings of the 28th ACM Symposium on Theory of Computing, 1996.]),
  ("POSEIDON2", [L. Grassi, D. Khovratovich and M. Schofnegger.
    #link("https://eprint.iacr.org/2023/323")[_Poseidon2: A Faster Version of the Poseidon Hash Function_].
    AFRICACRYPT 2023. IACR Cryptology ePrint Archive, report 2023/323.]),
  ("QROM-ARGS", [A. Chiesa, P. Manohar and N. Spooner.
    #link("https://doi.org/10.1007/978-3-030-36033-7_1")[_Succinct Arguments in the Quantum Random Oracle Model_].
    TCC 2019.]),
  ("RISC0-CEREMONY", [RISC Zero.
    #link("https://dev.risczero.com/api/3.0/trusted-setup-ceremony")[_Trusted Setup Security_].
    RISC Zero zkVM documentation, version 3.0.]),
  ("RISC0-SECURITY", [RISC Zero.
    #link("https://dev.risczero.com/api/3.0/security-model")[_Cryptographic Security Model_].
    RISC Zero zkVM documentation, version 3.0.]),
  ("SHOR", [P. W. Shor.
    #link("https://doi.org/10.1137/S0097539795293172")[_Polynomial-Time Algorithms for Prime Factorization and Discrete Logarithms on a Quantum Computer_].
    SIAM Journal on Computing 26(5), 1997.]),
  ("STARK", [E. Ben-Sasson, I. Bentov, Y. Horesh and M. Riabzev.
    #link("https://eprint.iacr.org/2018/046")[_Scalable, Transparent, and Post-Quantum Secure Computational Integrity_].
    IACR Cryptology ePrint Archive, report 2018/046, 2018.]),
  ("VC-DATA-MODEL-2.0", [W3C.
    #link("https://www.w3.org/TR/2025/REC-vc-data-model-2.0-20250515/")[_Verifiable Credentials Data Model v2.0_].
    W3C Recommendation, 15 May 2025.]),
  ("ZKSPARQL-DISCLOSURE", [sparq project.
    #link("../zksparql-disclosure-methods/")[_Disclosure Proof Methods for SPARQL Query Answers_].
    Unofficial Proposal Draft, 14 December 2026. `zksparql-disclosure-methods`.]),
  ("ZKSPARQL-TEE", [sparq project.
    #link("../zksparql-tee-method/")[_Trusted Execution Proof Method for SPARQL Query Answers_].
    Unofficial Proposal Draft, 14 December 2026. `zksparql-tee-method`.]),
))
