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

#spec-head()

#intro-section("abstract", "Abstract")[
  This specification defines the proof method `urn:sparq:vcq:method:noir-query:v1` for the
  query answers of #cite("ZKSPARQL-ANSWERS"). A method proof is a zero-knowledge proof that
  the result in an answer presentation is the exact answer of a SELECT or ASK query over
  credentials that the prover knows, and that the request's credential checks hold for
  them. Under a trust-list reference or listed keys the proof also shows that each
  credential's issuer key is in the authorization set of the request. Under open issuers
  the presentation names the issuer keys and the verifier decides on
  them afterwards. In hidden signature mode the presentation carries the result, a salted
  commitment to the credentials and the proof. In revealed signature mode it also carries
  each credential's signed message and issuer signature, which the verifier service checks.
  The method is parameterised by a configuration, which names the cryptosuite of the input
  credentials, the hash used inside the proof for terms and trees, the in-proof hash of the
  dataset commitment and the result digest, and the proving backend. Four configurations
  are registered: three over `schnorr-poseidon2-merkle-2026` #cite("ZK-MERKLE-CRYPTOSUITE"),
  one of them with the Poseidon2 in-proof hash, and one over `ecdsa-rdfc-2019` with P-256
  keys #cite("VC-DI-ECDSA").
]

#sotd()

This document describes a research prototype. It has had no external security audit, and it
carries eight open issues, each marked in the text.

The text was written against the sparq repository at commit
`93c687c67dbbc9d5c9f6a64a86f6c8fbba986375`, the Noir compiler `nargo 1.0.0-beta.21` and the
Barretenberg prover `bb 5.0.0-nightly.20260324`. @sec-circ-status lists where that code
differs from this document. The code exchanges a request and a presentation format of its
own in place of the documents of #cite("ZKSPARQL-ANSWERS").

= Introduction <sec-circ-intro>

== Overview <sec-circ-overview>

This section is non-normative.

The method rests on a proof system for claims of the form "I know private values that,
together with these public values, satisfy these equations". The equations are a
#emph[circuit] over #emph[field elements], the integers from 0 up to a fixed prime with
arithmetic modulo that prime. The public values are the #emph[public inputs]. They encode
the statement of #cite("ZKSPARQL-ANSWERS"): the request digest, the dataset commitment, the
result, the issuer policy and the requested checks. The private values are built from the
holder's credentials. The prover computes a proof from both, and the verifier checks it
against the public inputs and a #emph[verification key], a byte string that a
deterministic setup derives from the circuit and from a #emph[reference string], whose
honest generation is an assumption (@sec-circ-trust). The key identifies the circuit, so
each party establishes it before relying on it (@sec-circ-key).

Take one credential in hidden mode. The prover supplies its quads, tree salt, signature
and issuer key as private values, and the circuit recomputes the leaves, the Merkle root
and the signed message of the cryptosuite and verifies the signature. The request fixes an
#emph[issuer root], the root of a hash tree with one leaf per authorized triple of issuer,
verification method and key, and the circuit shows that the credential's triple is a leaf
of it while the key stays private. For a credential with an `ecdsa-rdfc-2019` proof the
circuit instead holds the issuer's canonical N-Quads of the credential and of its proof
configuration, parses the first into quads, and verifies the P-256 signature over the
SHA-256 hashes of the two. In revealed mode the presentation carries the signed message
and the signature, the verifier service verifies the signature itself
(#msec("sec-alg-records")), and the public inputs hold one word for the signed message and
one for the key. Under open issuers the issuer root is computed from the
presentation's records, and trust in each issuer is the verifier's issuer decision, taken
after the proof has verified.

The quads also fill the tables that the query is evaluated over. A term is represented by
a #emph[cell] of eight field elements: a hash of the term, its kind and, for a literal, a
key that orders its value. A table has a fixed number of rows, of which a count says how
many are live. One group of equations per SPARQL operator, an #emph[operator gadget],
relates the tables that go into the operator to the table that comes out. The result is
public in a reduced form. For each solution the verifier forms cells from the presented
terms, a literal without its ordering key and a blank node under its public label. It
sorts the rows, fills the unused rows with zeros and adds the count, and the circuit shows
that these rows are those of its last table. The verifier component recomputes the columns
that the query computes from other columns, and the verifier service tests the order of
the solutions (#msec("sec-alg-result")).

A compiler turns the query of a request into a #emph[plan], a tree of operators with a
capacity for every table, and assembles the circuit from the gadget library. The compiler
and the library at one source revision are a #emph[generator release]. The primitives are
named by a #emph[configuration] of four components: the #emph[input suite], which is the
cryptosuite of the credentials, the #emph[hash] that the circuit uses for cells and trees,
the #emph[in-proof hash] of the dataset commitment and of the result digest, and the
#emph[backend], which compiles the circuit and runs setup, prover and verifier
(@sec-circ-config).

== Terminology <sec-circ-terms>

Terms of #cite("ZKSPARQL-ANSWERS") keep their meaning: those of #msec("sec-terminology"),
proof method entry, verification key and request limits (#msec("sec-entries")), trust
requirement (#msec("sec-trust")), issuance link (#msec("sec-issuance-link")), and canonical
result, canonical term order and canonical row order (#msec("sec-canonical-result")). The
terms term hash, term identity, datatype identifier, language identifier, kind, key class,
comparison key, quad hash, content value, leaf, tree salt, leaf salt, Merkle root, signed
message, key validity rule, Multikey encoding and issuer-attested configuration are those
of #cite("ZK-MERKLE-CRYPTOSUITE").

/ #dfn[field element]: An integer from 0 to $r - 1$, where the prime $r$ is the order of
  the configuration's field. Sums and products are taken modulo $r$.
/ #dfn[word]: The 32 bytes that write a field element, most significant byte first. A
  sequence of words is written as the concatenation of their bytes.
/ #dfn[message word]: The word that the input suite derives from the signed message of a
  credential, `S.Message` of @sec-circ-config.
/ #dfn[circuit]: A fixed set of equations over field elements, the #dfn[constraints]. Some
  of its variables are the #dfn[public inputs], a sequence of words that prover and
  verifier both hold. The others are the #dfn[private inputs].
/ #dfn[proof system]: A setup, a prover procedure and a verifier procedure for the claim
  that the prover knows private inputs which, with given public inputs, satisfy a circuit.
/ #dfn[reference string]: Public parameters of a proof system, generated once for all
  circuits up to a size, which the setup reads.
/ #dfn[knowledge soundness]: The property that an efficient procedure, the extractor,
  obtains private inputs that satisfy the circuit from every efficient prover that makes
  the verifier procedure accept with more than a small probability, the soundness error.
  The extractor exists in the security argument alone.
/ #dfn[zero knowledge]: The property that an efficient procedure, the simulator, produces
  proofs for satisfiable public inputs without the private inputs, and that its proofs
  have the distribution of the prover's (#emph[perfect]), are statistically close to it
  (#emph[statistical]) or are told apart from it by no efficient observer
  (#emph[computational]). A proof then tells such an observer nothing about the private
  inputs beyond what the public inputs imply. This definition and the one before it are
  informal (Issue 1).
/ #dfn[input binding]: The property that, for one verification key, a proof which the
  verifier procedure accepts with one sequence of public inputs is accepted with another
  sequence only with negligible probability.
/ #dfn[cross-key binding]: The property that a proof which the verifier procedure accepts
  for one verification key and one sequence of public inputs is accepted for another key
  only with negligible probability, across all keys that a verifier component admits for
  that verifier procedure: derived or from a catalogue, and under every registered backend
  that shares it.
/ #dfn[configuration]: A quadruple of an #dfn[input suite] $S$, a #dfn[hash component] $H$,
  an in-proof hash $D$ and a #dfn[backend] $B$, each named by an identifier and defined in
  @sec-circ-config. $H$ also denotes the hash function of the hash component. $D$ is the
  in-proof hash (#msec("sec-terminology")) that computes the dataset commitment and the
  result digest.
/ #dfn[fold]: The fold of a sequence $a_1, ..., a_k$ from a start value $s$ is the value
  $s_k$, where $s_0 = s$ and $s_j = H(s_(j-1), a_j)$.
/ #dfn[query template]: A query in which every constant term of a pattern, of a `VALUES`
  block or of an expression, and every integer of `LIMIT` and `OFFSET`, is a position to be
  filled.
/ #dfn[parameter]: The value that fills one position of a query template. A term parameter
  is an RDF term, an index parameter is an integer.
/ #dfn[capacity]: The fixed number of positions that a circuit provides for one kind of
  value: credentials, quads of a credential, rows of a table, bytes of a lexical form.
/ #dfn[slot]: One of the credential positions of a circuit, counted from 0. For a sequence
  of $n$ credentials the slots 0 to $n - 1$ are #dfn[occupied], and credential $c_i$ is in
  slot $i$.
/ #dfn[cell]: The eight words that represent one RDF term or one unbound position
  (@sec-circ-cells).
/ #dfn[cell order]: The order of two rows of cells that compares them column by column,
  in the order of the columns of their table. An unbound cell precedes a bound one, and two
  bound cells compare by the words `enc` as integers, then by `kind`, then by `scope`
  (#rref("CIRC-30")).
/ #dfn[table]: A sequence of rows of cells with one column per variable, of which a leading
  part is live and the rest holds zeros.
/ #dfn[plan]: The compiled form of a query template: a tree of #dfn[operator nodes], one
  per operator of the compiled query, each with its variables and the row capacity of its
  output table, together with the capacities and the checks of the entry.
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
  #rref("CIRC-38"), and for `ecdsa-rdfc-2019` #rref("CIRC-42"). The verifier service that
  lists it is responsible for it.
/ #dfn[registered configuration]: A row of Table 3. This document and its revisions are
  responsible for #rref("CIRC-29"), #rref("CIRC-35") and #rref("CIRC-36").
/ #dfn[conforming generator release]: A generator release that meets #rref("CIRC-11"),
  #rref("CIRC-20"), #rref("CIRC-26") and #rref("CIRC-37"), where it opens scans
  #rref("CIRC-38") to #rref("CIRC-41"), and for `ecdsa-rdfc-2019` #rref("CIRC-43").
/ #dfn[conforming method proof]: For a request, a conforming entry and a statement $x$, a
  byte string for which the steps of `Verify` (@sec-circ-verify) end in ok when `B.Verify`
  runs.
/ #dfn[conforming prover]: A component of a holder service that implements `Supports`,
  `EstablishKey`, `ResultKind`, `DecodeTrustList`, `Order`, `GraphName`, `Commit`,
  `EncodeResult` and `Prove`, and that meets #rref("CIRC-1"), #rref("CIRC-3"),
  #rref("CIRC-21"), #rref("CIRC-24"), #rref("CIRC-31") and #rref("CIRC-45"), where it opens scans
  #rref("CIRC-39") to #rref("CIRC-41"), and for `ecdsa-rdfc-2019` #rref("CIRC-44").
/ #dfn[conforming verifier component]: A component of a verifier service that implements
  `Supports`, `EstablishKey`, `ResultKind`, `DecodeTrustList`, `EncodeResult` and `Verify`,
  and that meets #rref("CIRC-2"), #rref("CIRC-3"), #rref("CIRC-31") and #rref("CIRC-45").

#rid("CIRC-1")
For a request and an entry for which its `Supports` and its `EstablishKey` return ok, the
`Prove` of a conforming prover #strong[MUST] return the outcome of the steps of
@sec-circ-prove: a conforming method proof, a refusal or _unavailable_.

#rid("CIRC-2")
For the same requests and entries, the `Verify` of a conforming verifier component
#strong[MUST] return the outcome of the steps of @sec-circ-verify.

An implementation declares which of these features it has: each of the four credential
checks; the trust-list-reference form and the open-issuers form of the issuer
policy; the opening profiles `long-objects` and `extended` (Table 7); opened scans
(@sec-circ-opened); each registered
configuration, of which it implements one or more; the generator releases that it holds.
#rid("CIRC-3")
The `Supports` of an implementation #strong[MUST] return the outcome of the steps of
@sec-circ-supports for its declared features.

A publisher of a catalogue of keys is responsible for #rref("CIRC-28") and #rref("CIRC-45").

= Data Model <sec-circ-data>

== Declaration <sec-circ-declaration>

#table(
  columns: (0.4fr, 1.5fr, 3fr, 0.9fr),
  table.header[\#][Item][Value][Section],
  [#decl("1")], [IRI], [`urn:sparq:vcq:method:noir-query:v1`], [this row],
  [#decl("2")], [Kind of proof], [Zero-knowledge proof of the backend's proof system, one
    circuit per plan. In the registered configurations: UltraHonk, a proof system with KZG
    polynomial commitments over the pairing curve BN254 and a universal reference
    string.], [@sec-circ-config],
  [#decl("3")], [Who can verify], [Anyone who has the stored request, the
    presentation and the entry's key can run `Verify`. Acceptance by a verifier service
    also rests on its trust decisions, clock and challenge store.], [@sec-circ-verify],
  [#decl("4")], [Supported queries], [SELECT and ASK queries of SPARQL 1.2 in the fragment
    of Table 4, under simple entailment. Refused cases: the closed list of
    #rref("CIRC-6").], [@sec-circ-queries],
  [#decl("5")], [Result kind], [Exact answer, in hidden and in revealed mode, for every
    entry. One dataset commitment serves both modes.], [@sec-circ-resultkind],
  [#decl("6")], [What the verifier trusts], [The assumptions A1 to A7.], [@sec-circ-trust],
  [#decl("7")], [What the verifier learns beyond the statement], [That the credentials and
    every table fit the limits; the length of the proof; the holder's choices among
    permitted results.], [@sec-circ-learns],
  [#decl("8a")], [Compatibility table], [Table 5. The circuit reads the quads that the
    input suite signs, and the context copies belong to the suite's verification by the
    holder service.], [@sec-circ-suites],
  [#decl("8b")], [Input dataset], [Whole credentials in the holder's order; graph names
    from the request digest and the index; #mreq("VCQ-DAT-5") by condition C5.],
    [@sec-circ-dataset],
  [#decl("8c")], [Issuer-policy forms and signature modes], [Trust-list reference and listed
    keys in hidden and revealed mode; open issuers in revealed mode.], [@sec-circ-suites],
  [#decl("8d")], [Credential checks], [Holder binding, status, validity, freshness. Trust
    list and snapshot digest: #rref("CIRC-16"), #rref("CIRC-19").], [@sec-circ-checks],
  [#decl("8e")], [Request limits and capacities], [The request limits `bounds`,
    `credentialQuadBounds` and `tableRowBounds` are open in this version; the capacities are
    those of #rref("CIRC-10").], [@sec-circ-entry],
  [#decl("9")], [`verificationKey` and `parameters`], [The backend's verification key
    bytes; a JSON object with the members of Table 6; the key is established by derivation
    or from a catalogue.], [@sec-circ-entry, @sec-circ-key],
  [#decl("10")], [Fixed choices among permitted results], [The solutions that a slice
    keeps and the value of `SAMPLE`.], [@sec-circ-queries],
  [#decl("11")], [Public inputs and binding], [The words of #rref("CIRC-25") in order, each
    a field element in 32 bytes, most significant byte first. Binding argument: Table 8.],
    [@sec-circ-statement, @sec-circ-binding],
  [#decl("12")], [Dataset commitment], [`D.Commit` of the in-proof hash over a salt of 32
    bytes and the message words in order: under SHA-256 with a domain string, under
    Poseidon2-BN254 (K2P) with a domain and the salt reduced modulo $r$; the same in both
    modes; covers whole credentials.],
    [@sec-circ-commit],
  [#decl("13")], [`proofValue`], [The backend's proof bytes, at most 65536 bytes.],
    [@sec-circ-proof],
  [#decl("14")], [Issuance link], [The circuit recomputes each signed message from all
    quads of the credential: under the Merkle suites with an issuer-attested configuration
    (#mrk("MRK-52")), under `ecdsa-rdfc-2019` with a configuration that it checks
    (#rref("CIRC-43")).], [@sec-circ-dataset, @sec-circ-rdfc],
  [#decl("15")], [Possession after the request], [Under holder binding, each holder key of a
    credential in scope signed after the request was created. Otherwise a proof shows that
    private inputs for the statement can be extracted from its prover.], [@sec-circ-binding],
  [#decl("16")], [Capabilities per entry point], [Table 13.], [@sec-circ-status],
  [#decl("17")], [Soundness and completeness], [Argument from service acceptance, each
    step with its assurance.], [@sec-circ-soundness],
  [#decl("18")], [Limits before expensive work], [#rref("CIRC-31").], [@sec-circ-limits],
)

Table 1: the declaration (#mreq("VCQ-MTH-5")).

== Configurations <sec-circ-config>

#rid("CIRC-34")
An entry #strong[MUST] name one input suite, one hash component, one in-proof hash and
one backend by their identifiers (@sec-circ-entry), and the four #strong[MUST] form a row
of Table 3. `Supports` #strong[MUST] refuse every other entry, among them every entry that
names an in-proof hash without a row in Table 2 (#mreq("VCQ-HASH-3")).

The components have these interfaces.

/ Input suite $S$: `S.profile` and `S.identifier`, an issuance profile and an identifier of
  #msec("sec-profile-registry"). `S.Open`, constraints that hold exactly when a word $m$ is
  the message word of the signed message that the suite defines for given quads, private
  proof values and key,
  with the cells of the quads computed by $H$. They expose the verification method and the
  creation time that $m$ covers. `S.SigVerify`, the suite's signature verification as
  constraints. `S.KeyValid`, its key validity rule. `S.KeyBytes`, `S.KeyLeaf` and
  `S.KeyWord`, which map a key to the bytes of a trust-list entry, to the field element of a
  trust leaf and to a public word. `S.Signed`, the #emph[signed message] of a credential:
  the bytes that the suite's signature covers. `S.Message`, the message word of the
  credential. Under the Merkle suites the signed message is the 32 bytes of one word below
  $r$ and the message word is that word. `S.Content`, a value that identifies the content
  of a credential and that no salt enters: under the Merkle suites the content value of
  #mrk("MRK-35"), under `ecdsa-rdfc-2019` the value of Table 2. `S.Holder`, a signature scheme with its key encoding and its
  verification as constraints, for holder binding.
/ Hash component $H$: the prime $r$, above $2^128$ so that a half of a digest and every
  domain value of this document is a field element; a function $H$ from two to
  six field elements to one; and the #dfn[cell functions] that give the term identity, term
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
  digests and the binding word with $H$; the plan hash with the generator release
  (#rref("CIRC-11")); the digest of a catalogued key with `EstablishKey`, which fixes
  SHA-256; and the transcript of the proof system with $B$.
/ Backend $B$: the route from the output of a generator release to a circuit over the
  field of order $r$. `B.DeriveKey`, from a circuit to the verification key bytes.
  `B.Prove`, from a circuit and values for all its variables to proof bytes. `B.Verify`,
  from a key, a sequence of words and proof bytes to accept or reject. A run of `B.Prove`
  or `B.Verify` that ends without its output has #dfn[failed to run].

#rid("CIRC-35")
A component #strong[MUST] have the following properties, and its row in Table 2
#strong[MUST] state for each property the assurance (#mreq("VCQ-MTH-6")) and its source.

- Input suite: its signature scheme is unforgeable under chosen-message attack, and so is
  `S.Holder` where the suite has one. The signed message fixes the quads, the
  verification method and the creation time, and the key where the suite's message
  covers it, short of a collision of the suite's hash; where it does not, the trust leaf
  of C7 binds the key to the verification method. For a suite with a tree salt that is
  secret and uniformly random, the signed message hides the quads in the model that the
  suite's specification states.
- Hash component: $H$ is collision resistant, and each cell function is the one from
  which the input suite derives the cells of its quads.
- In-proof hash: `D.Digest` is collision resistant, finding a commitment collision of
  `D.Commit` is infeasible, and `D.Commit` hides
  the message words for a salt that is secret, uniformly random and used once.
- Backend: its proof system is complete, knowledge sound, zero knowledge, input binding and
  cross-key binding. `B.Verify` takes the public inputs as the given sequence of words, so
  that different sequences are different public inputs, and rejects a byte string that is
  anything other than one whole proof. `B.DeriveKey` is deterministic for one reference
  string and gives different circuits different keys, and configurations with different
  in-proof hashes disjoint sets of keys, on both routes of `EstablishKey`. Where registered
  backends share `B.Verify`, cross-key binding and disjoint keys hold across the keys of all
  of them\; a backend with a `B.Verify` of its own has proof encodings that the `B.Verify`
  of no other registered backend accepts.

#table(
  columns: (0.8fr, 2fr, 2.6fr, 2fr),
  table.header[Kind][Identifier][Definition][Properties and their assurance],
  [Input suite _Schnorr-Merkle_], [`schnorr-poseidon2-merkle-2026`, profile
    `vcq:MerkleRoot`],
    [#cite("ZK-MERKLE-CRYPTOSUITE"): Schnorr signatures over the curve Baby Jubjub; leaves
    and signed message under Poseidon2. `S.KeyBytes` is the 32 bytes in which the suite
    writes a curve point inside a signature. `S.KeyLeaf` is $H(s, x, y)$ for the suite
    value $s$ of the signed message and the coordinates of the key. `S.KeyWord` is the term
    hash of the `xsd:string` literal whose lexical form is the Multikey encoding.
    `S.Holder` is the same Schnorr scheme, with a key in that encoding.],
    [_Assumed_ (Issue 6), on the hardness of discrete logarithms in Baby Jubjub and on
    Poseidon2 #cite("POSEIDON2"), with the arguments of the cryptosuite. This Schnorr
    variant and the hiding of its signed message have no published proof.],
  [Input suite _ECDSA-RDFC_], [`ecdsa-rdfc-2019` with P-256 keys, profile
    `vcq:DataIntegrityRdfc`],
    [#cite("VC-DI-ECDSA") with RDFC-1.0 #cite("RDF-CANON") and ECDSA over P-256 with
    SHA-256 #cite("FIPS186-5"), for the canonical configuration $c$ and the canonical
    document $d$ of @sec-circ-rdfc, which gives `S.Open`. `S.Signed` is the 64 bytes
    $"SHA-256"(c) || "SHA-256"(d)$. `S.Message` is $P(mono("RDFCMSG1"), 64, a_1, a_2, a_3)$,
    the value of the byte hash of #mrk("MRK-19") on `S.Signed`, where $a_1$ and $a_2$ are
    its first two groups of 31 bytes and $a_3$ its last 2 bytes, each read as an unsigned
    big-endian integer. `S.SigVerify` is ECDSA verification with SHA-256 of a signature
    $(rho, sigma)$ over `S.Signed`; it accepts $(rho, sigma)$ exactly when it accepts
    $(rho, N - sigma)$ for the order $N$ of P-256. `S.KeyValid` accepts a point of
    P-256 other than the point at infinity. `S.KeyBytes` is the 33-byte compressed point of
    #cite("SEC1"). `S.KeyLeaf` and `S.KeyWord` are both the byte hash of #mrk("MRK-19")
    with the domain `RDFCP256` on $x || y$, for the coordinates $x$ and $y$ of the key, 32
    bytes each, most significant byte first. `S.Content` is the last 32 bytes of
    `S.Signed`, $"SHA-256"(d)$. The suite has no `S.Holder`. The cells of its terms, of
    the parameters and of computed terms take their comparison keys under the extended key
    profile of #cite("ZK-MERKLE-CRYPTOSUITE") (#mrk("MRK-9"), #mrk("MRK-10")).],
    [Unforgeability: _assumed_ (A2, Issue 6), on the security of ECDSA over P-256. Binding,
    _assumed_ (A2, Issue 6): the signed message fixes the quads, the verification method
    and the creation time under the collision resistance of SHA-256, and the message word
    fixes the signed message under the collision resistance of $P$, because the three
    groups of a 64-byte string are below $r$ and determine it; the same packing applies to
    $x || y$. For one resolved policy, the trust leaf of #rref("CIRC-15") and C7 binds the
    key to the verification method (#mreq("VCQ-AUT-6")). Hiding: none. The suite has no salt, so a party that holds `S.Signed` tests
    guesses of $c$ and $d$.],
  [Hash _Poseidon2 cells_], [#iri("urn:sparq:vcq:noir-query:poseidon2-cells:v1")], [$r$ is the order of the group
    of BN254. $H$ and the cell functions are the function $P$ and the term functions of the
    Poseidon2 profile of #cite("ZK-MERKLE-CRYPTOSUITE").], [Collision resistance:
    _assumed_ #cite("POSEIDON2"). Same cell functions as the suite: by definition.],
  [In-proof hash _SHA-256_], [#iri("urn:sparq:vcq:hash:sha-256")], [SHA-256 #cite("FIPS180-4"). `D.Digest`
    of $x$ is the SHA-256 digest of $x$. `D.Commit` of a salt $s$ and message words $m_0$ to
    $m_(n-1)$ is the SHA-256 digest of the concatenation of $t$, $s$ and $m_0$ to
    $m_(n-1)$, where $t$ is the 11 bytes of the ASCII string `NQ/SUITE/V1` followed by 5
    zero bytes.], [Collision resistance of `D.Digest`, and infeasibility of a commitment
    collision of `D.Commit`: _assumed_ #cite("FIPS180-4"). Hiding of
    `D.Commit`: _assumed_, with SHA-256 modelled as a random function.],
  [In-proof hash _Poseidon2-BN254_], [#iri("urn:sparq:vcq:hash:poseidon2-bn254")],
    [`D.Digest` of $x$ is the byte hash of #mrk("MRK-19") with the domain `VCQDIGST` on $x$,
    written as a word. `D.Commit` of a salt $s$ and message words $m_0$ to $m_(n-1)$ is the
    field construction (#mreq("VCQ-HASH-1")) $P(d, s', m_0, ..., m_(n-1))$, where $P$ is the
    hash of #mrk("MRK-19"), whose initial state carries the number of inputs, $d$ is the
    domain of the 8-byte label `NQP2DSET`, $s'$ is $s$ read as an unsigned big-endian integer and
    reduced modulo $r$, and $m_i$ is the message word of slot $i$, in slot order. Its output
    is the 32-byte canonical big-endian encoding of the field element, written as the 32
    commitment words of #rref("CIRC-25"). The packing of the message words is injective,
    because each is a field element and $P$ separates numbers of inputs. The effective salt
    is $s'$. For a uniformly random 32-byte salt, the reduced salt has more than 253 bits of
    min-entropy, because each residue below $r$ has at most six preimages among the $2^256$
    salts.], [Infeasibility of a commitment collision of `D.Commit`, over $s'$ and the message words:
    _assumed_ #cite("POSEIDON2"), as collision resistance of $P$ for an output of one field
    element. Hiding of `D.Commit`:
    _assumed_, with $P$ modelled as a random function. `D.Commit` and `D.Digest` have no
    vector (Issue 8).],
  [Backend _Noir_], [#iri("urn:sparq:noir:beta.21:bb:5.0.0-nightly.20260324")], [The release writes Noir
    source #cite("NOIR"), which `nargo 1.0.0-beta.21` compiles to the circuit format ACIR.
    `bb 5.0.0-nightly.20260324` #cite("BARRETENBERG") runs UltraHonk in its zero-knowledge
    variant over BN254, with KZG polynomial commitments #cite("KZG") and the verifier
    target `noir-recursive`. `B.DeriveKey` is the file `vk` of `bb write_vk`, `B.Prove` the
    file `proof` of `bb prove`, and `B.Verify` is `bb verify` with the public inputs as
    concatenated words. The reference string is the one for BN254 that this `bb` retrieves
    (Issue 5).],
    [All _assumed_ (Issue 1).],
  [Backend _ACIR_], [#iri("urn:sparq:acir:bb:5.0.0-nightly.20260324")], [The release writes ACIR
    directly. Proof system and programs as the row above.], [All _assumed_ (Issue 1).],
)

Table 2: the registered components, each with its kind and its short name in the first
column.

#issue(1)[
  No published analysis covers the UltraHonk variant that the pinned `bb` implements. For
  both backend rows every property of #rref("CIRC-35") is assumed, with the kind of the
  zero knowledge, cross-key binding across the keys of both rows, which share `bb verify`,
  and the property that different circuits have different keys and different in-proof
  hashes disjoint keys, on both routes. A published proof or an audit of the pinned variant
  closes this issue for these rows.
]

#table(
  columns: (0.6fr, 1.6fr, 1.5fr, 1.6fr, 1fr),
  table.header[Row][Input suite][Hash][In-proof hash][Backend],
  [K1], [Schnorr-Merkle], [Poseidon2 cells], [SHA-256], [Noir],
  [K2], [Schnorr-Merkle], [Poseidon2 cells], [SHA-256], [ACIR],
  [K3], [ECDSA-RDFC], [Poseidon2 cells], [SHA-256], [Noir],
  [K2P], [Schnorr-Merkle], [Poseidon2 cells], [Poseidon2-BN254], [ACIR],
)

Table 3: the registered configurations, each component by its short name in Table 2. K2P
is K2 with the in-proof hash Poseidon2-BN254, which is registered with the ACIR backend
alone.

#issue(8)[
  The construction of `D.Commit` of `urn:sparq:vcq:hash:poseidon2-bn254` in Table 2 is
  fixed, and a different construction takes a new method IRI (#rref("CIRC-29")). A change
  that follows the commit of @sec-circ-status implements it for the ACIR backend as K2P's
  dataset commitment alone. Under either in-proof hash the public inputs of the code carry
  no result digest: the policy words follow the row words of `EncodeResult` directly. So no
  entry point implements `D.Digest` of Poseidon2-BN254 and none runs K2P whole. No vector
  covers either function, so C8 and the result digest under K2P are _assumed_. The 32 words
  of `D.Digest` of the selected in-proof hash in the public inputs of the host and the
  circuit, and the vectors R3 and R5 under K2P, among them salts whose integer value is at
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
conditions of the relation is no such change when the algorithms, the interfaces and the
conditions stay the same for every configuration registered before it. A member added to
an interface is no such change either when, for every configuration registered before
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
    `GRAPH` with an IRI or a variable; `VALUES` with at most as many rows as the row limit;
    subqueries; `BIND` of a variable, of a constant term or of a boolean expression to a
    variable that is new in its group. A subquery, an `OPTIONAL` or an `EXISTS` that reads a
    variable bound outside it is supported in the forms that the entry's generator release
    compiles, which `Supports` finds by Compile Plan (Issue 3). A correlated aggregate is
    refused.],
  [Property paths], [Inverse, sequence, alternative, `+`, `*`, `?` and negated property
    sets with one or more members. Refused: a sequence in which a step can match the empty
    path, a `+`, `*` or `?` over a path that can match the empty path, and a path inside
    `EXISTS` that the compiler cannot reduce to triple patterns.],
  [Aggregation], [`GROUP BY` over variables; `HAVING` with a comparison of an aggregate
    with a numeric constant; `COUNT(*)`, and `COUNT`, `SUM`, `AVG`, `MIN`, `MAX` and
    `SAMPLE` of a variable, each also with `DISTINCT`.],
  [Solution modifiers], [Projection; `DISTINCT`; `REDUCED`, evaluated as `DISTINCT`;
    `LIMIT` and `OFFSET` below $2^32$; `ORDER BY` on the outermost SELECT, with keys `?v`, `ASC(?v)` or
    `DESC(?v)` over projected variables. Refused: `ORDER BY` in a subquery, and `ORDER BY`
    together with `LIMIT` or `OFFSET` on the outermost SELECT.],
  [Expressions], [`=`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`, `!`; `IN` and `NOT IN` with
    at most 16 constants; `EXISTS` and `NOT EXISTS` as a filter; `+`, `-` and `*` on
    `xsd:integer` and `xsd:decimal` values. A call of any other function or cast, by name
    or by IRI, is refused, for example `BOUND`, `IF`, `COALESCE` and `sameTerm`.],
  [Datatypes with value comparison], [`xsd:integer` and its built-in derived types,
    `xsd:decimal`, `xsd:boolean`, `xsd:string`, `xsd:date` and `xsd:dateTime`.],
)

Table 4: the supported fragment.

Joins, `DISTINCT`, grouping, `MINUS` and `VALUES` compare terms by RDF term equality, for
which the circuit uses `enc`, `kind` and `scope` of a cell (@sec-circ-cells). The ordering
operators use the named ordering of #cite("SPARQL12-QUERY"), including its errors. An
expression is evaluated in full for every solution to which the algebra of
#cite("SPARQL12-QUERY") applies it: both operands of `&&` and of `||`, and every member of
an `IN` list.

The operators `=`, `!=`, `IN` and `NOT IN` follow the operator mapping and `sameValue` of
#cite("SPARQL12-QUERY"), section 17.4.2.2, with the datatypes of Table 4 and
`rdf:langString` as the #dfn[supported datatypes]. A term is equal to itself, and an IRI
or a blank node is unequal to every other term. Outside the cases of #rref("CIRC-6"), two
literals that are different RDF terms compare as follows.

- Both are well-typed in supported datatypes: they are equal exactly when their values
  are equal. A value of `xsd:string`, of `xsd:boolean`, of a numeric datatype, of one
  temporal datatype or of `rdf:langString` differs from every value of another of these,
  so a string is unequal to a number.
- Otherwise one is ill-typed or has another datatype: the comparison is an error, as
  #cite("SPARQL12-QUERY") defines, and the method evaluates it as one.

#rid("CIRC-6")
The following cases, together with those of #rref("CIRC-23"), #rref("CIRC-32"),
#rref("CIRC-39"), #rref("CIRC-40"), #rref("CIRC-41") and #rref("CIRC-44"), are the closed
list of
#mreq("VCQ-ANS-6"). `Prove` #strong[MUST] refuse when the evaluation of the
query over the input dataset, with every expression evaluated in full, meets one of them,
and #strong[MUST NOT] put a truth value or an error in its place.

- An operand of a comparison or of arithmetic is an `xsd:double` or `xsd:float` literal.
- A numeric operand, the result of arithmetic or of an aggregate, or a running total of
  `SUM` or `AVG` over the rows of a group in cell order, has a value $v$ with
  $|v| dot 10^18 >= 2^112$ or with more than 18 fraction digits.
- An operand of a comparison is a well-typed literal of a datatype of Table 4 whose
  comparison key has the class `0x7F` #cite("ZK-MERKLE-CRYPTOSUITE"), a value that a key
  cannot represent.
- The operands are an `xsd:date` and an `xsd:dateTime` literal, or two temporal literals of
  which one has a timezone and the other has none.
- The operator is an ordering, and an operand is a language-tagged string or an
  `xsd:string` literal whose key has the class `0x07`, a string above 30 bytes of UTF-8 or
  with U+0000.
- The table of an operator node would hold more rows than its request limit.

#rid("CIRC-5")
Where SPARQL permits several results, the result #strong[MUST] meet the following choices
(#mreq("VCQ-ANS-4")).

- `LIMIT` and `OFFSET` select from the solutions of their query or subquery in cell order,
  with the columns in the order of its projected variables. In this order a blank node has
  its term identity and the scope of its credential.
- `SAMPLE` returns, of the values that its variable takes in the group without an error,
  the one whose cell is first in cell order, and is unbound when there is none.

== Issuance profiles, issuer policy, signature modes <sec-circ-suites>

In Table 5, "specified" refers to this document, "implemented" to the sparq repository at
the commit of the status section, and "vector" to the tests of @sec-circ-vectors.
#emph[Pending] marks work that was under review at that commit and that neither this
document nor that code establishes.

#table(
  columns: (1.1fr, 1.5fr, 0.7fr, 1fr, 0.7fr, 2.8fr),
  table.header[Issuance profile][Identifier][Specified][Implemented][Vector][Reason, and the
    construction that would add support],
  [`vcq:MerkleRoot`], [`schnorr-poseidon2-merkle-2026`], [yes], [yes, in the repository's
    own request format], [V1, V4, V5 in that format], [All three forms of the issuer
    policy, open issuers in revealed mode alone; hidden and revealed mode; all four
    checks. Entry points: Table 13.],
  [`vcq:MerkleRoot`], [`schnorr-poseidon2-merkle-pos-2026`, provisional and at risk in
    #cite("ZK-MERKLE-CRYPTOSUITE")], [yes, at risk], [pending, in a change under review at
    commit `966c30a83`],
    [none], [Opened scans (@sec-circ-opened): range and path openings of the member's
    index tree authenticate the quads that a scan reads (#mreq("VCQ-DAT-4")). No
    configuration is registered for them yet (Issue 7).],
  [`vcq:MerkleRoot`], [`eddsa-sha256-merkle-2026`, `eddsa-sha256-merkle-salted-2026`,
    `mldsa44-sha256-merkle-2026`], [no], [no], [none], [An input suite with SHA-256 leaf
    and tree constraints, a hash component whose cell functions those leaves authenticate,
    and for hidden mode Ed25519 or ML-DSA-44 verification as constraints. Its signed
    message is a SHA-256 digest, which can lie at or above $r$, so it takes a message word
    derived from it, as under `ecdsa-rdfc-2019`.],
  [`vcq:DataIntegrityRdfc`], [`ecdsa-rdfc-2019`, P-256 #cite("VC-DI-ECDSA")], [yes, K3],
    [yes, in the repository's own request format, at commit `4ec3a3c5b122`], [none],
    [Listed keys, hidden and revealed mode, no credential checks (@sec-circ-rdfc). The
    circuit parses the canonical document into the quads, checks the canonical
    configuration and computes the two SHA-256 hashes; in hidden mode it verifies the
    signature. Entry points: the Rust API and the Answers adapter, Table 13.],
  [`vcq:DataIntegrityRdfc`], [`ecdsa-rdfc-2019`, P-384; `eddsa-rdfc-2022`
    #cite("VC-DI-EDDSA")], [no], [no], [none], [An input suite as the row above: with SHA-384,
    a signed message of 96 bytes and P-384, or with Ed25519.],
  [`vcq:DataIntegrityJcs`], [`eddsa-jcs-2022`], [no], [no], [none], [As `eddsa-rdfc-2022`,
    with the two hashes over the JCS bytes and the conversion of the JSON-LD document to
    quads as constraints.],
  [`vcq:DataIntegritySd`], [`ecdsa-sd-2023`, `bbs-2023` #cite("VC-DI-BBS")], [no], [no],
    [none], [The profile yields a view. This method proves exact answers over whole
    credentials, and this document defines no construction over views
    (#msec("sec-answers")).],
  [`vcq:JoseCose`], [`EdDSA`, `ES256`, `ES384`, each for `application/vc+jwt` and
    `application/vc+cose` #cite("VC-JOSE-COSE")], [no], [no], [none], [An input suite that
    hashes the signing input of the JWS or the `Sig_structure` of the COSE message, decodes
    the payload and converts it to quads as constraints, and for hidden mode the signature
    algorithm.],
  [`vcq:VcSdJwt`, `vcq:SdJwtVc`], [reserved], [no], [no], [none], [Reserved in
    #cite("ZKSPARQL-ANSWERS") without a conversion.],
)

Table 5: compatibility with the issuance profiles of #msec("sec-profile-registry")
(#mreq("VCQ-MTH-8")). A row with several identifiers stands for one row per identifier.

#rid("CIRC-7")
The key of every authorization-set entry that the method reads #strong[MUST] pass
`S.KeyValid`. The entries that enter the issuer root (#rref("CIRC-15")) #strong[MUST]
number at most 16 and, except under open issuers, at least 1.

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
    indexed member (@sec-circ-opened), the run capacity `openedRun`; exactly when it is
    `ecdsa-rdfc-2019`, the byte limits `documentBytes` and `configBytes`
    (@sec-circ-rdfc).],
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

The opening profile fixes the capacities, in bytes of UTF-8, of the lexical forms that the
circuit reads from a credential.

#table(
  columns: (1.3fr, 1fr, 1fr, 1.4fr),
  table.header[Opening profile][Subject or predicate IRI][Object lexical form][Verification method IRI],
  [`solid`], [64], [65], [32],
  [`long-objects`], [64], [137], [32],
  [`extended`], [128], [160], [128],
  [`indexed`, `indexed-presence`], [64], [65], [32],
  [`ecdsa-rdfc-2019`], [64], [65], [128],
)

Table 7: capacities of the opening profiles. In every profile a literal that is read as a
value has the capacity 32 and a creation time 32. A datatype IRI has the capacity 41 and
a language tag 1, except under `ecdsa-rdfc-2019`.
Under `indexed` and `indexed-presence`, a literal of an opened quad that is read as a value
has the object capacity. Under `ecdsa-rdfc-2019` a datatype IRI has the capacity 53 and a
language tag 16.

=== Generator release and plan hash <sec-circ-backends>

#rid("CIRC-11")
The plan hash #strong[MUST] be the BLAKE3 hash of the canonical bytes that the generator
release writes for the plan. Two plans of one release whose canonical bytes are equal
#strong[MUST] have the same circuit under one backend and one in-proof hash.

The canonical bytes cover the wiring of the operator nodes with their variables and row
capacities, the release function, the kinds of the parameters, the class of every constant
inside an expression (IRI or blank node, numeric, date, date-time, boolean, string, other
literal), the three capacities, the quad capacity of every slot, the byte capacities of the
opening profile, under `ecdsa-rdfc-2019` also `documentBytes` and `configBytes`,
`envelopeFeatures` and the identifiers of the input suite and the hash.
Entries with equal `generator`, equal configuration and equal plan hash have one
verification key, given #rref("CIRC-20"), the collision resistance of BLAKE3 and a
`B.DeriveKey` that is deterministic for one reference string.

#rid("CIRC-20")
A generator release #strong[MUST] be deterministic: for an equal query, equal `parameters`
and an equal set of requested checks it returns the same plan interface, canonical bytes
and circuit on every run and every platform. The operator nodes and their order, the
#dfn[node order], #strong[MUST] be the same with and without `tableRowBounds`.

A verifier service builds an entry by choosing the configuration, the release and the
limits. It runs Compile Plan on the query, on these `parameters` and on the checks of the
request, runs `B.DeriveKey` on the circuit of the plan, and writes the returned plan hash
and the key into the entry. For limits per node it first compiles without
`tableRowBounds` and reads the nodes in node order.

== Proof representation <sec-circ-proof>

#rid("CIRC-12")
The `proofValue` of a presentation proof (#msec("sec-presentation-proof")) #strong[MUST] be
the byte string, in the encoding of #mreq("VCQ-DOC-8"), of the proof that `B.Prove` returns
for the circuit of the entry's plan, and that proof #strong[MUST] have at most 65536 bytes.

In a revealed signature record (#msec("sec-revealed-records")), `signedMessage` is
`S.Signed` and `signatureValue` holds the signature bytes of the input suite
(#mreq("VCQ-PRE-7")).

== Method-specific encodings <sec-circ-encodings>

=== Cells <sec-circ-cells>

#rid("CIRC-30")
A cell #strong[MUST] be the eight words `bound`, `kind`, `enc`, `keyClass`, `key`, `dt`,
`lang` and `scope`, with these values for a term $t$ of a credential in slot $i$:

- `bound` is 1; `kind` is 1 for an IRI, 2 for a blank node and 3 for a literal;
- `enc` is the term identity of $t$;
- `keyClass` and `key` are the key class and the comparison key of a literal, and 0 for
  another term;
- `dt` and `lang` are the datatype identifier and the language identifier of a literal,
  and 0 for another term;
- `scope` is $i + 1$ for a blank node and 0 for another term.

All words of the cell of an unbound position are 0. The cell of a term parameter has the
values above with the scope 0.

The policy words of @sec-circ-statement use the term hash, which also covers the
comparison key.

#rid("CIRC-13")
The cell of a term in a result #strong[MUST] be the cell that #rref("CIRC-30") gives the
term as a parameter, with `keyClass` and `key` set to 0. The cell of
the label `b`$j$, which stands for a blank node of a credential or for a graph name
(#rref("CIRC-22")), #strong[MUST] have `bound` 1, `kind` 2, `enc` equal to $j + 1$ and
every other word equal to 0.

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
IRI `https://w3id.org/security#assertionMethod`. The #dfn[issuer root] of a request
#strong[MUST] be the canonical set root of the trust leaves of those authorization-set
entries whose trust requirement permits `S.profile` with `S.identifier`.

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
an unsigned integer, most significant byte first. `Supports` #strong[MUST] refuse an
`issuer` list of `holderBinding` with more than 4 entries, and holder binding with the
opening profile `solid`, whose object capacity is below the length of a Multikey encoding.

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
and `Supports` #strong[MUST] refuse a digest that is 0 or at or above $r$.

For a status entry with the index $j$, the circuit takes $b$, $d$, $t$ and 32 siblings as
private inputs. It requires $j < b$, recomputes $t$ from the leaf of the bit 0 with the
first $d$ siblings in the orientation of #rref("CIRC-14"), and requires the later
siblings to be 0. It computes the digest from the entry's URL and purpose and shows by a
membership path that the accepted digests hold it. The list length that
#cite("VC-BITSTRING-STATUS-LIST") asks for is the verifier's check under
#mreq("VCQ-CHK-6").

#rid("CIRC-32")
`Prove` #strong[MUST] refuse a credential in each of these cases, which belong to the
closed list of #rref("CIRC-6"). The request has `statusPolicy` and the credential's root
has more than one `cred:credentialStatus` entry. The request has `holderBinding`, the
credential is in scope and its key is of another scheme than `S.Holder`. A time that a
requested check reads has a fraction of a millisecond or lies outside the range of
#rref("CIRC-17").

= Algorithms <sec-circ-algorithms>

This section defines the operations of #msec("sec-operations") (#mreq("VCQ-MTH-2")) with
the conventions of #msec("sec-alg-conventions"). Every operation takes `request`, a stored
request, and `entry`, one of its proof method entries, which the input lists below leave
out. The steps read the members of the request as Validate Query Request
(#msec("sec-alg-validate")) parsed them, and its request digest
(#msec("sec-alg-digest")). $S$, $H$, $D$ and $B$ are the components that `entry` names. The
vector named for an operation is a row of Table 12.

== Compile Plan <sec-circ-compile>

Compile Plan gives the other operations the plan of the entry. Inputs: none beyond
`request` and `entry`. Output: the #dfn[plan interface], or a refusal. Vector: R2.

+ Run the plan compiler of the release named by `parameters.generator` on `request.query`,
  on `parameters` without `planHash`, and on the set of credential checks that the request
  has. If it refuses, refuse.
+ Return the plan interface, which consists of:
  - the plan hash, the operator nodes in node order and the row capacity of each node's
    table;
  - the form, SELECT or ASK;
  - the parameter sequence: for every parameter its kind and its value. It holds one term
    parameter per constant term of the query, one index parameter per integer of `LIMIT`
    and `OFFSET`, and the further parameters that the compiler derives from the query;
  - for SELECT, the released variables, the proved columns and the computed columns of the
    release function, and whether it has `DISTINCT`;
  - the row capacity $m$ of the result.

=== The release function <sec-circ-post>

#rid("CIRC-37")
For a SELECT query $Q$, the #dfn[release function] $"post"(Q)$ is fixed by $Q$ as follows,
and the plan interface of a generator release #strong[MUST] agree with it. In the algebra
of #cite("SPARQL12-QUERY"), section 18, the outermost level of $Q$ projects onto
variables $V$ a pattern that ends in a run of `Extend` steps over a pattern $P$. Take the
longest such run in which every step binds a variable of $V$ that is no `ORDER BY` key to
a variable, a constant term or a boolean expression over variables of $V$ that $P$ or an
earlier step binds.

- The #dfn[released variables] are `vars` of the canonical form
  (#msec("sec-canonical-result")). The #dfn[computed columns] are the variables of the run
  with their expressions, and the #dfn[proved columns] are the other released variables.
- $"post"(Q)$ maps a multiset $T$ of solutions over the proved columns to the canonical
  results of $T$ extended by the steps of the run in turn, where an error leaves the
  variable unbound. With `DISTINCT` or `REDUCED` at the outermost level, $T$ holds each
  solution once.

The circuit proves $T$ (C10), and the verifier computes the rest in the clear
(@sec-circ-release, #msec("sec-alg-result")).

== Supports <sec-circ-supports>

`Supports` decides whether the method answers a request with an entry. Inputs: none
further. Output: ok, or a refusal with the reason _credential check_ or _other_, for which
Admit Proof Method Entry (#msec("sec-alg-admit")) raises
`UNSUPPORTED_CREDENTIAL_CHECK_ERROR` or `PROOF_METHOD_NOT_ADMITTED_ERROR`. Vector: R1.

+ If `entry.parameters` names the input suite `ecdsa-rdfc-2019` and the request has a
  credential check, refuse (credential check). If it names that suite and fails
  #rref("CIRC-42"), refuse (other).
+ If `entry.parameters` fails #rref("CIRC-9"), #rref("CIRC-34") (which an in-proof hash
  without a row in Table 2 fails) or a rule of
  #rref("CIRC-10") that needs no plan, or names a configuration, a generator release or an opening profile that the implementation
  lacks, or its `envelopeFeatures` differs from the set of checks that the request has,
  refuse (other).
+ If no trust requirement permits `S.profile` with `S.identifier`, or the issuer policy has
  a form that the implementation lacks, refuse (other).
+ If `signatureMode` lists neither hidden nor revealed, or the policy has the open-issuers
  form and `signatureMode` lacks revealed, refuse (other).
+ If the issuer policy has the listed-keys form and the entries of #rref("CIRC-15") fail
  #rref("CIRC-7"), refuse (other).
+ If the request has a credential check that the implementation lacks, or a value of a
  check fails #rref("CIRC-17"), #rref("CIRC-18") or #rref("CIRC-19"), refuse (credential
  check).
+ If the query is an ASK query and `maxResultSize` is 0, refuse (other).
+ If the query uses a construct outside Table 4, refuse (other). Run Compile Plan. If it
  refuses, if the plan exceeds a limit of #rref("CIRC-4"), or if `tableRowBounds` is
  present with a length other than the number of operator nodes, refuse (other).
+ Return ok.

== ResultKind <sec-circ-resultkind>

`ResultKind` gives Check Result (#msec("sec-alg-result")) the kind of result. Input: a
signature mode. Output: _exact answer_, or an error, for which that algorithm raises
`SIGNATURE_MODE_ERROR`. Vector: R1.

+ If the mode is revealed, or it is hidden and the issuer policy has another form than
  open issuers, return _exact answer_.
+ Return an error.

== EstablishKey <sec-circ-key>

`EstablishKey` decides whether the entry's key is the key of the circuit that enforces the
statement for the request. Inputs: none further. Output: ok, or an error, for which Admit
Proof Method Entry raises `VERIFICATION_KEY_MISMATCH_ERROR`. Vector: R2.

+ Run Compile Plan. If it refuses, or its plan hash differs from `planHash`, return an
  error.
+ Obtain the verification key for the plan by one of two routes. Derivation: generate the
  circuit with the generator release and run `B.DeriveKey`. Catalogue: look up the
  `generator`, the configuration and the plan hash in a catalogue that holds, for each key,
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
+ If the value fails #rref("CIRC-16"), return an error.
+ Return the set of entries (issuer, verification method, key), each with the issuance
  profiles and identifiers of the request's trust requirement.

== Order, GraphName and the issuance link <sec-circ-dataset>

`Order` fixes the sequence of credentials for Build Input Dataset
(#msec("sec-alg-dataset")). Input: the admitted credentials, as a sequence in the order in
which the holder service supplies them. Output: the sequence
$C = (c_0, ..., c_(n-1))$, or an error, for which that algorithm raises
`CREDENTIAL_NOT_ADMITTED_ERROR`. Vector: R3.

+ If a credential falls under #rref("CIRC-23"), return an error.
+ Return the input sequence.

#rid("CIRC-21")
Unless step 1 returns an error, `Order` #strong[MUST] return every admitted credential
once, in the order of its input. The holder service #strong[MUST] supply only credentials
for which Verify Proof of the input suite returned `verified` true: that of
#cite("ZK-MERKLE-CRYPTOSUITE") (#mrk("MRK-52")) or that of #cite("VC-DI-ECDSA"), and for an agreed dataset commitment the order under which it was
computed. An order derived from values of a credential #strong[MUST] be derived from the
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
follow from the quads as the input suite specifies, and the message also covers the digest of the proof
configuration, the verification method, the creation time and the key. The signature over
this message is verified in the circuit or, in revealed mode, by the verifier service.
These quads are the source quads from which C9 builds the input dataset.

Under a Merkle suite the opening has an issuer-attested configuration in both modes
(#mrk("MRK-52")): the signed message binds the digest of the proof configuration, the creation time and the
verification method, which are private inputs, and the holder service has run Verify
Proof (#rref("CIRC-21")), which admits the purpose `assertionMethod` alone and no
`expires`. Of the values that #mrk("MRK-51") names, revealed mode has the signed message
as a public input, and the key and the verification method through a word each (item 10
of #rref("CIRC-25")). Hidden mode has none.

#issue(2)[
  Under the Merkle suites the circuit leaves the digest of the proof configuration
  unopened; under `ecdsa-rdfc-2019` it checks the configuration (#rref("CIRC-43")). That it belongs to a
  configuration with the type, the cryptosuite name and the proof purpose that
  #cite("ZK-MERKLE-CRYPTOSUITE") requires rests on assumption A6 and on the holder's
  verification. A circuit with a checked configuration (#mrk("MRK-52")) closes this issue.
]

#rid("CIRC-23")
`Prove` #strong[MUST] refuse a credential in which a lexical form exceeds its capacity in
the opening profile, a term is a triple term, a quad has the predicate `vcq:verifiedIssuer`
or the proof configuration has no verification method. These cases belong to the closed
list of #rref("CIRC-6").

=== Opened scans <sec-circ-opened>

This subsection is at risk. It specifies how a revision of this method reads credentials of
the indexed member `schnorr-poseidon2-merkle-pos-2026` of #cite("ZK-MERKLE-CRYPTOSUITE")
through the path and range openings of that member (#mrk("MRK-54"), #mrk("MRK-55")), in
place of the opening of whole credentials of #rref("CIRC-22"). These openings change the
relation of #rref("CIRC-26") and the interface of the input suite, so by #rref("CIRC-29")
they belong to a new method IRI, which Issue 7 leaves open. The change under review
uses the provisional IRI `urn:sparq:vcq:method:noir-query-pos:v1` for every request under
the opening profiles `indexed` and `indexed-presence` (Table 6), including a plan that
`indexed` opens whole, and the method IRI of Table 1, item 1, under every other profile. The IRI
it selects appears in the method descriptor stored with a request (`MethodDescriptor`), in
the canonical RDF of the request and in the declaration that `Circuit::declaration` of the
Answers adapter (`proof-methods/answers`) returns. Table 3 has no configuration
for opened scans in this version, and #rref("CIRC-34") refuses an entry that names the indexed
member.

An #dfn[opened scan] is a scan node of the plan whose table the circuit fills from the
quads that openings return. A #dfn[range-opened] scan reads, per credential, one range
opening of the index tree. A #dfn[path-opened] scan reads, per credential, path openings
of quads that the holder chooses. In both, the number of quads that a scan reads from one
credential is at most the public #dfn[run capacity] `bounds.openedRun`. The generator
release classifies the operator nodes of a plan. Its #dfn[ordinary nodes] are unit, scan,
values, join, filter, projection, distinct and slice nodes, and the filter expression of
an ordinary filter node is built from variables, constants, the six comparison
operators, `&&`, `||`, `!` and `IN`, so that its value on a row depends on that row
alone. The release classifies the nodes of the lowered plan, which the plan hash covers.
It gives arithmetic, `EXISTS` and aggregates nodes of other kinds, as well as a join when
`tableRowBounds` gives an input or its output a limit above 4, and a property path that it
does not lower to scans and joins.

#rid("CIRC-38")
An entry #strong[MUST] have the `openingProfile` `indexed` or `indexed-presence` exactly
when its `inputSuite` is the indexed member. Such an entry #strong[MUST] have
`bounds.openedRun`, an integer from 1 to 64; `Supports` #strong[MUST] refuse another
value. Compile Plan decides from the plan alone which scans are opened, and the canonical
bytes of the plan (#rref("CIRC-11")) #strong[MUST] cover that decision, the selector form
of every range-opened scan and the run capacity. A plan is #dfn[openable] when the
request has no credential check (`envelopeFeatures` is 0) and every operator node is an
ordinary node.

- Under `indexed`, the generator release #strong[MUST] range-open every scan of an
  openable plan that has at least one scan and whose scan patterns each have a constant
  predicate and a variable subject, or three constants. For every other plan it #strong[MUST] open every
  credential whole (#rref("CIRC-22")), with the run capacity still in the plan hash, and C5 of
  #rref("CIRC-26") holds for it unchanged.
- Under `indexed-presence`, the generator release #strong[MUST] path-open every scan of
  an openable plan that is ASK, has at least one scan and has no slice node; the scan
  patterns are free. For every other plan Compile Plan #strong[MUST] refuse.

#rid("CIRC-39")
The selector of a range-opened scan (#mrk("MRK-55")) #strong[MUST] fix the predicate of
its pattern and, where the object is a constant, the object, and where all three positions
are constants, also the subject. It #strong[MUST] carry an interval exactly when the
object is a variable and the one node that reads the scan's table is a filter whose
expression is a conjunction of at most one lower and at most one upper bound, each a
comparison by `>`, `>=`, `<` or `<=` with the variable on the left and a literal
constant on the right, the constants' comparison keys sharing one class, `0x01` or
`0x08`; the interval is that of those bounds. The filter node evaluates its expression on
the rows of the run as on any table. The table of the scan for one credential
#strong[MUST] be the solutions of the pattern over the quads of the run. `Prove`
#strong[MUST] refuse a credential whose run for some scan is longer than the run
capacity; this case belongs to the closed list of #rref("CIRC-6").

The run holds every quad that the selector places inside (#mrk("MRK-56")). Without an
interval the table of the scan is therefore the table that a whole opening gives, and an
empty run shows that the credential has no match. With an interval the table holds the
rows whose object lies in the interval, and the filter that carries it keeps exactly
those rows of a whole opening's table. For a quad outside the interval at least one bound
is false or an error under Definition 2 (#msec("sec-answers")), given #mrk("MRK-58") and
the classes `0x01` and `0x08`, so the conjunction is not true and the output of the filter
is the same under both openings. A
range-opened plan therefore proves the exact answers of SELECT and of ASK, false included.
#rref("CIRC-6") and the table limits apply to the tables that the plan computes, which for
a range-opened scan are at most the run.

#rid("CIRC-40")
For a path-opened plan, the circuit #strong[MUST] require that the row word of the ASK
result is 1, and the table of each scan for one credential #strong[MUST] be the solutions
of the pattern over the quads that the path openings return. `Prove` opens, for each scan
and credential, the quads that match the scan's pattern and, where the one node that reads
its table is a filter with bounds as in #rref("CIRC-39"), meet those bounds. Where the plan
has one scan, no values node, and no filter other than that one, `Prove` opens, per
credential, the first such quad in the order of the primary tree, where there is one. `Prove`
#strong[MUST] refuse when more quads than the run capacity remain or when the ASK result
is `false`; both cases belong to the closed list of #rref("CIRC-6").

A path-opened table holds part of the solutions of the scan. Each node kind of an openable
plan without a slice node keeps every row that it outputs when its input tables grow,
because an ordinary filter decides on one row by that row alone. A true ASK over the
opened quads is therefore a true ASK over every quad of the credentials.

#rid("CIRC-41")
For an entry with the indexed member, the conditions C3, C4, C5, C9 and C10 of
#rref("CIRC-26") #strong[MUST] read as follows for a plan that opens scans; the other
conditions stay as they are.

/ C3: The bytes beyond its length of every lexical form that the circuit reads, those of
  the creation time and the verification method included, are 0. For a slot at
  or above $n$, the quad count, every run length and every range start are 0, and its
  other values enter no table and no check. Opened quads, paths and
  positions beyond the length of a run, or beyond the quads that a path-opened scan
  reads, enter no table and no check. The siblings of a path beyond the depth of the
  slot's tree are 0.
/ C4: For every occupied slot $i$: `S.KeyValid` accepts the key. The signed message $m_i$ is the value of
  #mrk("MRK-53") for the slot's tree salt, quad count, primary root, index root, issuer
  digest, configuration digest, creation time and verification method, as #mrk("MRK-56")
  requires; the index root is the root that the openings return or, without an opening, a
  private input. The quad count is at most `credentialQuadBounds[i]`. Every opening of the
  slot is a path or range opening of the index tree with that salt and count.
/ C5: Every two occupied slots have different issuer digests.
/ C9: For every occupied slot, the issuer of the slot is the IRI whose term identity is $P(1, iota)$ and whose term
  hash is $P(1, iota, 0)$ for the issuer digest $iota$. The cell of the issuer in the
  slot's verified-issuer triple carries the term identity (#rref("CIRC-30")), and C6 and
  C7 use the term hash. The table of every opened scan holds the rows of #rref("CIRC-39") or
  #rref("CIRC-40") for every occupied slot, over the input dataset of #msec("sec-input")
  for those quads.
/ C10: C10 of #rref("CIRC-26") with its first sentence read as follows, and its other
  sentences, which bind $R$ to the row words and the count word, unchanged. For a
  range-opened plan: some result $R$ is an answer for $Q$ over the dataset of
  #msec("sec-input") for all quads of the credentials with the choices of
  #rref("CIRC-5"), and the evaluation over the opened tables meets no case of
  #rref("CIRC-6") and fits the table limits. For a path-opened plan: the plan evaluated
  over the opened quads gives `true` and meets no case of #rref("CIRC-6"), and $R$ is
  `true`.

C5 meets #mrk("MRK-35") by admitting one credential of each issuer. For a plan that opens
scans, `Prove` #strong[MUST] refuse when two credentials have one issuer, and when a
literal of an opened quad that an ordinary filter reads as a value through a private
opening is outside the classes that the circuit reads as values; a literal equal to a
constant of the query is read through that constant. The circuit reads as values the
`xsd:string` literals and the literals whose comparison key has the class `0x01`, `0x03`, `0x05` or `0x08`
#cite("ZK-MERKLE-CRYPTOSUITE"), each with a lexical form of at most the object capacity
of Table 7. These cases belong to the closed list of #rref("CIRC-6"). A selector that
fixes an object or carries an interval reads the literals of a run and of its neighbours
through the key check (#mrk("MRK-55")), over the same capacity. For such a plan, step 3
of `Prove` evaluates the plan over the opened tables for the cases of #rref("CIRC-6") and
the table limits, and over the input dataset of all quads for the answer. C4 with
#mrk("MRK-58") gives steps 4 to 6 of Convert Payload on the issuer's word (A6,
#mrk("MRK-32")). The issuer digest enters the signed message, so the issuer that C7
authorizes is the one that signed the quads.

The verifier chooses between a range opening, path openings and whole credentials when it
compiles the plan, and the choice is in the plan hash, so a holder neither makes nor
changes it. The cost of an opened scan grows with the run capacity, through a Merkle path
per opened quad, the two neighbours of a run and the key checks of a selector, while the
cost of a whole opening grows with the quad capacity of every slot. Which profile a
request takes is therefore a measurement for the credentials expected.

#issue(7)[
  Open are: the method IRI and the configuration row under which opened scans are
  registered (#rref("CIRC-29"), #rref("CIRC-36")); whether they admit credential checks,
  operator nodes beyond those of an openable plan, and range-opened patterns with a
  constant subject and a variable in another position, which open every credential whole
  today; which literal reads of an ordinary filter over opened quads the circuit supports,
  which follows the change under review in detail; and the evidence for C3 to C5, C9 and C10 as #rref("CIRC-41") reads them, which
  is _assumed_ (Issue 6) and covered by tests of the gadgets of the change under review
  for the indexed member. The order of the index tree rests on the issuer (A6). A
  registered configuration with vectors for each condition closes this issue.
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

- $d$ and $c$ are held in arrays of exactly `documentBytes` and `configBytes` bytes. Each
  is at most its array long, and every byte of an array from the length of its string to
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
  graph with the subject `_:c14n0`. In this order they are: at most one line with the
  predicate `http://purl.org/dc/terms/created` and a literal of the datatype
  `xsd:dateTime`; the line with the predicate `rdf:type` and the object
  `sec:DataIntegrityProof`; the line with the predicate `sec:cryptosuite` and the object
  `"ecdsa-rdfc-2019"^^sec:cryptosuiteString`; the line with the predicate
  `sec:proofPurpose` and the object `sec:assertionMethod`; and the line with the predicate
  `sec:verificationMethod` and an IRI as object.
- Where $c$ has the line with `http://purl.org/dc/terms/created`, the lexical form of its
  literal is at most 32 bytes long and is in the lexical space of `xsd:dateTime`, with a
  date of the proleptic Gregorian calendar and a time zone offset, where present, from
  `-14:00` to `+14:00`.
- $m$ is the message word of $"SHA-256"(c) || "SHA-256"(d)$.

The verification method that $m$ covers is the object of the last line of $c$. The
creation time that $m$ covers is the exact lexical form of the creation-time line,
fractional seconds included, and is absent without that line; no check reads it, because
the entry has no credential checks. The verification method has the capacity of Table 7
under `ecdsa-rdfc-2019`.

#rid("CIRC-44")
`Prove` #strong[MUST] refuse a credential with this suite when $d$ or $c$ exceeds its byte
limit, when $d$ or $c$ differs from the canonical N-Quads that RDFC-1.0 with SHA-256 gives
for its own quads, when $d$ has a quad outside the default graph or a language tag with an
upper-case letter, when $c$ has another form than #rref("CIRC-43") requires, and when the
object of the last line of $c$ differs, code point by code point, from the
`proof.verificationMethod` of the credential, which the revealed record and the
authorization set name. These
cases belong to the closed list of #rref("CIRC-6"). The encoding of the signature of a slot
in the circuit is, in hidden mode, $rho || min(sigma, N - sigma)$, two 32-byte big-endian
integers, for the issuer's signature $(rho, sigma)$ and the order $N$ of P-256, and in
revealed mode 64 zero bytes. In revealed mode the record of the credential holds its verification
method, `S.Signed` as `signedMessage`, and the signature as the issuer produced it as
`signatureValue`. The verifier service takes the key of the authorization-set entry for
that verification method and verifies the signature with ECDSA and SHA-256 over
`signedMessage` (#msec("sec-alg-records")); Encode Statement takes `S.KeyWord` of the same
key (#mreq("VCQ-AUT-6")).

== Commit <sec-circ-commit>

`Commit` computes the dataset commitment (#mreq("VCQ-STM-3")). Inputs: a signature mode;
the sequence $C$; a salt of 32 bytes. Output: $k$, 32 bytes. Vector: R3.

+ Return `D.Commit` (Table 2) of the salt and of `S.Message` of $c_i$ for $i$ from 0 to
  $n - 1$, in that order.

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

+ Run Compile Plan and take the plan interface. If it refuses, fail. Read the input as the
  JSON of a canonical form (#msec("sec-canonical-result")).
+ For ASK, let the #dfn[row words] be one word: 1 for `true`, 0 for `false`.
+ For SELECT, fail if there are more than $m$ solutions. For each solution, form the row
  of the cells (#rref("CIRC-13")) of its bindings for the proved columns, with the unbound
  cell for an absent binding. A row without proved columns is one all-zero cell. Let $v$
  be the number of proved columns, or 1 when there is none. Sort the rows into cell order.
  Let the row words be the cells of the rows, then all-zero cells up to $m dot v$ cells,
  then the number of solutions.
+ Return the row words, followed by `D.Digest` of the input as 32 words, one per byte.

`EncodeResult` is injective on canonical results, short of a collision of `D.Digest`,
because its last 32 words are a digest of its whole input. The row words carry the multiset of the
solutions for the circuit (C10) and need no injectivity of their own. Assurance:
_assumed_, with A2.

== Check Released Result <sec-circ-release>

Check Released Result is the part of the release function that the verifier component
computes. `Prove` and `Verify` call it. Input: the canonical result of a SELECT query.
Output: ok, or a failure. Vector: R5.

+ Run Compile Plan and take the plan interface. If it refuses, fail.
+ If `vars` differs from the released variables, or the result has more than $m$
  solutions, fail.
+ For each solution and each computed column in turn, evaluate the column's expression on
  the terms of the solution. If the evaluation meets a case of #rref("CIRC-6"), or the
  binding differs from the value, where an error gives an absent binding, fail.
+ If the release function has `DISTINCT` and two solutions are equal, fail.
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
  has what it names and 0 otherwise, and every word of a check that the request lacks is
  0.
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
from the records (#rref("CIRC-15")). Encode Statement fails when Compile Plan refuses or
`EncodeResult` fails, when the dataset commitment is other than 32 bytes, when a
`signedMessage` is other than the 32 bytes of an integer below $r$ under a Merkle suite or
other than 64 bytes under `ecdsa-rdfc-2019`, when there are more than $c$ records,
when a canonical set root fails (#rref("CIRC-14")), or when an entry of the issuer root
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
+ If a credential falls under #rref("CIRC-23"), #rref("CIRC-32") or #rref("CIRC-44"),
  refuse (not provable).
+ Evaluate the query over the input dataset with the choices of #rref("CIRC-5"). If the
  evaluation meets a case of #rref("CIRC-6"), refuse (not provable). If the result of $x$
  is no canonical result of the outcome, refuse (other).
+ If the statement fails #rref("CIRC-33") or, for SELECT, Check Released Result, refuse
  (other). Run Encode Statement. If it fails, refuse (other).
+ Build the values of all variables of the circuit: the public inputs; the salt; for each occupied
  slot the quads, the private proof values of the input suite (under a Merkle suite the
  tree salt and the values of the issuer proof, under `ecdsa-rdfc-2019` $d$, $c$ and their
  lengths, and the signature in the encoding of #rref("CIRC-44")), the key and its
  membership path; the evidence of each check; every table of the plan. If they violate the relation
  of #rref("CIRC-26"), refuse (other).
+ Run `B.Prove`. If it fails to run, return unavailable.
+ If the proof exceeds 65536 bytes, refuse (other). Run `B.Verify` on
  `entry.verificationKey`, the public inputs of step 4 and the proof. If it fails to run,
  return unavailable. If it rejects, refuse (other).
+ Return the proof bytes.

=== The relation of the circuit <sec-circ-relation>

#rid("CIRC-26")
The circuit that a generator release produces for a request and an entry #strong[MUST]
have two properties with respect to the conditions C1 to C11 on the public inputs of
#rref("CIRC-25") and on the #dfn[private values]: per occupied slot the quads, the private
proof values, the key, the signature and the membership path; the salt; the evidence of
each check; and the table of every operator node. Every assignment that satisfies the
circuit holds private values for which C1 to C11 hold, and for all public inputs and
private values for which they hold, the release computes a satisfying assignment. Here
$n$ is the number of occupied slots, $m_i$ the message word of slot $i$ and $Q$ the
query of the request, with the parameters of items 5 and 6 at their positions.

/ C1, statement: The binding word is the fold of all preceding words. The flags of the
  policy words are 0 or 1. The listed holder issuers ascend strictly and are followed by
  zeros, their number is the count word, and both are 0 when the flag for `issuer` is 0.
  The words of a check whose flag is 0 are 0.
/ C2, limits: $n$ is at most the limit word `credentials`. Each occupied slot $i$ holds
  from 1 to `credentialQuadBounds[i]` quads. The table of every operator node has at most
  as many live rows as its request limit.
/ C3, layout: The bytes of a lexical form beyond its length are 0. In an occupied slot the
  quad cells and, under a Merkle suite, the leaf salts beyond the slot's number of quads
  are 0. Every value of a slot
  at or above $n$ is 0.
/ C4, issuance: For every occupied slot, `S.KeyValid` accepts the key, and `S.Open` holds
  for $m_i$, the quads, the private proof values and the key. The quads pass steps 4 to 6
  of Convert Payload (#msec("sec-conversion")): the default graph alone, no predicate
  `vcq:verifiedIssuer`, and one credential root with one `cred:issuer` IRI and a
  `cred:credentialSubject`.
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
/ C9, dataset: The tables that the scans read hold exactly the input dataset of
  #msec("sec-input") for the quads of the occupied slots: the default graph, the credential
  graphs with the names of #rref("CIRC-22"), and the issuer graph with one verified-issuer
  triple per slot for the issuer of C7.
/ C10, query: Some result $R$ is an answer for $Q$ over the dataset of C9
  (#msec("sec-answers")) with the choices of #rref("CIRC-5"), and its evaluation meets no
  case of #rref("CIRC-6"). For ASK the row word is 1 exactly when $R$ is `true`. For
  SELECT, let $T$ be the multiset of the solutions of $R$ restricted to the proved columns
  (#rref("CIRC-37")). Under one injective labelling of the blank nodes of $R$, the rows of
  cells that `EncodeResult` forms for $T$, in cell order, are the first rows of the row
  words, their number is the count word, and every later row is zero.
/ C11, checks: Every check whose flag is 1 holds for every occupied slot as
  #msec("sec-credential-checks") and @sec-circ-checks define it, with the evidence in the
  private values: for each distinct holder key in scope a signature of `S.Holder` by that
  key over the holder message, and for each status entry the paths of #rref("CIRC-19").

The digest words of item 7 enter C1 alone.

#issue(3)[
  C10 and #rref("CIRC-37") require that the plan compiler preserves the query for the
  whole fragment of Table 4, and the release alone fixes which correlated forms it admits.
  The evidence is a mechanised proof for a modelled fragment and tests on a corpus of
  queries (@sec-circ-soundness). A mechanised proof for the full fragment or a check of
  each compiled plan against the query, with a syntactic definition of the admitted
  correlated forms, closes this issue.
]

== Verify <sec-circ-verify>

`Verify` checks a method proof for Verify Answer Presentation (#msec("sec-alg-verify")).
Inputs: the statement $x$ that this algorithm builds; the method proof, a byte sequence.
Output: ok; or _reject_, for which the algorithm raises `METHOD_PROOF_ERROR`; or
_unavailable_, for which it raises `BACKEND_UNAVAILABLE_ERROR`. `Verify` uses
`entry.verificationKey` as the verifier service admitted it (#mreq("VCQ-REQ-15")). Vector:
R6.

+ If the method proof exceeds 65536 bytes, reject.
+ If the statement fails #rref("CIRC-33"), reject.
+ Run Compile Plan. If it refuses, reject. For SELECT run Check Released Result. If it
  fails, reject.
+ Run Encode Statement on $x$. If it fails, reject.
+ Run `B.Verify` on `entry.verificationKey`, the public inputs and the proof. If it fails
  to run, return unavailable. If it rejects, reject.
+ Return ok.

#rid("CIRC-31")
An implementation #strong[MUST] apply each of the following limits before the work that it
guards: the limits of #rref("CIRC-9") and #rref("CIRC-10") that need no plan before a query
is compiled, and those of #rref("CIRC-4") and the length of `tableRowBounds` before a
circuit is generated or a key derived; the length limit
of #rref("CIRC-16") before a trust list is decoded and its entry limit while it is parsed;
the limit of 16 on the different triples of the records under open issuers before an
issuer root is computed; and the limit of #rref("CIRC-12") before `B.Verify` runs.

= Security Considerations <sec-circ-security>

This section is non-normative.

== What the verifier trusts <sec-circ-trust>

The arguments of this section use these assumptions. Each is _assumed_ in the sense of
#mreq("VCQ-MTH-6") and belongs to the issue that it names.

/ A1: The backend has the properties of #rref("CIRC-35"), among them cross-key binding
  across all admitted keys that share its verifier procedure, derived or from a catalogue
  and under K1, K2, K3 and K2P alike, different keys for different circuits and disjoint
  keys for different in-proof hashes, and its reference string was generated honestly
  (Issue 1).
/ A2: SHA-256, BLAKE3, $H$ and `D.Digest` are collision resistant, $H$ also at every number of inputs
  at which the cell functions and the byte hash of #mrk("MRK-19") call it, finding a
  commitment collision of `D.Commit` is infeasible, and the signature scheme of the
  input suite and, where holder binding is offered, `S.Holder` are unforgeable (Issue 6).
/ A3: The generator release named in the entry is conforming (Issue 3). Assurance per
  condition of the relation: @sec-circ-soundness.
/ A4: The programs that compile circuits, derive keys and verify proofs are those that the
  backend identifier names and preserve the meaning of the release's output: under K1 and K3
  the Noir compiler and `bb`, under K2 and K2P `bb` (Issue 6).
/ A5: A catalogue from which a key was taken is honest (#rref("CIRC-28"), Issue 6).
/ A6: Under a Merkle suite, an issuer signs with a conforming issuing processor of the
  input suite alone (#mrk("MRK-52")), so that every signed message covers a proof
  configuration of the suite's form and the quads of a credential (Issue 2). Under
  `ecdsa-rdfc-2019` the circuit checks the form of the configuration and of each line of
  the document (#rref("CIRC-43")), and an issuer signs $c$ and $d$ as RDFC-1.0 with SHA-256
  gives them, with canonical blank node labels and lower-case language tags, so that $d$ is
  the canonical form of the graph that Convert Payload gives, and with contexts under which
  the verification method of $c$ is the `proof.verificationMethod` of the credential
  (#rref("CIRC-44")). For opened scans this includes an
  index tree sorted over all quads of the credential and the conditions of
  #mrk("MRK-58") (Issue 7).
/ A7: The composer of the authorization set listed the right entries, which is the
  verifier's own decision.

== Soundness and completeness <sec-circ-soundness>

*Soundness* (#mreq("VCQ-STM-1")). Let Verify Answer Presentation return `verified` true
for a stored request and a presentation that selects an entry of this method, and let $x$
be their statement.

+ `Verify` returned ok, so `B.Verify` accepted the proof for the admitted key and for the
  public inputs of $x$. By knowledge soundness, an assignment that satisfies the circuit
  can be extracted from the prover, except with the soundness error. Assurance: _assumed_
  (A1). The implementation is _tested_ by conformance runs in which a proof is checked
  against altered public inputs and rejected (V1, V9).
+ Under A3 to A5 the circuit is the one of the request, so by the first property of
  #rref("CIRC-26") the assignment holds private values for which C1 to C11 hold.
  Assurance: below.
+ C1 to C11 and the service's steps give S1 to S4 of #msec("sec-statement"). S1: C5 gives
  pairwise different credentials, and C4 with A6 a credential for which Obtain Credential
  Graph succeeds. C6 gives an issuer signature on each signed message in hidden mode, and
  in revealed mode equates each message word, key, verification method and issuer with a
  record whose signature the service verified; the message word determines the record's
  signed message short of a collision of $H$ (Table 2). C7 gives an authorization-set entry whose
  trust requirement permits the profile. S2 is C8. S3 follows from C9, C10 and
  #rref("CIRC-37") with the two public checks of the result. S4 follows from C2, C11,
  under K3 C4 with the byte limits of #rref("CIRC-43"), and
  the service's size check. Assurance: _assumed_ (Issue 6): this paragraph is the
  derivation, under A2, A6 and A7.

The probability that the service accepts while $x$ has no witness is at most the sum of
the soundness error of the proof system and of the probabilities of a collision of SHA-256
or of `D.Digest`, of a commitment collision of `D.Commit`, of $H$ at any number of inputs that A2 names or, on the catalogue route, of BLAKE3, and of a forged signature of the input suite
or, under holder binding, of `S.Holder`. The bound is conditional on A1 and A3 to A7 and on the derivation above.

The assurance of step 2 is as follows.

- C4, C6, C7, and C8 with the in-proof hash SHA-256: _tested_ on the cases of conformance
  tests of the gadgets against the host implementation of the cryptosuite and of runs with
  one altered input (V2, V5, V10). C8 with Poseidon2-BN254: _assumed_ (Issue 8).
  The admission conditions of C4 beyond the single credential root are _assumed_. Under
  K3, `S.Open` and `S.SigVerify` are _tested_ at commit `4ec3a3c5b122` by conformance
  tests in the repository's request format, on the cases they contain: a credential of
  #cite("VC-DI-ECDSA") and its openings with altered, added, omitted and reordered lines
  and altered signatures, keys and messages, and proofs in both modes
  (`crates/sparq-zk-query/src/ecdsa_tests.rs`, `crates/sparq-zk-query/tests/proofs.rs`,
  `zk/noir-query/core/src/rdfc.nr`, `zk/noir-query/core/src/ecdsa.nr`); none is a vector of
  Table 12.
- C9 and C10: the operator relations are _proved_ for a model, with the scope below. The
  generated circuits are _tested_ differentially against the sparq query engine on a
  corpus of queries (V9, V11), which covers a part of the fragment under K1 and a smaller
  part under K2, and by runs with an altered table or result. Such a run shows that the
  altered values fail and leaves open whether other values satisfy the circuit.
- C1 to C3 and C11: _tested_ on the inputs of V8 and V10. V8 compares the binding word
  over the words before item 10.
- C5, the two further blocks of item 10, the digest words of item 7 and the agreement of a
  release with #rref("CIRC-37"): _assumed_; they are new in this draft.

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

*Completeness* (#mreq("VCQ-STM-2")). Take an admitted entry and a witness for which the
relation of #msec("sec-statement") holds, whose result meets #rref("CIRC-5"), outside the
cases of the closed list of #rref("CIRC-6"), with a proof that fits
#rref("CIRC-12"). #mreq("VCQ-ANS-4") permits the restriction to #rref("CIRC-5"): Create
Answer Presentation takes the result that the method fixes, and step 3 of `Prove` refuses
another. For such a witness the steps of `Prove` before step 5 succeed and C1 to C11
hold. By the second property of #rref("CIRC-26") the release computes a satisfying
assignment, and by the completeness of the backend `B.Verify` accepts the proof for the
public inputs, which `Verify` computes from the same request, entry and $x$. Assurance:
_assumed_ under A1, A3 and A4 (Issues 1, 3 and 5), and _tested_ in the repository's own
request format: under K1 on the passing cases of the query corpus (V11) with full proofs
for a subset (V1, V4, V5), under K2 on the narrower inputs of V12.

#issue(6)[
  These steps are assumed without an issue of their own: the derivations of soundness,
  completeness and binding, which are arguments in prose; the unforgeability of the
  suite's Schnorr variant, of ECDSA over P-256 under K3, and the collision resistance of
  the Poseidon2 instance; A4 and
  A5; and the conditions that are new in this draft. Proofs of the derivations, a published
  analysis of the Schnorr variant and of Poseidon2, a reduction for ECDSA over P-256 that
  the configuration accepts, and tests of the new conditions close this issue.
]

== Binding, freshness and possession <sec-circ-binding>

Binding (#mreq("VCQ-STM-4")) has three parts: the map from the statement to the public
inputs is injective, its digests are collision resistant, and the proof system is input
binding for the entry's key. Table 8 gives the first two per field, and the third is
_assumed_ (Issue 1). A stored request has one entry of this method (#mreq("VCQ-REQ-14"))
and so one key, and statements of different requests differ in item 1.

The proof binds the in-proof hash (#mreq("VCQ-HASH-2")) as follows. The entry's key is that
of the circuit that computes C8 with the `D.Commit` of its effective in-proof hash
(#rref("CIRC-8"), @sec-circ-key), and no configuration with another in-proof hash has that
key (#rref("CIRC-45")). Knowledge soundness under that key gives a commitment computed with
that `D.Commit`, and cross-key binding keeps a proof made for the key of another
configuration from passing under it. `Verify` computes the digest words of item 7 with
`D.Digest`. Assurance: _assumed_ (A1, Issue 1).

#table(
  columns: (1.2fr, 2.6fr, 1.3fr),
  table.header[Field][Encoding][Digests, each _assumed_ collision resistant],
  [`request`, `entry`], [Item 1 carries the request digest byte by byte, and the request
    holds its one entry of this method. Items 4 to 6, 8 and 9 are functions of the two.],
    [SHA-256],
  [`policy`], [The resolved policy is a function of the request and, under a trust-list
    reference, of the list bytes whose digest the request fixes. Item 1 therefore binds
    it, and the issuer root of item 8 is a function of it.], [SHA-256],
  [`inputCommitment`], [Item 2, byte by byte.], [none],
  [`result`], [Item 7 ends with the digest of the canonical result
    (@sec-circ-result).], [`D.Digest`],
  [`signatureMode`], [Item 3.], [none],
  [`revealedRecords`], [Item 10: the index by position; the signed message through its
    message word, which determines it (Table 2);
    the key through `S.KeyWord`, the verification method and the issuer through one term
    hash each, taken over different terms for different values. Profile and identifier
    are fixed by the entry (#rref("CIRC-33")).], [$H$, at the numbers of inputs of A2],
  [`resultKind`], [Exact answer for every statement.], [none],
)

Table 8: the binding argument per field of the statement. Each encoding argument is the
one that its cell states. Assurance: _assumed_ (Issue 6).

With `holderBinding` the circuit verifies, for every distinct key of a credential in
scope, a signature of `S.Holder` over the holder message, a function of the request
digest. The request holds a challenge that the verifier drew at random
(#mreq("VCQ-REQ-17")), so under the unforgeability of `S.Holder` each such key signed
after the request was created. A key holder can pass the signature to another party, and
any party can copy and send a presentation. About its prover a proof shows knowledge
alone: private inputs for the statement can be extracted from it.

== Security by configuration <sec-circ-pq>

The #emph[classical adversary] and the #emph[quantum adversary] are those of
#msec("sec-adversaries"). K1 and K2 share every primitive and differ in the programs that
A4 trusts, so each cell of Table 9 holds for both. K2P differs from K2 in the in-proof hash
alone. Table 9 splits each row that rests on the in-proof hash by its value, and every other
row holds for all three. K3 shares
the hash, the in-proof hash and the backend with K1, and Table 10 gives the rows in which
it differs. Each "holds" is conditional on the
assumptions that its cell names, with the assurance _assumed_ (Issues 1, 4 and 6). "No
guarantee" means that the classical argument fails against the cited algorithm and that
no analysis of the pinned variant says more.

#table(
  columns: (1.3fr, 1.1fr, 2fr, 2.3fr),
  table.header[Property][Rests on][Classical adversary][Quantum adversary],
  [Soundness of the answer (S1 to S4)], [$B$, $H$, $S$; the service's checks], [Holds under
    A1 to A7 (@sec-circ-soundness).], [No guarantee. The binding of KZG commitments
    #cite("KZG") rests on discrete logarithms in the groups of BN254, which Shor's
    algorithm #cite("SHOR") computes.],
  [Issuer authenticity], [$S$, $H$; in hidden mode also $B$; A6; A7 or the issuer
    decision], [Holds under the unforgeability of the suite's Schnorr signature and the
    binding of the signed message.], [No guarantee. Shor's algorithm recovers an issuer's
    private key from a public key that the adversary has.],
  [Holder binding], [`S.Holder`, $H$, $B$], [Holds under the unforgeability of `S.Holder`
    and the soundness of the proof, with the limits of @sec-circ-binding.], [No guarantee.
    The soundness of the proof is lost (first row), and Shor's algorithm recovers a holder
    key that the adversary has, which hidden mode withholds.],
  [Statement binding; in-proof hash SHA-256 (K1, K2)], [$B$, SHA-256, $H$], [Holds under
    A2 and the assumed input binding and cross-key binding (A1, Issue 1).], [No guarantee
    for the input binding, which rests on the same groups. A generic collision search takes
    about $2^85$ oracle queries #cite("BHT") against a 256-bit digest, against about
    $2^128$ evaluations classically, and about $2^84$ oracle queries against $H$, whose
    output is a field element below $r$, about $2^254$. These are costs of generic attacks,
    and a lower bound is open (Issue 4).],
  [Statement binding; in-proof hash Poseidon2-BN254 (K2P)], [$B$, SHA-256, $P$, $H$],
    [Holds under A2, with the collision resistance of the result digest, one field element,
    _assumed_ #cite("POSEIDON2"), and the assumed input binding and cross-key binding (A1,
    Issue 1).], [No guarantee for the input binding (row above). Against the result digest
    a generic collision search takes about $2^84$ oracle queries #cite("BHT"), against
    about $2^127$ evaluations classically\; the algebraic cryptanalysis of Poseidon2 is
    younger than that of SHA-256, and no quantum analysis of it is cited (Issue 4).],
  [Replay resistance], [The challenge store; statement binding], [The store admits a
    challenge once (#msec("sec-alg-accept")), and statement binding ties the proof to the
    request. The first copy is accepted from any sender.], [The store works as before. The
    tie to the request has no guarantee (statement-binding rows).],
  [Commitment binding; in-proof hash SHA-256 (K1, K2)], [SHA-256; the signed message of
    $S$], [Holds for the salt and the sequence of signed messages under the collision
    resistance of SHA-256 #cite("FIPS180-4") (@sec-circ-commit), and for the quads under
    that of the suite's hash.], [Expected to hold with the reduced margin of the
    statement-binding row with SHA-256 (Issue 4).],
  [Commitment binding; in-proof hash Poseidon2-BN254 (K2P)], [$P$; the signed message
    of $S$], [Holds for the effective salt $s'$ and the sequence of message words under
    the collision resistance of $P$, _assumed_ #cite("POSEIDON2") for an output of one field
    element, and for the quads under that of the suite's hash. `D.Commit` has no vector
    (Issue 8).],
    [Expected to hold with the margin of the statement-binding row with
    Poseidon2-BN254, with no quantum analysis of $P$ (Issue 4).],
  [Commitment hiding; in-proof hash SHA-256 (K1, K2)], [SHA-256 with a secret salt of 256
    bits], [Holds for a salt that is uniformly random and used once, with SHA-256 modelled
    as a random function. An agreed commitment recurs.], [For a uniform salt against which
    an adversary can test each guess, a generic search #cite("GROVER") takes about $2^128$
    oracle queries. A statement of hiding against this adversary is open (Issue 4).],
  [Commitment hiding; in-proof hash Poseidon2-BN254 (K2P)], [$P$ with a secret salt of
    256 bits reduced modulo $r$], [Holds for a salt that is uniformly random and used once,
    with $P$ modelled as a random function #cite("POSEIDON2"), on the min-entropy of the
    reduced salt (Table 2). An agreed commitment recurs.], [Holds in the same model for
    quantum algorithms, _assumed_. An analysis of the concrete construction against this
    adversary is open (Issue 4).],
  [Hiding of withheld data, hidden mode: quads, signatures, keys, salts], [$B$; commitment
    hiding], [Holds for what the public inputs leave undetermined, under the zero
    knowledge of the proof system (Issue 1).], [Holds for a stored proof if that zero
    knowledge is statistical, which is unestablished for the pinned variant (Issue 4).
    The commitment has the commitment-hiding row of the in-proof hash.],
  [Hiding of the quads, revealed mode], [$S$, $B$; commitment hiding], [Holds under the row
    above, the commitment-hiding row of the in-proof hash and the hiding of the suite's
    signed message for a secret tree salt (#rref("CIRC-35")).], [As the classical column
    under the same rows, with the generic search cost for the tree salt #cite("GROVER")
    (Issue 4).],
  [Unlinkability of two presentations of the same credentials], [$B$; commitment hiding],
    [Hidden mode with fresh salts: proofs and commitments give no link as far as the
    hiding rows hold (@sec-circ-link). Revealed mode, and an agreed commitment: does not
    hold, because the signed message or the commitment recurs.], [As the classical column, with the hiding rows of this
    column.],
  [The key identifies the circuit], [`B.DeriveKey`, A3, A4; BLAKE3 and SHA-256 for a
    catalogue], [Equal inputs give an equal key by recomputation. That a key belongs to one
    circuit is part of A1, and a catalogue rests on A5 and A2.], [The recomputation
    holds. The key then gives no soundness (first row).],
)

Table 9: security properties of K1, K2 and K2P against the two adversaries.

#table(
  columns: (1.3fr, 1.1fr, 2fr, 2.3fr),
  table.header[Property][Rests on][Classical adversary][Quantum adversary],
  [Issuer authenticity], [$S$, SHA-256, $H$, $B$; A6; the issuer policy], [Holds under the
    unforgeability of ECDSA over P-256, the binding of the signed message and the
    soundness of the proof (S1 of @sec-circ-soundness), in both modes: C4, C6 and C7 tie the
    issuer of the document and the verification method of $c$ to the listed entry. The
    circuit verifies the signature in hidden mode, the verifier service in revealed
    mode.], [No guarantee. Shor's algorithm #cite("SHOR") recovers an issuer's
    private key from a public key that the adversary has.],
  [Holder binding], [none], [Not offered (#rref("CIRC-42")).], [Not offered.],
  [Commitment binding], [SHA-256; $P$], [Holds for the salt and the sequence of message
    words under the collision resistance of SHA-256, for each signed message under that of
    $P$ (Table 2), and for the configuration and the document under that of SHA-256.],
    [Expected to hold with the reduced margin of the statement-binding row of Table 9
    with SHA-256, and with no analysis for $P$ (Issue 4).],
  [Hiding of the quads, revealed mode], [$S$], [Does not hold. `S.Signed` is public and
    has no salt. Its last 32 bytes, $"SHA-256"(d)$, let a verifier test a guess of the
    credential's content apart from its configuration.], [Does not hold.],
  [Unlinkability of two presentations of the same credentials], [$B$; commitment hiding],
    [As in Table 9. In revealed mode the last 32 bytes of `S.Signed` recur for every
    issuer proof over the same canonical document, and the whole signed message, the key
    and the signature recur for one issuer proof.], [As in Table 9.],
)

Table 10: the rows of Table 9 that differ for K3. Every other row holds for K3 as for K1.

#issue(4)[
  The quantum column uses the costs of generic algorithms. This document cites no quantum
  cryptanalysis of Poseidon2, no quantum lower bound for its digests and no result on the
  kind of zero knowledge of the pinned variant. An analysis of the three closes this
  issue.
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

A key for another circuit could bind a result of another query to the holder's data, which
is why the holder service establishes the key itself before it selects credentials
(@sec-circ-key).

== Agility <sec-circ-agility>

A weakness in a component or in a generator release is handled by verifiers ceasing to
list entries that name it, and a replacement is registered under #rref("CIRC-36").
Because soundness falls to a quantum adversary (Table 9), a presentation under K1, K2,
K3 or K2P is evidence only when it was verified before such an adversary exists. A
change of the in-proof hash alone leaves this unchanged, because the soundness rests on the
backend.

= Privacy Considerations <sec-circ-privacy>

This section is non-normative.

== What the verifier learns <sec-circ-learns>

In hidden mode the verifier learns the statement, that the credentials and all tables fit
the limits of the entry, the length of the proof, and the holder's choices among permitted
results. The number of credentials can follow from these: a result over the
verified-issuer triples states it, and a true ASK that needs a credential implies it under
a limit of one credential. In revealed mode the verifier also learns the number of
credentials and, for each, the signed message, the issuer signature, the verification
method and the issuer.

A holder service that refuses tells the verifier that some condition failed. With limits
chosen close to the expected sizes, a refusal can indicate that a table exceeded a limit or
that a value met a case of #rref("CIRC-6") (#msec("sec-priv-errors")).

== What stays hidden <sec-circ-hiding>

In hidden mode the entry of the authorization set that secured a credential stays with
the holder (#mreq("VCQ-MOD-1")). The result can say more: a query that selects from the
verified-issuer triples returns issuers, and a set whose entries share one key or one
issuer identifies it.

== Linkability <sec-circ-link>

Table 9 gives the unlinkability of proofs and commitments. Beside them, two presentations
are linked by what they show in the clear: their requests and results, the entry and the
signature mode, the length of the proof and the metadata of the transport. In revealed
mode the signed message and the signature of one issuer proof link every presentation that
uses it (Tables 9 and 10). Under `ecdsa-rdfc-2019` the hash of the canonical document in `S.Signed` also links every
issuer proof over the same content and lets the verifier test guesses of that content. An
agreed dataset commitment links the presentations that use it.

== The holder's choices <sec-circ-choices>

Without an agreed commitment the holder chooses the credentials and their order, and an
agreed commitment fixes both. In either case the holder chooses the signature mode where
the request lists more than one. In revealed mode the order shows in the records. In
hidden mode it can show through the solutions that a slice keeps.

== Proving outside the holder service <sec-circ-third>

The prover is part of the holder service. It receives the quads and, under
`ecdsa-rdfc-2019`, the canonical document and configuration with the creation time where
present (#rref("CIRC-43"), step 5 of `Prove`); the issuer signatures, which hidden mode
withholds and revealed mode discloses (#mreq("VCQ-MOD-1"), #mreq("VCQ-PRE-5")); the
further values of the issuer proofs, such as tree salts, that #mreq("VCQ-PRE-7") keeps
with the holder; and the dataset salt (#rref("CIRC-24")). A
party that runs it for the holder receives these values and can afterwards answer other
requests over the same credentials. Holder binding limits this for credentials in scope
alone, and while the holder keeps its key.

= Appendix A: Test vectors <sec-circ-vectors>

This section is non-normative.

Table 11 lists tests of the sparq repository at the status commit. They exercise the
repository's own request and presentation format. Tests marked _toolchain_ need the pinned
`nargo` and `bb` and are skipped by default.

#table(
  columns: (0.5fr, 2.6fr, 2.4fr),
  table.header[Id][Test][What it shows],
  [V1], [`crates/sparq-zk-query/tests/proofs.rs`:
    `native_proof_reconstructs_inputs_and_consumes_only_after_acceptance` (toolchain)],
    [A proof in hidden mode is made and verified; the verifier recomputes the public
    inputs.],
  [V2], [`proofs.rs`: `request_derives_canonical_policy_roots_and_exact_millisecond_words`],
    [Issuer root, snapshot root and time words.],
  [V3], [`crates/sparq-zk-query/tests/fixtures/envelope_set_roots.json`], [Canonical set
    roots of fixed sets.],
  [V4], [`proofs.rs`: `revealed_signatures_verify_natively_for_catalogued_and_validity_shapes`
    (toolchain)], [Revealed mode.],
  [V5], [`proofs.rs`: `issuer_policies_verify_bound_slots_before_consuming_the_challenge`
    (toolchain)], [The three forms of the issuer policy.],
  [V6], [`proofs.rs`: `issuer_policy_binds_reference_and_preserves_listed_bytes`], [Trust
    list bytes and digest.],
  [V7], [`tests/plan.rs`: `shape_hash_ignores_constant_values_and_variable_names`;
    `tests/codegen.rs`: `constant_classes_and_generation_modes_change_the_plan_hash`,
    `equal_plan_hashes_generate_identical_programs`], [The plan hash on pairs of example
    plans.],
  [V8], [`tests/statement.rs`; `zk/noir-query/core/src/ops_core_statement.nr`:
    `authenticated_ask_vector_matches_the_host`], [The layout of the public inputs on the
    host. The Noir test compares the binding word over the words before item 10.],
  [V9], [`proofs.rs`: `n0_native_proof_profile_matches_the_engine_and_refuses_altered_answers`
    (toolchain)], [For selected queries the plan's outcome equals the engine's, and a
    changed result is rejected with the original proof.],
  [V10], [`tests/authentication.rs` (in part toolchain); `zk/noir-query/envelope_tests/`],
    [The four credential checks, with accepted and refused inputs.],
  [V11], [`tests/coverage.rs` (in part toolchain); `zk/noir-query/coverage.json`;
    `zk/noir-query/fixtures/conformance.json`], [The fragment, with accepted and refused
    queries.],
  [V12], [`crates/sparq-zk-acir/tests/direct.rs` (in part toolchain)], [The direct-ACIR
    backend.],
  [V14], [`js/zk-query/test`], [The programs and keys of the package's catalogue, pinned
    by SHA-256. The lookup of `EstablishKey` by generator, configuration and plan hash has
    no test.],
  [V15], [`tests/closed_order.rs`:
    `order_preserves_multiplicity_and_breaks_ties_canonically`; `tests/disclosure.rs`:
    `released_order_matches_the_engine_sequence`], [Order of solutions as the code has
    it.],
)

Table 11: existing tests. The identifier V13 is withdrawn.

#table(
  columns: (0.5fr, 1.6fr, 3.4fr),
  table.header[Id][Operations][Content],
  [R1], [`Supports`, `ResultKind`], [Requests that are accepted, and one request per
    refusal branch with its reason.],
  [R2], [Compile Plan, `EstablishKey`], [A query with its `parameters`, plan interface,
    release function, canonical bytes, plan hash and key under K1 and K2; a mismatching
    key.],
  [R3], [`Order`, `GraphName`, `Commit`], [Two credentials with their signed messages, a
    request digest, both graph names, a salt and the commitment; two credentials of equal
    content under different tree salts, which Build Input Dataset rejects and C5
    excludes.],
  [R4], [`DecodeTrustList`], [A trust list with its bytes, digest, trust leaves, issuer
    root and membership paths; one list per error; lists of 8192 and of 8193 bytes and of
    17 entries.],
  [R5], [`EncodeResult`, Check Released Result, Encode Statement], [For an ASK and a SELECT
    result with blank nodes, a computed column and an `ORDER BY`: the cells, the digest
    and the public inputs word by word, in both modes; one result per failure; a status
    snapshot with its digest and bit path; a holder message.],
  [R6], [`Prove`, `Verify`], [Per backend: one complete exchange with an accepted proof
    per signature mode and admitted form of the issuer policy; that proof against a
    statement changed in one field, for each field; one presentation per rejection
    branch; one witness per case of the closed list; one input above each limit; a proof
    of 65537 bytes and one with a further byte.],
)

Table 12: the vectors that #mreq("VCQ-MTH-7") asks for, as files with inputs and outputs in
the documents of #cite("ZKSPARQL-ANSWERS").

#issue(5)[
  No vector of Table 12 is published, and no generator release conforms to this document.
  The document gives no digest of the reference string, no known-answer verification key
  and no citable definition of the proof format of the pinned `bb`, and the proof size of
  admitted plans against #rref("CIRC-12") is unmeasured. Conformance can therefore not be
  demonstrated yet. A conforming release with the vectors, the digest, a format reference
  and the measured bound closes this issue.
]

= Appendix B: Implementation status <sec-circ-status>

This section is non-normative. It describes the sparq repository at commit
`93c687c67dbbc9d5c9f6a64a86f6c8fbba986375` on 13 December 2026.

#table(
  columns: (1.3fr, 1.1fr, 0.9fr, 1.9fr, 1.7fr),
  table.header[Entry point][Issuer-policy forms][Modes][Credential checks][Queries],
  [Rust, K1 (`crates/sparq-zk-query`)], [all three], [hidden, revealed; revealed alone
    under open issuers], [All four. Holder binding needs the opening profile
    `long-objects` or `extended`, which the request constructors for a trust-list reference
    and for open issuers leave at `solid`.], [The fragment of Table 4 within limits of the
    compiler on the variables of `GROUP BY` and of aggregates and on the outer variables of
    a correlated pattern. A `SUM` or `AVG` value becomes a result term only when it is a
    term of the credentials, a parameter, a count or a term of the caller's vocabulary.],
  [Rust, K3 (`crates/sparq-zk-query`, from commit `4ec3a3c5b122`)], [listed keys],
    [hidden, revealed], [none], [As Rust with K1.],
  [Rust, K2 (`crates/sparq-zk-acir`)], [listed keys and open issuers (V12); a trust-list
    reference through the shared driver, without a test], [hidden,
    revealed], [Holder binding without `issuer` and with one key for all credentials.
    Status for a list of one bit, with the depth 32 where #rref("CIRC-19") gives 0, the
    index `"0"` and the purpose revocation, without `statusSize` and without
    `allowMissingStatus`. Validity for a credential with both
    bounds. Freshness. Times are whole seconds ending in `Z`.], [Basic patterns over IRIs
    and literals of a subset of the datatypes of Table 4; negated property sets in the
    default graph as the only paths; `COUNT` and `SAMPLE`, and the numeric aggregates over
    bound numeric operands. Blank nodes in credentials, credential graph names in a SELECT
    result, correlated patterns and general arithmetic are refused. A later change adds
    `D.Commit` of K2P as an option of the plan (below).],
  [Answers adapter (`proof-methods/answers`)], [listed keys], [one, fixed when the method
    is prepared], [none], [As Rust with K1, and from commit `4ec3a3c5b122` with K3, with an
    empty caller's vocabulary.],
  [Node package (`js/zk-query`)], [listed keys], [hidden, revealed], [Those of the plans in
    its catalogue, `js/zk-query/assets/catalogue.json`, with one holder key.], [The plans
    of its catalogue, each pinned with its program and key by SHA-256.],
)

Table 13: capabilities per entry point.

At this commit the code implements only the SHA-256 value of the in-proof hash, so every
entry point of Table 13 runs K1, K2 or K3. A later change adds `D.Commit` of Poseidon2-BN254
(Table 2) to the direct ACIR entry point as an option of the plan, which the Noir compiler
and K3 refuse\; it implements K2P's dataset commitment alone. Under either in-proof hash
the public inputs of the code carry no result digest: the policy words follow the row words
of `EncodeResult` directly, without the 32 words of `D.Digest`. No entry point therefore
runs K2P whole (Issue 8). The code names the option by the stored request parameter
`"commitmentHash": "poseidon2"`, omitted for SHA-256, and keeps the identifier of the hash
component unchanged\; this document selects the option by the member `inProofHash` with
the identifier of the registry (#mreq("VCQ-HASH-2")).

The code does not yet meet every requirement of this draft. The sparq project records each
place where the code differs from this draft as an implementation task, named by the
requirement identifiers of this document.

= Appendix C: Requirement index <sec-circ-req-index>

This section is non-normative.

#table(
  columns: (0.8fr, 1.4fr, 3.4fr),
  table.header[Id][Section][Subject],
  [CIRC-1], [@sec-circ-conformance], [Conforming prover.],
  [CIRC-2], [@sec-circ-conformance], [Conforming verifier component.],
  [CIRC-3], [@sec-circ-conformance], [Features that an implementation lacks are refused.],
  [CIRC-4], [@sec-circ-queries], [Supported queries and plan limits.],
  [CIRC-5], [@sec-circ-queries], [Choices among permitted results.],
  [CIRC-6], [@sec-circ-queries], [Closed list of refused cases.],
  [CIRC-7], [@sec-circ-suites], [Key validity and size of the authorization set.],
  [CIRC-8], [@sec-circ-entry], [`verificationKey`.],
  [CIRC-9], [@sec-circ-entry], [`parameters`.],
  [CIRC-10], [@sec-circ-entry], [Capacities.],
  [CIRC-11], [@sec-circ-backends], [Plan hash.],
  [CIRC-12], [@sec-circ-proof], [`proofValue` and its maximum size.],
  [CIRC-13], [@sec-circ-cells], [Cells of a result.],
  [CIRC-14], [@sec-circ-setroot], [Canonical set root.],
  [CIRC-15], [@sec-circ-trustenc], [Trust leaf and issuer root.],
  [CIRC-16], [@sec-circ-trustenc], [Trust list bytes.],
  [CIRC-17], [@sec-circ-checks], [Times.],
  [CIRC-18], [@sec-circ-checks], [Holder key and holder message.],
  [CIRC-19], [@sec-circ-checks], [Status snapshot digest.],
  [CIRC-20], [@sec-circ-backends], [Determinism of a generator release.],
  [CIRC-21], [@sec-circ-dataset], [`Order` and the holder's verification.],
  [CIRC-22], [@sec-circ-dataset], [`GraphName`.],
  [CIRC-23], [@sec-circ-dataset], [Credentials refused for their form.],
  [CIRC-24], [@sec-circ-commit], [`Commit` and its salt.],
  [CIRC-25], [@sec-circ-statement], [Public inputs.],
  [CIRC-26], [@sec-circ-relation], [Relation of the circuit.],
  [CIRC-27], [-], [Withdrawn; the identifier stays unused.],
  [CIRC-28], [@sec-circ-key], [Catalogues of keys.],
  [CIRC-29], [@sec-circ-config], [Component identifiers and the version rule.],
  [CIRC-30], [@sec-circ-cells], [Cells.],
  [CIRC-31], [@sec-circ-verify], [Limits before work.],
  [CIRC-32], [@sec-circ-checks], [Credentials refused under a check.],
  [CIRC-33], [@sec-circ-statement], [Revealed signature records.],
  [CIRC-34], [@sec-circ-config], [An entry names a registered configuration.],
  [CIRC-35], [@sec-circ-config], [Properties of a component.],
  [CIRC-36], [@sec-circ-config], [Registration of a component or configuration.],
  [CIRC-37], [@sec-circ-post], [The release function.],
  [CIRC-38], [@sec-circ-opened], [Entries with the indexed member, and the plans that open scans.],
  [CIRC-39], [@sec-circ-opened], [Range-opened scans and the run capacity.],
  [CIRC-40], [@sec-circ-opened], [Path-opened plans and their refusals.],
  [CIRC-41], [@sec-circ-opened], [The relation for opened scans.],
  [CIRC-42], [@sec-circ-rdfc], [Entries with `ecdsa-rdfc-2019`.],
  [CIRC-43], [@sec-circ-rdfc], [`S.Open` of `ecdsa-rdfc-2019`.],
  [CIRC-44], [@sec-circ-rdfc], [Refusals and revealed records under `ecdsa-rdfc-2019`.],
  [CIRC-45], [@sec-circ-key], [One configuration per key.],
)

= Appendix D: Revision history <sec-circ-revisions>

This section is non-normative.

- 14 December 2026: first version, written as a proof method specification of
  #cite("ZKSPARQL-ANSWERS"). The method was a row of an informative implementation
  companion before.
- 14 December 2026, later: opened scans over the indexed member
  `schnorr-poseidon2-merkle-pos-2026` (@sec-circ-opened, Issue 7), at risk.
- 14 December 2026, later: the provisional method IRI of the two indexed profiles, and
  C5 unchanged for a plan that `indexed` opens whole.
- 14 December 2026, later: the input suite `ecdsa-rdfc-2019` for P-256 keys and
  configuration K3 (@sec-circ-rdfc), with `S.Signed` added to the input-suite interface.
- 14 December 2026, later: the in-proof hash $D$ as a fourth component of the
  configuration and the member `inProofHash` of `parameters`, with the values SHA-256, under
  which K1 to K3 are unchanged, and Poseidon2-BN254, which that draft assigned to K1P and K2P
  (Issue 8)\; requirement CIRC-45 on the keys of a catalogue.
- 14 December 2026, later: `D.Commit` of Poseidon2-BN254 as the repository implements it,
  over the domain `NQP2DSET` with the salt reduced modulo $r$, with the rule of
  #mreq("VCQ-HASH-1") on reduced salts\; configuration K1P withdrawn, so that Poseidon2-BN254
  is registered with the ACIR backend alone\; cross-key binding stated across all keys that
  share a verifier procedure.

= References <sec-circ-refs>

== Normative references <sec-circ-refs-normative>

#references((
  ("BARRETENBERG", [Aztec. #emph[Barretenberg], version 5.0.0-nightly.20260324.
    https://github.com/AztecProtocol/aztec-packages, directory `barretenberg`.]),
  ("BLAKE3", [O'Connor, J.; Aumasson, J.-P.; Neves, S.; Wilcox-O'Hearn, Z. #emph[BLAKE3: one
    function, fast everywhere]. Specification, 2020.
    https://github.com/BLAKE3-team/BLAKE3-specs.]),
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
  ("FIPS186-5", [NIST. #emph[Digital Signature Standard (DSS)]. FIPS PUB 186-5, February
    2023. With the curve P-256 of NIST SP 800-186.]),
  ("NOIR", [Noir Language contributors. #emph[The Noir programming language], version
    1.0.0-beta.21. https://github.com/noir-lang/noir.]),
  ("RDF-CANON", [Longley, D.; Kellogg, G.; Yamamoto, D. (eds). #emph[RDF Dataset
    Canonicalization]. W3C Recommendation, 21 May 2024.
    https://www.w3.org/TR/2024/REC-rdf-canon-20240521/.]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017.]),
  ("RFC8259", [Bray, T. (ed). #emph[The JavaScript Object Notation (JSON) Data Interchange
    Format]. RFC 8259, IETF, December 2017. https://www.rfc-editor.org/rfc/rfc8259.]),
  ("SEC1", [Certicom Research. #emph[SEC 1: Elliptic Curve Cryptography], version 2.0,
    21 May 2009. https://www.secg.org/sec1-v2.pdf.]),
  ("SPARQ-GENERATOR", [The sparq project. #emph[Plan compiler and gadget library of the
    circuit proof method]: the directories `crates/sparq-zk-query`, `crates/sparq-zk-acir`
    and `zk/noir-query` of https://github.com/sparq-org/sparq at the commit that an entry
    names.]),
  ("SPARQL12-QUERY", [Hartig, O.; Seaborne, A.; Taelman, R.; Williams, G.; Pellissier Tanon, T.
    (eds). #emph[SPARQL 1.2 Query Language]. W3C Working Draft, 8 October 2026.
    https://www.w3.org/TR/2026/WD-sparql12-query-20261008/.]),
  ("VC-BITSTRING-STATUS-LIST", [Sporny, M.; Longley, D.; Prorock, M.; Alkhraishi, M. (eds).
    #emph[Bitstring Status List v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-bitstring-status-list-20250515/.]),
  ("VC-DI-ECDSA", [Sporny, M.; Longley, D.; Bernstein, G. (eds). #emph[Data Integrity ECDSA
    Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-ecdsa-20250515/.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 14 December 2026. Published on this
    site as `zk-merkle-cryptosuite`.]),
  ("ZKSPARQL-ANSWERS", [The sparq project. #emph[SPARQL Query Answers over Verifiable
    Credentials]. Unofficial Proposal Draft, 14 December 2026. Published on this site as
    `zksparql-answers`.]),
))

== Informative references <sec-circ-refs-informative>

This section is non-normative.

#references((
  ("BHT", [Brassard, G.; Høyer, P.; Tapp, A. #emph[Quantum cryptanalysis of hash and
    claw-free functions]. ACM SIGACT News 28(2), 1997.
    https://doi.org/10.1145/261342.261346.]),
  ("GROVER", [Grover, L. K. #emph[A fast quantum mechanical algorithm for database search].
    STOC 1996. https://doi.org/10.1145/237814.237866.]),
  ("KZG", [Kate, A.; Zaverucha, G. M.; Goldberg, I. #emph[Constant-Size Commitments to
    Polynomials and Their Applications]. ASIACRYPT 2010.
    https://doi.org/10.1007/978-3-642-17373-8_11.]),
  ("POSEIDON2", [Grassi, L.; Khovratovich, D.; Schofnegger, M. #emph[Poseidon2: A Faster
    Version of the Poseidon Hash Function]. AFRICACRYPT 2023.
    https://doi.org/10.1007/978-3-031-37679-5_8.]),
  ("SHOR", [Shor, P. W. #emph[Polynomial-Time Algorithms for Prime Factorization and
    Discrete Logarithms on a Quantum Computer]. SIAM Journal on Computing 26(5), 1997.
    https://doi.org/10.1137/S0097539795293172.]),
  ("VC-DI-BBS", [Bernstein, G.; Sporny, M. (eds). #emph[Data Integrity BBS Cryptosuites
    v1.0]. W3C Candidate Recommendation Draft, 10 September 2026.
    https://www.w3.org/TR/2026/CRD-vc-di-bbs-20260910/.]),
  ("VC-DI-EDDSA", [Sporny, M.; Bernstein, G.; Thibodeau Jr, T. (eds). #emph[Data Integrity
    EdDSA Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-eddsa-20250515/.]),
  ("VC-JOSE-COSE", [Jones, M. B.; Prorock, M.; Cohen, G. (eds). #emph[Securing Verifiable
    Credentials using JOSE and COSE]. W3C Recommendation, 13 October 2026.
    https://www.w3.org/TR/2026/REC-vc-jose-cose-20261013/.]),
  ("ZKSPARQL-LEAN", [The sparq project. #emph[A Lean model of the SPARQL operator gadgets].
    https://github.com/sparq-org/sparq, directory `formal/zk-sparql-lean`.]),
))
