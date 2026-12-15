// Circuit proof method for SPARQL query answers: the proof method
// urn:sparq:vcq:method:noir-query:v1. A zero-knowledge proof of a circuit that is compiled
// for one query template from a library of SPARQL operator gadgets. The method is
// parameterised by a configuration: an input suite, a hash, an in-proof hash and a proving
// backend.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "Circuit Proof Method for SPARQL Query Answers")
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

// A reference to a requirement identifier of this document.
#let rref(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "req-ref", href: "#req-" + lower(id)))[#id]
  } else { text(id) }
}

// A reference to a section of the main specification, by its label.
#let msec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-answers/#" + name))[#raw(name)]
  } else [#cite("ZKSPARQL-ANSWERS") #raw("<" + name + ">")]
}

// A reference to a requirement of the main specification, by its identifier.
#let mreq(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-answers/#req-" + lower(id)))[#id]
  } else { text(id) }
}

// A reference to a requirement of the Merkle cryptosuite specification, by its identifier.
#let mrk(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-merkle-cryptosuite/#req-" + lower(id)))[#id]
  } else { text(id) }
}

// A row number of the declaration, with the anchor decl-n that every method specification has.
#let decl(n) = context {
  if target() == "html" {
    html.elem("span", attrs: (id: "decl-" + n))[#n]
  } else { text(n) }
}

// An open issue (W3C style). Local fallback with the look of `note`, until `_lib/spec.typ`
// provides `issue`. Same form as in the main specification.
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

// An identifier in code type that may break after a colon in the paged output; the HTML
// output keeps it whole.
#let iri(s) = context {
  if target() == "html" { raw(s) } else { s.split(":").map(raw).join([#raw(":")#sym.zws]) }
}

// An identifier in code type that may break after a hyphen, a colon or an underscore, and
// before an upper-case letter that follows a lower-case one, in the paged output, for narrow
// table columns; the HTML output keeps it whole.
#let bid(s) = context {
  if target() == "html" { raw(s) } else {
    let parts = ()
    let cur = ""
    let prev = ""
    for ch in s.clusters() {
      if cur != "" and ch != lower(ch) and prev == lower(prev) and prev != upper(prev) {
        parts.push(cur); cur = ""
      }
      cur += ch
      prev = ch
      if ch in ("-", ":", "_") { parts.push(cur); cur = "" }
    }
    if cur != "" { parts.push(cur) }
    parts.map(raw).join(sym.zws)
  }
}

#spec-head()

#intro-section("abstract", "Abstract")[
  This specification defines the proof method `urn:sparq:vcq:method:noir-query:v1` for the
  query answers of #cite("ZKSPARQL-ANSWERS"). A method proof is a zero-knowledge proof that
  the result in an answer presentation is the exact answer of a SELECT or ASK query over
  credentials and that the request's credential checks hold for them. A generator turns
  the query into a circuit, a set of equations that express the statement. A proving
  backend compiles the circuit, derives a verification key during setup, and makes and
  checks proofs. A catalogue can supply precomputed verification keys. In both signature
  modes the security argument uses a theoretical procedure that obtains from the prover the
  quads of the credentials and the private values the circuit uses with those quads to
  recompute each issuer's signed message, under
  assumptions on the backend, the generator, the programs that compile the circuit and any
  catalogue used. The issuer
  signatures are verified in the circuit in hidden signature mode and by the verifier
  service in revealed signature mode. Under holder
  binding the proof also shows a signature by each holder key in scope over a value derived
  from the request. Under a trust-list reference or listed keys the proof also shows that each
  credential's issuer key is in the authorization set of the request. Under open issuers
  the presentation names the issuer keys and the verifier decides on
  them afterwards. In hidden mode the presentation carries the result, a salted
  commitment to the credentials and the proof. In revealed mode it also carries
  each credential's signed message and issuer signature.
  The method is parameterised by a configuration, which names the cryptosuite of the input
  credentials, the hash used inside the proof for terms and trees, the in-proof hash of the
  dataset commitment and the result digest, and the proving backend. Five configurations
  are registered: three over `schnorr-poseidon2-merkle-2026` #cite("ZK-MERKLE-CRYPTOSUITE"),
  one of them with the Poseidon2 in-proof hash, one over `lms-poseidon2-merkle-2026`, whose
  issuer signature is a stateful hash-based signature, and one over `ecdsa-rdfc-2019` with
  P-256 keys #cite("VC-DI-ECDSA").
]

#sotd()

This document describes a research prototype. It has had no external security audit, and it
carries eight open issues, each marked in the text.

The implementation report #cite("ZKSPARQL-IMPL") names the sparq commits and toolchain
against which this text was written and describes that code, and the sparq project tracks
each place where it differs from this document as an implementation task.

= Introduction <sec-circ-intro>

== Overview <sec-circ-overview>

This section is non-normative.

The method rests on a proof system for claims of the form "I know private values that,
together with these public values, satisfy these equations". The equations are a
#emph[circuit] over #emph[field elements], the integers from 0 through $r - 1$ for a fixed
prime $r$, with arithmetic modulo $r$. The public values are the #emph[public inputs]. They encode
the statement of #cite("ZKSPARQL-ANSWERS"): the request digest, the dataset commitment, the
result, the issuer policy and the requested checks. The private values are built from the
holder's credentials. The prover computes a proof from both, and the verifier checks it
against the public inputs and a #emph[verification key], a byte string that a
deterministic setup derives from the circuit and from a #emph[reference string], public
setup parameters shared by all circuits up to a size limit, whose honest generation is an assumption (@sec-circ-trust). The key identifies the circuit, so
each party establishes it before relying on it (@sec-circ-key).

Take one credential in hidden mode. The prover supplies its quads, tree salt, signature
and issuer key as private values, and the circuit recomputes the leaves, the Merkle root
and the signed message of the cryptosuite and verifies the signature. The request fixes an
#emph[issuer root], the root of a hash tree whose leaves are #emph[trust leaves], one for
each authorized triple of issuer, verification method and key, and the circuit shows that
the trust leaf of the credential's triple is a leaf of it. Which leaf it is stays private as far as the public inputs leave a choice; a request
with listed keys already publishes every key. For a credential with an `ecdsa-rdfc-2019` proof the
circuit instead holds the issuer's canonical N-Quads of the credential and of its proof
configuration, parses the first into quads, and verifies the P-256 signature over the
SHA-256 hashes of the two. In revealed mode the presentation carries the signed message
and the signature, the verifier service verifies the signature itself
(#msec("sec-alg-records")), and the public inputs hold one #emph[word], the 32 bytes that
write a field element, for the signed message and one for the key. Under open issuers the issuer root is computed from the
presentation's records, and trust in each issuer is the verifier's issuer decision, taken
after the proof has verified.

The quads also fill the tables that the query is evaluated over. A term is represented by
a #emph[cell] of eight field elements: a hash of the term, its kind and, for a literal, a
key that supports the specified comparisons of its value. A table has a fixed number of rows, of which a count says how
many are live. One group of equations per SPARQL operator, an #emph[operator gadget],
relates the tables that go into the operator to the table that comes out. The presentation
carries the full canonical result. For SELECT, a #emph[release function], fixed by the
query (@sec-circ-post), divides the columns into proved columns, among them those computed
for ordering, and computed columns, which the verifier recomputes from the proved columns.
The verifier forms rows from the cells of the proved columns, a literal without its
ordering key and a blank node under its public label, sorts the rows, pads them with
zeros, and appends the count and a digest of the full result. The circuit shows that these
rows are those of its last table, and the verifier service tests the order of the
solutions (#msec("sec-alg-result")).

A compiler turns the query of a request into a #emph[plan], a tree of operators with a
capacity for every table, and assembles the circuit from the gadget library. The compiler
and the library at one source revision are a #emph[generator release]. The primitives are
named by a #emph[configuration] of four components: the #emph[input suite], which is the
cryptosuite of the credentials, the #emph[hash] that the circuit uses for cells and trees,
the #emph[in-proof hash] of the dataset commitment and of the result digest, and the
#emph[backend], which compiles the circuit and runs setup, prover and verifier
(@sec-circ-config). Table 3 registers five configurations. K1, K2 and K2P take
credentials under `schnorr-poseidon2-merkle-2026`: K1 with the Noir backend and the
in-proof hash SHA-256; K2 and K2P with the #emph[direct ACIR backend], which writes Noir's
circuit format, the Abstract Circuit Intermediate Representation (ACIR), directly, K2 with
SHA-256 and K2P with Poseidon2-BN254. K3 takes credentials under `ecdsa-rdfc-2019`
and K4 credentials under `lms-poseidon2-merkle-2026`.

== Terminology <sec-circ-terms>

Terms of #cite("ZKSPARQL-ANSWERS") keep their meaning: those of #msec("sec-terminology"),
proof method entry, verification key and request limits (#msec("sec-entries")), trust
requirement (#msec("sec-trust")), issuance link (#msec("sec-issuance-link")), and canonical
result, canonical term order and canonical row order (#msec("sec-canonical-result")). S1 to
S4 name the conditions of Definition 6 (#msec("sec-statement")): S1, the credentials are
authentic; S2, the commitment is the method's commitment to them; S3, the result answers
the query; S4, the result and the dataset are within bounds and the checks pass. The
terms term hash, term identity, datatype identifier, language identifier, kind, key class,
comparison key, quad hash, content value, leaf, tree salt, leaf salt, Merkle root, key
validity rule, Multikey encoding and issuer-attested configuration are those of
#cite("ZK-MERKLE-CRYPTOSUITE"). In this document $D$ denotes the in-proof hash, and the
input dataset of #cite("ZKSPARQL-ANSWERS") is named in words.

/ #dfn[field element]: An integer from 0 to $r - 1$, where the prime $r$ is the order of
  the configuration's field. Sums and products are taken modulo $r$.
/ #dfn[word]: The 32 bytes that write a field element, most significant byte first. A
  sequence of words is written as the concatenation of their bytes.
/ #dfn[message word]: The word that the input suite derives from the signed message of a
  credential, `S.Message` of @sec-circ-config.
/ #dfn[circuit]: A fixed set of equations over field elements, the #dfn[constraints]. Some
  of its variables are the #dfn[public inputs], a sequence of words that prover and
  verifier both hold. The others are the #dfn[private inputs]. An #dfn[assignment] gives
  values to all variables, including intermediate values.
/ #dfn[proof system]: A setup, a prover procedure and a verifier procedure for the claim
  that the prover knows private inputs which, with given public inputs, satisfy a circuit.
  #dfn[Completeness] means that a proof made by these procedures from a satisfying
  assignment verifies.
/ #dfn[reference string]: Public parameters of a proof system, generated once for all
  circuits up to a size, which the setup reads.
/ #dfn[knowledge soundness]: KS of #msec("sec-premises") for every efficient prover that
  makes the verifier procedure accept with more than a small probability, the soundness
  error, with an efficient extractor and with private inputs that satisfy the circuit as
  the witness. The extractor exists in the security argument alone.
/ #dfn[zero knowledge]: ZK of #msec("sec-premises"), perfect, statistical or
  computational, with an efficient simulator that is given satisfiable public inputs
  alone. A proof then tells an efficient observer nothing about the private inputs beyond
  what the public inputs imply. This definition and the one before it are informal
  (Issue 1).
/ #dfn[catalogue]: A collection of precomputed keys and their SHA-256 digests
  (@sec-circ-key).
/ #dfn[input binding]: The property that, for one verification key, a proof which the
  verifier procedure accepts with one sequence of public inputs is accepted with another
  sequence only with negligible probability.
/ #dfn[cross-key binding]: The property that a proof which the verifier procedure accepts
  for one verification key and one sequence of public inputs is accepted for another key
  only with negligible probability, across all keys that a verifier component admits for
  that verifier procedure: derived or from a catalogue, and under every registered backend
  that shares it.
/ #dfn[domain]: An initial value identifying a use of a hash.
/ #dfn[configuration]: A quadruple of an #dfn[input suite] $S$, a #dfn[hash component] $H$,
  an in-proof hash (#msec("sec-terminology")) $D$ and a #dfn[backend] $B$, each named by an
  identifier and defined in @sec-circ-config. $H$ also denotes the hash function of the
  hash component. $D$ computes the dataset commitment and the result digest.
/ #dfn[fold]: The fold of a sequence $a_1, ..., a_k$ from a start value $s$ is the value
  $s_k$, where $s_0 = s$ and $s_j = H(s_(j-1), a_j)$.
/ #dfn[query template]: A query in which every constant term of a pattern, of a `VALUES`
  block or of an expression, and every integer of `LIMIT` and `OFFSET`, is a position to be
  filled.
/ #dfn[parameter]: The value that fills one position of a query template. A term parameter
  is an RDF term. An index parameter is an integer.
/ #dfn[capacity]: The fixed number of positions that a circuit provides for one kind of
  value: credentials, quads of a credential, rows of a table, bytes of a lexical form.
/ #dfn[slot]: One of the credential positions of a circuit, counted from 0. For a sequence
  of $n$ credentials the slots 0 to $n - 1$ are #dfn[occupied], and credential $c_i$ is in
  slot $i$.
/ #dfn[cell]: The eight words that represent one RDF term or one unbound position
  (@sec-circ-cells).
/ #dfn[table]: A sequence of rows of cells with one column per variable, of which a leading
  part is live and the rest holds zeros.
/ #dfn[cell order]: The order of two rows of cells that compares them column by column,
  in the order of the columns of their table. An unbound cell precedes a bound one, and two
  bound cells compare by their words (#rref("CIRC-30")) for term identity (`enc`) as
  integers, then for term kind (`kind`), then for blank-node scope (`scope`). The scope of
  a credential's blank node and of its credential's graph name is the slot index plus one,
  and that of an IRI or a literal is 0.
/ #dfn[plan]: The compiled form of a query template: a tree of #dfn[operator nodes], one
  per operator of the compiled query, each with its variables and the row capacity of its
  output table, together with the capacities and the checks of the entry. The operator
  nodes in their fixed order are the #dfn[node order] (#rref("CIRC-20")). A #dfn[scan]
  matches a pattern against the input dataset. An opened scan reads an authenticated
  portion of a credential. The `plan` that #msec("sec-alg-create")
  passes to `Derive` is another value: this method reads whole credentials and defines no
  `Derive`.
/ #dfn[operator gadget]: The constraints, written once in a library, that relate the input
  tables of one SPARQL operator to its output table.
/ #dfn[generator release]: One revision of the source of the plan compiler and of the
  gadget library, identified by its commit in #cite("SPARQ-GENERATOR").
/ #dfn[plan hash]: The BLAKE3 hash #cite("BLAKE3") of the canonical bytes of a plan
  (@sec-circ-backends).
/ #dfn[canonical set root]: The root of the hash tree that @sec-circ-setroot builds over a
  set of field elements. A #dfn[membership path] is the sequence of sibling values that
  leads from one member to that root.

== Conformance <sec-circ-conformance>

The abstract, the status section, sections marked non-normative, figures, examples, notes
and issues are non-normative. Everything else is normative. The key words MUST and MUST NOT
are to be interpreted as described in BCP 14 #cite("RFC2119") #cite("RFC8174") when, and
only when, they appear in capitals.

This document defines six classes of products (#mreq("VCQ-MTH-9")).

/ #dfn[conforming entry]: A proof method entry with the method IRI of this document that
  meets #rref("CIRC-8") to #rref("CIRC-11"), #rref("CIRC-34"), for the indexed member
  `schnorr-poseidon2-merkle-pos-2026` of @sec-circ-opened #rref("CIRC-38"), and for
  `ecdsa-rdfc-2019` #rref("CIRC-42"). The verifier service that
  lists it is responsible for it.
/ #dfn[registered configuration]: A row of Table 3. This document and its revisions are
  responsible for #rref("CIRC-29"), #rref("CIRC-35") and #rref("CIRC-36").
/ #dfn[conforming generator release]: A generator release that meets #rref("CIRC-11"),
  #rref("CIRC-20"), #rref("CIRC-26") and #rref("CIRC-37"), where it opens scans
  (@sec-circ-opened) #rref("CIRC-38") to #rref("CIRC-41"), and for `ecdsa-rdfc-2019` #rref("CIRC-43").
/ #dfn[conforming method proof]: For a request, a conforming entry and a statement $x$, a
  byte string for which the steps of `Verify` (@sec-circ-verify) end in ok when `B.Verify`
  runs.
/ #dfn[conforming prover]: A component of a holder service that implements `Supports`,
  `EstablishKey`, `ResultKind`, `DecodeTrustList`, `Order`, `GraphName`, `Commit`,
  `EncodeResult` and `Prove`, and that meets #rref("CIRC-1"), #rref("CIRC-3"),
  #rref("CIRC-21"), #rref("CIRC-24"), #rref("CIRC-31"), #rref("CIRC-45") and, where it takes
  a key from a catalogue, the consumer clause of #rref("CIRC-28"), where it opens scans
  #rref("CIRC-39") to #rref("CIRC-41"), and for `ecdsa-rdfc-2019` #rref("CIRC-44").
/ #dfn[conforming verifier component]: A component of a verifier service that implements
  `Supports`, `EstablishKey`, `ResultKind`, `DecodeTrustList`, `EncodeResult` and `Verify`,
  and that meets #rref("CIRC-2"), #rref("CIRC-3"), #rref("CIRC-31"), #rref("CIRC-45") and,
  where it takes a key from a catalogue, the consumer clause of #rref("CIRC-28").

#rid("CIRC-1")
For a request and an entry for which its `Supports` and its `EstablishKey` return ok, the
`Prove` of a conforming prover #strong[MUST] return the outcome of the steps of
@sec-circ-prove: a conforming method proof, a refusal or _unavailable_.

#rid("CIRC-2")
For the same requests and entries, the `Verify` of a conforming verifier component
#strong[MUST] return the outcome of the steps of @sec-circ-verify.

#rid("CIRC-3") Each implementation #strong[MUST] declare the configurations it implements (at least one), the generator releases it holds and its support for each credential check, trust-list references, open issuers, the `long-objects` and `extended` opening profiles, which set the byte capacities for credential values (Table 7), and opened scans. It #strong[MUST] return the outcome of @sec-circ-supports for those declared features.

A publisher of a catalogue of keys is responsible for #rref("CIRC-28") and #rref("CIRC-45").

= Data Model <sec-circ-data>

== Declaration <sec-circ-declaration>

A #dfn[polynomial commitment] fixes a polynomial and lets a verifier check its value at
chosen points. The Kate–Zaverucha–Goldberg (KZG) scheme #cite("KZG") builds such commitments from the groups of a
pairing-friendly elliptic curve.

#table(
  columns: (0.4fr, 1.5fr, 3fr, 0.9fr),
  table.header[\#][Item][Value][Section],
  [#decl("1")], [IRI], [`urn:sparq:vcq:method:noir-query:v1`], [this row],
  [#decl("2")], [Kind of proof], [Zero-knowledge proof of the backend's proof system, one
    circuit per plan. In the registered configurations: UltraHonk, a proof system in which
    the prover represents computations by polynomials, with KZG polynomial commitments over
    the pairing curve BN254 and a universal reference string. Properties assumed, Issue
    1.], [@sec-circ-config],
  [#decl("3")], [Who can verify], [Anyone who has the stored request, the
    presentation and the entry's key can run `Verify`. Acceptance by a verifier service
    also rests on its trust decisions, clock and challenge store.], [@sec-circ-verify],
  [#decl("4")], [Supported queries], [SELECT and ASK queries of SPARQL 1.2 in the fragment
    of Table 4, under simple entailment. Refused cases: the closed list of
    #rref("CIRC-6").], [@sec-circ-queries],
  [#decl("5")], [Result kind], [Every supported mode gives an exact answer. The
    commitment is independent of the mode.], [@sec-circ-resultkind],
  [#decl("6")], [What the verifier trusts], [The assumptions A1 to A7.], [@sec-circ-trust],
  [#decl("7")], [What the verifier learns beyond the statement], [That the credentials and
    every table fit the limits; the length of the proof; the holder's choices among
    permitted results.], [@sec-circ-learns],
  [#decl("8a")], [Compatibility table], [Table 5. The circuit reads the quads that the
    input suite signs. Context copies: the two protocol contexts of #mreq("VCQ-DOC-3"),
    among them `https://www.w3.org/ns/credentials/v2`, with the SHA-256 digests of
    #msec("sec-vocab-defs"), and no further context. The context loader
    (#msec("sec-issuance-model")) therefore fails, and Obtain Credential Graph with it, for
    a credential that names another context URL: in its `@context`, in a node object, in a
    scoped context or through `@import`.], [@sec-circ-suites],
  [#decl("8b")], [Input dataset], [Whole credentials in the holder's order; graph names
    from the request digest and the index; #mreq("VCQ-DAT-5") by condition C5 of
    #rref("CIRC-26"), that the credentials differ.],
    [@sec-circ-dataset],
  [#decl("8c")], [Issuer-policy forms and signature modes], [Under K1, K2 and K2P:
    trust-list reference and listed keys in hidden and revealed mode; open issuers in
    revealed mode. Under K3: listed keys in hidden and revealed mode (#rref("CIRC-42")).
    Under K4: listed keys in hidden mode alone (#rref("CIRC-46")).], [@sec-circ-suites],
  [#decl("8d")], [Credential checks], [Under K1, K2 and K2P: holder binding, status,
    validity, freshness. Under K3: none (#rref("CIRC-42")). Under K4: freshness alone
    (#rref("CIRC-46")). Trust
    list and snapshot digest: #rref("CIRC-16"), #rref("CIRC-19").], [@sec-circ-trustenc,
    @sec-circ-checks],
  [#decl("8e")], [Request limits and capacities], [The request limits `bounds`,
    `credentialQuadBounds` and `tableRowBounds` are open in this version; the capacities are
    those of #rref("CIRC-10").], [@sec-circ-entry],
  [#decl("9")], [`verificationKey` and `parameters`], [The backend's verification key
    bytes; a JSON object with the members of Table 6; the key is established by derivation
    or from a catalogue.], [@sec-circ-entry, @sec-circ-key],
  [#decl("10")], [Fixed choices among permitted results], [The solutions kept by
    `LIMIT` and `OFFSET` (a slice) and the value of `SAMPLE`; `REDUCED` is evaluated as `DISTINCT` at every level;
    exact integer and decimal arithmetic, including running totals and the `AVG` quotient
    (#rref("CIRC-5")).],
    [@sec-circ-queries],
  [#decl("11")], [Public inputs and binding], [The words of #rref("CIRC-25") in order, each
    a field element in 32 bytes, most significant byte first. Binding argument: Table 8.],
    [@sec-circ-statement, @sec-circ-binding],
  [#decl("12")], [Dataset commitment], [Committed data: the signed messages of $C$ in
    order. `D.Commit` of the in-proof hash over a salt of 32
    bytes and their message words: under SHA-256 with a domain string, under
    Poseidon2-BN254 (configuration K2P of Table 3, the direct ACIR backend with this
    in-proof hash) with a domain and the salt reduced modulo $r$; the same in both
    modes; covers whole credentials.],
    [@sec-circ-commit],
  [#decl("13")], [`proofValue`], [The backend's proof bytes, at most 65536 bytes.],
    [@sec-circ-proof],
  [#decl("14")], [Issuance link], [The circuit recomputes each signed message from all
    quads of the credential: under the Merkle suites with an issuer-attested configuration
    (#mrk("MRK-52")), under `ecdsa-rdfc-2019` with a configuration that it checks
    (#rref("CIRC-43")).], [@sec-circ-dataset, @sec-circ-rdfc],
  [#decl("15")], [Possession after the request; access to hidden issuer signatures], [Under the knowledge soundness of the
    backend (A1), and under the conformance of the generator release (A3), the programs of
    the toolchain (A4) and, for a key from a catalogue, the catalogue (A5), which make the
    circuit the request's, private inputs that meet the issuer-signature condition C6 and
    the requested checks C11 can be extracted from the prover of a proof, among them each issuer signature in hidden mode and, under holder
    binding, each holder signature. Under holder binding, in addition, with the random
    challenge, the binding (A2) of the request digest and of the #emph[holder message],
    the hash of a domain value and the two halves of the request digest, whose encoding
    #rref("CIRC-18") gives, and the unforgeability of the holder's signature scheme, each holder key of a credential
    in scope signed after the request was created.],
    [@sec-circ-binding],
  [#decl("16")], [Capabilities per entry point], [Table 13 and #cite("ZKSPARQL-IMPL").], [@sec-circ-status],
  [#decl("17")], [Soundness and completeness], [Argument from service acceptance, each
    step with its assurance.], [@sec-circ-soundness],
  [#decl("18")], [Limits before expensive work], [#rref("CIRC-31").], [@sec-circ-verify],
)

Table 1: the declaration (#mreq("VCQ-MTH-5")).

== Configurations <sec-circ-config>

#rid("CIRC-34")
An entry #strong[MUST] name one input suite, one hash component and one backend by their
identifiers, and can name an in-proof hash (@sec-circ-entry). The #dfn[effective] in-proof
hash is the value of `inProofHash` or its Table 6 default (#mreq("VCQ-HASH-2")), and the
four effective components #strong[MUST] form a row of Table 3. `Supports` #strong[MUST]
refuse every other entry, among them every entry that names an in-proof hash without a row
in Table 2 (#mreq("VCQ-HASH-3")). Comparisons and compilation use the effective value. The
request digest covers the entry as received.

The components have these interfaces.

/ Input suite $S$: `S.profile` and `S.identifier`, an issuance profile and an identifier of
  #msec("sec-profile-registry"). `S.Open`, constraints that hold exactly when a word $m$ is
  the message word of the signed message that the suite defines for given quads, private
  proof values and key,
  with the cells of the quads computed by $H$. They expose the verification method and the
  creation time that $m$ covers. `S.SigVerify`, the suite's signature verification as
  constraints. `S.KeyValid`, its key validity rule. `S.KeyBytes`, `S.KeyLeaf` and
  `S.KeyWord`, which map a key to the bytes of a trust-list entry, to the field element
  representing the key in the trust-leaf hash of #rref("CIRC-15"), and to a public
  word. `S.Signed`, which maps a credential to its signed
  message. `S.Message`, which maps the bytes of a signed message to its message word: the
  message word of a credential $c$ is `S.Message(S.Signed(c))`, and a verifier applies
  `S.Message` to the `signedMessage` of a revealed record. Under the Merkle suites the
  signed message is the 32 bytes of one word below $r$, and `S.Message` returns that
  word. `S.Content`, a value that identifies the content
  of a credential and that no salt enters: under the Merkle suites a digest of the
  content value of #mrk("MRK-35"), under `ecdsa-rdfc-2019` a hash of the canonical
  document of @sec-circ-rdfc, each as Table 2 defines it. `S.Holder`, a signature scheme with its key encoding and its
  verification as constraints, for holder binding.
/ Hash component $H$: the prime $r$, above $2^128$, so that each half of a digest and each
  domain value of this document fits in one field element; a function $H$ from two to six field elements to one;
  and the #dfn[cell functions] that give the term identity, term
  hash, datatype identifier, language identifier, key class and comparison key of a term.
/ In-proof hash $D$: an identifier of #msec("sec-in-proof-hash"); `D.Digest`, a function
  from a byte string to 32 bytes; and `D.Commit`, a function from a salt of 32 bytes and a
  sequence of message words to 32 bytes, which the circuit computes as constraints. The
  #dfn[effective salt] is the value that `D.Commit` takes from its salt: under SHA-256 the
  32 salt bytes, under Poseidon2-BN254 the salt's residue modulo $r$ (Table 2). A
  #dfn[commitment collision] of `D.Commit` is two different pairs, each of an effective salt
  and an ordered sequence of message words, with one output. $D$
  computes the dataset commitment (@sec-circ-commit) and the last 32 words of
  `EncodeResult` (@sec-circ-result) (#mreq("VCQ-HASH-1")). The other hashes of the method stay with the party
  that defines them: the request digest and the digest of a trust list with
  #cite("ZKSPARQL-ANSWERS"), which fixes SHA-256; the hashes of the signed message and of
  the signature with $S$; cells, set roots, trust leaves, the holder message, status
  digests and the binding word, the fold of the public inputs (#rref("CIRC-25")), with $H$; the plan hash with the generator release
  (#rref("CIRC-11")); the digest of a catalogued key with `EstablishKey`, which fixes
  SHA-256; and the transcript of the proof system with $B$.
/ Backend $B$: the route from the output of a generator release to a circuit over the
  field of order $r$. `B.DeriveKey`, from a circuit to the verification key bytes.
  `B.Prove`, from a circuit and values for all its variables to proof bytes. `B.Verify`,
  from a key, a sequence of words and proof bytes to accept or reject. A run of `B.Prove`
  or `B.Verify` is #dfn[unreachable] when its caller fails to contact the backend to start
  it, and has #dfn[failed to run] when it starts and ends without its output.

#rid("CIRC-35")
A component #strong[MUST] have the following properties, and its row in Table 2
#strong[MUST] state for each property the assurance (#mreq("VCQ-MTH-6")) and its source.

- Input suite: its signature scheme is unforgeable under chosen-message attack (EUF-CMA of
  #msec("sec-premises")), and so is `S.Holder` where the suite has one. The signed message fixes the quads, the
  verification method and the creation time, and the key where the suite's message
  covers it, short of a collision of the suite's hash; where it does not, the trust leaf
  of the authorization condition C7 (#rref("CIRC-26")) binds the key to the verification
  method. For a suite with a tree salt that is
  secret and uniformly random, the signed message hides the quads in the model that the
  suite's specification states.
- Hash component: $H$ is #dfn[collision resistant], meaning that finding distinct inputs
  with the same output is infeasible, and each cell function is the one from
  which the input suite derives the cells of its quads.
- In-proof hash: `D.Digest` is collision resistant, finding a commitment collision of
  `D.Commit` is infeasible, and `D.Commit` hides
  the message words for a salt that is secret, uniformly random and used once.
- Backend: its proof system is complete, knowledge sound, zero knowledge, input binding and
  cross-key binding. `B.Verify` preserves every public-input word and its position. It
  rejects any byte string that does not encode exactly one complete proof. `B.DeriveKey` is deterministic for one reference
  string and gives different circuits different keys, and configurations with different
  in-proof hashes disjoint sets of keys, on both routes of `EstablishKey`. Where registered
  backends share `B.Verify`, cross-key binding and disjoint keys hold across the keys of all
  of them\; for any two registered backends with different verifier procedures, the sets of proof
  byte strings that their procedures accept are disjoint.

In Table 2 and below, $P$ is the field hash of #mrk("MRK-19"). Each of the labels
`RDFCMSG1`, `RDFCP256`, `VCQDIGST`, `NQP2DSET` and `MS26CONT` denotes the unsigned big-endian integer
of its eight ASCII bytes, as the domain names of #mrk("MRK-19") do.

#table(
  columns: (0.8fr, 2fr, 2.6fr, 2fr),
  table.header[Kind][Identifier][Definition][Properties and their assurance],
  [Input suite _Schnorr-Merkle_], [`schnorr-poseidon2-merkle-2026`, profile
    `vcq:MerkleRoot`],
    [#cite("ZK-MERKLE-CRYPTOSUITE"): Schnorr signatures over the curve Baby Jubjub; leaves
    and signed message under Poseidon2. `S.KeyBytes` is the 32 bytes in which the suite
    writes a curve point inside a signature. `S.KeyLeaf` is $H(mono("suite"), x, y)$ for
    the value `suite` of #mrk("MRK-22") and the coordinates $x$ and $y$ of the key.
    `S.KeyWord` is the term hash of the `xsd:string` literal whose lexical form is the
    Multikey encoding. `S.Holder` is the same Schnorr scheme, with a key in that encoding.
    For a credential with $k$ quads, whose quad hashes in strictly increasing order are
    $q_1$ to $q_k$, `S.Content` is $v_k$ for the content value of #mrk("MRK-35"), the number
    $k$ followed by those quad hashes, where
    $v_0 = P(mono("MS26CONT"), k)$ and $v_j = P(v_(j-1), q_j)$ for $j$ from 1 to $k$.
    The cells of the parameters and of computed terms take their comparison keys under the
    extended key profile of the member (#mrk("MRK-9")). The circuit uses the key of a leaf
    literal as a value only after the key check of #mrk("MRK-9"), and evaluates a
    comparison outside #mrk("MRK-12") as #mrk("MRK-13") requires, under Definition 2 of
    #msec("sec-answers") or by a
    case of #rref("CIRC-6"). The legacy timezone reading of #mrk("MRK-11") applies to the
    computation of a leaf alone.],
    [_Assumed_ (Issue 6), with the arguments of the cryptosuite, on the premises of
    #msec("sec-premises"): DL-BJJ for the signature, CR-P2 for the tree and the signed
    message, CR-SHA256 for the digest of the proof configuration (#mrk("MRK-22")), and RF-P2
    for the hiding of the quads under a secret, uniformly random tree salt. This Schnorr
    variant and the hiding of its signed message have no published proof (Issues 6 and 7).],
  [Input suite _ECDSA-RDFC_], [`ecdsa-rdfc-2019` with P-256 keys, profile
    `vcq:DataIntegrityRdfc`],
    [#cite("VC-DI-ECDSA") with RDFC-1.0 #cite("RDF-CANON"), for the canonical configuration
    $c$ and the canonical document $d$ of @sec-circ-rdfc, which gives `S.Open`. `S.Signed` is
    the 64-byte `signedMessage` of step 4 of #msec("sec-profile-rdfc") for $c$ and $d$, with
    P-256 and SHA-256. `S.Message` of a signed message of 64 bytes is
    $P(mono("RDFCMSG1"), 64, a_1, a_2, a_3)$, the value of the byte hash of #mrk("MRK-19")
    on those bytes, where $a_1$ and $a_2$ are
    their first two groups of 31 bytes and $a_3$ their last 2 bytes, each read as an unsigned
    big-endian integer. `S.SigVerify` is ECDSA verification #cite("FIPS186-5") over P-256
    with SHA-256 of a signature $(rho, sigma)$ over `S.Signed`; it accepts $(rho, sigma)$
    exactly when it accepts $(rho, N - sigma)$ for the order $N$ of P-256. `S.KeyValid`
    accepts a point of P-256 other than the point at infinity. `S.KeyBytes` is the 33-byte
    compressed point of #cite("SEC1"). `S.KeyLeaf` and `S.KeyWord` are both the byte hash of #mrk("MRK-19")
    with the domain `RDFCP256` on $x || y$, for the coordinates $x$ and $y$ of the key, 32
    bytes each, most significant byte first. `S.Content` is the last 32 bytes of
    `S.Signed`, $"SHA-256"(d)$. C5 of #rref("CIRC-26") compares it as two words, its first
    and its last 16 bytes, each read as an unsigned big-endian integer, and compares the
    field element `S.Content` of a Merkle suite as that element followed by the word 0. C5
    compares values within the entry's suite. #rref("CIRC-21") limits the holder's
    selection to that suite. In revealed mode #rref("CIRC-33") requires `Verify` to reject
    a statement containing a record that names another profile or identifier. The suite has
    no `S.Holder`. The cells of its terms, of
    the parameters and of computed terms take their comparison keys under the extended key
    profile of #cite("ZK-MERKLE-CRYPTOSUITE") (#mrk("MRK-9"), #mrk("MRK-10")).],
    [Unforgeability: _assumed_ (A2, Issue 6), on DL-P256 (#msec("sec-premises")). Binding,
    _assumed_ (A2, Issue 6): the signed message fixes the quads, the verification method
    and the creation time under CR-SHA256, and the message word
    fixes the signed message under CR-P2, because the three
    groups of a 64-byte string are below $r$ and determine it; the same packing applies to
    $x || y$. For one resolved policy, #rref("CIRC-15") hashes the key and verification
    method together in the trust leaf, and C7 requires a membership path for that leaf
    under the resolved policy (#mreq("VCQ-AUT-6")). Hiding: none. The suite has no salt, so a party that holds `S.Signed` tests
    guesses of $c$ and $d$.],
  [Input suite _HBS-Merkle_], [`lms-poseidon2-merkle-2026`, profile `vcq:MerkleRoot`],
    [#cite("ZK-MERKLE-CRYPTOSUITE"): the stateful hash-based signature over Poseidon2 of
    #mrk("MRK-59"); leaves and signed message under Poseidon2 as for Schnorr-Merkle, with
    the value `suite` of #mrk("MRK-22") for this member. `S.Open`, `S.Signed`, `S.Message`,
    `S.Content` and the cells are those of Schnorr-Merkle under this member's identifier,
    key and rules of #mrk("MRK-10") and #mrk("MRK-11"), under which every computation, that
    of a leaf included, reads timezones as the key check of #mrk("MRK-9") does.
    `S.SigVerify` is #mrk("MRK-59") on the signature that #mrk("MRK-60") decodes,
    and `S.KeyValid` the rule of #mrk("MRK-3") for this algorithm. `S.KeyBytes` is the key
    identifier $I$ and the root $T$, 32 bytes each, most significant byte first.
    `S.KeyLeaf` is $H(mono("suite"), I, T)$. `S.KeyWord` is the term hash of the
    `xsd:string` literal whose lexical form is the Multikey encoding. The suite has no
    `S.Holder` (#rref("CIRC-46")). Signature mode: hidden alone (#rref("CIRC-46")).],
    [Unforgeability: _assumed_ (A2, Issue 6), on the premise HBP of the cryptosuite
    (#link("../zk-merkle-cryptosuite/#sec-mrk-pq")[security by member]), with the preimage
    resistance of $P$ (PRE-P2, #msec("sec-premises")) and its second-preimage resistance as
    the cryptosuite defines it, both under distinct tweaks, a tweak being the first hash input, which identifies the key, the
    position and the purpose (#link("../zk-merkle-cryptosuite/#sec-mrk-hbs")[hash-based
    signature]), and the joint pseudorandomness, against both adversaries, of the
    derivations of #mrk("MRK-61"), for an issuer that meets every
    requirement of #mrk("MRK-61"), the generation of its secrets and the one-time use of
    each leaf under its durable record included (A6). Binding and
    hiding of the signed message: as for Schnorr-Merkle (Issues 6 and 7).],
  [Hash _Poseidon2 cells_], [#iri("urn:sparq:vcq:noir-query:poseidon2-cells:v1")], [$r$ is the order of the group
    of BN254. $H$ is the restriction of $P$ to two to six inputs, and the cell functions
    are the term functions of the Poseidon2 profile of #cite("ZK-MERKLE-CRYPTOSUITE").],
    [Collision resistance of $P$ at every number of inputs of A2, CR-P2
    (#msec("sec-premises")): _assumed_ (Issue 6). Same cell functions as the suite: by definition.],
  [In-proof hash _SHA-256_], [#iri("urn:sparq:vcq:hash:sha-256")], [SHA-256 #cite("FIPS180-4"). `D.Digest`
    of $x$ is the SHA-256 digest of $x$. `D.Commit` of a salt $s$ and message words $m_0$ to
    $m_(n-1)$ is the SHA-256 digest of the concatenation of $t$, $s$ and $m_0$ to
    $m_(n-1)$, where $t$ is the 11 bytes of the ASCII string `NQ/SUITE/V1` followed by 5
    zero bytes.], [Collision resistance of `D.Digest`, and infeasibility of a commitment
    collision of `D.Commit`: _assumed_, CR-SHA256 (A2, Issue 6). Hiding of
    `D.Commit`: _assumed_, RF-SHA256 (Issues 6 and 7).],
  [In-proof hash _Poseidon2-BN254_], [#iri("urn:sparq:vcq:hash:poseidon2-bn254")],
    [`D.Digest` of $x$ is the byte hash of #mrk("MRK-19") with the domain `VCQDIGST` on $x$,
    written as a word. `D.Commit` of a salt $s$ and message words $m_0$ to $m_(n-1)$ is the
    field construction (#mreq("VCQ-HASH-1")) $P(d, s', m_0, ..., m_(n-1))$, where the
    initial state of $P$ carries the number of inputs, $d$ is the
    domain of the 8-byte label `NQP2DSET`, $s'$, the effective salt, is $s$ read as an unsigned big-endian integer and
    reduced modulo $r$, and $m_i$ is the message word of slot $i$, in slot order. Its output
    is the 32-byte canonical big-endian encoding of the field element, written as the 32
    commitment words of #rref("CIRC-25"). The packing of the message words is injective,
    because each is a field element and $P$ separates numbers of inputs. For a uniformly random 32-byte salt, the reduced salt has more than 253 bits of
    min-entropy (the negative base-two logarithm of the largest probability), because each residue below $r$ has at most six preimages among the $2^256$
    salts.], [Collision resistance of `D.Digest`: _assumed_ (A2, Issue 6), as collision resistance
    of $P$ at the numbers of inputs of the byte hash of #mrk("MRK-19"). The domain
    `VCQDIGST`, the byte length and the ordered groups of 31 bytes determine the input, so
    two different byte strings give different inputs to $P$.
    Infeasibility of a commitment collision of `D.Commit`, over $s'$ and the message words:
    _assumed_ (A2, Issue 6), as CR-P2 for an output of one field
    element. Hiding of `D.Commit`:
    _assumed_, RF-P2 on the effective salt (Issues 6 and 7). `D.Commit` and `D.Digest` have no
    conformance vector of Table 12 (Issue 2).],
  [Backend _Noir_], [#iri("urn:sparq:noir:beta.21:bb:5.0.0-nightly.20260324")], [The release writes Noir
    source #cite("NOIR"), which `nargo 1.0.0-beta.21` compiles to the circuit format ACIR.
    `bb 5.0.0-nightly.20260324` #cite("BARRETENBERG") runs UltraHonk in its zero-knowledge
    variant over BN254, with KZG polynomial commitments #cite("KZG") and the verifier
    target `noir-recursive`. `B.DeriveKey` is the file `vk` of `bb write_vk`, `B.Prove` the
    file `proof` of `bb prove`, and `B.Verify` is `bb verify` with the public inputs as
    concatenated words. The reference string is the one for BN254 that this `bb` retrieves
    (Issue 8).],
    [All _assumed_ (Issue 1).],
  [Backend _ACIR_], [#iri("urn:sparq:acir:bb:5.0.0-nightly.20260324")], [The release writes ACIR
    directly. Proof system and programs as the row above.], [All _assumed_ (Issue 1).],
)

Table 2: the registered components, each with its kind and its short name in the first
column.

#issue(1)[
  No published analysis covers the UltraHonk variant that the pinned `bb` implements. For
  both backend rows every property of #rref("CIRC-35") is assumed, and so is the honest
  generation of the reference string (A1). The #rref("CIRC-35")
  assumptions cover the kind of zero knowledge, cross-key binding across both rows sharing
  `bb verify`, distinct keys for different circuits and disjoint key sets for different
  in-proof hashes. The key conditions cover derived and catalogued keys. A published proof or an audit of the pinned variant,
  with a record of how its reference string was generated, closes this issue for these rows.
]

#table(
  columns: (0.6fr, 1.6fr, 1.5fr, 1.6fr, 1fr),
  table.header[Row][Input suite][Hash][In-proof hash][Backend],
  [K1], [Schnorr-Merkle], [Poseidon2 cells], [SHA-256], [Noir],
  [K2], [Schnorr-Merkle], [Poseidon2 cells], [SHA-256], [ACIR],
  [K3], [ECDSA-RDFC], [Poseidon2 cells], [SHA-256], [Noir],
  [K2P], [Schnorr-Merkle], [Poseidon2 cells], [Poseidon2-BN254], [ACIR],
  [K4], [HBS-Merkle], [Poseidon2 cells], [SHA-256], [Noir],
)

Table 3: the registered configurations, each component by its short name in Table 2.

#issue(2)[
  The construction of `D.Commit` of `urn:sparq:vcq:hash:poseidon2-bn254` in Table 2 is
  fixed, and a different construction takes a new method IRI (#rref("CIRC-29")).
  #cite("ZKSPARQL-IMPL") describes the implementation of K2P and the public inputs of the code,
  under which no entry point runs K2P whole. No conformance vector of Table 12 covers `D.Commit` or `D.Digest`
  of this in-proof hash. The result digest under K2P, and the commitment condition C8
  (#rref("CIRC-26")) beyond the component tests of V12 (@sec-circ-soundness), are
  _assumed_. The 32 words
  of `D.Digest` of the selected in-proof hash in the public inputs of the host and the
  circuit, and the conformance vector sets R3 and R5 of Table 12 under K2P, among them salts whose integer value is at
  or above $r$, close this issue.
]

#rid("CIRC-36")
A revision of this document registers a component by a new row of Table 2 with a new
identifier, and a configuration by a new row of Table 3. The revision #strong[MUST] give
the row's interface, its evidence for #rref("CIRC-35"), its security properties as in
Table 9 or as the rows in which they differ from a registered configuration, and its rows
in Table 5. It #strong[MUST] leave unchanged the algorithms of @sec-circ-algorithms for
every registered configuration, and every definition that Tables 2 and 3 registered
before it.

#rid("CIRC-29")
A component identifier #strong[MUST] denote exactly the definition of its row, for a
backend including the programs, the proof system variant and the verifier target. A change
to an algorithm of @sec-circ-algorithms, to the relation of #rref("CIRC-26") or to a
component interface #strong[MUST] take a new method IRI (#mreq("VCQ-MTH-1")). A new
configuration whose input suite specializes steps of the algorithms or instantiates
conditions of the relation keeps the method IRI when the algorithms, the interfaces and the
conditions stay the same for every configuration registered before it. A member added to
an interface also keeps the method IRI when, for every configuration registered before
it, the member is defined from the existing members and every operation, encoding and
acceptance condition of that configuration stays the same. A new
generator release #strong[MUST] leave the condition under which `Verify` returns ok
unchanged, and takes a new `generator` value.

The in-proof hash entered the configuration in a revision of this document under the rule
above for a member added to an interface: for K1 to K3 it is SHA-256, the function that
`Commit` and `EncodeResult` used before, and every operation, encoding and acceptance
condition of K1 to K3 stays the same. A configuration that differs from a registered one in
its in-proof hash alone is a new row of Table 3 under the same method IRI. Its `D.Commit`
enters C8, so its circuit differs, and so must its verification key (#rref("CIRC-35"),
#rref("CIRC-45")).

== Supported queries and results <sec-circ-queries>

#rid("CIRC-4")
`Supports` #strong[MUST] accept a query only when it is a SELECT or ASK query of
#cite("SPARQL12-QUERY") that is built from the constructs of Table 4 alone, within the
restrictions stated there, and that compiles to a plan of at most 256 operator nodes, 1024
parameters and 16 variables per table.

#table(
  columns: (1.1fr, 3.4fr),
  table.header[Group][Constructs and restrictions],
  [Graph patterns], [Basic graph patterns whose terms are IRIs, literals and variables;
    group and join; `OPTIONAL`, also with a filter condition; `UNION`; `MINUS`; `FILTER`;
    `GRAPH` with an IRI or a variable; `VALUES`, each block with at most `bounds.rowsPerTable`
    rows;
    subqueries; `BIND` of a variable, of a constant term or of a boolean expression to a
    variable that is new in its group. A subquery, an `OPTIONAL` or an `EXISTS` that reads a
    variable bound outside it is supported in the forms that the entry's generator release
    compiles, which `Supports` finds by Compile Plan (Issue 5). A correlated aggregate is
    refused.],
  [Property paths], [Inverse, sequence, alternative, `+`, `*`, `?` and negated property
    sets with one or more members. Refused: a sequence in which a step can match the empty
    path, a `+`, `*` or `?` over a path that can match the empty path, and a path inside
    `EXISTS` that the compiler cannot reduce to triple patterns.],
  [Aggregation], [`GROUP BY` over variables; `HAVING` with a comparison of an aggregate
    with a numeric constant; `COUNT(*)`, and `COUNT`, `SUM`, `AVG`, `MIN`, `MAX` and
    `SAMPLE` of a variable, each also with `DISTINCT`.],
  [Solution modifiers], [Projection; `DISTINCT`; `REDUCED`, evaluated as `DISTINCT` at
    every level (#rref("CIRC-5"));
    `LIMIT` and `OFFSET` below $2^32$; `ORDER BY` on the outermost SELECT, with keys `?v`, `ASC(?v)` or
    `DESC(?v)` over projected variables. Refused: `ORDER BY` in a subquery, and `ORDER BY`
    together with `LIMIT` or `OFFSET` on the outermost SELECT.],
  [Expressions], [`=`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`, `!`; `IN` and `NOT IN` with
    at most 16 constants; `EXISTS` and `NOT EXISTS` as a filter; `+`, `-` and `*` on
    `xsd:integer` and `xsd:decimal` values. A call of any other function or cast, by name
    or by IRI, is refused, for example `BOUND`, `IF`, `COALESCE` and `sameTerm`.],
  [Datatypes with value comparison], [`xsd:integer` and its built-in derived types,
    `xsd:decimal`, `xsd:boolean`, `xsd:string`, `xsd:date` and `xsd:dateTime`.],
  [Constant terms], [Every constant term of the query, in a pattern, in a `VALUES` block
    or in an expression, at any depth of nesting, is an IRI or a literal without a base
    direction whose strings meet the length limit of #mrk("MRK-8"): the terms that the term
    encodings of #cite("ZK-MERKLE-CRYPTOSUITE") (#mrk("MRK-7")) and the cells of
    #rref("CIRC-30") represent. Admitted terms keep the term identity of
    #cite("RDF12-CONCEPTS").],
)

Table 4: the supported fragment.

Evaluation follows Definition 2 of #msec("sec-answers"), including the implicit timezone `Z`
and the extension for `xsd:date`. `GRAPH ?g` ranges over credential graphs and
`vcq:verifiedIssuers`.

Joins, `DISTINCT`, grouping, `MINUS` and `VALUES` compare terms by RDF term equality, for
which the circuit uses `enc`, `kind` and `scope` of a cell (@sec-circ-cells). The ordering
operators use the named ordering of #cite("SPARQL12-QUERY"), including its errors. An
expression is evaluated in full for every solution to which the algebra of
#cite("SPARQL12-QUERY") applies it: both operands of `&&` and of `||`, and every member of
an `IN` list. An #dfn[evaluation] of a query is one application of that algebra to the
input dataset with every expression evaluated in full, and with one choice at each point
where #cite("SPARQL12-QUERY") permits several results, such as the solutions that a slice
keeps or the minimum of two values that it leaves unordered.

The operators `=`, `!=`, `IN` and `NOT IN` take the datatypes of Table 4 and
`rdf:langString` as the #dfn[supported datatypes]. Membership uses `=` with SPARQL error
propagation. A comparison that meets an evaluation case of #rref("CIRC-6") is refused. Every other
comparison follows the operator mapping of #cite("SPARQL12-QUERY"), and `sameValue`
(section 17.4.2.2) where the mapping has no case: an IRI or a blank node equals the same
term alone, two literals that are the same RDF term are equal, and two literals that are
different RDF terms compare as follows.

- Both are well-typed in supported datatypes: they are equal exactly when their values
  are equal. A value of `xsd:string`, of `xsd:boolean`, of a numeric datatype, of one
  temporal datatype or of `rdf:langString` differs from every value of another of these,
  so a string is unequal to a number.
- Otherwise one is ill-typed or has another datatype: the comparison is an error, as
  #cite("SPARQL12-QUERY") defines.

For example, `"1"^^xsd:integer = "1.0"^^xsd:decimal` is true in a filter, and a join or
`DISTINCT` keeps the two literals apart as different RDF terms.

#rid("CIRC-6")
The closed list of #mreq("VCQ-ANS-6") has two parts. The #dfn[admission cases] are
conditions on the credentials under the request and the entry: those of #rref("CIRC-23"),
#rref("CIRC-32") and #rref("CIRC-44"); the capacities of #rref("CIRC-39") and
#rref("CIRC-40") for the run and for the selection (a range selector,
the test that chooses the interval of a credential's index to open, opens a run of
consecutive quads, and for a path-opened scan the holder selects matching quads under
#rref("CIRC-40") and supplies an index-tree path for each, @sec-circ-opened);
the selector key checks of #rref("CIRC-41") and, for range-opened and path-opened plans,
its rule on equal issuer digests, where the issuer digest is the byte hash of the encoded
`cred:issuer` IRI that the indexed member signs (#mrk("MRK-53")); two credentials whose roots have the same `cred:issuer`
IRI and whose values of `S.Content` are equal, which C5 of #rref("CIRC-26") excludes; and,
under open issuers, a nonempty sequence of credentials
whose trust leaves (#rref("CIRC-15")) have no canonical set root (#rref("CIRC-14")). The
#dfn[evaluation cases] are conditions on one evaluation: the cases below, the private value
reads of #rref("CIRC-41") and the answer `false` of a path-opened plan (#rref("CIRC-40")).
`Prove` #strong[MUST] refuse credentials that meet an admission case. It #strong[MUST]
refuse as _not provable_ when some evaluation of the query over the input dataset under the
choices of #rref("CIRC-5") gives the result of the statement and each such evaluation meets
an evaluation case, or when each evaluation under those choices meets one, and
#strong[MUST NOT] put a truth value or an error in place of such a case. For a range-opened
or path-opened plan these evaluations are the opened evaluations of #rref("CIRC-41"), and
the answer is checked over the whole credentials there. Condition C10 of
#rref("CIRC-26") refers to the evaluation cases alone.

- An operand of a comparison or of arithmetic is an `xsd:double` or `xsd:float` literal.
- A numeric operand, the result of arithmetic, the numeric result of an aggregate, or a running total of
  `SUM` or `AVG` has a value $v$ with
  $|v| dot 10^18 >= 2^112$ or with more than 18 fraction digits. The running totals of a
  group start at 0 and add the values that the aggregate takes, after any aggregate
  `DISTINCT`, one at a time in ascending cell order; each total is tested.
- An operand of a comparison is a well-typed literal of a datatype of Table 4 whose
  comparison key has the class `0x7F` #cite("ZK-MERKLE-CRYPTOSUITE"), a value that a key
  cannot represent.
- The operands are an `xsd:date` and an `xsd:dateTime` literal, or two temporal literals of
  which one has a timezone and the other has none.
- The operator is `<`, `<=`, `>` or `>=`, or the value ordering by which `MIN` or `MAX`
  selects a term, and an operand is a language-tagged string or an `xsd:string` literal
  whose key has the class `0x07`, a string above 30 bytes of UTF-8 or with U+0000. The
  `ORDER BY` of the outermost SELECT orders projected terms, whose order Check Result tests
  by their full values (#msec("sec-alg-result")).
- A #dfn[value read] computes the value of a literal from its lexical form for a
  comparison by value, for arithmetic or for an aggregate. It meets this case when it reads
  a literal of the input dataset, also one that a solution carries, whose lexical form is
  longer than the capacity of Table 7 for a value read. A constant of the query is read
  through its cell, whose key the verifier derives from the term parameter
  (#rref("CIRC-30")). The value of arithmetic or of `COUNT`, `SUM` or `AVG` is a number,
  to which the numeric bounds above alone apply, in whatever form an evaluator keeps it.
  A binding that a join, `DISTINCT` or grouping takes from several inputs is a literal of
  the input dataset when one of them takes it from the input dataset. A binding of a row
  that a slice keeps is a literal of the input dataset when a row of the slice's input that
  ties with the kept row in cell order takes that binding from the input dataset. In both
  cases the exception of #rref("CIRC-41") applies, by its test of RDF term equality
  (#mrk("MRK-14")) with a query constant.
  `MIN`, `MAX` and `SAMPLE` return an input term unchanged. For a later value read under
  any variable, the selected literal is a literal of the input dataset if any aggregate
  input supplies that same RDF term (#mrk("MRK-14")) from the input dataset, subject to
  the exception of #rref("CIRC-41"). The verifier computes some final bindings from the
  terms in the released row (#rref("CIRC-37")). Those reads are exempt from this limit.
  Computing a leaf or a term identity reads a string at the capacity of its position in Table 7 (#rref("CIRC-23")), and copying or comparing cells
  reads none.
- The table of an operator node would hold more rows than its request limit.
- A join, `DISTINCT`, grouping, `MINUS` or `VALUES` compares two different RDF terms whose
  cells have equal `enc`, `kind` and `scope` words, or, in a range-opened or path-opened
  plan, an expression compares a literal with a query constant that is a different RDF term
  whose cell has equal `enc` and `kind` words (#rref("CIRC-41")).

#rid("CIRC-5")
Where SPARQL permits several results, the result #strong[MUST] meet the following choices
(#mreq("VCQ-ANS-4")).

- `REDUCED`, in the outermost query and in every subquery, removes every duplicate
  solution, as `DISTINCT` does, before a slice of the same query selects from its
  solutions.
- `LIMIT` and `OFFSET` of a SELECT query or subquery, also one inside an ASK query, select
  from its solutions in cell order, with the columns in the order of `vars`
  (#msec("sec-canonical-result")) applied to that level: the order of its SELECT clause, or
  for `SELECT *` its in-scope variables sorted by code point. In this order a blank node has
  its term identity and the scope of its credential. `LIMIT` and `OFFSET` of an ASK query
  apply to the number of its solutions, and the answer is `true` exactly when a solution
  remains after them (Table 12, R6).
- Addition, subtraction and multiplication of `xsd:integer` and `xsd:decimal` values, the
  running totals of `SUM` and `AVG` and the quotient of `AVG` take their exact values, and
  #rref("CIRC-6") applies to each exact value before a term is formed from it. A quotient
  whose decimal expansion does not terminate has more than 18 fraction digits and no
  literal represents it, so an evaluation that computes it meets that case and #dfn[stops]
  there, without a result.
- `SAMPLE` returns, of the values that its variable takes in the group without an error,
  the one whose cell is first in cell order, and is unbound when there is none.

== Issuance profiles, issuer policy, signature modes <sec-circ-suites>

In Table 5, "specified" refers to this document, "implemented" to the sparq repository at
the commits that #cite("ZKSPARQL-IMPL") names, and "vector" to the repository tests, numbered V, of Table 11 (@sec-circ-vectors).
#emph[Pending] marks work that was under review at that commit and that neither this
document nor that code establishes. Policy forms are T (trust-list reference), L (listed
keys) and O (open issuers); modes are H (hidden) and R (revealed); entry points are the codes
of Table 13. A dash marks a row without support. The notes below the table give the reason
or the construction that would add support.

#{
  set text(size: 8.5pt)
  table(
    columns: (1.25fr, 2fr, 0.9fr, 0.75fr, 0.8fr, 0.85fr, 1.25fr, 0.85fr, 0.45fr),
    inset: (x: 2.6pt, y: 3.6pt),
    table.header[Profile][Identifier][Specified][Policy forms][Modes][Entry points][Implemented][Vector][Note],
    [#bid("vcq:MerkleRoot")], [#bid("schnorr-poseidon2-merkle-2026")], [yes], [T, L, O],
      [H, R; R alone under O], [E1, E3, E4, E5], [yes, repository format], [V1, V4, V5,
      repository format], [1],
    [#bid("vcq:MerkleRoot")], [#bid("schnorr-poseidon2-merkle-pos-2026")], [no; proposed
      extension, at risk], [—], [—], [—], [pending, at `966c30a83`], [none], [2],
    [#bid("vcq:MerkleRoot")], [#bid("eddsa-sha256-merkle-2026")], [no], [—], [—], [—], [no],
      [none], [3],
    [#bid("vcq:MerkleRoot")], [#bid("eddsa-sha256-merkle-salted-2026")], [no], [—], [—], [—],
      [no], [none], [3],
    [#bid("vcq:MerkleRoot")], [#bid("mldsa44-sha256-merkle-2026")], [no], [—], [—], [—], [no],
      [none], [3],
    [#bid("vcq:MerkleRoot")], [#bid("lms-poseidon2-merkle-2026")], [yes, K4], [L], [H],
      [E6], [yes, repository format, from `9e28048d8`], [V16, repository format], [10],
    [#bid("vcq:MerkleRoot")], [#bid("mldsa44-poseidon2-merkle-2026")], [no], [—], [—], [—],
      [yes, repository format, from `9e28048d8`], [V16 (shared checks, repository format)], [11],
    [#bid("vcq:DataIntegrityRdfc")], [#bid("ecdsa-rdfc-2019"), P-256], [yes, K3], [L], [H, R],
      [E2, E4], [yes, repository format, from `4ec3a3c5b122`], [V17, repository format], [4],
    [#bid("vcq:DataIntegrityRdfc")], [#bid("ecdsa-rdfc-2019"), P-384], [no], [—], [—], [—],
      [no], [none], [5],
    [#bid("vcq:DataIntegrityRdfc")], [#bid("eddsa-rdfc-2022")], [no], [—], [—], [—], [no],
      [none], [5],
    [#bid("vcq:DataIntegrityJcs")], [#bid("eddsa-jcs-2022")], [no], [—], [—], [—], [no],
      [none], [6],
    [#bid("vcq:DataIntegritySd")], [#bid("ecdsa-sd-2023")], [no], [—], [—], [—], [no], [none],
      [7],
    [#bid("vcq:DataIntegritySd")], [#bid("bbs-2023")], [no], [—], [—], [—], [no], [none], [7],
    [#bid("vcq:JoseCose")], [`EdDSA`], [no], [—], [—], [—], [no], [none], [8],
    [#bid("vcq:JoseCose")], [`ES256`], [no], [—], [—], [—], [no], [none], [8],
    [#bid("vcq:JoseCose")], [`ES384`], [no], [—], [—], [—], [no], [none], [8],
    [#bid("vcq:VcSdJwt")], [reserved], [no], [—], [—], [—], [no], [none], [9],
    [#bid("vcq:SdJwtVc")], [reserved], [no], [—], [—], [—], [no], [none], [9],
  )
}

Table 5: compatibility with the issuance profiles of #msec("sec-profile-registry")
(#mreq("VCQ-MTH-8")).

Notes to Table 5:

+ All four credential checks. #cite("ZKSPARQL-IMPL") gives the capabilities of each entry
  point of Table 13.
+ Opened scans (@sec-circ-opened): range and path openings of the member's index tree
  authenticate the quads that a scan reads (#mreq("VCQ-DAT-4")). Under this method IRI
  #rref("CIRC-34") refuses the member; the extension needs a method IRI and a registered
  configuration of its own (Issue 4).
+ An input suite with SHA-256 leaf and tree constraints, a hash component whose cell
  functions those leaves authenticate, and for hidden mode Ed25519 or ML-DSA-44
  verification as constraints. Its signed message is a SHA-256 digest, which can lie at or
  above $r$, so it takes a message word derived from it, as under `ecdsa-rdfc-2019`.
+ No credential checks (#rref("CIRC-42"), @sec-circ-rdfc). The circuit parses the
  canonical document into the quads, checks the canonical configuration and computes the
  two SHA-256 hashes; in hidden mode it verifies the signature.
+ An input suite as for P-256 (@sec-circ-rdfc): with SHA-384, a signed message of 96 bytes
  and P-384, or with Ed25519 #cite("VC-DI-EDDSA").
+ As `eddsa-rdfc-2022`, with the two hashes over the bytes of the JSON Canonicalization
  Scheme (JCS) of the Answers profile (#msec("sec-profile-jcs")) and the conversion of the
  JSON-LD document to quads as constraints.
+ Under `ecdsa-sd-2023` #cite("VC-DI-ECDSA") and `bbs-2023` #cite("VC-DI-BBS") the profile
  yields a view (#msec("sec-profile-sd")), and this method proves exact answers over whole
  credentials. A construction would authenticate the derived graph of each view in
  the circuit under the derived proof of the suite, establish that the answer over the views
  is a contained result (#mreq("VCQ-ANS-2")), and prove contained results alone, refusing a
  request with `inputCommitment` (#mreq("VCQ-ANS-3")).
+ For `application/vc+jwt` and `application/vc+cose` #cite("VC-JOSE-COSE"): an input suite
  that hashes the signing input of the JSON Web Signature (JWS) or the
  #link("https://www.rfc-editor.org/rfc/rfc9052#section-4.4")[`Sig_structure`], the
  structure that COSE encodes for signing,
  decodes the payload and converts it to quads as constraints, and for hidden mode the
  signature algorithm.
+ Reserved in #cite("ZKSPARQL-ANSWERS") (#mreq("VCQ-ISS-3")), which defines for these
  profiles neither a conversion to quads nor an issuance link (#mreq("VCQ-ISS-4")). A
  construction needs both, and then an input suite as in note 8.
+ Freshness is the credential check (#rref("CIRC-46")). The issuer
  key is stateful: each signature uses a one-time key that the issuer records as used
  (#mrk("MRK-61")).
+ #cite("ZKSPARQL-IMPL") describes how the code pairs the Poseidon2 profile with ML-DSA-44
  in revealed mode. #cite("ZK-MERKLE-CRYPTOSUITE") registers no such
  member. A specification needs a key encoding from which Check Revealed Signature Records
  (#msec("sec-alg-records")) obtains the public key under listed keys.

#rid("CIRC-7")
The key of every authorization-set entry that the method reads #strong[MUST] pass
`S.KeyValid`, and its IRIs #strong[MUST] meet the length limit of #mrk("MRK-8"). The entries that enter the issuer root (#rref("CIRC-15")) #strong[MUST]
number at most 16 and, except under open issuers, at least 1.

#rid("CIRC-46")
Under K4, `Supports` #strong[MUST] refuse (credential check) a request with
`holderBinding`, `statusPolicy` or `validityTime`, and #strong[MUST] refuse (other) a
request whose issuer policy has the trust-list-reference or open-issuers form or whose
`signatureMode` lacks hidden. `ResultKind` #strong[MUST] return an error for revealed mode
under K4. Under K4, condition C1 of #rref("CIRC-26") #strong[MUST] require the
signature-mode word of #rref("CIRC-25") to equal 1.

== Proof method entry <sec-circ-entry>

#rid("CIRC-8")
The `verificationKey` of an entry #strong[MUST] be `B.DeriveKey` of the circuit that the
generator release named in `parameters.generator` produces for the entry's plan under the
entry's configuration.

#rid("CIRC-9")
The `parameters` of an entry #strong[MUST] be a JSON object #cite("RFC8259") with the
members of Table 6 that are marked "always", any of the others and no further member.

#table(
  columns: (1.5fr, 1.1fr, 0.8fr, 3.2fr),
  table.header[Member][Type][Presence][Meaning and constraints],
  [`inputSuite`], [string], [always], [The identifier of the input suite.],
  [`hash`], [string], [always], [The identifier of the hash component.],
  [`inProofHash`], [string], [at choice], [The identifier of the in-proof hash. Absent, the
    value is `urn:sparq:vcq:hash:sha-256`.],
  [`backend`], [string], [always], [The identifier of the backend.],
  [`generator`], [string], [always], [The generator release: the 40 lowercase hexadecimal
    digits of its commit.],
  [`planHash`], [string], [always], [The plan hash, 32 bytes, as a byte string of
    #mreq("VCQ-DOC-8").],
  [`bounds`], [object], [always], [The request limits `credentials`, `quadsPerCredential`
    and `rowsPerTable`, each a positive integer; exactly when `inputSuite` is the
    indexed member, the run capacity `openedRun` (@sec-circ-opened); exactly when it is
    `ecdsa-rdfc-2019`, the byte limits `documentBytes` and `configBytes`
    (@sec-circ-rdfc); and no further member.],
  [`credentialQuadBounds`], [array of integers], [always], [`bounds.credentials`
    integers, each from 1 to `bounds.quadsPerCredential`: the request limit on the quads of
    the credential at that index.],
  [`tableRowBounds`], [array of integers], [at choice], [One integer per operator node of
    the plan, in node order: the request limit on the rows of that node's table. Each is a
    value of the row list of #rref("CIRC-10") at or below `bounds.rowsPerTable`. Absent,
    every table has the limit `bounds.rowsPerTable`.],
  [`openingProfile`], [string], [at choice; always under `ecdsa-rdfc-2019`], [`solid`, `long-objects` or `extended`, or, for
    an entry with the indexed member, `indexed` or `indexed-presence` (@sec-circ-opened), or,
    for an entry with `ecdsa-rdfc-2019`, `ecdsa-rdfc-2019` (@sec-circ-rdfc). Absent, the
    value is `solid`.],
  [`envelopeFeatures`], [integer], [always], [The sum of 1 for holder binding, 2 for
    status, 4 for validity and 8 for freshness, over the checks that the request has.],
)

Table 6: the members of `parameters`.

#rid("CIRC-10")
The capacity for a request limit #strong[MUST] be the least value at or above the limit in
its list: credentials 1, 2, 4; quads of a credential 4, 8, 16, 64; rows of a table 2, 4,
8, 16, 32. `Supports` #strong[MUST] refuse a limit above the largest value of its list.
The slots from `bounds.credentials` up to the credential capacity have the quad capacity 4
and stay unoccupied.

The opening profile fixes the capacities, in bytes of UTF-8, of the strings that the
circuit reads from a credential. The subject or predicate column counts the IRI string or
canonical blank-node label of a subject and the IRI string of a predicate, and the object
column the IRI string, canonical blank-node label or lexical form of an object.

#table(
  columns: (1.3fr, 1fr, 1fr, 1.4fr),
  table.header[Opening profile][Subject or predicate][Object][Verification method IRI],
  [`solid`], [64], [65], [32],
  [`long-objects`], [64], [137], [32],
  [`extended`], [128], [160], [128],
  [`indexed`, `indexed-presence`], [64], [65], [32],
  [`ecdsa-rdfc-2019`], [64], [65], [128],
)

Table 7: capacities of the opening profiles. In every profile a creation time has the
capacity 32, and a value read (#rref("CIRC-6")) of a literal of the input dataset has the
capacity 32, except a value read of
a literal of an opened quad under `indexed` and `indexed-presence`, which has the object
capacity. A
datatype IRI has the capacity 41 and a language tag 1, except under `ecdsa-rdfc-2019`,
where they have 53 and 16.

=== Generator release and plan hash <sec-circ-backends>

#rid("CIRC-11") The plan hash #strong[MUST] be BLAKE3 #cite("BLAKE3") of the release's canonical plan bytes. For one release, backend and in-proof hash, equal bytes #strong[MUST] yield the same circuit. The bytes #strong[MUST] cover all of the following.

- Node wiring, variables, row capacities and the release function of @sec-circ-post.
- Parameter kinds and each expression constant's class (IRI or blank node, numeric, date, date-time, boolean, string or other literal).
- Capacities for credentials, quads and rows, each slot's quad capacity and the opening profile's byte capacities. Include `documentBytes` and `configBytes` for K3.
- `envelopeFeatures` and the identifiers of S and H.

The configuration selects the backend and in-proof hash separately from these bytes. The key distinguishes them. For one configuration and generator, equal plan hashes give one key under BLAKE3 collision resistance and deterministic key derivation.

#rid("CIRC-20") For equal queries, parameters and checks a release #strong[MUST] produce the same plan interface (the output of Compile Plan, @sec-circ-compile), canonical bytes and circuit across runs and platforms. The operator nodes with their wiring and variables, and the node order, #strong[MUST] be the same with and without `tableRowBounds` and for all its values. Each compilation computes the row capacities of the nodes from its own limits (#rref("CIRC-10")).

To prepare an entry, the verifier service chooses the configuration, release and limits,
and checks the chosen `parameters` against the rules of #rref("CIRC-9") and
#rref("CIRC-10") that need no plan, apart from the presence of `planHash`. No entry exists
yet, so it runs Compile Plan directly on the query, those parameters and the request's
checks. To set per-node limits it first compiles with `tableRowBounds` omitted, checks
#rref("CIRC-4") and reads the nodes in node order. It then compiles with the selected
limits, checks #rref("CIRC-4") and the length of `tableRowBounds`, derives the key, and
writes the plan hash and the key to the entry, which from then on meets #rref("CIRC-8")
and #rref("CIRC-9").

== Proof representation <sec-circ-proof>

#rid("CIRC-12")
The `proofValue` of a presentation proof (#msec("sec-presentation-proof")) #strong[MUST] be
the byte string, in the encoding of #mreq("VCQ-DOC-8"), of the proof that `B.Prove` returns
for the circuit of the entry's plan, and that proof #strong[MUST] have at most 65536 bytes.

In a revealed signature record (#msec("sec-revealed-records")), `signedMessage` is
`S.Signed` and `signatureValue` holds the signature bytes of the input suite
(#mreq("VCQ-PRE-7")).

== Method-specific encodings <sec-circ-encodings>

Integers in words are unsigned unless a signed range is stated. Indices start at zero. All encodings use the components selected by the entry.

=== Cells <sec-circ-cells>

#rid("CIRC-30") A cell #strong[MUST] contain the following eight words in order. For a term $t$ of a credential in slot $i$, use these values.

+ `bound` is 1.
+ `kind` is 1 for an IRI, 2 for a blank node and 3 for a literal.
+ `enc` is the term identity of $t$.
+ `keyClass` is the literal's key class, otherwise 0.
+ `key` is the literal's comparison key, otherwise 0.
+ `dt` is the literal's datatype identifier, otherwise 0.
+ `lang` is the literal's language identifier, otherwise 0.
+ `scope` is $i + 1$ for a blank node, otherwise 0.

An unbound cell is eight zeros. A term parameter uses scope 0.

#rid("CIRC-13") A result cell #strong[MUST] use the term parameter encoding with `keyClass` and `key` set to 0. For a public blank-node label consisting of `b` followed by the decimal index $j$, including a graph name from #rref("CIRC-22"), the cell #strong[MUST] have `bound` 1, `kind` 2, `enc` $j + 1$ and all other words zero.

=== Canonical set root <sec-circ-setroot>

#rid("CIRC-14")
The canonical set root of a set of field elements #strong[MUST] be computed as follows.

+ If the set is empty, or a member is 0 or is at or above $r$, fail.
+ Sort the distinct members in ascending order as integers.
+ Append the field element 0 until the number of values is a power of two, $2^d$.
+ While more than one value remains, replace each pair of neighbours $(a, b)$, taken from
  the left, by $H(a, b)$.
+ If the remaining value is 0, fail. Return it as the root, with the depth $d$.

The membership path of the member at position $j$ of the sorted sequence has $d$ siblings,
lowest level first. At level $l$ the running value is the left argument of $H$ when bit $l$
of $j$ is 0, and the right argument otherwise. A circuit provides 4 levels, and the
siblings and the bits of $j$ at and above level $d$ are 0.

=== Authorization set and trust list <sec-circ-trustenc>

#rid("CIRC-15")
The #dfn[trust leaf] of an authorization-set entry (issuer, verification method, key $K$)
#strong[MUST] be
$H(mono("0x5643515f454b4559"), e_1, e_2, S."KeyLeaf"(K), e_3)$, where $e_1$ is the term
hash of the issuer's IRI, $e_2$ that of the verification method's IRI and $e_3$ that of the
IRI `https://w3id.org/security#assertionMethod`. An authorization-set entry
#dfn[admits the input suite] when its issuance profiles (#msec("sec-alg-policy")) include
`S.profile` and, where the identifiers of that profile are cryptosuite names, the
request's `cryptosuite` (#mreq("VCQ-REQ-12")) lists `S.identifier`. The #dfn[issuer root]
of a request #strong[MUST] be the canonical set root of the trust leaves of the
authorization-set entries that admit the input suite.

Under open issuers the entries are the triples of `issuer`, `id` of `verificationMethod`
and key of the revealed signature records. With no record, the issuer root word is 1 and
its depth word 0.

#rid("CIRC-16")
The bytes of a trust list #strong[MUST] be the UTF-8 encoding, at most 8192 bytes long, of
a JSON array of 1 to 16 pairwise different entries. Each entry #strong[MUST] be an array of
three strings: the issuer's absolute IRI, the verification method's absolute IRI, and
`S.KeyBytes` of a key that passes `S.KeyValid`, as lowercase hexadecimal digits, two per
byte.

=== Credential checks <sec-circ-checks>

#rid("CIRC-17")
A time #strong[MUST] be encoded as the number of milliseconds from 1970-01-01T00:00:00Z to
the instant. `Supports` #strong[MUST] refuse a `validityTime` or `earliestCreated` that is
before that origin, that has a fraction of a millisecond or that exceeds $2^63 - 1$
milliseconds. A time of a credential is a signed integer of 64 bits on the same scale.

#rid("CIRC-18")
For holder binding (#mreq("VCQ-CHK-3")), the object of `sec:publicKeyMultibase` #strong[MUST]
be a literal of the datatype `sec:multibase` whose lexical form is the Multikey encoding of
a key of `S.Holder`. The holder signature #strong[MUST] be the signature of `S.Holder` by
that key over the #dfn[holder message] $H(mono("0x5643515f45484f4c"), h_1, h_0)$. Here
$h_1$ is the first 16 bytes of the request digest and $h_0$ the last 16 bytes, each read as
an unsigned integer, most significant byte first. `Supports` #strong[MUST] treat the
`issuer` list of `holderBinding` as a set, ignoring order and repeats
(#mreq("VCQ-REQ-21")). It #strong[MUST] refuse more than 4 issuers in that set, an issuer
IRI beyond the length limit of #mrk("MRK-8"), two different issuer IRIs in that set with
equal term hashes, and holder
binding under an opening profile whose object capacity in Table 7 is below the length of the
Multikey encoding of a key of `S.Holder`: `solid`, `indexed` and `indexed-presence`.

#rid("CIRC-19")
The digest of a status snapshot (#mreq("VCQ-CHK-4")) #strong[MUST] be the word
$H(mono("0x5643515f45534e50"), e_l, e_p, b, d, t)$. Here $e_l$ is the term hash of the
status list credential's URL as an IRI, $e_p$ the term hash of the purpose as an
`xsd:string` literal, $b$ the number of bits of the list, with $1 <= b < 2^32$, and $d$ the
least integer with $b <= 2^d$. The value $t$ is the root of the tree with $2^d$ leaves in
which the leaf at index $j < b$ is $H(mono("0x5643515f45534c46"), beta_j, 0)$ for the bit
$beta_j$ at index $j$ of the list, the leftmost bit having the index 0
#cite("VC-BITSTRING-STATUS-LIST"). Every further leaf is the field element 0, and a node is
$H$ of its left and right child. A `statusPolicy` #strong[MUST] list at most 16 digests,
and `Supports` #strong[MUST] refuse a digest that is 0 or at or above $r$. The digest has
one purpose term, so it fixes all purposes of a snapshot (#mreq("VCQ-CHK-4")) only for a
snapshot with one purpose. A verifier service #strong[MUST] check that a snapshot has one
purpose before it puts the snapshot's digest in a request that lists an entry of this
method (#mreq("VCQ-CHK-6")), and #strong[MUST NOT] list an entry of this method in a request
whose `statusPolicy` needs a snapshot with more than one purpose.

For a status entry with the index $j$, the circuit takes $b$, $d$, $t$ and 32 siblings as
private inputs. It requires $j < b$, recomputes $t$ from the leaf of the bit 0 with the
first $d$ siblings in the orientation of #rref("CIRC-14"), and requires the later
siblings to be 0. It computes the digest from the entry's URL and purpose and shows by a
membership path that the accepted digests hold it, so the one purpose of the snapshot is
the entry's purpose (C11). The list length that
#cite("VC-BITSTRING-STATUS-LIST") asks for is the verifier's check under
#mreq("VCQ-CHK-6").

#rid("CIRC-32")
`Prove` #strong[MUST] refuse a credential in each of these cases. The request has
`statusPolicy` and the credential's root has more than one `cred:credentialStatus` entry.
The request has `holderBinding`, the credential is in scope and its key is of another
scheme than `S.Holder`. A time that a requested check reads has a fraction of a
millisecond or lies outside the range of #rref("CIRC-17"). When a requested check under a
Merkle suite needs the credential's creation instant (#mreq("VCQ-CHK-7") for a credential
without `cred:validFrom`, or #mreq("VCQ-CHK-8")), `Prove` #strong[MUST] refuse the
credential if the instant is absent, the #mrk("MRK-9") key check on the `created` literal
fails or the key class differs from `0x03`; the circuit reads the instant through that key
alone (#mrk("MRK-52")). A credential whose time has this
representation and fails a check falls under C11 instead, and `Prove` refuses it at
step 5.

= Algorithms <sec-circ-algorithms>

These algorithms implement #msec("sec-operations") and #mreq("VCQ-MTH-2"). The conventions of #msec("sec-alg-conventions") apply. Every operation takes the stored `request` and the selected `entry` first, as parsed by #msec("sec-alg-validate"), with the further inputs that Table 7 of #cite("ZKSPARQL-ANSWERS") lists for it. The 32-byte request digest $h$ is derived from `request` (#msec("sec-alg-digest")). S, H, D and B are the entry's components. A failed internal operation returns control to the calling step, which specifies the outcome.

== Compile Plan <sec-circ-compile>

Compile Plan gives the plan of a query. Inputs: a query, a `parameters` object and a set
of credential checks. The operations of this section pass `request.query`,
`entry.parameters` and the checks of the request; a verifier service that prepares an entry
passes the parameters it has chosen (@sec-circ-backends). Output: the #dfn[plan interface],
or a refusal. Vector: R2.

+ Remove `planHash` from the parameters, and give `inProofHash` its effective value
  (#rref("CIRC-34")).
+ Run the plan compiler of the release that `generator` names on the query, those
  parameters and the checks. If it refuses, refuse. Refuse also when a term parameter that
  it derives lacks a cell of #rref("CIRC-30"), which exists for an IRI or a literal without
  a base direction whose strings meet the length limit of #mrk("MRK-8") (#mrk("MRK-7"),
  #mrk("MRK-20")), or when an index parameter that it derives lies outside
  $0 <= i < r$.
+ Return the plan interface, which consists of:
  - the plan hash, the operator nodes in node order and the row capacity of each node's
    table;
  - the form, SELECT or ASK;
  - the parameter sequence: for every parameter its kind and its value. It holds one term
    parameter per constant term of the query, one index parameter per integer of `LIMIT`
    and `OFFSET`, and the further parameters that the compiler derives from the query;
  - for SELECT, the columns of the release function of @sec-circ-post: the released
    variables of the result, the proved columns, whose values the circuit proves, and the
    computed columns, which the verifier computes from them; and the #dfn[duplicate flag],
    which is set when the outermost level of the query has `DISTINCT` or `REDUCED`;
  - for SELECT, the row capacity $m$ of the result: the row capacity (#rref("CIRC-10")) of
    the table of the operator node that supplies the proved rows, which holds one row per
    occurrence of a solution of the result, also when no column is proved.

=== The release function <sec-circ-post>

#rid("CIRC-37")
For a SELECT query $Q$, the #dfn[release function] $"post"(Q)$ is fixed by $Q$ as follows,
and the plan interface of a generator release #strong[MUST] agree with it. Let $V$ be the
variables that the outermost level of $Q$ projects, and $E$ its algebra expression in
#cite("SPARQL12-QUERY"), section 18, at the point where the translation converts it to a
solution sequence (`ToList`), before `OrderBy`, `Project`, `Distinct`, `Reduced` and
`Slice`. Take the longest final run of `Extend` steps of $E$, possibly empty, over a
pattern $P_0$, in which every step binds a variable of $V$ outside the `ORDER BY` keys to a
constant term, to a variable or to a boolean expression, and every variable that the step
reads is in $V$ and is either in scope in $P_0$, in the sense of #cite("SPARQL12-QUERY"), or
the variable of an earlier step of the run.

- The #dfn[released variables] are `vars` of the canonical form
  (#msec("sec-canonical-result")). The #dfn[computed columns] are the variables of the run
  with their expressions, and the #dfn[proved columns] are the other released variables,
  in the order of `vars`.
- $"post"(Q)$ maps a multiset $T$ of solutions over the proved columns to the canonical
  results of $T$ extended by the steps of the run in turn. Each step is evaluated per
  solution, and an error, such as a variable that the solution leaves unbound, leaves the
  step's variable unbound in that solution. When the duplicate flag is set, $T$ holds each solution once.

The circuit proves $T$ (C10), and the verifier computes the rest in the clear
(@sec-circ-release, #msec("sec-alg-result")). For example, in
`SELECT ?x ?y WHERE { VALUES ?x { 1 } BIND(?x AS ?y) } ORDER BY ?x` the run binds `?y` to
`?x`, so `?x` is a proved column and `?y` a computed one. In
`SELECT ?y WHERE { VALUES ?x { 1 } BIND(?x AS ?y) }` the step reads `?x`, which is outside
$V$, so the run is empty and `?y` is a proved column. In
`SELECT ?x ?y WHERE { VALUES ?x { 1 UNDEF } BIND(?x AS ?y) }` the variable `?x` is in scope
in $P_0$, so `?x` is a proved column and `?y` a computed one, and the solution that `UNDEF`
gives binds neither.

== Supports <sec-circ-supports>

`Supports` decides whether the method answers a request with an entry. Inputs: none
further. Output: ok, or a refusal with the reason _credential check_ or _other_, for which
Admit Proof Method Entry (#msec("sec-alg-admit")) raises
`UNSUPPORTED_CREDENTIAL_CHECK_ERROR` or `PROOF_METHOD_NOT_ADMITTED_ERROR`. Vector: R1.

+ If `entry.parameters` names the input suite `ecdsa-rdfc-2019` and the request has a
  credential check, refuse (credential check). If it names that suite and fails
  #rref("CIRC-42"), refuse (other). If it names `lms-poseidon2-merkle-2026` and the request
  meets a case of #rref("CIRC-46"), refuse with the reason of that case.
+ If `entry.parameters` fails #rref("CIRC-34") or a rule of #rref("CIRC-9") or
  #rref("CIRC-10") that needs no plan, or names a configuration, a generator release or an opening profile that the implementation
  lacks, refuse (other).
+ If no trust requirement names `S.profile` in its `securingMechanism`
  (#mreq("VCQ-REQ-11")), or the identifiers of that profile are cryptosuite names and the
  request's `cryptosuite` omits `S.identifier`, or the issuer policy has a form that the
  implementation lacks, refuse (other).
+ If `signatureMode` lists neither hidden nor revealed, or the policy has the open-issuers
  form and `signatureMode` lacks revealed, refuse (other).
+ If the issuer policy has the listed-keys form, and the entries of #rref("CIRC-15") fail
  #rref("CIRC-7") or their issuer root fails (#rref("CIRC-14")), refuse (other).
+ If the request has a credential check that the implementation lacks, or a value of a check
  fails #rref("CIRC-17"), #rref("CIRC-18") or #rref("CIRC-19"), refuse (credential check).
  If the request has `statusPolicy` and the canonical set root of its accepted status
  digests fails (#rref("CIRC-14")), refuse (credential check).
+ If the query is an ASK query and `maxResultSize` is 0, refuse (other).
+ If the query uses a construct outside Table 4, refuse (other). Run Compile Plan. If it
  refuses, if the plan exceeds a limit of #rref("CIRC-4"), or if `tableRowBounds` is
  present with a length other than the number of operator nodes, refuse (other).
+ Return ok.

== ResultKind <sec-circ-resultkind>

`ResultKind` takes the signature mode IRI and determines the result kind for Create and Check Result (R1).

+ Return _exact answer_ for revealed mode except under K4 (#rref("CIRC-46")), or for hidden mode under a trust-list reference or listed keys.
+ Otherwise return an error. Check Result raises `SIGNATURE_MODE_ERROR`.

== EstablishKey <sec-circ-key>

`EstablishKey` decides whether the entry's key is the key of the circuit that enforces the
statement for the request. Inputs: none further. Output: ok, or an error, for which Admit
Proof Method Entry raises `VERIFICATION_KEY_MISMATCH_ERROR`. Vector: R2.

+ Run Compile Plan. If it refuses, or its plan hash differs from `planHash`, return an
  error.
+ Obtain the verification key for the plan by one of two routes. Derivation: generate the
  circuit with the generator release and run `B.DeriveKey`. Catalogue: look up the
  `generator`, the configuration and the plan hash in a catalogue whose publisher the
  component trusts (#rref("CIRC-28")) and that holds, for each key,
  its SHA-256 digest, and return an error if the digest of the key found differs. If
  neither route completes, return an error.
+ If the key differs from `entry.verificationKey`, return an error.
+ If a catalogue that the component holds lists `entry.verificationKey` under another
  configuration than that of `entry`, return an error.
+ Return ok.

#rid("CIRC-28")
A key in a catalogue #strong[MUST] be the output of the derivation route for its
`generator`, configuration and plan hash, and a component #strong[MUST] take keys only from
a catalogue whose publisher it trusts for that.

#rid("CIRC-45")
A catalogue #strong[MUST] list each key under exactly one configuration, and `EstablishKey`
#strong[MUST] refuse a key that a catalogue lists under another configuration than the
entry's. With #rref("CIRC-35"), which gives different circuits different keys, a key thereby
belongs to one configuration, and configurations that differ in their in-proof hash have
different keys.

== DecodeTrustList <sec-circ-decode>

`DecodeTrustList` decodes a trust list for Resolve Issuer Policy
(#msec("sec-alg-policy")), which raises `ISSUER_POLICY_ERROR` on its error. Input: a byte
sequence. Output: an authorization set, or an error. Vector: R4.

+ If the sequence is longer than 8192 bytes, return an error.
+ Decode the bytes as UTF-8 and parse them as JSON, and return an error as soon as either
  fails or a seventeenth entry begins.
+ If the value fails #rref("CIRC-16"), or the issuer root of the entries that admit the
  input suite (#rref("CIRC-15")) fails (#rref("CIRC-14")), return an error.
+ Return the set of entries (issuer, verification method, key), each with the issuance
  profiles in `securingMechanism` of the request's trust requirement, which
  #msec("sec-alg-policy") expects. Whether an entry admits the input suite
  (#rref("CIRC-15")) also depends on the request's `cryptosuite`.

== Order, GraphName and the issuance link <sec-circ-dataset>

`Order` fixes the sequence of credentials for Build Input Dataset
(#msec("sec-alg-dataset")). Inputs: the signature mode, which leaves the sequence
unchanged, and the admitted credentials, as a sequence in the order in which the holder
service supplies them. Output: the sequence $C = (c_0, ..., c_(n-1))$, or an error, for
which that algorithm raises `CREDENTIAL_NOT_ADMITTED_ERROR`. Vector: R3.

A #dfn[direct value read] is a value read (#rref("CIRC-6")) of the object of a quad that a
scan reads from one credential, a quad that matches the scan's pattern or, for an opened
scan, a quad of its run or selection (@sec-circ-opened). It is made by a filter node, or by
an extend node that binds the value of an expression, that is the only reader of the
scan's table and lies outside `EXISTS`, `NOT EXISTS` and every pattern that reads a
variable bound outside it. Such a node evaluates its expression on every row of the
table, so every evaluation makes the read.

+ Run Compile Plan. If a credential falls under #rref("CIRC-23"), #rref("CIRC-32") or
  #rref("CIRC-44"), if a direct value read reads one of its literals beyond the capacity of
  Table 7 for a value read, or if under open issuers its trust leaf (#rref("CIRC-15")) is
  0, return an error.
+ For an entry with the indexed member, apply the definitions of @sec-circ-opened. If a
  credential gives a range-opened scan of the plan a run longer than `bounds.openedRun`,
  gives a path-opened scan more selected quads than that capacity, for a selector with a
  fixed object or an interval holds in its run or as a neighbour of the run a literal whose
  key the circuit cannot check (#mrk("MRK-55")), or has a literal that a direct value read
  reads privately outside the range of #rref("CIRC-41"), return an error.
+ Return the input sequence.

Steps 1 and 2 test the admission cases of #rref("CIRC-6") that a single credential meets
under the request and the entry, and its direct value reads. The method assigns these to
step 6 of Create Answer Presentation (#mreq("VCQ-STM-2")), so the holder service fails in
Build Input Dataset, before consent, and step 2 of `Prove` refuses them as well. It reserves
the admission cases that involve several credentials, such as two credentials of one issuer
in a range-opened or path-opened plan or, under open issuers, a nonempty sequence whose
trust leaves have no canonical set root, for `Prove` and assigns them to step 12, where
step 2 of `Prove` tests them.
Value reads that depend on the evaluation remain with step 3 of `Prove`.

#rid("CIRC-21")
Unless step 1 or 2 returns an error, `Order` #strong[MUST] return every admitted credential
once, in the order of its input. In step 4 of Create Answer Presentation
(#msec("sec-alg-create")) this method supports an entry and a mode for the selected
credentials only when each of them has the issuance profile `S.profile` and the identifier
`S.identifier` of the entry's input suite. The holder service #strong[MUST] supply only
such credentials, for which Verify Proof of the input suite returned `verified` true: that of
#cite("ZK-MERKLE-CRYPTOSUITE") (#mrk("MRK-44")), as #mrk("MRK-52") requires, or that of
#cite("VC-DI-ECDSA"). For an agreed dataset commitment, the holder service #strong[MUST]
supply the credentials in the order used to compute it. An order derived from values of a credential #strong[MUST] be derived from the
signed message (#mrk("MRK-36")).

`GraphName` gives the name of a credential graph. Input: an index $i$. Output: a blank
node. Vector: R3.

+ Let $h_1$ and $h_0$ be the halves of the request digest as in #rref("CIRC-18").
+ Return the blank node whose cell has `kind` 2, `enc` equal to
  $H(mono("0x4d53323647525048"), h_1, h_0, i)$ and the scope $i + 1$. It differs from the
  blank nodes of the credentials (#msec("sec-input")) short of a collision with a term
  identity.

#rid("CIRC-22")
`GraphName(request, entry, i)` #strong[MUST] be the output of these two steps.

For the issuance link (#mreq("VCQ-ISS-4")) the circuit holds every quad of a credential
and shows `S.Open`: under a Merkle suite the leaves, the Merkle root and the signed message
follow from the quads as the input suite specifies. The signature over this message is
verified in the circuit or, in revealed mode, by the verifier service. These quads are the
source quads from which C9 builds the input dataset.

Under a Merkle suite the opening has an issuer-attested configuration in both modes
(#mrk("MRK-52")): the signed message also binds the digest of the proof configuration, the
creation time, the verification method and the key, and the first three are private inputs
of the opening. The duty of the holder service is #rref("CIRC-21"): it opens only a
credential for which Verify Proof returned `verified` true, which admits the purpose
`assertionMethod` alone and no `expires`. A verifier service cannot observe that duty, so
for the verifier the form of the unopened configuration rests on A6 (Issue 3).

For #mrk("MRK-51"), the values of the second and third groups of #mrk("MRK-34") are
classified as follows under a Merkle suite.

- Signed message: private in hidden mode. In revealed mode a public input through
  `S.Message` in item 10 of #rref("CIRC-25"), which the verifier computes from the
  record's `signedMessage`.
- Signature: private in hidden mode. In revealed mode outside the public inputs: the
  verifier service takes it from the record's `signatureValue` and checks it
  (#msec("sec-alg-records")).
- Public key: private in hidden mode. In revealed mode bound to item 10 through
  `S.KeyWord`, which the verifier computes from the authorization-set entry of the record's
  verification method or, under open issuers, from the record's Multikey.
- Verification method: private in hidden mode. In revealed mode bound to item 10 through
  its term hash, which the verifier computes from the IRI of the record's verification
  method.
- The digest of the proof configuration, its halves and the creation time: private in both
  modes.

#issue(3)[
  Under the Merkle suites the circuit leaves the digest of the proof configuration
  unopened. For the verifier, two things rest on assumption A6: that this digest belongs
  to a configuration with the type, the cryptosuite name and the proof purpose that
  #cite("ZK-MERKLE-CRYPTOSUITE") requires, and that the creation time and verification
  method that the circuit takes as private inputs are those of that configuration. A
  circuit that checks the configuration as the first means of #mrk("MRK-52") requires,
  with a test in which a signed configuration of another type, cryptosuite name or proof
  purpose is refused, closes this issue. Under `ecdsa-rdfc-2019` the circuit already
  checks the configuration (#rref("CIRC-43")).
]

#rid("CIRC-23")
`Prove` #strong[MUST] refuse a credential in which a string that the opening reads
exceeds the capacity of its position in Table 7, a term is a triple term, a quad has the predicate `vcq:verifiedIssuer`
or the proof configuration has no verification method.

=== Opened scans <sec-circ-opened>

*Feature at risk.* This section specifies an extension for the indexed member `schnorr-poseidon2-merkle-pos-2026`. Its issuer signs a message covering a primary tree and a second tree ordered by predicate, object comparison key, object identity, subject identity and graph identity (#mrk("MRK-53")). The second tree lets a prover authenticate individual quads or a complete interval of quads.

The extension changes the suite interface and circuit relation. It requires a new method IRI under #rref("CIRC-29"). Table 3 gives the current method's configurations, so #rref("CIRC-34") refuses the indexed member. The change under review uses the provisional IRI #iri("urn:sparq:vcq:method:noir-query-pos:v1") for both indexed profiles, including an `indexed` plan that opens whole credentials. It uses the Table 1 IRI for all other profiles. The choice appears in the stored description of the method (`MethodDescriptor`), the canonical RDF of the request and the declaration returned by `Circuit::declaration` in the Answers adapter (`proof-methods/answers`).

An #dfn[opened scan] fills its table from quads returned by openings. A #dfn[range-opened scan] uses one range opening of the index tree per credential (#mrk("MRK-55")). A #dfn[path-opened scan] uses paths for quads selected by the holder (#mrk("MRK-54")). The #dfn[run capacity] `bounds.openedRun` limits the quads of the run (#rref("CIRC-39")) that one range-opened scan returns from one credential, or the quads that one path-opened scan selects from one credential. Each range opening also has up to two quad-and-path slots for the neighbours of its run (#mrk("MRK-55")), and the padding of C3 (#rref("CIRC-41")) lies outside the positions read.

Classify nodes after the compiler has reduced the query to the operations covered by the plan hash. An #dfn[ordinary node] is a unit (one empty solution), scan, values, join, filter, projection, distinct or slice node with the following restrictions.

- An ordinary filter reads one row using variables, constants, the six comparisons, `&&`, `||`, `!` and `IN`.
- A join is ordinary unless an explicit `tableRowBounds` gives either input or the output a limit above 4.
- Arithmetic, `EXISTS`, aggregates and paths that remain after reduction to scans and joins are other kinds of nodes.

#rid("CIRC-38") An entry #strong[MUST] have the `openingProfile` `indexed` or `indexed-presence` exactly when its `inputSuite` is the indexed member. Such an entry #strong[MUST] have `bounds.openedRun`, an integer from 1 to 64; `Supports` #strong[MUST] refuse another value. Compile Plan #strong[MUST] decide from the plan alone which scans to open. Canonical plan bytes #strong[MUST] cover that decision, the selector form of each range-opened scan and the run capacity, including for a whole opening.

An #dfn[openable plan] has `envelopeFeatures` zero and only ordinary nodes. Apply one rule to the entire plan.

+ Under `indexed`, range-open every scan of the default graph or of a credential graph if the plan is openable, has at least one scan and each scan pattern has either a constant predicate and a variable subject or three constants. Otherwise open every credential whole, retaining C5 of #rref("CIRC-26").
+ Under `indexed-presence`, path-open every scan of the default graph or of a credential graph of an openable ASK plan with at least one scan and no slice. All scan patterns qualify. In every other case Compile Plan refuses.

#rid("CIRC-39") For a range-opened scan the #dfn[selector], the test defining the portion of the index to open, #strong[MUST] fix the predicate, any constant object and, for a pattern of three constants, the subject. Include an interval exactly when all the following hold.

- The object is a variable and a single filter node is the only reader of the scan table.
- The filter consists of one lower bound, one upper bound or their conjunction. Each comparison has that variable on the left, `>`, `>=`, `<` or `<=` as operator and a literal constant on the right.
- All the constants have the same class, either `0x01` or `0x08`.

Every term identity and key that the selector fixes, those of the predicate and of a fixed
object or subject, and the key of each present bound constant #strong[MUST] be derived from
the term parameter at the position of the pattern or the filter that it stands for, under
the extended key profile with the timezone grammar that #mrk("MRK-55") prescribes, and
#strong[MUST] equal the corresponding words of that parameter's cell (#rref("CIRC-30")), so
that it stands for that term alone. The circuit #strong[MUST] then form the interval
endpoints from those bound keys by the strict adjustments and defaults of #mrk("MRK-55").

For each credential the opening returns a #dfn[run], the consecutive quads inside the selector. A scan of the default graph takes the pattern's solutions over the RDF merge of the runs of all occupied slots, so that a ground triple of two credentials gives one solution, as in the default graph of Definition 1 of #msec("sec-input"). A scan of a credential graph takes them over the run of that credential alone. A scan of `vcq:verifiedIssuers` reads only the triples that C9 builds from the authenticated issuer digests of the occupied slots (#mrk("MRK-56")). Under `GRAPH ?g` a scan combines the credential graphs, each from its own run under its name of #rref("CIRC-22"), with the issuer graph. Apply the filter to the resulting rows even when it supplied the interval. `Prove` #strong[MUST] refuse as _not provable_ a run longer than the run capacity.

Under #mrk("MRK-56") the run contains every credential quad inside the selector, and no verified-issuer triple, which #mrk("MRK-58") keeps out of the credential quads. With fixed terms alone this gives the whole scan's table. With an interval, every matching quad outside it makes at least one bound false or an error by Definition 2 and #mrk("MRK-58"). The filter output is therefore the same. Range-opened plans establish exact SELECT and ASK answers, including `false`. Apply the evaluation cases of #rref("CIRC-6"), the table limits among them, to the tables actually computed.

#rid("CIRC-40") For path-opened plans the circuit #strong[MUST] require ASK row word 1 and take the pattern's solutions over the opened quads. For each scan and credential `Prove` #strong[MUST] select the matching quads, applying the bounds of #rref("CIRC-39") when the sole reader is such a filter. With one scan, no values node and no other filter, select just the first such quad in primary-tree order, if any. Refuse as _not provable_ if more quads remain than the run capacity or if the answer is `false`.

The rules of #rref("CIRC-39") for the default graph, the credential graphs and the issuer graph apply with the opened quads in place of the runs. Ordinary nodes other than slice preserve an existing solution as their inputs grow. A true ASK over these openings therefore remains true over all quads.

#rid("CIRC-41") For a range-opened or path-opened plan the generator and prover #strong[MUST] apply #rref("CIRC-26") with these changes.

- *C3.* Every string length read, including those of the creation time, the verification method and the neighbours, is at most the capacity of its position in Table 7, and the bytes past it are zero. At slots $i >= n$ the quad count, all run lengths and all range starts are zero. Their remaining values enter no table and no check. In an occupied slot, check the quad and path at each position read under #mrk("MRK-55"), including each available neighbour of an empty or nonempty run. Treat the remaining positions of a range opening as padding, which enters no table and no check. Only the quads of a run and of the selected paths enter a table. Siblings above the slot's tree depth are zero.
- *Private values.* Per occupied slot, the inputs of the #mrk("MRK-53") signed message, the openings and the neighbours that C3 reads replace the quads of the slot, in the private values and in step 5 of `Prove`.
- *C2.* Replace the second sentence: the quad count that C4 authenticates for occupied slot $i$ is from 1 to `credentialQuadBounds[i]`. A run or a selection can be empty.
- *C4.* In every occupied slot require `S.KeyValid` and the #mrk("MRK-53") signed message for the tree salt, quad count, primary root, index root, issuer digest, configuration digest, creation time and verification method. Each opening is a path or range opening of the index tree for that salt and count. Combine openings under #mrk("MRK-56"), using their common index root or a private root where there is no opening.
- *C5.* The occupied slots have pairwise different issuer digests.
- *C9.* For issuer digest $iota$ use `P(1, iota)` as the issuer IRI's term identity in the verified-issuer triple and `P(1, iota, 0)` as its term hash in C6 and C7. The opened scans read the solutions that #rref("CIRC-39") or #rref("CIRC-40") gives over the returned quads of the occupied slots, and an #dfn[opened evaluation] is an evaluation of the plan with these scans.
- *C10.* Replace only the first sentence. For range openings some opened evaluation over the tables of C9, with the choices of #rref("CIRC-5"), meets the limits and no evaluation case of #rref("CIRC-6") and gives a result $R$. For path openings some opened evaluation gives `true` and meets no evaluation case, and $R$ is `true`. Retain the rules binding $R$ to the row and count words. That $R$ is also the answer over all quads of the credentials is a consequence that the soundness argument derives (S3, @sec-circ-soundness), and step 3 of `Prove` checks it over the whole credentials.

For a range-opened or path-opened plan, `Prove` #strong[MUST] refuse as _not provable_ the following.

- Two credentials with equal issuer digests.
- A literal that an ordinary filter reads privately as a value outside the range stated below.
- For a selector with a fixed object or an interval, a literal of the run or of a neighbour whose key the circuit cannot check (#mrk("MRK-55")).

A plan that opens every credential whole keeps C5 of #rref("CIRC-26"), which admits two credentials of one issuer with different values of `S.Content`. A literal is read through a query constant exactly when the two are the same RDF term (#mrk("MRK-14")), which the circuit tests on the `enc` and `kind` words of their cells (a different term with equal words meets the last case of #rref("CIRC-6")). Private value reads and selector key checks support `xsd:string` and the classes `0x01`, `0x03`, `0x05` and `0x08`, with a lexical form and a datatype IRI within their Table 7 capacities. The capacity case of #rref("CIRC-23") applies to the strings of Table 7 that the circuit reads, and its other cases to the whole credential, which `Prove` holds.

For an opened plan, step 3 of `Prove` reads as follows. It checks the answer over the whole credentials and tests the evaluation cases and limits of #rref("CIRC-6") on the opened evaluations, over the tables of C9. If no evaluation over the input dataset of the whole credentials with the choices of #rref("CIRC-5") gives an answer whose canonical result is the result of $x$, refuse (not provable) when each opened evaluation meets an evaluation case of #rref("CIRC-6"), as one that stops (#rref("CIRC-5")) does, and (other) otherwise. Otherwise, if an opened evaluation gives the result and meets no evaluation case, continue. Otherwise refuse (not provable) when an opened evaluation gives the result or each opened evaluation meets an evaluation case, as under a path-opened plan whose answer is `false`, and (other) otherwise.

One credential per issuer meets #mrk("MRK-35"). The signed issuer digest links C7's issuer to the quads. C4 and the issuer's compliance with #mrk("MRK-58") establish Convert Payload steps 4 to 6 under #mrk("MRK-32").

The verifier's choice of plan fixes the opening strategy through the plan hash. Work for opened scans grows with run capacity, including paths, range neighbours and selector key checks. Whole openings depend on the quad capacity of every slot. Measurements over the expected credentials guide the choice.

#issue(4)[
  The method IRI and configuration remain provisional. Decisions are needed on checks, other node kinds, range patterns with a constant subject and a variable elsewhere, and the literals that an ordinary filter can read privately and whose keys a selector check reads. The change under review has gadget tests. The revised C2 to C5, C9 and C10 are _assumed_, with index ordering and the conditions of #mrk("MRK-58") on the issuer's word (A6). Registration with vectors for each condition would close this issue. Those vectors include the following cases, each with its expected outcome. A refusal by `Order` raises `CREDENTIAL_NOT_ADMITTED_ERROR` in Build Input Dataset.

  - An empty run with neighbours on both sides: at the circuit level, an assignment with an empty scan table that satisfies the relation of #rref("CIRC-41"); at the service level, an exchange that `Verify` and Verify Answer Presentation accept.
  - The query `SELECT ?s WHERE { ?s <urn:p> ?v }` under `indexed` over two credentials of one issuer with different contents, valid signatures, fitting runs and a correct result: refused by `Prove` as _not provable_ at step 2; through Create Answer Presentation, `CONSENT_REFUSED_ERROR` at step 11 when the holder declines and `RESULT_NOT_PROVABLE_ERROR` at step 12 when the holder approves. The query `SELECT (COUNT(*) AS ?c) WHERE { ?s <urn:p> ?v }`, whose aggregate makes the plan open every credential whole, over the same credentials: proved.
  - A SELECT over a ground triple that two credentials share: one solution, proved.
  - The query `ASK { GRAPH ?g { ?s <https://w3id.org/sparq/vcq#verifiedIssuer> <urn:I> } }` under `indexed-presence` over one credential of `<urn:I>`: a signed quad count of at least 1, no selected quad and the answer `true`, proved.
  - A `GRAPH ?g` pattern that no credential quad matches: the solutions of the issuer graph alone, proved.
  - One credential with two triples inside the selector of a pattern with a variable subject, a constant predicate and a variable object, under `openedRun` 1: refused by `Order`.
  - One credential in which `<urn:vc:1>` has type `cred:VerifiableCredential`, issuer `<urn:I>` and credential subject `<urn:s>`, and `<urn:s>` has two `xsd:integer` values of `<urn:p>`; its index tree orders the predicates `rdf:type`, `<urn:p>`, `<urn:p>`, `cred:issuer`, `cred:credentialSubject`. Under `openedRun` 1, the run of one quad at position 2 (three positions read) for the values 17 and 30 under `>= 18`, the empty run (two positions read) for `<urn:absent>` at position 3 and the empty run (one position read) for `<urn:q>` at position 5: each proved.
  - The query `SELECT ?s WHERE { ?s <urn:p> ?x . FILTER(?x > 18) }` under `indexed` over that credential with the values 18 and 19: the bound key equals the key of 18, the lower endpoint is that key plus 1, the run holds the quad with 19 at position 2 and the quad with 18 is its lower neighbour, proved with one solution.
  - An `xsd:int` literal and `"1970-01-01"^^xsd:date` of Table 9 of #cite("ZK-MERKLE-CRYPTOSUITE"), each as data, as a private neighbour and as a selector constant: each proved.
  - A private neighbour `"254"^^xsd:unsignedByte` of an interval selector, whose datatype IRI of 45 bytes exceeds the capacity of 41: refused by `Order`, and by `Prove` as _not provable_.
  - The query `PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT ?s WHERE { ?s <urn:p> ?v . FILTER(?v < "2026-12-02T00:00:00"^^xsd:dateTime) }` under `indexed` over one credential whose matching object is `"2026-12-01T00:00:00"^^xsd:dateTime`, of class `0x04`: a direct value read outside the range of #rref("CIRC-41"), refused by `Order`, and by `Prove` as _not provable_.
  - The query `PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ASK { ?s <urn:p> ?x . FILTER(?x <= "2026-12-01T00:00:00.000"^^xsd:dateTime) }` under `indexed` over the same credential, whose object denotes the same instant as the constant and is a different RDF term: a direct value read outside the range of #rref("CIRC-41"), refused by `Order`, and by `Prove` as _not provable_ at step 2. With the constant written `"2026-12-01T00:00:00"^^xsd:dateTime`, the literal is read through it: proved.
  - The query `ASK { ?s <urn:p> ?x . FILTER(?x >= 18) }` under `indexed`, with `openedRun` 1 and no credential checks, over the credential of the values 17 and 30 with a third `xsd:integer` value `-6000000000000000` of `<urn:p>`, which lies beyond the numeric bound of #rref("CIRC-6") and outside the run and its neighbours: a direct call of `Prove` with the answer `true`, proved, and one with the answer `false`, refused (other) at step 3.
]

=== Credentials with an ecdsa-rdfc-2019 proof <sec-circ-rdfc>

This subsection specifies the input suite `ecdsa-rdfc-2019` of Table 2 for P-256 keys,
which configuration K3 names. The issuer of such a credential signed the SHA-256 hashes of
two byte strings in the canonical N-Quads of RDFC-1.0 #cite("RDF-CANON"), which
#msec("sec-profile-rdfc") and #cite("VC-DI-ECDSA") define: the #dfn[canonical
configuration] $c$, of the proof without `proofValue` and with the `@context` of the
credential, and the #dfn[canonical document] $d$, of the credential without its proof.
The circuit holds both as private byte arrays, reads the quads of the credential from $d$
and checks every byte of $c$.

#rid("CIRC-42")
An entry whose `inputSuite` is `ecdsa-rdfc-2019` #strong[MUST] have the `openingProfile`
`ecdsa-rdfc-2019`, in `bounds` the members `documentBytes`, an integer from 1 to 16384,
and `configBytes`, an integer from 1 to 1024, and the `envelopeFeatures` 0, and its
request #strong[MUST] have an issuer policy of the listed-keys form. A byte limit counts
every byte of $d$ or of $c$, the final line feed included.

#rid("CIRC-43")
`S.Open` of `ecdsa-rdfc-2019` #strong[MUST] hold exactly when all of the following hold.

- $d$ and $c$ are held in arrays of exactly `documentBytes` and `configBytes` bytes. The
  byte length of each string is at most the capacity of its array, and every byte of an array from the length of its string to
  the end is 0. Parsing and hashing read the strings alone, final line feeds included.
- $d$ is a sequence of lines in strictly increasing order of their bytes. Each line is the
  canonical N-Quads form, with the escapes of Appendix A of #cite("RDF-CANON"), of a
  triple in the default graph whose subject is an IRI or a blank node, whose predicate is
  an IRI and whose object is an IRI, a blank node or a literal. The label of a blank node,
  after `_:`, matches `c14n(0|[1-9][0-9]*)` over ASCII digits, and a language tag is in
  lower case. The quads are the triples
  of these lines, in their order, and a blank node of slot $i$ has the scope $i + 1$
  (#rref("CIRC-30")).
- $c$ is a sequence of lines, each the canonical N-Quads form of a triple in the default
  graph with the subject `_:c14n0`: the lines of the proof configuration of
  #msec("sec-profile-rdfc") (steps 1 and 3), in this order: at most one line with the predicate
  `http://purl.org/dc/terms/created` and an `xsd:dateTime` literal; `rdf:type` with
  `sec:DataIntegrityProof`; `sec:cryptosuite` with
  `"ecdsa-rdfc-2019"^^sec:cryptosuiteString`; `sec:proofPurpose` with
  `sec:assertionMethod`; and `sec:verificationMethod` with an IRI.
- Where $c$ has the line with `http://purl.org/dc/terms/created`, the lexical form of its
  literal is in the lexical space of `xsd:dateTimeStamp` #cite("XMLSCHEMA11-2"), which
  step 1 of #msec("sec-profile-rdfc") requires of `proof.created`, and is at most 32 bytes
  long.
- $m$ is `S.Message` applied to the signed message of Table 2 for $c$ and $d$.

The verification method that $m$ covers is the object of the last line of $c$. The
creation time that $m$ covers is the exact lexical form of the creation-time line,
fractional seconds included, and is absent without that line; no check reads it, because
the entry has no credential checks. #cite("VC-DATA-INTEGRITY") requires a producer to
write `proof.created` in that lexical space, and the circuit hashes the exact signed
spelling. The verification method has the capacity of Table 7
under `ecdsa-rdfc-2019`.

#rid("CIRC-44")
`Prove` #strong[MUST] refuse a credential with this suite when $d$ or $c$ exceeds its byte
limit, when $d$ or $c$ differs from the canonical N-Quads that RDFC-1.0 with SHA-256 gives
for its own quads, when $d$ has a quad outside the default graph or a language tag with an
upper-case letter, when $c$ has another form than #rref("CIRC-43") requires, and when the
object of the last line of $c$ differs, code point by code point, from the
`proof.verificationMethod` of the credential. The authorization set names this verification
method. In revealed mode the record names it too. The encoding of the signature of a slot
in the circuit is, in hidden mode, $rho || min(sigma, N - sigma)$, two 32-byte big-endian
integers, for the issuer's signature $(rho, sigma)$ and the order $N$ of P-256, and in
revealed mode 64 zero bytes. In revealed mode the record of the credential holds its verification
method, `S.Signed` as `signedMessage`, and the signature as the issuer produced it as
`signatureValue`. The verifier service takes the key of the authorization-set entry for
that verification method and verifies the signature with ECDSA and SHA-256 over
`signedMessage` (#msec("sec-alg-records")); Encode Statement takes `S.KeyWord` of the same
key (#mreq("VCQ-AUT-6")).

== Commit <sec-circ-commit>

`Commit` computes the dataset commitment (#mreq("VCQ-STM-3")). Inputs: the resolved
policy, a signature mode, the sequence $C$ and a salt or its absence, as
#msec("sec-alg-create") passes them. The policy and the mode leave the value unchanged.
Output: $k$, 32 bytes, or an error. Vector: R3.

+ If the salt is absent or has other than 32 bytes, return an error.
+ Return `D.Commit` (Table 2) of the salt and of `S.Message(S.Signed(`$c_i$`))` for $i$
  from 0 to $n - 1$, in that order.

The committed data (#mreq("VCQ-STM-3")) are the signed messages `S.Signed(`$c_i$`)` in the
order of $C$, which `Commit` reads through their message words. They omit the issuer
signatures, the JSON spelling of each credential, the IRI of its issuance profile and,
under `ecdsa-rdfc-2019`, the issuer key, which its signed message does not cover. The hashes that encode or digest the
committed data are `D.Commit` of the in-proof hash, over SHA-256 or $P$, and, under
`ecdsa-rdfc-2019`, $P$ in `S.Message` (Table 2); under the Merkle suites `S.Message`
returns the signed message's own word. Two sequences with different committed data and one
$k$ therefore give a commitment collision of `D.Commit` or, under `ecdsa-rdfc-2019`, a
collision of $P$. A signed message fixes the quads of its
credential (#rref("CIRC-35")), so the committed data determine the ordered credential graphs
and their issuer IRIs up to a renaming of blank nodes (#mreq("VCQ-REQ-20")), short of a
collision of the suite's hash. Of the request, `Commit` reads the `parameters` of the
entry alone, which select $S$ and $D$. Every salt of 32 bytes is admissible.

#rid("CIRC-24")
`Commit` #strong[MUST] return the output of these steps in both modes. The holder service #strong[MUST] draw the salt uniformly at
random for each presentation, except for an agreed commitment, and #strong[MUST] keep it
private.

The in-proof hash sets the cost of C8: SHA-256 hashes the salt and the message words as
bytes, which is costly inside a circuit, and Poseidon2 hashes them as field elements,
which costs far less there. The verifier never recomputes $k$, and under either value it
computes `D.Digest` once, outside the circuit.

== EncodeResult <sec-circ-result>

`EncodeResult` gives the proof system the result (#mreq("VCQ-MTH-10")). Input: the
canonical result of the statement, a byte sequence. Output: the result words, or a
failure. Vector: R5.

A bound term of a SELECT result is #dfn[admissible] when it is an IRI, a blank node with a
label `b`$j$ for a decimal index $j$, or a literal without a base direction, and its
strings are within the limits of #mrk("MRK-8"). The cells of #rref("CIRC-13") exist for
admissible terms alone.

The #dfn[row words] of an ASK result are one word: 1 for `true`, 0 for `false`. The row
words of a multiset $T$ of at most $m$ solutions over the proved columns, in which every
blank node carries a label `b`$j$, are formed as follows. For each solution of $T$, as
often as it occurs, form the row of the cells (#rref("CIRC-13")) of its bindings for the
proved columns in the order of `vars`, with the unbound cell for an absent binding. A row
without proved columns is one all-zero cell. Let $v$ be the number of proved columns, or 1
when there is none. Sort the rows into cell order. The row words are the cells of the rows,
then all-zero cells up to $m dot v$ cells, then the number of solutions.

+ Run Compile Plan and take the plan interface. If it refuses, fail. Read the input as the
  JSON of a canonical form (#msec("sec-canonical-result")).
+ For ASK, take the row words of its boolean. For SELECT, fail if there are more than $m$
  solutions or a bound term is not admissible, and take the row words of the solutions
  restricted to the proved columns, with the blank-node labels of the input.
+ Return the row words, followed by `D.Digest` of the input as 32 words, one per byte.

`EncodeResult` is injective on canonical results, short of a collision of `D.Digest`,
because its last 32 words are a digest of its whole input. Only the binding of the
canonical bytes (Table 8) rests on this digest argument alone. For S3 the row words also
determine the multiset of solutions on the proved columns. The count
word separates the live rows from the padding, also when no column is proved. The columns
follow `vars`, and each occurrence of a solution has a row of its own, so multiplicities
are kept. Two cells are equal exactly when their terms are equal: by the bound word, the
kind, the term identity of #mrk("MRK-20") under A2, and the labels `b`$j$, which differ
for different blank nodes. Equal row words thus give equal multisets up to a renaming of
blank nodes. Assurance: _assumed_, with A2 (Issue 6).

A failure of `EncodeResult` (#mreq("VCQ-MTH-10")) fails Encode Statement: at step 4 of `Prove` a refusal _other_, for which Create
Answer Presentation raises `PROOF_CREATION_ERROR`, and at step 4 of `Verify` a rejection,
for which Verify Answer Presentation raises `METHOD_PROOF_ERROR`. The holder service's
evaluation in step 8 of Create Answer Presentation produces the canonical result without it.

== Check Released Result <sec-circ-release>

Check Released Result is the part of the release function that the verifier component
computes. `Prove` and `Verify` call it. Input: the canonical result of a SELECT query.
Output: ok, or a failure. Vector: R5.

+ Run Compile Plan and take the plan interface. If it refuses, fail.
+ If `vars` differs from the released variables, the result has more than $m$
  solutions or a bound term is not admissible (@sec-circ-result), fail.
+ For each solution and each computed column in turn, evaluate the column's expression on
  the terms of the solution with the choices of #rref("CIRC-5"). If the evaluation meets an
  evaluation case of #rref("CIRC-6"), or the
  binding differs as an RDF term from the value, where an error gives an absent binding,
  fail.
+ If the duplicate flag of the plan interface is set and two solutions are equal, fail.
+ Return ok.

== Encode Statement <sec-circ-statement>

Encode Statement turns the statement $x$ (#msec("sec-statement")) into the public inputs
for `Prove` and `Verify`. Input: $x$. Output: a sequence of words, or a failure. Vector:
R5.

#rid("CIRC-25")
The public inputs #strong[MUST] be the following words in this order, where $c$ is the
credential capacity. A value that is a number is written as the word of that integer.

+ The request digest: 32 words, one per byte.
+ The dataset commitment: 32 words, one per byte.
+ The signature mode: 1 for hidden, 0 for revealed.
+ The request limits `credentials`, `quadsPerCredential` and `rowsPerTable` of `bounds`.
+ One cell (#rref("CIRC-30")) per term parameter of the plan interface, in order; one
  all-zero cell when there is none.
+ One word per index parameter, in order; one zero word when there is none.
+ The words of `EncodeResult` for the result of $x$.
+ The 17 policy words: the issuer root and its depth; for holder binding, a flag for the
  check, a flag for its `issuer` member, the number of listed issuers, and four words with
  the term hashes of those issuers' IRIs in ascending order, followed by zeros; for status,
  a flag for the check, a flag for an `allowMissingStatus` that is true, and the canonical
  set root of the accepted digests with its depth; for validity, a flag and
  `validityTime`; for freshness, a flag and `earliestCreated`. A flag is 1 when the request
  has what it names and 0 otherwise, and every word of a check that the request lacks
  is 0.
+ `credentialQuadBounds`, followed by zeros up to $c$ words.
+ In revealed mode: the number $n$ of the records in `revealedRecords` of $x$, and then
  four blocks, each in the order of `credentialIndex` and followed by zeros up to $c$ words.
  The blocks hold, per record, `S.Message` of its `signedMessage`; `S.KeyWord` of its key; the term hash of
  the IRI of its verification method; and the term hash of its issuer's IRI. In hidden mode
  these $4c + 1$ words are 0.
+ The #dfn[binding word]: the fold of all preceding words from the start value
  `0x4e5153544d5431`, through which C1 refers to all public inputs.

Under an authorization set, the key and the issuer of a record are those that the set
gives the record's verification method (#mreq("VCQ-AUT-6")). Under open issuers they are
the record's own. The issuer root is computed from `policy` of $x$, or under open issuers
from the records (#rref("CIRC-15")). Under open issuers with no record, Encode Statement
takes the root word 1 and the depth word 0 of #rref("CIRC-15") and computes no set root.
Encode Statement fails when Compile Plan refuses or
`EncodeResult` fails, when the dataset commitment is other than 32 bytes, when a
`signedMessage` is other than the 32 bytes of an integer below $r$ under a Merkle suite or
other than 64 bytes under `ecdsa-rdfc-2019`, when there are more than $c$ records,
when a canonical set root that it computes fails (#rref("CIRC-14")), or when an entry of the issuer root
or a record's key fails #rref("CIRC-7").

#rid("CIRC-33")
In revealed mode `Verify` #strong[MUST] reject, and `Prove` #strong[MUST] refuse, a
statement in which a record names another profile than `S.profile` or another identifier
than `S.identifier`.

== Prove <sec-circ-prove>

`Prove` produces the method proof for Create Answer Presentation
(#msec("sec-alg-create")). Inputs: the statement $x$; the witness $w$
(#msec("sec-statement")): the credentials with their issuer proofs, the salt and, for the
requested checks, the holder signatures and the contents of the status snapshots. Output: a
method proof; or a refusal _not provable_, for which that algorithm raises
`RESULT_NOT_PROVABLE_ERROR`; or a refusal _other_, for which it raises
`PROOF_CREATION_ERROR`; or _unavailable_, for which it raises `BACKEND_UNAVAILABLE_ERROR`.
Vector: R6.

+ Run Compile Plan. If it refuses, refuse (other).
+ If the credentials meet an admission case of #rref("CIRC-6"), or a credential meets a
  case of step 1 or 2 of `Order`, refuse (not provable). Under open issuers this tests
  the canonical set root of the trust leaves for a nonempty sequence alone.
+ Consider the evaluations of the query over the input dataset that meet the choices of
  #rref("CIRC-5") (#mreq("VCQ-ANS-4")). If one of them gives an answer whose canonical
  result is the result of $x$ and meets no evaluation case of #rref("CIRC-6"), continue.
  Otherwise, if one of them gives that result, or each of
  them meets an evaluation case of #rref("CIRC-6"), as one that stops (#rref("CIRC-5"))
  does, refuse (not provable). Otherwise refuse (other).
+ If the statement fails #rref("CIRC-33") or, for SELECT, Check Released Result, refuse
  (other). Run Encode Statement. If it fails, refuse (other).
+ Build the values of all variables of the circuit: the public inputs; the salt; for each occupied
  slot the quads, the private proof values of the input suite (under a Merkle suite the
  tree salt and the values of the issuer proof, under `ecdsa-rdfc-2019` $d$, $c$ and their
  lengths, and the signature in the encoding of #rref("CIRC-44")), the key and its
  membership path; the evidence of each check; and every table of the plan, which the
  release computes together with an evaluation that meets C10 (#rref("CIRC-26")). If they
  violate the relation
  of #rref("CIRC-26"), refuse (other).
+ Run `B.Prove`. If it is unreachable, return unavailable. If it fails to run, refuse
  (other).
+ If the proof that step 6 returned exceeds the 65536 bytes of #rref("CIRC-12"), refuse
  (not provable). Run `B.Verify` on `entry.verificationKey`, the public
  inputs of step 4 and the proof. If it is unreachable, return unavailable. If it fails to
  run or rejects, refuse (other).
+ Return the proof bytes.

=== The relation of the circuit <sec-circ-relation>

#rid("CIRC-26")
The circuit that a generator release produces for a request and an entry #strong[MUST]
have two properties with respect to the conditions C1 to C11 on the public inputs of
#rref("CIRC-25") and on the #dfn[private values]: per occupied slot the quads, the private
proof values, the key, the signature and the membership path; the salt; and the evidence of
each check. Every assignment that satisfies the circuit holds private values for which C1
to C11 hold. For all public inputs and private values for which they hold, the release
computes from these values a satisfying assignment and an evaluation that meets C10, and
the table of every operator node in the assignment is that node's table in this
evaluation. Here
$n$ is the number of occupied slots, $m_i$ the message word of slot $i$ and $Q$ the
query of the request, with the parameters of items 5 and 6 at their positions.

/ C1, statement: The binding word is the fold of all preceding words. Under K4 the
  signature-mode word is 1 (#rref("CIRC-46")). The flags of the
  policy words are 0 or 1. The listed holder issuers ascend strictly and are followed by
  zeros, their number is the count word, and both are 0 when the flag for `issuer` is 0.
  The words of a check whose flag is 0 are 0.
/ C2, limits: $n$ is at most the limit word `credentials`. Each occupied slot $i$ holds
  from 1 to `credentialQuadBounds[i]` quads. In the evaluation of C10, every operator node
  of the plan has at most as many solutions as the request limit of its table.
/ C3, layout: The length in bytes of UTF-8 of each string of Table 7 that the opening reads is
  at most the capacity of its position in Table 7, and the bytes beyond that length are 0. In an occupied slot the
  quad cells and, under a Merkle suite, the leaf salts beyond the slot's number of quads
  are 0. Every value of a slot
  at or above $n$ is 0.
/ C4, issuance: For every occupied slot, `S.KeyValid` accepts the key, and `S.Open` holds
  for $m_i$, the quads, the private proof values and the key. The quads pass steps 4 to 6
  of Convert Payload (#msec("sec-conversion")): the default graph alone, no predicate
  `vcq:verifiedIssuer`, and one credential root with one `cred:issuer` IRI and at least
  one `cred:credentialSubject`.
/ C5, different credentials: Every two occupied slots differ in the `cred:issuer` IRI of
  the credential's root or in `S.Content`.
/ C6, signatures: Under `ecdsa-rdfc-2019` the signature of an occupied slot has the
  encoding of #rref("CIRC-44") for its mode. In hidden mode `S.SigVerify` accepts the signature of every
  occupied slot over the signed message whose message word is $m_i$, under the slot's key, and the words of item 10 are 0. In revealed mode $n$ is
  the record count, and for every occupied slot the four words of item 10 equal $m_i$,
  `S.KeyWord` of the slot's key, the term hash of the verification method that $m_i$
  covers and the term hash of the issuer of C7. The words at or above $n$ are 0.
/ C7, authorization: For every occupied slot, the trust leaf (#rref("CIRC-15")) of the one
  `cred:issuer` IRI of the credential's root, of the verification method that $m_i$ covers
  and of the slot's key has a membership path to the issuer root at the stated depth.
/ C8, commitment: The dataset commitment is the value of #rref("CIRC-24") for the salt and
  the credentials of the occupied slots.
/ C9, dataset: The scans of the plan read exactly the input dataset of
  #msec("sec-input") for the quads of the occupied slots: the default graph, the credential
  graphs with the names of #rref("CIRC-22"), and the issuer graph with one verified-issuer
  triple per slot for the issuer of C7.
/ C10, query: Some evaluation of $Q$ over the dataset of C9 with the choices of
  #rref("CIRC-5") meets no evaluation case of #rref("CIRC-6") and gives a result $R$, an answer
  (#msec("sec-answers")). For ASK the row word is 1 exactly when $R$ is `true`. For
  SELECT, let $T$ be the multiset of the solutions of $R$ restricted to the proved columns
  (#rref("CIRC-37")). For some injective assignment of labels `b`$j$ to the blank nodes of
  $R$, the row words of $T$ (@sec-circ-result) are the row words of item 7.
/ C11, checks: Every check whose flag is 1 holds for every occupied slot as
  #msec("sec-credential-checks") and @sec-circ-checks define it, with the evidence in the
  private values: for each distinct holder key in scope a signature of `S.Holder` by that
  key over the holder message, and for each status entry the paths of #rref("CIRC-19").

The digest words of item 7 enter C1 alone.

#issue(5)[
  C10 and #rref("CIRC-37") require that the plan compiler preserves the query for the
  whole fragment of Table 4, and the release alone fixes which correlated forms it admits.
  The evidence is a mechanised proof for a modelled fragment and tests on a corpus of
  queries (@sec-circ-soundness). A mechanised proof for the full fragment or a check of
  each compiled plan against the query, with a syntactic definition of the admitted
  correlated forms, closes this issue.
]

== Verify <sec-circ-verify>

The four arguments in Table 7 of #cite("ZKSPARQL-ANSWERS") (#msec("sec-operations")) supply all inputs to `Verify`: `request`, `entry`, the statement $x$ that Verify Answer Presentation (#msec("sec-alg-verify")) built and the decoded method proof bytes. The statement supplies the times used by the checks. Use the key admitted under #mreq("VCQ-REQ-15"). Return _ok_, _reject_ (`METHOD_PROOF_ERROR`) or _unavailable_ (`BACKEND_UNAVAILABLE_ERROR`) as in R6.

+ Reject a proof longer than 65536 bytes.
+ Reject on failure of #rref("CIRC-33").
+ Run Compile Plan and reject on refusal. For SELECT run Check Released Result on `x.result` and reject on failure.
+ Run Encode Statement on $x$ and reject on failure.
+ Run `B.Verify` on `entry.verificationKey`, the public inputs from step 4 and the proof bytes. If it is unreachable, return _unavailable_. If it fails to run or rejects, return _reject_.
+ Return _ok_.

#rid("CIRC-31") Both components #strong[MUST] enforce the following limits before the work they guard.

- Before compiling, apply all plan-independent limits of #rref("CIRC-9") and #rref("CIRC-10").
- Before generating a circuit or deriving a key, check #rref("CIRC-4") and the `tableRowBounds` length.
- Before decoding a trust list, check its byte length. Enforce its entry limit during parsing.
- Under open issuers check the limit of 16 distinct record triples before computing the issuer root.
- Apply #rref("CIRC-12") before invoking `B.Verify`.

= Security Considerations <sec-circ-security>

This section is non-normative.

The following arguments start from what the verifier service accepts. Assurance words follow #mreq("VCQ-MTH-6"). _Proved_ identifies a published or mechanised argument, _proved within bounds_ limits such a proof to stated bounds, _tested_ identifies the tests and their scope, and _assumed_ identifies a premise still open.

== What the verifier trusts <sec-circ-trust>

The arguments of this section use these assumptions. Each of A1 to A6 is _assumed_ in the
sense of #mreq("VCQ-MTH-6") and belongs to the issue that it names. A7 is a policy premise:
the verifier's own decision, which no analysis of this method can settle. Identifiers such
as CR-SHA256 name shared premises of #msec("sec-premises").

/ A1: The backend has the properties of #rref("CIRC-35"), among them KS, ZK and cross-key binding
  across all admitted keys that share its verifier procedure, derived or from a catalogue
  and under K1, K2, K3, K2P and K4 alike, different keys for different circuits and disjoint
  keys for different in-proof hashes, and its reference string was generated honestly
  (Issue 1).
/ A2: SHA-256 (CR-SHA256), BLAKE3 and `D.Digest` are collision resistant, and so is $P$ (CR-P2) at every
  number of inputs at which the method or its input suite calls it: as $H$, in the cell
  functions, in the byte hash of #mrk("MRK-19") (among others in `S.Message`, `S.KeyLeaf`
  and `S.KeyWord` under `ecdsa-rdfc-2019` and in `D.Digest` under Poseidon2-BN254), in the
  signed message of the Merkle suite (#mrk("MRK-22")) and in the field construction of
  `D.Commit` under Poseidon2-BN254. Finding a commitment collision of `D.Commit` is
  infeasible, and the signature scheme of the input suite (DL-BJJ, DL-P256, or under K4 the
  premise HBP of #cite("ZK-MERKLE-CRYPTOSUITE")) and, where holder binding is
  offered, `S.Holder` (DL-BJJ) are unforgeable (Issue 6).
/ A3: The generator release named in the entry is conforming (Issues 5 and 8). Assurance per
  condition of the relation: @sec-circ-soundness.
/ A4: The programs that compile circuits, derive keys and verify proofs are those that the
  backend identifier names and preserve the meaning of the release's output: under K1, K3
  and K4 the Noir compiler and `bb`, under K2 and K2P `bb` (Issue 6).
/ A5: A catalogue from which a key was taken is honest (#rref("CIRC-28"), Issue 6).
/ A6: Under every input suite, an issuer signs only credentials whose `@context` names,
  directly or through another context, only contexts of row 8a of Table 1, and the quads
  that it signs are those that steps 1 to 3 of Convert Payload (#msec("sec-conversion"))
  give with the copies of that row (Issue 6). Under a
  Merkle suite, an issuer signs with a conforming issuing processor of the
  input suite alone (#mrk("MRK-52")), so that every signed message covers a proof
  configuration of the suite's form and the quads of a credential (Issue 3). Under
  `lms-poseidon2-merkle-2026` that processor meets every requirement of #mrk("MRK-61"). Under
  `ecdsa-rdfc-2019` the circuit checks the form of the configuration and of each line of
  the document (#rref("CIRC-43")), and an issuer signs $c$ and $d$ as RDFC-1.0 with SHA-256
  gives them, with the blank node labels below and lower-case language tags, so that $d$ is
  the canonical form of the graph that Convert Payload gives, and with contexts under which
  the verification method of $c$ is the `proof.verificationMethod` of the credential and
  $c$ has a creation-time line exactly when the proof has `proof.created`, with its lexical
  form (#rref("CIRC-44"), Issue 6). For opened scans this includes an
  index tree sorted over all quads of the credential and the conditions of
  #mrk("MRK-58") (Issue 4). Under every input suite the blank node labels that an issuer
  signs are those that RDFC-1.0 assigns: in the canonical quads of #mrk("MRK-35") under a
  Merkle suite, and in $d$ under `ecdsa-rdfc-2019`, where the circuit checks the form of
  each label (#rref("CIRC-43")) and leaves its assignment to this premise. The
  identification of a credential by `S.Content` in C5 rests on this premise (Issue 6).
  For the argument at step 13 of Verify Answer Presentation, A6, its label assignment
  included, is taken over every signer under every key that the holder supplies, open
  issuers included, independently of the issuer decision of #mreq("VCQ-AUT-5") at step 14
  (Issue 6).
/ A7: Under a trust-list reference or listed keys, the composer of the authorization set
  listed the right entries.

== Soundness and completeness <sec-circ-soundness>

*Soundness* (#mreq("VCQ-STM-1")). Let Verify Answer Presentation return `verified` true
for a stored request and a presentation that selects an entry of this method, and let $x$
be their statement.

+ `Verify` returned ok, so `B.Verify` accepted the proof for the admitted key and for the
  public inputs of $x$. By knowledge soundness, an assignment that satisfies the circuit
  can be extracted from the prover, except with the soundness error. Assurance: _assumed_
  (A1). The implementation is _tested_ under K1 by request conformance runs in which the
  verifier rejects a presentation with an altered result (V1, V9) or dataset commitment
  (V1); the tests leave open which check rejects it.
+ Under A3 to A5 the circuit is the one of the request, so by the first property of
  #rref("CIRC-26") the assignment holds private values for which C1 to C11 hold.
  Assurance: below.
+ C1 to C11 and the service's steps give S1 to S4 of #msec("sec-statement"). S1: Under A6, with the
  scope that A6 takes at step 13, isomorphic credential graphs have the same canonical blank node labels and, within the selected
  suite, the same `S.Content`. Under `ecdsa-rdfc-2019` this uses the premise of A6 that $d$
  is the canonical form of the graph. C5 therefore establishes pairwise distinctness under
  #mreq("VCQ-DAT-5"). C4 and A6 establish that Obtain Credential Graph succeeds for each
  credential: steps 1 to 3 of Convert Payload by the premise of A6 on context copies,
  steps 4 to 6 by C4, and under `ecdsa-rdfc-2019` the test of `proof.created` in step 1 of
  #msec("sec-profile-rdfc") by #rref("CIRC-43") and the premise of A6 on the creation-time
  line. C6 gives an issuer signature on each signed message in hidden mode, which the
  assignment of step 1 contains (@sec-circ-binding), and
  in revealed mode equates each message word, key, verification method and issuer with a
  record whose signature the service verified; the message word determines the record's
  signed message short of a collision of $P$ (Table 2). Under a trust-list reference or
  listed keys, C7 gives an authorization-set entry that admits the input suite
  (#rref("CIRC-15")) with the issuer, verification method and key of the slot, which
  closes #mreq("VCQ-AUT-1") under A7. Under open issuers, C7 gives membership of the slot's
  triple in the set built from the records of item 10, which C6 equates slot by slot with
  the records; #rref("CIRC-33") and the service's checks of each record's profile,
  identifier and signature (#msec("sec-alg-records")) close #mreq("VCQ-AUT-1"), and trust
  in each issuer is the issuer decision of #mreq("VCQ-AUT-5"), which the service takes after
  the method proof has verified. S2 is C8. S3 follows from C9 and C10,
  whose row words give the multiset $T$ of solutions on the proved columns up to a
  renaming of blank nodes (@sec-circ-result), from #rref("CIRC-37") with Check Released
  Result, which checks the computed columns, and from the service's test of the canonical
  row order (#msec("sec-alg-result")). For a range-opened plan C10 gives the answer over
  the opened tables. The roots that C4 authenticates, the openings of #mrk("MRK-55")
  combined under #mrk("MRK-56"), the issuer's index ordering and #mrk("MRK-58") under A6,
  and the filter argument after #rref("CIRC-39") make it the answer over all quads of the
  credentials. For a path-opened plan the argument after #rref("CIRC-40") makes a `true`
  over the opened quads true over all quads. S4 follows from C2, C11,
  under K3 C4 with the byte limits of #rref("CIRC-43"), and
  the service's size check. Assurance: _assumed_ (Issue 6): this paragraph is the
  derivation, under A2, A6 and, under a trust-list reference or listed keys, A7.

The probability that the service accepts while $x$ has no witness is at most the sum of
the soundness error of the proof system and of the probabilities of a collision of SHA-256
or of `D.Digest`, of a commitment collision of `D.Commit`, of $P$ at any number of inputs that A2 names or, on the catalogue route, of BLAKE3, and of a forged signature of the input suite
or, under holder binding, of `S.Holder`. The bound is conditional on A1, A3 to A6, A7 under
a trust-list reference or listed keys, and the derivation above.

*The method claim at step 13.* #mreq("VCQ-MTH-3") asks that `Verify`, with the service
checks before it, establish the relation at step 13 of Verify Answer Presentation. Under
open issuers each key at step 13 is one that the holder supplies, and C6, C7 and the
service's checks of the records hold there. With the scope that A6 takes at step 13, the
argument above gives S1 to S4 there, the identification of credentials by `S.Content` in
C5 included. The issuer decision of #mreq("VCQ-AUT-5") is a separate condition of the
service for accepting an open-issuer presentation, beyond S1 to S4 and what `Verify`
establishes, and no premise of this argument rests on it.

The assurance of step 2 is as follows.

- Under K1, C4, C6, C7 and C8: _tested_ for `schnorr-poseidon2-merkle-2026` with the
  Noir backend and the in-proof hash SHA-256, on the cases the tests contain. V10 executes
  the suite-opening fixture program of the generator in hidden mode on an honest
  assignment with a fixed request digest. The program opens the signed quads, checks
  membership of the key in a set of keys and checks the suite dataset commitment; it
  omits the verified-issuer triple. V10 refuses one altered field of the issuer proof
  (signature values and points,
  tree salt, issuer index, leaf salts, siblings of the issuer path, configuration digest
  and key), an altered signed quad, altered padding and an altered quad count
  (conformance tests on circuit inputs); with its circuits of the four credential checks
  and the admission gadgets of K1 it exercises C4 and C6. `S.KeyValid` under K1 beyond
  these cases, the refusal of the neutral point and of a curve point outside the
  prime-order subgroup (#mrk("MRK-3")) included, is _assumed_ (Issue 6). For C7, a revealed-mode control
  of V10 replaces the issuer root by that of a set with another key and recomputes the
  binding word while keeping the signed opening, and the generated program refuses it at
  the authorization check. For C8 the gadget tests
  `suite_dataset_empty_vector_matches_the_host` and `suite_dataset_commitment_is_bound`
  in `zk/noir-query/core/src/ops_core_statement.nr` call the commitment gadget of K1 on an
  empty sequence of message words with a zero salt, which accepts the host's commitment
  and refuses an all-zero commitment. In a request conformance run, the verifier rejects
  a presentation of V1 whose dataset commitment has been changed. V2 derives the issuer
  and snapshot roots and the time words from a request on the host. V1 and V5 create and
  verify proofs in the repository's request format on honest inputs, V1 with listed keys
  and V5 under a trust-list reference and under open issuers; V5 also refuses to prove
  with listed keys and with a trust list that omit one of the two issuers. These tests
  give no evidence under K2, K3, K2P or K4. Under those configurations `S.KeyValid` and
  `S.Open` of C4, and C6, C7 and C8, have the coverage that this bullet and those below
  state and are otherwise _assumed_ (Issue 6). C8
  with Poseidon2-BN254 is _tested_ by component tests of V12 on the following cases and is
  otherwise _assumed_ (Issue 2). In `crates/sparq-zk-acir/src/crypto.rs`, the gadget
  conformance test `poseidon2_commitment_matches_the_host_for_every_active_prefix` accepts the host's
  commitment for zero to four active message words under the salt `[0xa5; 32]`, whose
  integer value is above $r$, and refuses the SHA-256 commitment of the same words and a
  commitment with one bit changed, and `poseidon2_commitment_rejects_the_noncanonical_encoding`
  refuses a commitment encoded with the modulus added. The direct ACIR backend's
  #dfn[emitter] writes the constraints and checks them as it generates the witness. In
  `poseidon2_commitment_is_a_separate_configuration` the emitter refuses at the commitment
  constraints the public inputs of the SHA-256 configuration and a changed salt. In the
  request conformance test `poseidon2_commitment_round_trip_through_the_request` the
  verifier accepts the honest presentation and rejects one whose commitment is replaced by
  the SHA-256 commitment. Under K3, `S.Open` and `S.SigVerify` are
  _tested_ at commit `4ec3a3c5b122` on the cases the tests contain, none a vector of Table
  12. Conformance tests on circuit inputs execute the generated program on an assignment
  for a credential of #cite("VC-DI-ECDSA") with the fixed request digest `[7; 32]` and
  refuse an altered document token, signature, key, signed document or configuration,
  swapped quads, an omitted quad and a quad count above the limit of the generated
  program (`crates/sparq-zk-query/src/ecdsa_tests.rs`, V17). Gadget conformance tests of the
  parser refuse an added, omitted or reordered line and an altered term
  (`zk/noir-query/core/src/rdfc.nr`), and those of the signature gadget an invalid
  signature and a disclosure with a substituted key or message
  (`zk/noir-query/core/src/ecdsa.nr`). A
  request conformance run constructs a request, signs its own credentials, and creates
  and verifies proofs in both modes (`crates/sparq-zk-query/tests/proofs.rs`, V17). Its
  first credential carries the creation time `2024-02-29T24:00:00`, without the time zone
  that #rref("CIRC-43") requires, so that run exercises the query and signature operations
  that K3 shares and gives no evidence for `S.Open` under K3 (Issue 6).
- Under K1, K2 and K3 the circuit tests cover the ban on `vcq:verifiedIssuer` and the
  requirement for at least one `cred:credentialSubject` on the root. These conditions are
  _tested_ at commit `18700d3bb` by conformance tests on circuit inputs, each on a witness
  that keeps a single root and violates one condition alone, with an expected refusal.
  Under K1 the admission gadget refuses (`zk/noir-query/envelope_tests/`, V10). Under K2,
  in both modes, the K2 emitter checks the constraints during witness generation and
  refuses (`signed_credential_subject_must_belong_to_the_root_even_without_a_scan`, V12). Under K3,
  in both modes, the generated program refuses
  (`rdfc_admission_in_generated_program` in `crates/sparq-zk-query/src/ecdsa_tests.rs`),
  and a gadget test in `zk/noir-query/core/src/ecdsa.nr` covers the subject condition.
  Under K1 the gadget test `input_named_graph_refused` exercises the graph assertion on a
  witness whose quads all lie in a named graph, with the refusal of that assertion expected.
  Under K3 the gadget conformance test `missing_root` in `zk/noir-query/core/src/ecdsa.nr`,
  present from commit `4ec3a3c5b122`, calls the authorization gadget with no active row and
  expects the refusal of the credential root check, so the root count, exactly one node of
  type `cred:VerifiableCredential` in each occupied slot, is _tested_ for that empty input.
  The root count remains _assumed_ (Issue 6) under K1 and K2 and for every other input
  under K3. Under all three configurations the default-graph restriction and the
  requirement for exactly one issuer value, an IRI, also remain _assumed_ (Issue 6). Under
  K3 the graph restriction is part of `S.Open` (#rref("CIRC-43")). Under K2P every C4 admission
  condition remains _assumed_ (Issue 6).
- C5, with `S.Content` of Table 2: _tested_ at commit `18700d3bb` by conformance tests on
  circuit inputs, in both modes under K1, K2 and K3, on two credentials of one issuer with
  equal content and different tree salts or creation times, with an expected refusal, and
  on two that differ in content, with an expected acceptance. Under K1 and K2 a further
  accepted pair differs in issuer, which also changes the signed content. Under K1 the
  outcome is that of the generated program
  (`noir_graph_pair_requires_distinct_issuer_or_content`, V12), under K2 that of the K2
  emitter, which checks the constraints during witness generation (`graph_pair_requires_distinct_issuer_or_content`
  and `different_salts_do_not_distinguish_credentials`, V12) and under K3 that of the
  generated program (`rdfc_admission_in_generated_program`). With the Poseidon2 dataset
  commitment of the direct ACIR entry point,
  `poseidon2_commitment_keeps_credential_distinctness` checks the refused case and an
  accepted case in hidden mode alone; under K2P in revealed mode, C5 rests on the
  distinctness constraints that the emitter shares with K2 and is _assumed_ (Issue 6). The differential test
  `noir_digest_matches_the_host_digest` in `crates/sparq-zk-query/src/credential_content.rs`
  compares the Noir and host digest functions on two synthetic rows and checks that Noir
  ignores a third row beyond the count.
- Under K4 the repository tests at commit `9e28048d8` (V16) are separate experiments.
  The circuit conformance tests build a
  plan and an assignment with the fixed request digest `[7; 32]`, without a request, and
  execute the generated program. The programs of six queries under `solid` are executed on
  honest assignments and with an altered result, each altered result refused. In a
  separate test an altered randomiser, the signature component `C` of #mrk("MRK-59"), fails
  the signature assertion of an `ASK {}` program. The assignments of both experiments also
  carry the repository's holder check, which takes the secret whose Poseidon2 hash is the
  holder key and which #rref("CIRC-46") excludes from K4 (#cite("ZKSPARQL-IMPL")). The
  differential test compares the Noir verifier of #mrk("MRK-59") with the native signer
  through a shared fixture. Among the conformance tests of the Noir verifier, whose inputs
  are keys, signatures and message words, the positive test `suite_vectors_verify` accepts
  the signer's signatures at leaf indices 0 and 3 of one key, and six negative tests refuse
  an altered message, chain value, randomiser, path value, leaf index and key identifier. The request conformance tests
  are two proof tests skipped by default, `pq_hash_based_request_round_trip` under K4 and
  `pq_ml_dsa_request_round_trip` under the unregistered member
  `mldsa44-poseidon2-merkle-2026`. Under K4 one proof of an ASK query over one credential
  with listed keys and no credential check is created and verified. The verifier rejects
  the original proof after the test increments the listed entry's `S.KeyLeaf` value and
  puts the revised request digest in the presentation. Within these inputs C6 is
  _tested_ under K4. The membership path of C7 is _tested_ under K4 on the honest
  assignments, and with a reversed path direction under `mldsa44-poseidon2-merkle-2026`
  (Table 5, note 11), whose circuit shares these constraints. The admission
  conditions of C4 and condition C5 under K4, which use the constraints of K1, remain
  _assumed_ (Issue 6).
- C9 and C10: the operator relations are _proved_ for a model, with the scope below.
  Under K1, V11 tests the operators of C10 differentially: it executes the operator
  programs of the generator, which omit the authenticated opening and the verified-issuer
  triples of C9, for the passing cases of a corpus of queries that covers a part of the
  fragment, on assignments built without a request, compares the host evaluation with
  the sparq query engine, and refuses an altered table, result or request digest. V9
  creates and verifies proofs for its own authenticated cases, compares the host
  evaluation with the engine except for its `slice` case, and rejects a presentation with
  an altered result. For C9 under K1, the V10 test
  `canonical_default_and_issuer_graphs_match_the_engine_and_bind_proof_inputs` executes
  generated programs over one credential for queries over the default graph, the
  credential graph and the issuer graph, compares the host evaluation with the engine,
  and refuses an altered result in every case. In four queries that scan the issuer graph
  it also refuses a credential graph name derived from another request digest. Under K2, V12 runs conformance tests
  against fixed expected answers on narrower cases. Under K3, the conformance test on
  circuit inputs `w3c_rdfc_opening_and_query_controls` (V17) executes the generated program
  of a pattern over the default graph, `ASK { <did:example:abcdefgh>
  <https://www.w3.org/ns/credentials/examples#alumniOf> ?school }`, on the credential of
  #cite("VC-DI-ECDSA"), whose host evaluation gives `true`, and refuses a changed answer at
  the ASK result check and a changed cell of the first table at the scan; the request
  conformance test `ecdsa_prepared_shape_and_signed_lexical_forms` (V17) creates in each
  mode a proof of an ASK query over two credentials that the test signs, which the verifier
  accepts with the answer `true`; the creation time of the first lacks a time zone, so
  this input lies outside #rref("CIRC-43"). For K2P, with the Poseidon2 dataset commitment of the
  direct ACIR entry point, the conformance test on circuit inputs
  `poseidon2_commitment_is_a_separate_configuration` (V12) runs the emitter in hidden mode
  for `ASK {}` over one credential and for a SELECT join of two patterns over two
  credentials: it accepts the honest input, refuses a first table with one row removed, or
  added where it is empty, at a constraint that the test does not identify, and refuses at
  the answer constraints a changed result with the public inputs rebuilt. Each negative test
  establishes rejection of that input alone. C9 and C10 beyond these cases, and under K4 C10
  beyond the altered results of V16, remain _assumed_ (Issue 6).
- C1, over the words that the code has before item 10, which lack the digest words of item
  7 (V8): _tested_ on the host by `tests/statement.rs`, which checks the reconstruction of
  these words from the plan, the order of the policy words and a change of the binding word
  with the request digest or the policy. Separately, the Noir conformance test
  `authenticated_ask_vector_matches_the_host` folds one fixed ASK prefix, whose request
  digest and commitment are both zero, to a fixed field element, and two tests beside it
  refuse a changed issuer root and a changed quad limit. That fold is a gadget of the
  generated programs of K1, K3 and K4. C1 beyond these cases, and under K2
  and K2P, whose emitter has its own statement constraints, is _assumed_ (Issue 6), and
  so are C2 and C3.
- C11 under K1: _tested_ on the cases of V10, in gadget conformance tests of the four
  checks and in conformance tests on circuit inputs that run the generated K1 program on
  honest inputs and on controls that alter one check at a time, among them replacement
  holder evidence and inputs regenerated for changed time thresholds, without proofs.
  The accepting input of that program writes the holder key as a literal of the datatype
  `xsd:string`, not `sec:multibase` (#rref("CIRC-18")), and gives its one-bit status list
  the depth 32, where #rref("CIRC-19") gives the depth 0. C11 under K1 beyond these cases,
  the holder key datatype and the depth of a status path included, is _assumed_ (Issue 6).
  Under K2, V12 contains conformance tests on K2 circuit inputs in the repository's
  format, whose constraints the emitter checks during witness generation.
  `holder_status_and_time_are_bound_to_one_credential` compiles `ASK {}` over one
  credential with the four checks of the catalogue example `target-insurance-1a`, accepts
  the honest input and refuses a changed status path, status root and holder signature;
  its control with an older creation time is refused in the emitter's section that holds
  both the validity and the freshness comparison. As under K1, its accepting input writes
  the holder key as an `xsd:string` literal and gives its one-bit status list the depth 32.
  `validity_profile_refuses_open_intervals_but_preserves_policy_errors` enables validity
  alone and refuses five credentials at the validity constraints. The emitter checks each
  slot before it selects the commitment construction, so K2P shares these constraints,
  which the tests run with SHA-256 alone. C11 under K2 beyond these cases, freshness, the
  holder key datatype and the depth of a status path included, under K2P, which rests on that sharing, and under K4 for freshness on the
  creation time of the hash-based opening: _assumed_ (Issue 6). Under K3 the method offers
  no check (#rref("CIRC-42")), so every check flag of an accepted statement is 0 and C11
  asks nothing. Under K4 the holder, status and validity flags of an accepted statement are
  0 (#rref("CIRC-46")), and the freshness flag is 1 exactly when the request carries
  `earliestCreated`. These consequences rest on the derivation, _assumed_ (Issue 6).
- The two further blocks of item 10, the digest words of item 7 and the agreement of a
  release with #rref("CIRC-37"): _assumed_ (Issue 6); they are new in this draft.

The Lean development #cite("ZKSPARQL-LEAN") is a hand-written model of the gadgets in Lean
4 that uses the axioms `propext`, `Classical.choice` and `Quot.sound` alone. It proves that
the checks of the scan, join, unary and binary operators accept exactly the tables that
represent the operator's solutions (`indexed_iff`, `graphScan_iff`, `pair_iff`,
`Unary.check_iff`, `Binary.check_iff`), the last two under a readiness premise by which a
sorting network sorts its input or an input is ordered. `Network.sound` gives that an
accepted output of a network is a permutation of its input, which leaves its order open.
Checked operators compose along a plan (`composition`). For basic patterns in the default
graph and in `GRAPH`, joins, filters over local variables, `MINUS` and independent
`FILTER NOT EXISTS`, the compiled plan and the checked result agree with the evaluation of
the query (`Query.lowering`, `Query.checked_answer`).

The theorems assume that the active slots enumerate exactly the dataset, that term codes
are injective, that a comparison key preserves and reflects the order of values within
its class, and that the compiler supplies correct column lists, capacities, limits and
flags. The model is separate from the Noir and Rust code, and the correspondence is by
inspection. Outside the lowering theorem lie signature verification, the reading of
lexical forms, the parser, the analysis that admits a query, join reordering, correlated
patterns, property paths, the release function, slicing, general expressions and the
modelled operators for grouping and aggregates.

*Completeness* (#mreq("VCQ-STM-2")). Take a request and an entry that the prover and the
verifier component admit, a listed signature mode for which they implement the same
combination and `ResultKind` returns the same kind, context copies with the digests of row 8a of Table 1, and a
statement $x$ and witness $w$ for which the relation of #msec("sec-statement") holds, with
$C$ as `Order` returns it in that mode for credentials that Build Input Dataset admits and
that meet no admission case of #rref("CIRC-6"). The result of $x$ is a canonical form of
the result of an evaluation that meets #rref("CIRC-5") and no evaluation case of
#rref("CIRC-6"), and every proof that step 6 of `Prove` can return for these inputs fits
#rref("CIRC-12"), which is how this method reads the limit on proof size in
#mreq("VCQ-STM-2"). Where the request has
`inputCommitment`, $C$ and the salt are those that the agreed commitment fixes and $k$
equals it. The premise of #mreq("VCQ-STM-2") on recognized datatypes holds for every two
conforming components: the circuit and Check Released Result both evaluate with the
supported datatypes, the comparison rules of @sec-circ-queries and the exact arithmetic of
#rref("CIRC-5"). #mreq("VCQ-ANS-4") permits the restriction to #rref("CIRC-5"):
Create Answer Presentation takes a result that meets it, and step 3 of `Prove` continues
for exactly such results, which an evaluation gives without an evaluation case. Every bound term of the result is admissible (@sec-circ-result), because Table 4
and step 4 of Convert Payload exclude triple terms and literals with a base direction.

Let the prover be available. For this method that means that each run of `B.Prove` and
`B.Verify` that `Prove` starts on these inputs is reachable and runs to completion with its
output, and an available verifier component is one whose run of `B.Verify` in step 5 of
`Verify` does the same. A run that is unreachable or fails to run is the outcome of a
call, which `Prove` and `Verify` report on their error paths (R6); that a completed run of
`B.Verify` accepts follows from the completeness of the backend. The method takes no release
approval and lists no premises of its own on evidence, so the first conclusion needs no
further premise. The
steps of `Prove` before step 5 succeed, and C1 to C11 hold. C5 holds because the credentials
meet no admission case of #rref("CIRC-6"), and two credentials that share the `cred:issuer`
IRI and the value of `S.Content` meet one. The listed holder issuers
ascend strictly because `Supports` refused different issuer IRIs with equal term hashes
(#rref("CIRC-18")). Encode Statement forms every
word: every constant, derived term parameter and policy IRI has its cell or term hash
(#rref("CIRC-30"), #mrk("MRK-8")), and every derived index parameter lies below $r$, because `Supports`
admitted them (Table 4, Compile Plan, #rref("CIRC-7"), #rref("CIRC-18")); and every
canonical set root that Encode Statement computes exists, because `Supports` computed the
roots of listed keys and of the accepted status digests, `DecodeTrustList` that of a trust
list, and under open issuers with at least one credential `Order` checked each trust leaf
and the credentials meet no admission case. Under open issuers with no credential, no
record exists, and Encode Statement takes the words 1 and 0 of #rref("CIRC-15"); step 2 of
`Prove` tests no root. C2 allows $n = 0$. C6 sets $n$ to the zero record count, so C7
requires no membership path.
For SELECT, Check Released Result and `EncodeResult` find at most $m$ solutions in step 4:
the evaluation of the result meets no evaluation case of #rref("CIRC-6"), so the table
that supplies the proved rows, with one row per occurrence of a solution (Compile Plan),
holds at most its request limit of rows (C2), which is at most its capacity $m$
(#rref("CIRC-10")).
By the second property of #rref("CIRC-26") the release computes in step 5 a satisfying
assignment, with the tables of an evaluation that meets C10. For the RDF term comparisons
made by joins, `DISTINCT`, grouping, `MINUS` and `VALUES` in this evaluation, and for the
comparisons of a literal with a query constant in a range-opened or path-opened plan,
equality of the compared words agrees with RDF term equality by #rref("CIRC-6").
The key `entry.verificationKey` is that of the circuit on which step 6 runs
(#rref("CIRC-8")): where the prover or the verifier component derived the key, step 3 of
`EstablishKey` found it equal byte for byte to the derived key; where both took it from a catalogue,
this follows from A5 and from the collision resistance of BLAKE3 and SHA-256 (A2), which
identify the plan and the key. By the size premise the proof passes step 7, and by the
completeness of the backend `B.Verify` accepts it for the public inputs of step 4, so
`Prove` returns it. `Verify` then returns ok when its run of `B.Verify`
completes, as for a conforming method proof (@sec-circ-conformance): step 1 by #rref("CIRC-12");
step 2 because step 4 of `Prove` checked #rref("CIRC-33") on the same records; step 3
because Compile Plan is a function of the query, the parameters and the checks
(#rref("CIRC-20")) and Check Released Result succeeded on the same result in step 4 of
`Prove`; step 4 because Encode Statement is a function of $x$; and step 5 by the
completeness of the backend for the public inputs of step 4 of `Prove`.

For the second conclusion, Create Answer Presentation calls `Commit` and `Prove` on the
same request, entry, credentials and salt, and builds $x$ from the same records, canonical
result and commitment. `Commit` returns $k$, because step 9 of Create Answer Presentation
draws a salt of 32 bytes or takes the salt that the agreed commitment fixes. Verify Answer
Presentation rebuilds the same $x$: Resolve Issuer
Policy gives the same policy from the same request and trust-list bytes, Check Revealed
Signature Records accepts the records, whose signatures the issuers made, and Check Result
accepts the canonical result that Create formed. `Verify` returns ok as above. The other
steps accept under the hypotheses of the second conclusion of #mreq("VCQ-STM-2"), in
which the prover and the verifier component are available as above. Accept returns `ok` because those hypotheses put its clock reading within the
window and have the store confirm its operation with the challenge unused. Verify Answer
Presentation then returns a verification result with `verified` true.

Assurance: the derivation is _assumed_ (Issue 6), under A1, A3 and A4, and, where both
components took the key from a catalogue, A5 and A2 for BLAKE3 and SHA-256 (Issues 1, 5
and 6). Completion of the backend runs is the availability premise of #mreq("VCQ-STM-2"),
which the derivation takes as given.
The following tests exercise individual steps of the completeness argument, none of them
a vector of Table 12. Under K1, V11 executes the operator programs of the passing cases of
the query corpus on assignments built without a request and compares the host evaluation
with the sparq query engine (differential tests of the operators of C10, without proofs).
V9 creates and verifies proofs for its own authenticated cases in the repository's request
format. V1, V4 and V5 are separate request conformance runs on queries of their own: V1
in hidden mode with listed keys, V4 in revealed mode, and V5 under a trust-list reference
and under open issuers. Under K2, V12 executes circuits on the narrower inputs of its cases
and generates and verifies proofs for a few of them in the repository's request format,
against fixed expected answers. For K2P, with the Poseidon2 dataset commitment of the
direct ACIR entry point, V12 executes the emitter in hidden mode on the honest inputs of
two queries (conformance tests on circuit inputs) and creates and
verifies one proof of `ASK {}` in the repository's request format. Under K3, V17 executes
the generated program of one ASK query on an honest assignment and, separately, creates
and verifies proofs of another ASK query in both modes in the repository's request format
over a credential whose creation time lacks a time zone; that exchange exercises the query
and signature operations that K3 shares and, being outside the inputs that
#rref("CIRC-44") admits, is no evidence of completeness under K3.
Under K4, V16 executes the generated programs of six queries on assignments built without
a request (conformance tests on circuit inputs); these assignments also carry the
repository's holder check, which K4 excludes, so these executions exercise the circuit
components that the programs share with K4. The request conformance test of V16 generates
and verifies one proof of an ASK query without credential checks, a combination that K4
permits. The credentials of the request conformance runs of V1, V4, V5 and V9, of those
of V12 through its helper `round_trip` and of
`poseidon2_commitment_round_trip_through_the_request`, and of
`pq_hash_based_request_round_trip` of V16 are signed over a proof configuration of two quads, a `sec:verificationMethod` quad and a `sec:cryptosuite` quad
whose object is a simple literal, in V12 with an IRI as subject, which #mrk("MRK-29") and
#mrk("MRK-30") refuse. Build Input Dataset does not admit them, so these runs exercise the
query, signature, membership, commitment and request checks and are no evidence of
completeness for credentials that it admits (Issue 6).

#issue(6)[
  The following arguments and assumptions remain to be established, with shared premises named by
  their identifiers in #msec("sec-premises"): the derivations of soundness,
  completeness and binding, which are arguments in prose; the unforgeability of the
  suite's Schnorr variant, also as `S.Holder` (DL-BJJ), of ECDSA over P-256 under K3
  (DL-P256), and of the hash-based signature under K4 (premise HBP of
  #cite("ZK-MERKLE-CRYPTOSUITE")) for an issuer that meets every requirement of
  #mrk("MRK-61"); the
  collision resistance of the Poseidon2 instance (CR-P2), of BLAKE3 over canonical plan bytes and
  of SHA-256 over the inputs of Table 2, Table 8 and `EstablishKey` (CR-SHA256), and the infeasibility
  of a commitment collision of `D.Commit` under SHA-256 (CR-SHA256) over the effective salt and the
  ordered message words; the hiding of the Merkle suite's signed message under a secret
  tree salt (RF-P2), and of `D.Commit` under SHA-256 (RF-SHA256) and under Poseidon2-BN254 (RF-P2) for a secret,
  uniformly random, once-used salt, the latter on the distribution of the salt after
  reduction modulo $r$; A4 and
  A5; the premise of A6 on contexts and conversion under every input suite, its issuer
  premise under `ecdsa-rdfc-2019`, and its premise on blank node labels under every input
  suite, on which the identification of credentials by `S.Content` in C5 rests; the scope
  of A6 at step 13, over every signer under every key that the holder supplies, open
  issuers included, independently of the issuer decision; C2, C3 and
  condition C1 beyond the cases that @sec-circ-soundness states; the admission conditions of
  C4 that the tests of @sec-circ-soundness leave open, namely, under K1, K2 and K3, the
  single credential root beyond the empty input under K3, exactly one value of
  `cred:issuer`, which is an IRI, and the default graph alone, and under K2P every
  admission condition, the single credential root included; under K4 the admission conditions of C4, condition C5 and condition C11 for
  freshness on the creation time of the hash-based opening; under K1 and K2 condition C11 beyond
  the cases that @sec-circ-soundness states, and under K2P condition C11 and, in revealed
  mode, condition C5; under K1 `S.KeyValid` beyond the cases that @sec-circ-soundness
  states; under K2, K3, K2P
  and K4, `S.KeyValid` and `S.Open` of C4 and conditions C6, C7 and C8 beyond the coverage
  that @sec-circ-soundness states for each; conditions C9 and C10 beyond the cases that
  @sec-circ-soundness states; and the two further blocks of item
  10, the digest words of item 7 and the agreement of a release with #rref("CIRC-37"),
  which are new in this draft.
  Proofs of the derivations, a published analysis of the Schnorr variant, of the
  hash-based signature with $P$ and of Poseidon2,
  a justification of each reduction to a collision assumption that names the primitive
  assumptions on which it still depends, a hiding argument for the signed message and for
  each construction of `D.Commit`, a reduction for ECDSA over P-256 that the configuration
  accepts, evidence that ties the signed quads to steps 1 to 3 of Convert Payload with the
  copies of row 8a of Table 1, among them the rejection of a credential signed with a
  further context that defines a credential attribute and leaves the proof terms unchanged,
  and tests of these conditions close this issue. A holder that supplies its own key can
  sign any quads, so the scope of A6 at step 13 closes only with evidence available by
  step 13 for the configuration (with Issue 3), the conversion and the label assignment of
  each credential. Among them, from a canonical graph with one blank node, are a control
  signed with the label `_:c14n0` that RDFC-1.0 assigns, with an expected acceptance, and a
  separately signed representation that carries the label `_:c14n7` in its quads or
  document bytes after canonicalization, with its order, hashes and signature recomputed,
  with an expected refusal, the evidence available by step 13 distinguishing the two. For each remaining admission condition of
  C4 other than the root count, show that the circuit enforces it. Include a
  negative test that retains a single credential root and violates that condition alone.
  Under K1 and K3, for the default graph, that test signs a document that keeps the root,
  the issuer and the subject in the default graph and places one unrelated triple in a
  named graph, and checks its rejection, under K3 in both modes, against the acceptance of
  a control with every triple in the default graph. For the root count under K1, K2 and
  K3, compare a signed control with a single root against a nonempty graph without a node
  of type `cred:VerifiableCredential` and against a graph with two such nodes, each with its
  own issuer and subject, and require refusal at the root check in both modes. Under K2P, show that the circuit enforces every admission condition of C4: for the
  single credential root, with a case of zero roots and a case of two roots, and for each
  other condition, with a negative test that retains a single root. Under K4, show the
  same for every admission condition of C4 and for C5. For C11 under K4, add a circuit test
  with listed keys, hidden mode and freshness alone, over a fixed signed creation time,
  that accepts when `earliestCreated` equals that time and refuses at the freshness comparison
  when `earliestCreated` advances by one millisecond, with the request-dependent inputs
  recomputed for each case. For C11 under K2 and K2P, run the direct emitter under each
  in-proof hash on an accepting control and on controls that each fail one check alone;
  for freshness alone, keep validity satisfied, move `earliestCreated` past the signed
  creation time with the public inputs recomputed, and require refusal at the freshness
  comparison. For C11 under K1 and K2, compare separately signed holder key literals of one
  spelling with the datatypes `xsd:string` and `sec:multibase`, accepting the second
  alone; for a one-bit status list, check the digest against the construction with depth
  0 and, with that digest fixed, accept all-zero siblings and refuse a changed padding
  word. For `S.Open` under K3, sign the two credentials of V17's request run again with a
  creation time that has a time zone, require acceptance in both modes, and keep the
  original pair as the refusal control. For C5 under K2P, repeat the refused and the accepted pair in revealed mode.
  For `S.KeyValid` under K1, add gadget conformance tests that accept a valid issuer key
  and refuse the neutral point and a curve point outside the prime-order subgroup, each at
  its own assertion. For completeness, sign the credentials of the request conformance runs of V1, V4, V5
  and V9, of those of V12 through `round_trip` and of
  `poseidon2_commitment_round_trip_through_the_request`, and of
  `pq_hash_based_request_round_trip` of V16 again over a configuration that meets #mrk("MRK-29") and #mrk("MRK-30"), require
  `verified` true from #mrk("MRK-44") and admission by Build Input Dataset before proving,
  and keep the original credentials as refusal controls at holder admission.

  Holder binding under K4 is refused (#rref("CIRC-46")). Admitting it in a later release
  needs an amendment of #mreq("VCQ-CHK-3") in #cite("ZKSPARQL-ANSWERS") that admits, for
  each distinct holder key in scope, method-declared evidence of knowledge of one preimage
  of that key in a proof bound to the whole request, with the secret input and the witness
  of Create Answer Presentation, the confidentiality of that evidence under
  #mreq("VCQ-MOD-1"), including the ability to answer later requests that a prover given
  the secret keeps, and its error bound. This method would then need a key encoding that
  identifies such a key under `sec:Multikey`; an extraction premise of the backend for a
  prover that has seen simulated proofs, stated with freshness of the verification key
  and the public inputs and with the extraction error, and concluding only about the
  producer of the first proof for a fresh request; a premise that the holder draws the
  secret uniformly from the nonzero field elements and keeps it private; and a K4 control
  pair of holder key literals with one spelling and separately signed datatypes, of which
  `sec:multibase` alone is accepted.
]

== Binding, freshness and possession <sec-circ-binding>

Binding (#mreq("VCQ-STM-4")) concerns two calls of `Verify` that accept the same proof
bytes, each with its own request, entry and statement. It has three parts: the map from
the statement to the public inputs is injective, its digests are collision resistant, and
the proof system holds a proof to one key and one sequence of public inputs. Table 8 gives
the first two per field. For the third, a stored request has one entry of this method
(#mreq("VCQ-REQ-14")) and so one key. When the two calls use one key, input binding holds
the proof to one sequence of public inputs, and Table 8 gives one statement; statements
of different requests differ in item 1. When they use different keys that share a
verifier procedure, among them two keys of one configuration for different plans,
acceptance under both is a failure of cross-key binding (A1). When the keys belong to
backends with different verifier procedures, the disjoint proof encodings of
#rref("CIRC-35") exclude it. The probability that the two calls accept for different
statements is at most the sum of the probability of the applicable binding failure and of
a collision of a digest of Table 8. Assurance: _assumed_ (A1, A2; Issues 1 and 6).

The proof binds the in-proof hash (#mreq("VCQ-HASH-2")) in two ways. The public inputs
carry the commitment in item 2, and `Verify` computes the digest words of item 7 with the
`D.Digest` of the effective in-proof hash, so the words that the proof is checked against
are those of that hash, and input binding holds the proof to them (A1, Issue 1). That the
commitment was computed with the entry's `D.Commit` follows from steps 1 and 2 of the
soundness argument (@sec-circ-soundness). By step 1 an assignment that satisfies the
circuit of the admitted key is extracted, and cross-key binding keeps a proof made for the
key of another configuration from passing under it; no configuration with another in-proof
hash has that key (#rref("CIRC-45")). By step 2, under A3, A4 and, for a key from a
catalogue, A5, that circuit is the one that the named release generates for the request
under the entry's configuration (#rref("CIRC-8"), @sec-circ-key), so the assignment meets
C8 with the `D.Commit` of the effective in-proof hash. The error in this derivation of C8
is at most the soundness
error and, on the catalogue route, the collision terms of the bound there for BLAKE3 and
SHA-256 that identify the plan and the key. Assurance: _assumed_ (A1, A3 to A5; Issues 1,
5 and 6, and Issue 2 for C8 under K2P).

#table(
  columns: (1.2fr, 2.6fr, 1.3fr),
  table.header[Field][Encoding][Digests, each _assumed_ collision resistant],
  [`request`, `entry`], [Item 1 carries the request digest byte by byte, and the request
    holds its one entry of this method. Items 4 to 6 and 9 are functions of the two, and so
    is item 8 apart from the issuer root and depth under open issuers.],
    [SHA-256],
  [`policy`], [Under a trust-list reference or listed keys, the resolved policy is a
    function of the request and, under a trust-list reference, of the list bytes whose
    digest the request fixes. Item 1 therefore binds it, and the issuer root and depth of
    item 8 are functions of it. Under open issuers the policy is _open_, and the issuer root
    and depth of item 8 are functions of the ordered records that item 10 binds, with root
    1 and depth 0 for no record (#rref("CIRC-15")).], [SHA-256; under open issuers $H$],
  [`inputCommitment`], [Item 2, byte by byte.], [none],
  [`result`], [Item 7 ends with the digest of the canonical result
    (@sec-circ-result).], [`D.Digest`],
  [`signatureMode`], [Item 3.], [none],
  [`revealedRecords`], [Item 10: the index by position; the signed message through its
    message word, which determines it (Table 2);
    the key through `S.KeyWord`, the verification method and the issuer through one term
    hash each, taken over different terms for different values. Each value has a word of
    its own, so two records that share a key and differ in verification method or issuer
    keep both values bound; the condition of #mreq("VCQ-AUT-4") on equal keys concerns a
    digest over several values. Profile and identifier are fixed by the entry
    (#rref("CIRC-33")).], [$P$, at the numbers of inputs of A2],
  [`resultKind`], [Exact answer for every statement.], [none],
)

Table 8: the binding argument per field of the statement. Assurance: _assumed_ (Issue 6).

Holder binding is offered under K1, K2 and K2P, and K3 and K4 refuse it
(#rref("CIRC-42"), #rref("CIRC-46")). With `holderBinding` the circuit verifies, for every
distinct key of a credential in scope, a signature of `S.Holder` over the holder message, a function of the whole request
digest. Acceptance entails access to each such signature, and in hidden mode to each issuer
signature of C6, by steps 1 and 2 of the soundness argument (@sec-circ-soundness): by step 1
the extractor obtains from the prover an assignment that satisfies the circuit of the
admitted key, and by step 2, under A3, A4 and, for a key from a catalogue, A5, that circuit
is the request's, so the private values of the assignment meet C6 and C11 and contain
these signatures. The error is at most the soundness error and the collision terms of the
bound there for BLAKE3 and SHA-256, which on the catalogue route identify the plan and the
key.
Assurance: _assumed_ (A1, A3 to A5; Issues 1, 5 and 6). The request holds a challenge that
the verifier drew at random (#mreq("VCQ-REQ-17")), the holder message determines the
request digest short of a collision of $H$ (#rref("CIRC-18")), and the digest determines
the request short of a collision of SHA-256 (A2). With that access and under the
unforgeability of `S.Holder`, each such key therefore signed after the request was
created. A key holder can pass the signature to another party, and
any party can copy and send a presentation. Without holder binding, a proof shows about
its prover only that, under A1 and, for the identity of the circuit, A3 to A5, private
inputs for the statement can be extracted from it.

== Security by configuration <sec-circ-pq>

Tables 9 and 10 use the adversaries of #msec("sec-adversaries") and cite shared premises,
such as CR-SHA256, by their identifiers in #msec("sec-premises"), which gives the generic classical
and quantum bound of each; B, D, H and S are the components of Table 2. In the column heads of Table 9, C and Q denote the classical and the quantum adversary, and in its rows “ZK” denotes zero knowledge. Every assessment is _assumed_ (Issues 1, 6 and 7, also Issue 2 for K2P). _Holds_ is conditional on the named premises. _No guarantee_ marks a property whose classical argument loses a premise against the cited algorithm, where no analysis of the pinned variant says more. _Fails_ marks a property that the indicated information or attack defeats.

The following arguments supply the reasons in the tables.

- *Shor.* Shor's algorithm #cite("SHOR") recovers the secret scalar from a public Schnorr or P-256 key, defeating DL-BJJ and DL-P256. On BN254 it defeats the KZG #cite("KZG") binding premise of DL-BN254. The loss of proof soundness affects holder binding even when the holder key stays private.
- *Hashes.* Collision resistance of SHA-256 and of $P$ is CR-SHA256 and CR-P2. The quantum hash cells assume resistance at the reduced margin.
- *Salt.* Hiding takes the commitment hash as a random function, RF-SHA256 or RF-P2, and relies on an independent, secret, once-used salt. SHA-256 uses all 256 bits. K2P uses the residue with the min-entropy of Table 2. Both constructions are assessed in this model against both adversaries. The quantum salt search of RF-SHA256 and RF-P2 is a cost of an attack and no result on the hiding of the concrete constructions. That result remains open (Issues 6 and 7).
- *Proof privacy.* In hidden mode the property concerns the quads, keys, signatures and salts left undetermined by the public inputs. For stored proofs the argument against later quantum analysis requires at least statistical zero knowledge (ZK). In revealed mode Merkle quads also rely on hiding of the signed message with a secret tree salt, subject to quantum salt search.
- *Links.* Fresh salts and proof privacy protect against an extra link through the proof and commitment. Revealed messages and agreed commitments recur. The challenge store rejects a second use even if proof binding fails, but the tie to the intended request then loses its guarantee.
- *Key.* Recomputing the key relies on A3 and A4, with A2 and A5 for BLAKE3, SHA-256 (CR-SHA256) and the catalogue, and stays reproducible against a quantum adversary. That a key identifies one circuit is part of A1, whose binding premise a quantum adversary removes, so it has no quantum guarantee.

#{
  set text(size: 8.5pt)
  table(
    columns: (2.08fr, 1fr, 1fr, 1fr, 1fr, 1fr, 1fr),
    inset: (x: 2.6pt, y: 3.6pt),
    table.header([*Property and basis*], [*K1 C*], [*K1 Q*], [*K2 C*], [*K2 Q*], [*K2P C*], [*K2P Q*]),
    [Answer soundness \ B (KS), H, S, service],
    [Holds under A1–A7], [No guarantee (KZG, DL-BN254)], [Holds under A1–A7], [No guarantee (KZG, DL-BN254)], [Holds under A1–A7], [No guarantee (KZG, DL-BN254)],
    [Issuer authenticity \ S (DL-BJJ), H, B, A6, policy],
    [Holds under A1–A6, policy], [Fails for a public key (Shor)], [Holds under A1–A6, policy], [Fails for a public key (Shor)], [Holds under A1–A6, policy], [Fails for a public key (Shor)],
    [Holder binding \ `S.Holder` (DL-BJJ), H, B],
    [Holds under A1–A5], [No guarantee (Shor)], [Holds under A1–A5], [No guarantee (Shor)], [Holds under A1–A5], [No guarantee (Shor)],
    [Statement binding \ B, SHA-256, H, D (CR-SHA256, CR-P2)],
    [Holds under A1, A2], [No guarantee (input binding)], [Holds under A1, A2], [No guarantee (input binding)], [Holds under A1, A2 with P], [No guarantee (input binding)],
    [Replay resistance \ store, binding],
    [Holds for first use], [No guarantee (binding)], [Holds for first use], [No guarantee (binding)], [Holds for first use], [No guarantee (binding)],
    [Commitment binding \ D, suite hash (CR-SHA256, CR-P2)],
    [Holds under A2], [Holds at reduced margin], [Holds under A2], [Holds at reduced margin], [Holds for residue under A2], [Holds at reduced margin],
    [Commitment hiding \ D, secret salt (RF-SHA256; RF-P2 under K2P)],
    [Holds in salt model], [Holds in salt model; generic salt search], [Holds in salt model], [Holds in salt model; generic salt search], [Holds in residue model], [Holds in residue model; generic salt search],
    [Hidden data \ B (ZK), commitment],
    [Holds with ZK, salt], [No guarantee (ZK type)], [Holds with ZK, salt], [No guarantee (ZK type)], [Holds with ZK, salt], [No guarantee (ZK type)],
    [Quads in revealed mode \ S (RF-P2, secret tree salt), B (ZK), commitment],
    [Holds with ZK, salts], [No guarantee (ZK, salts)], [Holds with ZK, salts], [No guarantee (ZK, salts)], [Holds with ZK, salts], [No guarantee (ZK, salts)],
    [Unlinkability in hidden mode \ fresh salts, hiding],
    [Holds under hiding], [No guarantee (hiding)], [Holds under hiding], [No guarantee (hiding)], [Holds under hiding], [No guarantee (hiding)],
    [Unlinkability with revealed or agreed values],
    [Fails by repetition], [Fails by repetition], [Fails by repetition], [Fails by repetition], [Fails by repetition], [Fails by repetition],
    [Key identifies circuit \ derivation, catalogue],
    [Holds under key premises], [Reproducible; one circuit per key: no guarantee], [Holds under key premises], [Reproducible; one circuit per key: no guarantee], [Holds under key premises], [Reproducible; one circuit per key: no guarantee],
  )
}

Table 9: security of the Schnorr-Merkle configurations. K1 uses the Noir toolchain and K2 and K2P use direct ACIR. K2P uses P for D. The first column names the property and its dependencies.

For issuer authenticity the policy premise is A7 or a favourable issuer decision. B is a premise in both modes: in revealed mode only the verification of the signature moves to the service, and C4, C6 and C7 still link each record's message to a credential, its issuer and the authorization entry for that issuer, verification method and key. An issuer key is public under listed keys, in a trust list and in the records of open issuers. Shor's algorithm recovers the signing key of a public Schnorr or ECDSA key (DL-BJJ, DL-P256), so the quantum cells of Table 9 and of K3 in Table 10 give a failure for it, as for the Schnorr member of #cite("ZK-MERKLE-CRYPTOSUITE"); for such a key that stays with the issuer and the holder, the property has no quantum guarantee, because proof soundness has none. Under K4 the public key, an identifier and a tree root, yields no signing key under the premise HBP of that suite, and the property has no quantum guarantee for the same reason. For holder binding the limits of @sec-circ-binding apply. Commitment binding covers the effective salt and ordered words via D, and the quads via the suite hash. The K2P result digest depends on CR-P2 for the single field element returned by P.

#{
  set text(size: 8.5pt)
  table(
    columns: (1.4fr, 1.5fr, 1fr, 1.5fr, 1.2fr),
    inset: (x: 2.6pt, y: 3.6pt),
    table.header([*Property and basis*], [*K3 C*], [*K3 Q*], [*K4 C*], [*K4 Q*]),
    [Issuer authenticity \ S, SHA-256 under K3, H, B, A6, listed keys],
    [Holds under ECDSA P-256 unforgeability (DL-P256), message binding and proof soundness for the circuit of the request (A1, A3, A4, and A5 for a catalogued key). C4, C6 and C7 link the issuer and verification method to the listed entry. The circuit verifies in hidden mode and the service in revealed mode.],
    [Fails for a public key (Shor). Proof soundness has no guarantee.],
    [Holds under the unforgeability of the hash-based signature (premise HBP of #cite("ZK-MERKLE-CRYPTOSUITE")) for an issuer that meets every requirement of #mrk("MRK-61"), the generation of its secrets and the one-time use of each leaf under its durable record included (A6), under the binding of the signed message and of the trust leaf (A2, CR-P2), and under proof soundness for the circuit of the request (A1, A3, A4, and A5 for a catalogued key). C4, C6 and C7 link the issuer and verification method to the listed entry. The circuit verifies the signature.],
    [No guarantee (KZG, DL-BN254): the proof that verifies the signature has none. The signature keeps its unforgeability under HBP, for an issuer that meets #mrk("MRK-61"), at reduced margin, so the public key yields no signing key.],
    [Holder binding],
    [Outside K3 by #rref("CIRC-42").], [Outside K3 by #rref("CIRC-42").],
    [Outside K4 by #rref("CIRC-46").], [Outside K4 by #rref("CIRC-46").],
    [Commitment binding \ SHA-256, P],
    [Holds under A2 (CR-SHA256, CR-P2). SHA-256 binds salt and ordered words, P binds each word to the signed bytes, and SHA-256 binds configuration and document.],
    [Holds at the reduced margins of CR-SHA256 and CR-P2. Analysis of P is open.],
    [As K1.], [As K1.],
    [Revealed quads \ `S.Signed`],
    [Fails. The final 32 bytes let the verifier test document guesses separately from the configuration.],
    [Fails by the same public digest test.],
    [Outside K4 by #rref("CIRC-46").], [Outside K4 by #rref("CIRC-46").],
    [Unlinkability \ document hash under K3],
    [Hidden as for K1. Fails in revealed mode across all proofs of one canonical document. One issuer proof also repeats the whole message, key and signature.],
    [Hidden as for K1. Fails in revealed mode by digest equality.],
    [As K1 in hidden mode. Revealed mode is outside K4 by #rref("CIRC-46").],
    [As K1 in hidden mode.],
  )
}

Table 10: security properties that differ for K3 or for K4, with a classical (C) and a quantum (Q) column for each configuration. A cell "As K1" and every property that the table omits take the K1 assessment of Table 9, among them commitment hiding and hidden-mode proof privacy.

Under K4 the issuer signature rests on hashes, while answer soundness, statement binding,
replay resistance, hidden data and the identification of one circuit by a key rest on the
backend as under K1. Against a quantum adversary, knowledge soundness (KS) of a backend would
support answer soundness and the proof that verifies the issuer signature. Input binding
and cross-key binding, with distinct keys and disjoint accepted proof encodings, would
support statement binding, replay resistance and the identification of one circuit per
key. Statistical zero knowledge (ZK) over the whole proof would protect hidden data in stored
transcripts, subject to the separate premise of commitment hiding on a secret, uniform,
once-used salt (Issue 7).

#issue(7)[
  The quantum estimates use generic algorithms. Closing this issue requires quantum cryptanalysis of the Poseidon2 instance, a lower bound for attacks on its digests, a result establishing the kind of zero knowledge provided by the pinned proof system, and the scope against a quantum adversary of the hiding arguments of Issue 6, as distinct from the generic search for a uniform salt that can be tested independently. Under K4 it also requires an analysis of the hash-based signature (premise HBP of #cite("ZK-MERKLE-CRYPTOSUITE")) against a quantum adversary. Registering a backend for which the proof-dependent cells of K4 hold against that adversary requires evidence against that adversary of its knowledge soundness, of input binding and cross-key binding with distinct keys for different circuits and disjoint sets of accepted proof encodings across verifier procedures, and of statistical zero knowledge over the whole proof for stored transcripts, a `B.Verify` that takes the verifier data from the entry's key, and proofs within #rref("CIRC-12"). Such a backend leaves the condition of commitment hiding on the salt unchanged.
]

== Resource exhaustion <sec-circ-limits>

For one presentation a verifier component compiles the plan, or reads it from a cache
keyed by the request digest, computes the canonical set roots, encodes the terms of the
parameters and of the result as cells, evaluates the computed columns, sorts and hashes
the result, folds the public inputs and runs `B.Verify` once. #cite("ZKSPARQL-ANSWERS")
bounds the bytes of a request and of a presentation, #rref("CIRC-4") and #rref("CIRC-10")
the plan, the tables and the public inputs, #rref("CIRC-16") the trust list and
#rref("CIRC-12") the proof. The time that a compiler takes for an admitted query has no
bound here.

Deriving a key compiles a circuit and runs the setup. A service that derives keys for
requests of others applies its own admission limits first or uses a catalogue.

== Key and parameter handling <sec-circ-keys>

A key for a different circuit could tie another query's result to the holder's credentials. The holder service therefore establishes the key independently before selecting credentials. A catalogue lookup depends on the full configuration as well as the generator and plan hash, since two circuits using different in-proof hashes can share a plan hash.

== Agility <sec-circ-agility>

A weakness in a component or in a generator release is handled by verifiers ceasing to
list entries that name it. A replacement component is registered under #rref("CIRC-36"),
and a replacement generator release takes a new `generator` value under #rref("CIRC-29"),
which preserves the condition under which `Verify` returns ok.
Because Table 9 gives answer soundness no guarantee against a quantum adversary, a
presentation under any registered configuration is evidence only when it was verified
before such an adversary exists. A change of the in-proof hash alone leaves this
unchanged, because the soundness rests on the backend. All five configurations rely on
the same proof system for answer soundness, including K4 with its hash-based signatures.

= Privacy Considerations <sec-circ-privacy>

This section is non-normative.

== What the verifier learns <sec-circ-learns>

In hidden mode the verifier learns the statement, that the credentials and all tables fit
the limits of the entry, the length of the proof, and the holder's choices among permitted
results. The number of credentials can follow from these: a `COUNT(*)` over all
verified-issuer triples states it, and a true ASK that needs a credential implies it under
a limit of one credential. In revealed mode the verifier also learns the number of
credentials and, for each, the signed message, the issuer signature, the verification
method and the issuer. Under open issuers the records also carry the issuer's public key
and the controller that the holder states for it; under a trust-list reference or listed
keys the verifier takes the key from the authorization set.

A holder service that refuses tells the verifier that some condition failed. With limits
chosen close to the expected sizes, a refusal can indicate that a table exceeded a limit or
that a value met a case of #rref("CIRC-6") (#msec("sec-priv-errors")).

== What stays hidden <sec-circ-hiding>

Under the hiding premises of Tables 9 and 10, a hidden-mode proof keeps the witness private beyond the information determined by the public inputs. Under a trust-list reference or listed keys, the authorization-set entry of each credential stays private as far as the public inputs leave a choice (#mreq("VCQ-MOD-1")); listed keys already publish every key. A query over `vcq:verifiedIssuers` can return the issuer. A set whose entries all share a key or issuer already identifies it. Under a trust-list reference the disclosed list bytes are tied to the digest the verifier selected.

== Linkability <sec-circ-link>

A verifier can associate presentations by shared request data, results, method entries, modes, proof lengths or transport metadata. Tables 9 and 10 describe what the proof and commitment add. An agreed commitment identifies its presentations. Revealing the same issuer proof repeats the signed message and signature. With `ecdsa-rdfc-2019` the last 32 message bytes also link different issuer proofs over one canonical document, and a verifier can hash a guessed document to test it.

A recipient of revealed records can check the signatures. Producing a method proof for a new request still requires the credential witness.

== The holder's choices <sec-circ-choices>

The holder selects the credentials and their order unless an agreed commitment fixes both. The order appears in revealed records. It can affect a hidden-mode result when a slice chooses among rows containing scoped blank nodes. Where the request offers both signature modes, the holder's choice itself is visible.

== Proving outside the holder service <sec-circ-third>

The prover is part of the holder service. It receives the quads and, under
`ecdsa-rdfc-2019`, the canonical document and configuration with the creation time where
present (#rref("CIRC-43"), step 5 of `Prove`); the issuer signatures, which hidden mode
withholds and revealed mode discloses (#mreq("VCQ-MOD-1"), #mreq("VCQ-PRE-5")); the
further values of the issuer proofs, such as tree salts, that #mreq("VCQ-PRE-7") keeps
with the holder; the dataset salt (#rref("CIRC-24")); and, under holder binding, the
holder signatures, each over the holder message of one request. A
party that runs it for the holder receives these values and can afterwards answer other
requests over the same credentials. Holder binding limits this for credentials in scope
alone, and while the holder keeps its key.

#counter(heading).update(0)
#set heading(numbering: "A.", supplement: [Appendix])

= Test vectors <sec-circ-vectors>

This section is non-normative.

Table 11 names the repository tests that @sec-circ-soundness cites as evidence, with the
operation or condition that each exercises and its coverage in one line. The implementation
report #cite("ZKSPARQL-IMPL") gives test locations or names and further coverage details.

#{
  set text(size: 8.5pt)
  table(
    columns: (auto, 1.3fr, 3fr),
    table.header([*Test*], [*Operation*], [*Coverage*]),
    [V1], [`Prove`, `Verify` (K1)], [Hidden proof with listed keys and public input reconstruction; a changed dataset commitment rejected.],
    [V2], [Encode Statement (host)], [Issuer and snapshot roots and time words derived from a request.],
    [V3], [Canonical set root], [Set roots.],
    [V4], [`Prove`, `Verify` (K1)], [Revealed mode.],
    [V5], [`Prove`, `Verify` (K1)], [Proofs under a trust-list reference and under open issuers; proving refused for sets that omit an issuer.],
    [V6], [`DecodeTrustList`], [Trust-list bytes and digest.],
    [V7], [Compile Plan], [Plan hashes and generated programs for example pairs.],
    [V8], [Encode Statement, C1], [Public input layout and binding word before item 10, on the host; one Noir fold of a fixed ASK prefix.],
    [V9], [`Prove`, `Verify` (K1)], [Host evaluation against the query engine, except for `slice`; a changed result rejected.],
    [V10], [Relation (K1): C4, C6, C7, C9, C11], [Suite-opening fixture program, revealed-mode C7 control, credential checks and admission gadgets.],
    [V11], [Relation (K1): C10], [Accepted and refused fragment cases; differential execution of operator programs.],
    [V12], [Relation (K2, K2P; K1 for C5): C4, C5, C8 to C11], [K2 cases of C4, C5 and C8 to C11; K1 cases of C5; K2P components for C5 in hidden mode (named in @sec-circ-soundness) and for C8 to C10.],
    [V13], [—], [Withdrawn.],
    [V14], [`EstablishKey` (catalogue)], [SHA-256 pins for catalogue programs and keys.],
    [V15], [Solution order], [Order of solutions in the implementation, against the engine sequence.],
    [V16], [Relation and `Prove`, `Verify` (K4)], [K4 and the unregistered ML-DSA-44 Poseidon2 member, one request each; six programs, each with the repository's holder check; reversed C7 path under ML-DSA-44 alone; #mrk("MRK-59") verifier fixtures.],
    [V17], [`S.Open`, `S.SigVerify`, relation (K3)], [Generated program on the credential of #cite("VC-DI-ECDSA"); a request run whose creation time lacks a time zone.],
  )
}

Table 11: repository tests cited as evidence. The runs over Merkle credentials give evidence for the components that they exercise and none of completeness for admitted credentials (Issue 6).

Table 12 names the sets of the vector plan for #mreq("VCQ-MTH-7"), each with its operations and one line on its inputs; #cite("ZKSPARQL-IMPL") lists the inputs and expected values of each set. These conformance vectors are separate from the repository tests of Table 11. Each set uses files in the document formats of #cite("ZKSPARQL-ANSWERS"), with the expected output or error for each input. A randomized proof supplies one accepted example with the inputs needed to reproduce deterministic values.

#table(
  columns: (auto, 1.25fr, 3.2fr),
  table.header([*Set*], [*Operations*], [*Inputs and expected values*]),
  [R1], [`Supports`, `ResultKind`], [Accepted requests and modes, and one input for every refusal branch, the refusals under K4 included.],
  [R2], [Compile Plan, `EstablishKey`], [Plan hash and key for each of K1, K2, K3, K2P and K4 on both routes; a mismatching key and a key catalogued under another configuration.],
  [R3], [`Order`, `GraphName`, `Commit`], [Credentials, signed messages, graph names, salts and commitments, K2P salts at and above $r$, and one credential per refusal case.],
  [R4], [`DecodeTrustList`], [List bytes, digest, leaves, root and paths; one list per error and the size limits.],
  [R5], [`EncodeResult`, Check Released Result, Encode Statement], [Cells, result digest under each D and public inputs word by word in each mode; one result per failure.],
  [R6], [`Prove`, `Verify`], [One complete exchange per configuration, supported mode and policy form; one presentation per rejection branch, closed-list cases, limits and service errors.],
)

Table 12: vectors needed to demonstrate conformance.

#issue(8)[
  Conformance awaits a conforming generator release and publication of the Table 12 vectors. A digest of the reference string, a known-answer verification key and a citable definition of the pinned `bb` proof format are also outstanding. Closing this issue requires these materials and measurement establishing that admitted plans fit #rref("CIRC-12").
]

= Implementation status <sec-circ-status>

This section is non-normative. The implementation report #cite("ZKSPARQL-IMPL") describes
the sparq code at the commits that it names and the capabilities of each entry point. Table
13 gives the codes of the entry points that Table 5 uses.

#table(
  columns: (auto, 1fr),
  table.header[Code][Entry point],
  [E1], [Rust, K1 (`crates/sparq-zk-query`)],
  [E2], [Rust, K3 (`crates/sparq-zk-query`)],
  [E3], [Rust, K2 (`crates/sparq-zk-acir`)],
  [E4], [Answers adapter, K1 and K3 (`proof-methods/answers`)],
  [E5], [Node package with a catalogue of plans (`js/zk-query`)],
  [E6], [Rust, K4 (`crates/sparq-zk-query`)],
)

Table 13: entry points of the sparq code.

The code does not yet meet every requirement of this draft. The sparq project records each
place where the code differs from this draft as an implementation task, named by the
requirement identifiers of this document.

= Requirement index <sec-circ-req-index>

This section is non-normative.

#table(
  columns: (auto, auto, 1fr),
  table.header([*Identifier*], [*Section*], [*Subject*]),
  [#rref("CIRC-1")], [@sec-circ-conformance], [Prover outcome],
  [#rref("CIRC-2")], [@sec-circ-conformance], [Verifier component outcome],
  [#rref("CIRC-3")], [@sec-circ-conformance], [Declared features and support],
  [#rref("CIRC-4")], [@sec-circ-queries], [Fragment and plan limits],
  [#rref("CIRC-5")], [@sec-circ-queries], [`REDUCED`, slice and sample choices, exact arithmetic],
  [#rref("CIRC-6")], [@sec-circ-queries], [Evaluation and closed refusal list],
  [#rref("CIRC-7")], [@sec-circ-suites], [Key validity and size of the authorization set],
  [#rref("CIRC-8")], [@sec-circ-entry], [Verification key],
  [#rref("CIRC-9")], [@sec-circ-entry], [Entry parameters],
  [#rref("CIRC-10")], [@sec-circ-entry], [Capacities],
  [#rref("CIRC-11")], [@sec-circ-backends], [Canonical plan bytes and hash],
  [#rref("CIRC-12")], [@sec-circ-proof], [Method proof bytes and bound],
  [#rref("CIRC-13")], [@sec-circ-cells], [Result cells],
  [#rref("CIRC-14")], [@sec-circ-setroot], [Set root and membership path],
  [#rref("CIRC-15")], [@sec-circ-trustenc], [Trust leaf and issuer root],
  [#rref("CIRC-16")], [@sec-circ-trustenc], [Trust-list bytes],
  [#rref("CIRC-17")], [@sec-circ-checks], [Time representation],
  [#rref("CIRC-18")], [@sec-circ-checks], [Holder key and signature],
  [#rref("CIRC-19")], [@sec-circ-checks], [Snapshot digest and paths],
  [#rref("CIRC-20")], [@sec-circ-backends], [Determinism and node order],
  [#rref("CIRC-21")], [@sec-circ-dataset], [Credential order and prior verification],
  [#rref("CIRC-22")], [@sec-circ-dataset], [Credential graph name],
  [#rref("CIRC-23")], [@sec-circ-dataset], [Credential form refusals],
  [#rref("CIRC-24")], [@sec-circ-commit], [Dataset commitment and salt],
  [#rref("CIRC-25")], [@sec-circ-statement], [Public inputs],
  [#rref("CIRC-26")], [@sec-circ-relation], [Circuit relation in both directions],
  [CIRC-27], [—], [Withdrawn. Identifier unused.],
  [#rref("CIRC-28")], [@sec-circ-key], [Catalogue equivalence],
  [#rref("CIRC-29")], [@sec-circ-config], [Component and version stability],
  [#rref("CIRC-30")], [@sec-circ-cells], [Eight-word cells],
  [#rref("CIRC-31")], [@sec-circ-verify], [Limits before work],
  [#rref("CIRC-32")], [@sec-circ-checks], [Refusals for requested checks],
  [#rref("CIRC-33")], [@sec-circ-statement], [Revealed record suite],
  [#rref("CIRC-34")], [@sec-circ-config], [Registered configuration],
  [#rref("CIRC-35")], [@sec-circ-config], [Component properties],
  [#rref("CIRC-36")], [@sec-circ-config], [Registration procedure],
  [#rref("CIRC-37")], [@sec-circ-post], [Release function],
  [#rref("CIRC-38")], [@sec-circ-opened], [Indexed profiles and opening choice],
  [#rref("CIRC-39")], [@sec-circ-opened], [Range selectors and run limit],
  [#rref("CIRC-40")], [@sec-circ-opened], [Path-opened ASK],
  [#rref("CIRC-41")], [@sec-circ-opened], [Relation for opened scans],
  [#rref("CIRC-42")], [@sec-circ-rdfc], [K3 entry],
  [#rref("CIRC-43")], [@sec-circ-rdfc], [K3 canonical byte constraints],
  [#rref("CIRC-44")], [@sec-circ-rdfc], [K3 refusals and signature bytes],
  [#rref("CIRC-45")], [@sec-circ-key], [Catalogue separation by configuration],
  [#rref("CIRC-46")], [@sec-circ-suites], [K4 policy forms, mode and checks],
)

= Revision history <sec-circ-revisions>

This section is non-normative.

*14 December 2026.* The first separate method specification replaced the circuit row of the informative implementation companion. Further changes that day, in order, were as follows.

- Added opened scans at risk (Issue 4). Assigned both indexed profiles a provisional method IRI and retained the original C5 for `indexed` plans using whole openings.
- Registered K3 with `ecdsa-rdfc-2019` and P-256, and added `S.Signed` to the suite interface.
- Introduced D, `inProofHash` and #rref("CIRC-45"). SHA-256 preserved K1 to K3. Poseidon2-BN254 appeared in K1P and K2P (Issue 2).
- Adopted the implemented `NQP2DSET` commitment with salt reduction modulo $r$ under #mreq("VCQ-HASH-1"). Withdrew K1P. Extended cross-key binding to all keys sharing a verifier procedure.

*15 December 2026.* The first registration of `urn:sparq:vcq:method:noir-query:v1` comprises the text of this date. Its definition of `S.Content` for the Merkle suites is the digest $v_k$ of Table 2. The content value of #mrk("MRK-35") that the text of 14 December gave as `S.Content` was provisional. Further changes that day were as follows.

- Under `ecdsa-rdfc-2019`, C5 reads each successive 16-byte half of $"SHA-256"(d)$ as an unsigned big-endian integer and places each integer in one word.
- Required at least one `cred:credentialSubject` on the credential root in C4, and added to A6 the premise on blank node labels.
- Registered K4 with `lms-poseidon2-merkle-2026` and #rref("CIRC-46"), with listed keys, hidden mode and freshness alone; holder binding under K4 awaits an amendment of #mreq("VCQ-CHK-3") (Issue 6).

*16 December 2026.* Moved the repository tests of Table 11, the implementation status of
Table 13 and the account of the code to #cite("ZKSPARQL-IMPL"), leaving short Tables 11 and
13 under their numbers. Table 2, Tables 9 and 10, the assumptions and Issue 6 cite the shared
premises of #msec("sec-premises") by identifier. The `ecdsa-rdfc-2019` row of Table 2 and
#rref("CIRC-43") cite #cite("FIPS186-5"), #msec("sec-profile-rdfc") and
#cite("XMLSCHEMA11-2") in place of restating them.

#set heading(numbering: none)

= References <sec-circ-refs>

== Normative references <sec-circ-refs-normative>

#references((
  ("BARRETENBERG", [Aztec Protocol. #link("https://github.com/AztecProtocol/aztec-packages/releases/tag/v5.0.0-nightly.20260324")[Barretenberg]. `aztec-packages` release `v5.0.0-nightly.20260324`, directory `barretenberg`.]),
  ("BLAKE3", [J. O'Connor, J.-P. Aumasson, S. Neves and Z. Wilcox-O'Hearn. #link("https://github.com/BLAKE3-team/BLAKE3-specs")[BLAKE3, one function, fast everywhere]. BLAKE3 specification, 2020.]),
  ("FIPS180-4", [National Institute of Standards and Technology. #link("https://doi.org/10.6028/NIST.FIPS.180-4")[Secure Hash Standard (SHS)]. FIPS 180-4, August 2015.]),
  ("FIPS186-5", [National Institute of Standards and Technology. #link("https://doi.org/10.6028/NIST.FIPS.186-5")[Digital Signature Standard (DSS)]. FIPS 186-5, February 2023. Curve P-256 in #link("https://doi.org/10.6028/NIST.SP.800-186")[Recommendations for Discrete Logarithm-Based Cryptography, Elliptic Curve Domain Parameters]. NIST SP 800-186, February 2023.]),
  ("NOIR", [Noir contributors. #link("https://github.com/noir-lang/noir/tree/v1.0.0-beta.21")[Noir compiler and ACIR]. Release `1.0.0-beta.21`.]),
  ("RDF-CANON", [World Wide Web Consortium. #link("https://www.w3.org/TR/2024/REC-rdf-canon-20240521/")[RDF Dataset Canonicalization]. W3C Recommendation, 21 May 2024. Algorithm RDFC-1.0.]),
  ("RDF12-CONCEPTS", [World Wide Web Consortium. #link("https://www.w3.org/TR/2026/CR-rdf12-concepts-20260407/")[RDF 1.2 Concepts and Abstract Data Model]. W3C Candidate Recommendation Snapshot, 7 April 2026.]),
  ("RFC2119", [S. Bradner. #link("https://www.rfc-editor.org/rfc/rfc2119")[Key words for use in RFCs to Indicate Requirement Levels]. IETF, BCP 14, RFC 2119, March 1997.]),
  ("RFC8174", [B. Leiba. #link("https://www.rfc-editor.org/rfc/rfc8174")[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words]. IETF, BCP 14, RFC 8174, May 2017.]),
  ("RFC8259", [T. Bray, editor. #link("https://www.rfc-editor.org/rfc/rfc8259")[The JavaScript Object Notation (JSON) Data Interchange Format]. IETF, STD 90, RFC 8259, December 2017.]),
  ("SEC1", [Standards for Efficient Cryptography Group. #link("https://www.secg.org/sec1-v2.pdf")[SEC 1, Elliptic Curve Cryptography]. Version 2.0, 21 May 2009.]),
  ("SPARQ-GENERATOR", [sparq project. #link("https://github.com/sparq-org/sparq")[Circuit generator for SPARQL query answers]. Directories `crates/sparq-zk-query`, `crates/sparq-zk-acir` and `zk/noir-query` at the commit named by `parameters.generator`.]),
  ("SPARQL12-QUERY", [World Wide Web Consortium. #link("https://www.w3.org/TR/2026/WD-sparql12-query-20261008/")[SPARQL 1.2 Query Language]. W3C Working Draft, 8 October 2026.]),
  ("VC-BITSTRING-STATUS-LIST", [World Wide Web Consortium. #link("https://www.w3.org/TR/2025/REC-vc-bitstring-status-list-20250515/")[Bitstring Status List v1.0]. W3C Recommendation, 15 May 2025.]),
  ("VC-DATA-INTEGRITY", [World Wide Web Consortium. #link("https://www.w3.org/TR/2025/REC-vc-data-integrity-20250515/")[Verifiable Credential Data Integrity 1.0]. W3C Recommendation, 15 May 2025.]),
  ("VC-DI-ECDSA", [World Wide Web Consortium. #link("https://www.w3.org/TR/2025/REC-vc-di-ecdsa-20250515/")[Data Integrity ECDSA Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.]),
  ("XMLSCHEMA11-2", [World Wide Web Consortium. #link("https://www.w3.org/TR/2012/REC-xmlschema11-2-20120405/")[W3C XML Schema Definition Language (XSD) 1.1 Part 2: Datatypes]. W3C Recommendation, 5 April 2012.]),
  ("ZK-MERKLE-CRYPTOSUITE", [sparq project. #link("../zk-merkle-cryptosuite/")[Merkle-Root Cryptosuites for RDF Verifiable Credentials]. Unofficial Proposal Draft, 14 December 2026, revision of 15 December 2026, which adds MRK-59 to MRK-61.]),
  ("ZKSPARQL-ANSWERS", [sparq project. #link("../zksparql-answers/")[SPARQL Query Answers over Verifiable Credentials]. Unofficial Proposal Draft, 14 December 2026.]),
))

== Informative references <sec-circ-refs-informative>

This section is non-normative.

#references((
  ("KZG", [A. Kate, G. M. Zaverucha and I. Goldberg. #link("https://doi.org/10.1007/978-3-642-17373-8_11")[Constant-Size Commitments to Polynomials and Their Applications]. ASIACRYPT 2010, LNCS 6477, Springer, 2010.]),
  ("SHOR", [P. W. Shor. #link("https://doi.org/10.1137/S0097539795293172")[Polynomial-Time Algorithms for Prime Factorization and Discrete Logarithms on a Quantum Computer]. SIAM Journal on Computing 26(5), 1997.]),
  ("VC-DI-BBS", [World Wide Web Consortium. #link("https://www.w3.org/TR/2026/CRD-vc-di-bbs-20260910/")[Data Integrity BBS Cryptosuites v1.0]. W3C Candidate Recommendation Draft, 10 September 2026.]),
  ("VC-DI-EDDSA", [World Wide Web Consortium. #link("https://www.w3.org/TR/2025/REC-vc-di-eddsa-20250515/")[Data Integrity EdDSA Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.]),
  ("VC-JOSE-COSE", [World Wide Web Consortium. #link("https://www.w3.org/TR/2026/REC-vc-jose-cose-20261013/")[Securing Verifiable Credentials using JOSE and COSE]. W3C Recommendation, 13 October 2026.]),
  ("ZKSPARQL-IMPL", [sparq project. #link("../zksparql-implementation-report/")[Implementation Report for SPARQL Query Answers over Verifiable Credentials]. Non-normative report, 16 December 2026.]),
  ("ZKSPARQL-LEAN", [sparq project. #link("https://github.com/sparq-org/sparq/tree/93c687c67dbbc9d5c9f6a64a86f6c8fbba986375/formal/zk-sparql-lean")[Lean 4 model of the SPARQL operator checks]. `formal/zk-sparql-lean`, commit `93c687c67dbbc9d5c9f6a64a86f6c8fbba986375`, 13 December 2026.]),
))
