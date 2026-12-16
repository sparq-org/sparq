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

// A reference to a requirement of the term-encodings specification, by its identifier.
#let enc(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-term-encodings/#req-" + lower(id)))[#id]
  } else { text(id) }
}

// A reference to a section of the term-encodings specification, by its label.
#let esec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-term-encodings/#" + name))[#raw(name)]
  } else [#cite("ZK-TERM-ENCODINGS") #raw("<" + name + ">")]
}

// A reference to a requirement of the signature-algorithms specification, by its identifier.
#let sig(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-signature-algorithms/#req-" + lower(id)))[#id]
  } else { text(id) }
}

// A reference to a section of the signature-algorithms specification, by its label.
#let ssec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-signature-algorithms/#" + name))[#raw(name)]
  } else [#cite("ZK-SIGNATURE-ALGORITHMS") #raw("<" + name + ">")]
}

// A row number of the declaration, with the anchor decl-n that every method specification has.
#let decl(n) = context {
  if target() == "html" {
    html.elem("span", attrs: (id: "decl-" + n))[#n]
  } else { text(n) }
}

// A reference to a requirement of the opened-scans extension, by its identifier.
#let oreq(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-circuit-opened-scans/#req-" + lower(id)))[#id]
  } else { text(id) }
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
  #iri("urn:sparq:vcq:method:noir-query:v1") proves that SELECT and ASK answers
  over whole Verifiable Credentials are exact and that the requested checks pass
  (#cite("ZKSPARQL-ANSWERS")). The generator compiles each plan into one
  zero-knowledge circuit. The backend produces the proof. Both services derive
  the verification key or obtain it from a catalogue. The circuit verifies hidden
  issuer signatures and the verifier service verifies revealed ones. Presentations
  carry the result, a salted commitment and the proof, plus records in revealed
  mode. Requests can require holder signatures and either specify authorized
  issuers or defer issuer decisions. Five configurations combine three suites
  and two proving routes. Extraction of credential quads and private openings
  in either mode depends on the assumptions in @sec-circ-trust.
]

#sotd()

This Unofficial Proposal Draft specifies a research prototype that has had no external
security audit. Its draft dependencies are #cite("ZKSPARQL-ANSWERS"), #cite("ZK-MERKLE-CRYPTOSUITE"),
#cite("ZK-TERM-ENCODINGS") and #cite("ZK-SIGNATURE-ALGORITHMS").
#cite("ZKSPARQL-IMPL") identifies sparq commits, toolchains and implementation coverage.

= Introduction <sec-circ-intro>

== Overview <sec-circ-overview>

This section is non-normative.

The generator compiles the request's query template into a plan, then builds
a circuit from operator gadgets (@sec-circ-terms). Both services derive its key
or use a catalogue. Credential openings feed scans and issuance checks. The
backend proves the holder service's assignment. The verifier component reconstructs
inputs and checks the proof. The verifier service checks canonical solution order, revealed
signatures and acceptance conditions.

== Terminology <sec-circ-terms>

#cite("ZKSPARQL-ANSWERS") (Answers) defines protocol terms (#msec("sec-terminology")), entry,
key and request limits (#msec("sec-entries")), trust requirements (#msec("sec-trust")),
the issuance link (#msec("sec-issuance-link")), canonical results and term and row
orders (#msec("sec-canonical-result")), classical and quantum adversaries
(#msec("sec-adversaries")), value and configuration classes (#mreq("VCQ-MTH-11"))
and credential freshness (#msec("sec-credential-checks")). A #dfn[fresh] value is
drawn anew for each presentation. Definition 6 in
#msec("sec-statement") gives four conditions for a statement x. S1 requires
authentic credentials. S2 requires the method's commitment to those credentials.
S3 requires the answer to the query. S4 requires the dataset and result to meet
their respective bounds and the requested checks to pass.

#cite("ZK-TERM-ENCODINGS") (ENC) defines term hash, term identity, datatype and
language identifiers, kind, key class and comparison key.
#cite("ZK-MERKLE-CRYPTOSUITE") (MRK) defines quad hash, content value, leaf, tree
and leaf salts, Merkle root, key validity, Multikey encoding and issuer-attested
configuration. SIG denotes #cite("ZK-SIGNATURE-ALGORITHMS"). A credential
#dfn[opening] supplies the quads and private values used to recompute the
issuer's signed message (@sec-circ-dataset).

A #dfn[field element] is an integer in 0…r−1 with arithmetic modulo the prime r.
A #dfn[word] encodes a field element in 32 big-endian bytes. Encode a sequence
of field elements by concatenating their words.
A #dfn[configuration] consists of four components, each with an identifier
(@sec-circ-config). They are an input suite S, a hash component H with function H,
an in-proof hash D and a proving backend B. D denotes only the in-proof hash. A #dfn[domain] is the
initial value for a particular hash use. A #dfn[fold] from s over a₁…aₖ returns
sₖ, where s₀ = s and sⱼ = H(sⱼ₋₁,aⱼ).

A #dfn[circuit] fixes field equations (constraints). Its #dfn[public inputs] are variables whose ordered
words the prover and verifier share. All other variables are private inputs.
An #dfn[assignment] gives a value to every variable, including intermediates.
A #dfn[proof system] supplies a setup procedure, a prover and a verifier for
proofs of knowledge of satisfying private inputs at given public inputs.
#dfn[Completeness] means honest proofs from satisfying assignments verify.
A #dfn[reference string] supplies public setup parameters generated once up to a
circuit size limit. Setup deterministically derives #dfn[verification key] bytes
from the circuit and the reference string. A #dfn[catalogue] stores precomputed
keys with the SHA-256 digest of each key.

Informally, #dfn[knowledge soundness] (KS) and #dfn[zero knowledge] (ZK)
have the meanings in #msec("sec-premises"). Under KS, an efficient extractor
can obtain satisfying private inputs from any efficient prover whose acceptance
probability exceeds the small soundness error. The extractor exists only in the
analysis. ZK permits efficient simulation
from satisfiable public inputs alone, perfectly, statistically or computationally.
Efficient observers learn no additional private information. #dfn[Input binding]
means the probability of accepting one proof under one key at distinct ordered
public inputs is negligible. #dfn[Cross-key binding] means that the probability
of accepting the same proof under two different keys is negligible. It covers
all keys the verifier component admits to the same verification procedure,
across registered backends and across derived and catalogued keys.

A #dfn[query template] replaces each constant in patterns, `VALUES` and
expressions and each `LIMIT` or `OFFSET` integer with a position. A #dfn[parameter]
fills a position. A term parameter supplies an RDF term and an index parameter
supplies an integer. A #dfn[capacity] is a fixed number of circuit positions
for credentials, quads per credential, rows per table or bytes per lexical form. A #dfn[slot] is a credential
position. The sequence C = (c₀,…,cₙ₋₁) occupies slots 0…n−1, with cᵢ in slot i.
The symbol mᵢ denotes the message word of the credential in slot i (@sec-circ-config).

A #dfn[cell] represents an RDF term or an unbound position in eight words
(@sec-circ-cells). A #dfn[table] is a sequence of rows of cells with one column per
variable, a counted prefix of live rows and zero padding. #dfn[Cell order] compares rows in table column order.
The first differing column decides the order. An unbound cell precedes a bound
cell. Bound cells compare by `enc` as an integer, then by `kind`, then by `scope`.
Credential and graph-name blank nodes have scope i+1 for slot i. Other terms
have scope zero.

A #dfn[plan] is a compiled template comprising an operator tree, entry capacities
and checks. Each compiled operator has one node specifying variables and output
row capacity. #dfn[Node order] is a fixed enumeration of the nodes.
A #dfn[scan] matches a pattern over the input dataset.
An #dfn[operator gadget] is a set of library constraints relating the input
and output tables of one SPARQL operator.
A #dfn[generator release] fixes the compiler and gadgets at one #cite("SPARQ-GENERATOR")
commit. The `plan` argument of `Derive` in #msec("sec-alg-create") is a different
object. This method defines no `Derive` operation.

Table 2 names the suites. Table 3 registers configurations K1, K2, K2P, K3 and K4.
For issuer policies, T denotes a trust-list reference, L denotes listed keys
and O denotes open issuers. C1–C11 are the conditions of the circuit relation
(@sec-circ-relation). A1–A11 are the assumptions in @sec-circ-trust.

== Conformance <sec-circ-conformance>

BCP 14 (#cite("RFC2119"), #cite("RFC8174")) applies only to uppercase MUST and
MUST NOT. The abstract, status, marked informative sections, figures, examples
and notes are informative. All other text is normative.

This method defines six product classes under #mreq("VCQ-MTH-9").

#table(
  columns: (1fr, 3.5fr),
  table.header([*Product*], [*Conformance*]),
  [Entry], [An entry conforms if it names the method IRI in Table 1 and satisfies #rref("CIRC-8") through #rref("CIRC-11"), #rref("CIRC-34") and, for ECDSA-RDFC, #rref("CIRC-42"). The verifier service that lists the entry is responsible for its conformance.],
  [Configuration], [This specification and its revisions register configurations in Table 3 under #rref("CIRC-29"), #rref("CIRC-35"), #rref("CIRC-36") and #rref("CIRC-47").],
  [Generator release], [The release satisfies #rref("CIRC-11"), #rref("CIRC-20"), #rref("CIRC-26"), #rref("CIRC-37") and, for ECDSA-RDFC, #rref("CIRC-43").],
  [Method proof], [Proof bytes conform for a request, a conforming entry and a statement x if `Verify` returns `ok` on those bytes whenever `B.Verify` runs.],
  [Prover], [A component of the holder service implements `Order`, `GraphName`, `Commit` and `Prove` under #rref("CIRC-1"), #rref("CIRC-21"), #rref("CIRC-24") and, for ECDSA-RDFC, #rref("CIRC-44").],
  [Verifier component], [A component of the verifier service implements `Verify` under #rref("CIRC-2").],
)

The prover and verifier component also implement `Supports`, `EstablishKey`,
`ResultKind`, `DecodeTrustList` and `EncodeResult`. Both satisfy #rref("CIRC-3"),
#rref("CIRC-31"), #rref("CIRC-45") and, when using a catalogue, the consumer
rule of #rref("CIRC-28"). Catalogue publishers satisfy #rref("CIRC-28") and
#rref("CIRC-45").

#rid("CIRC-1") For each request and entry on which its `Supports` and `EstablishKey` succeed, the prover
MUST return the prescribed `Prove` outcome (conforming method proof, refusal or unavailable).

#rid("CIRC-2") For each request and entry on which its `Supports` and `EstablishKey` succeed, the verifier
component MUST return the prescribed `Verify` outcome.

#rid("CIRC-3") Each implementation MUST declare which configurations it
implements (at least one), which releases it holds and whether
it supports each credential check, trust-list references, open issuers,
`long-objects` and `extended`. It MUST return the outcome of @sec-circ-supports
for those declared features.

= Data Model <sec-circ-data>

== Declaration <sec-circ-declaration>

A polynomial commitment fixes a polynomial for evaluation checks at selected
points. Kate–Zaverucha–Goldberg (#cite("KZG")) uses groups of a pairing-friendly
elliptic curve.

*Table 1. Method declaration under #mreq("VCQ-MTH-5")* (pointers import the cited rules)

#table(
  columns: (auto, 1fr, 3.8fr),
  table.header([*Row*], [*Item*], [*Value*]),
  [#decl("1")], [IRI], [#iri("urn:sparq:vcq:method:noir-query:v1")],
  [#decl("2")], [Proof], [The backend produces a ZK proof for one circuit per plan. Registered configurations use UltraHonk with KZG polynomial commitments over BN254 and a universal reference string (A1, @sec-circ-config).],
  [#decl("3")], [Verifier], [Anyone with the stored request, presentation and entry key can verify the proof (@sec-circ-verify). Service acceptance also uses trust decisions, a clock and a challenge store.],
  [#decl("4")], [Queries], [Queries use SPARQL 1.2 simple entailment and are subject to Table 4 and #rref("CIRC-6") (@sec-circ-queries).],
  [#decl("5")], [Kind], [Every supported mode gives an exact answer. The commitment is independent of the mode (@sec-circ-resultkind).],
  [#decl("6")], [Trust], [The method relies on A1–A11 (@sec-circ-trust) and on the challenge store assumption STORE for replay protection (@sec-circ-pq).],
  [#decl("7")], [Disclosures], [The verifier learns the proof length and the holder’s choices among permitted results. It also learns that the credentials and every table fit the limits. The value classes depend on the policy and mode (@sec-circ-learns, @sec-circ-link).],
  [#decl("8a")], [Compatibility], [The circuit reads the quads signed by the suite in Table 5 (@sec-circ-suites). The loader uses only the two #mreq("VCQ-DOC-3") protocol context copies including `https://www.w3.org/ns/credentials/v2`, with SHA-256 pins from #msec("sec-vocab-defs"). If a credential names any other context URL, loading and Obtain Credential Graph (#msec("sec-issuance-model")) both fail. This includes URLs in `@context`, nodes, scoped contexts and `@import`.],
  [#decl("8b")], [Dataset], [The dataset uses whole credentials in the holder's order. Graph names depend on the request digest and credential index. C5 enforces #mreq("VCQ-DAT-5") (@sec-circ-dataset, @sec-circ-relation).],
  [#decl("8c")], [Policy, mode], [Under Table 5 (@sec-circ-suites), K1, K2 and K2P support both modes for T and L and only revealed mode for O. K3 supports L in both modes. K4 supports L in hidden mode only.],
  [#decl("8d")], [Checks], [K1, K2 and K2P support holder binding, status, validity and freshness. K3 supports no checks. K4 supports only freshness. See #rref("CIRC-16") (@sec-circ-trustenc) and #rref("CIRC-19") (@sec-circ-checks).],
  [#decl("8e")], [Open limits], [`bounds`, `credentialQuadBounds` and `tableRowBounds` are open request limits. #rref("CIRC-10") sets capacities (@sec-circ-entry).],
  [#decl("9")], [#bid("verificationKey"), #bid("parameters")], [The entry contains derived or catalogued key bytes (@sec-circ-key) and the parameters in Table 6 (@sec-circ-entry).],
  [#decl("10")], [Fixed choices], [#rref("CIRC-5") fixes the rules for slices, `SAMPLE`, `REDUCED` and exact arithmetic, including totals and `AVG` (@sec-circ-queries).],
  [#decl("11")], [Public inputs], [The public inputs are ordered 32-byte big-endian words under #rref("CIRC-25") (@sec-circ-statement). Table 8 gives the binding for each field (@sec-circ-binding).],
  [#decl("12")], [Commitment], [In both modes, `D.Commit` takes a 32-byte salt and the ordered message words of whole credentials (@sec-circ-commit). Table 2 fixes the domains and the K2P salt residue.],
  [#decl("13")], [#bid("proofValue")], [The backend proof contains at most 65536 bytes (#rref("CIRC-12"), @sec-circ-proof).],
  [#decl("14")], [Issuance], [The circuit recomputes each signed message from all quads (@sec-circ-dataset) with #mrk("MRK-52") attestation for Merkle suites or the #rref("CIRC-43") check for ECDSA-RDFC (@sec-circ-rdfc).],
  [#decl("15")], [Possession], [Under A1 and the applicable assumptions in A3–A5, an extractor can obtain the prover’s private values satisfying C6 and C11, including hidden issuer signatures and required holder signatures. With holder binding, each in-scope key signed after request creation given a random challenge, binding of the request digest and holder message, and holder signature unforgeability (A2, #rref("CIRC-18"), @sec-circ-binding, #cite("ZKSPARQL-SECURITY")).],
  [#decl("16")], [Capabilities], [Table 13 identifies the entry points (@sec-circ-status). #cite("ZKSPARQL-IMPL") gives their capabilities.],
  [#decl("17")], [Soundness and completeness], [Assurance for service acceptance depends on the step (@sec-circ-soundness, #cite("ZKSPARQL-SECURITY")).],
  [#decl("18")], [Early limits], [#rref("CIRC-31") specifies when to enforce each limit (@sec-circ-verify).],
)

== Configurations <sec-circ-config>

#rid("CIRC-34") Each entry MUST name one S, one H and one B by identifier.
Together with the effective D, they MUST form a tuple in Table 3. The effective
D is the supplied `inProofHash` or the default in Table 6 (#mreq("VCQ-HASH-2")).
Use the effective D for comparison and compilation. The request digest covers the
entry as received. `Supports` MUST refuse entries that violate these rules,
including any with an unregistered D (#mreq("VCQ-HASH-3")).

`S.profile` and `S.identifier` are the issuance profile and identifier from
#msec("sec-profile-registry"). The `S.Open` constraints
hold exactly when m is the message word for the quads, private proof values
and key. They use H for quad cells and expose the covered
verification method and creation time. `S.SigVerify` expresses the suite's
signature verification as circuit constraints. `S.KeyValid` applies the suite's
key validity rule. `S.KeyBytes`, `S.KeyLeaf` and `S.KeyWord` map a key to
trust-list bytes, a field element for the trust leaf (#rref("CIRC-15")) and
a public word, respectively. For a credential c,
`S.Signed(c)` gives the signed message bytes. The #dfn[message word] m is
`S.Message(S.Signed(c))`. In revealed mode the verifier applies `S.Message`
to the record’s `signedMessage`. `S.Content` identifies content
independently of salt. Where present, `S.Holder` defines the holder signature
scheme, key encoding and verification constraints.

H maps 2…6 field elements to one. Its prime field order r exceeds 2¹²⁸ so
digest halves and domains fit. The cell functions of H supply term identity and hash, datatype
and language identifiers, key class and comparison key.
D has an identifier from #msec("sec-in-proof-hash"). `D.Digest` maps
bytes to 32 bytes. In the circuit, `D.Commit` maps exactly 32 salt bytes s and ordered
message words to 32 bytes. A commitment collision means equal outputs for different
pairs of #dfn[effective salt] (bytes or residue consumed per Table 2) and ordered words.

#mreq("VCQ-HASH-1") assigns D only the commitment and final 32 `EncodeResult`
words. Answers uses SHA-256 for the request and trust list. `EstablishKey` uses
SHA-256 for catalogue digests. S specifies hashes for signed messages and signatures.
H serves cells, set roots, trust leaves, holder messages, status digests and
the binding word (#rref("CIRC-25")). The release hashes the plan and B hashes the proof transcript.

B translates the release output into a circuit over the field of order r.
`B.DeriveKey(circuit)` returns key bytes. `B.Prove(circuit, assignment)` returns
proof bytes. `B.Verify(key, words, proof)` accepts or rejects the proof.
For proving and verification, #dfn[unreachable] means that contact failed
before execution began. #dfn[Failed to run] means that execution began and
ended without output.

#rid("CIRC-35") Components MUST have the properties stated in this paragraph
and the next. Each Table 2 row MUST state the assurance and source for each
property (#mreq("VCQ-MTH-6"), @sec-circ-trust). Issuer signatures and any holder signatures
resist chosen-message forgery (EUF-CMA, #msec("sec-premises")). Barring suite
hash collisions, signed bytes fix quads, verification method, creation time and
any covered key. Where the message omits the key, the C7 trust leaf binds it to
the verification method. With a secret uniform tree salt, the signed message hides
the quads in the suite model. H computes the same cell functions as S.
H and `D.Digest` resist collisions (finding distinct inputs with equal
outputs is infeasible).
Finding a commitment collision is infeasible. With a secret uniform single-use
salt, `D.Commit` hides the committed words.

Under #rref("CIRC-35"), B provides completeness, knowledge soundness, ZK,
input binding and cross-key binding. `B.Verify` preserves every public input
word and its position. It accepts proof bytes only if they encode exactly one complete
proof. Key derivation is deterministic for a given reference string.
Different circuits have distinct keys. Different choices of D have disjoint keys across
both establishment routes. Backends sharing a verification procedure have disjoint
keys and cross-key binding. Different procedures accept disjoint sets of proof bytes.

P denotes the field hash of #enc("ENC-9"). For a domain d and input bytes x,
`B_bytes(d,x)` denotes the byte hash `B(d,x)` from the same requirement.
The symbol ∥ denotes byte concatenation and word(a) encodes the field element a.
Eight-byte ASCII labels follow #enc("ENC-11"), Table 4 of #esec("sec-enc-labels").

For both MRK suites, Poseidon2 forms leaves and signed messages with the
member's `suite` value per #mrk("MRK-22"). `S.Message` returns the single word below r unchanged.
`S.KeyWord` is the #enc("ENC-10") term hash of the Multikey lexical form as `xsd:string`.
For a credential with k quads, the #mrk("MRK-35") content value is k followed
by the unsalted quad hashes q₁…qₖ in strictly increasing order.
Set v₀ = P(`MS26CONT`,k) and vⱼ = P(vⱼ₋₁,qⱼ) for j=1…k. `S.Content` is vₖ.
C5 compares (vₖ,0) within the suite.

For ECDSA-RDFC, c and d denote the configuration and document of @sec-circ-rdfc.

*Table 2. Components and assurance* (Each assurance is an assumption unless
the cell states a definition. #msec("sec-premises") defines premise names
such as CR-P2 and RF-P2. See #ssec("sec-sig-premises") for DLB/SA1 and HBP/SA2.)

#table(
  columns: (1.35fr, 3fr, 1.55fr),
  table.header([*Name and identifier*], [*Definition*], [*Assurance*]),
  [*S Schnorr-Merkle* #bid("schnorr-poseidon2-merkle-2026") #bid("vcq:MerkleRoot")],
  [The suite uses Baby Jubjub Schnorr (#sig("SIG-1")). `S.KeyBytes` encodes the key as R in #sig("SIG-2"). For key coordinates x,y, `S.KeyLeaf` returns H(`suite`,x,y). Holders use the same scheme with Multikey. Use extended #enc("ENC-5") for parameter and computed keys, #enc("ENC-5") through #enc("ENC-7") in the circuit subject to #rref("CIRC-6") and the legacy #enc("ENC-4") timezone only in leaves.],
  [A2 assumes DLB/SA1 (DL-BJJ, RF-P2) for both signatures, CR-P2 for the tree and message and CR-SHA256 for the configuration digest. Hiding assumes RF-P2 (A9/A10).],
  [*S ECDSA-RDFC* #bid("ecdsa-rdfc-2019") P-256 #bid("vcq:DataIntegrityRdfc")],
  [Apply #cite("VC-DI-ECDSA"), #cite("RDF-CANON") and #rref("CIRC-43"). The signed bytes, denoted by `signed`, are SHA-256(c) ∥ SHA-256(d) (#msec("sec-profile-rdfc") step 4). Split them into 31, 31 and 2 bytes and read unsigned big-endian integers a₁,a₂,a₃. The message word is `B_bytes`(`RDFCMSG1`,signed) = P(`RDFCMSG1`,64,a₁,a₂,a₃). `S.SigVerify` verifies (ρ,σ) on the signed bytes under #enc("ENC-14"). `S.KeyValid` tests its point condition and `S.KeyBytes` returns its compressed encoding. `S.KeyLeaf` and `S.KeyWord` both return `B_bytes`(`RDFCP256`,x ∥ y) for 32-byte big-endian coordinates. `S.Content` is SHA-256(d), the last 32 signed bytes. C5 compares successive unsigned 16-byte big-endian halves as words (#esec("sec-enc-poseidon")). All terms use extended #enc("ENC-5") and #enc("ENC-3"). The suite has no holder scheme.],
  [A2 assumes DL-P256, CR-SHA256 for signed bytes and CR-P2 for message and key words. C7 binds the key. The signed message offers no hiding.],
  [*S HBS-Merkle* #bid("lms-poseidon2-merkle-2026") #bid("vcq:MerkleRoot")],
  [The suite uses a stateful hash-based signature (HBS) built on Poseidon2. Use Schnorr-Merkle openings, signed bytes, message word, content and cells with this member's identifier and key. Apply #enc("ENC-5") timezones to #enc("ENC-3") and #enc("ENC-4") even in leaves. Decode the signature under #sig("SIG-4") and verify it under #sig("SIG-3"). Validate the key under #sig("SIG-6"). `S.KeyBytes` concatenates identifier I and root T, each in 32 big-endian bytes. `S.KeyLeaf` returns H(`suite`,I,T). The suite supports only hidden mode and has no holder scheme.],
  [A2 assumes HBP/SA2 and MA2/SA3 separation. A6 requires #sig("SIG-5"). Binding and hiding follow Schnorr-Merkle.],
  [*H Poseidon2 cells* #bid("urn:sparq:vcq:noir-query:poseidon2-cells:v1")],
  [The field order r is the BN254 group order. H equals P on 2…6 inputs. Use #enc("ENC-10") for identities, hashes and identifiers and #enc("ENC-3") for class and key with the suite profile and timezones.],
  [A2 assumes CR-P2 at all used arities. Cells agree by definition.],
  [*D SHA-256* #bid("urn:sparq:vcq:hash:sha-256")],
  [For input bytes x, the digest is SHA-256(x) and the commitment is SHA-256(t ∥ s ∥ m₀ ∥ … ∥ mₙ₋₁) per #cite("FIPS180-4"). The prefix t consists of the 11 ASCII bytes `NQ/SUITE/V1` followed by five zero bytes. The effective salt is s.],
  [A2 assumes CR-SHA256 for both. Hiding assumes RF-SHA256 (A9/A10).],
  [*D Poseidon2-BN254* #bid("urn:sparq:vcq:hash:poseidon2-bn254")],
  [The digest is word(`B_bytes`(`VCQDIGST`,x)). The commitment is word(P(`NQP2DSET`,s′,m₀,…,mₙ₋₁)) in slot order. The initial state includes the arity. To obtain the effective salt s′, read s as an unsigned big-endian integer and reduce it modulo r. Encode each canonical 32-byte output as one word per byte (Table 12, R3/R5).],
  [A2 assumes CR-P2 at the byte-hash arities and for the single field element committing to the residue and words. Hiding assumes RF-P2 on the effective salt (A9/A10).],
  [*B Noir* #bid("urn:sparq:noir:beta.21:bb:5.0.0-nightly.20260324")],
  [Compile Noir via `nargo 1.0.0-beta.21` to Abstract Circuit Intermediate Representation (ACIR) #cite("NOIR"). Use Barretenberg (`bb`) #bid("5.0.0-nightly.20260324") #cite("BARRETENBERG") with UltraHonk ZK, BN254 KZG, the `noir-recursive` target and the BN254 reference string retrieved by this version of `bb`. Take `vk` from `bb write_vk` and `proof` from `bb prove`. Run `bb verify` with concatenated words.],
  [A1 applies throughout.],
  [*B ACIR* #bid("urn:sparq:acir:bb:5.0.0-nightly.20260324")],
  [Emit ACIR directly. Use the same `bb` programs and proof system as the Noir backend.],
  [A1 applies throughout.],
)

A uniform 32-byte salt gives K2P over 253 bits of effective min-entropy and binding
covers the residue and ordered words (#cite("ZKSPARQL-SECURITY"), “Hash encodings and salt reduction”).

*Table 3. Registered configurations*

#table(
  columns: (auto, 1.3fr, 1fr, 1.4fr, auto),
  table.header([*Row*], [*S*], [*H*], [*D*], [*B*]),
  [K1], [Schnorr-Merkle], [Poseidon2 cells], [SHA-256], [Noir],
  [K2], [Schnorr-Merkle], [Poseidon2 cells], [SHA-256], [ACIR],
  [K3], [ECDSA-RDFC], [Poseidon2 cells], [SHA-256], [Noir],
  [K2P], [Schnorr-Merkle], [Poseidon2 cells], [Poseidon2-BN254], [ACIR],
  [K4], [HBS-Merkle], [Poseidon2 cells], [SHA-256], [Noir],
)

#rid("CIRC-36") A revision registers a component with a new Table 2 row and
a new identifier, and a configuration with a new Table 3 row. It MUST give
each new row’s interface, #rref("CIRC-35") evidence, Table 9 assessments or
differences from a registered configuration, and Table 5 rows. It MUST preserve
every prior definition in Tables 2 and 3 and the algorithms of @sec-circ-algorithms
for all registered configurations.

#rid("CIRC-47") If a revision registers a backend and claims a quantum property
that depends on it for a configuration in Table 9, Table 10 or the differences
under #rref("CIRC-36"), it MUST give evidence for all the following against
the quantum adversary.

- The backend provides knowledge soundness, input binding and cross-key binding.
- Distinct circuits have distinct keys.
- Different verifier procedures accept disjoint sets of proof encodings.
- Statistical ZK covers the whole proof in stored transcripts.

For that backend, `B.Verify` MUST take verifier data from the entry key and
proofs MUST meet #rref("CIRC-12").

#rid("CIRC-29") Each component identifier MUST denote exactly its row’s
definition, including backend programs, proof system variant and verifier target.
A change to an algorithm in @sec-circ-algorithms, the #rref("CIRC-26") relation
or a component interface MUST use a new method IRI (#mreq("VCQ-MTH-1")).
The following cases retain the method IRI.

- A new configuration’s suite specializes algorithm steps or instantiates
  relation conditions while all prior configurations retain their algorithms,
  interfaces and conditions.
- An interface gains a member defined from existing members for every prior
  configuration without changing its operations, encodings or acceptance conditions.
  Adding D used SHA-256 for K1, K2 and K3.
- A configuration differing only in D takes a new Table 3 row and a distinct key
  (#rref("CIRC-35"), #rref("CIRC-45")).

A new generator release takes a new `generator` value and MUST preserve the
condition for `Verify` to return `ok`.

== Supported queries and results <sec-circ-queries>

#rid("CIRC-4") `Supports` MUST admit only #cite("SPARQL12-QUERY") SELECT or ASK
within Table 4 and plans with at most 256 nodes, 1024 parameters and 16 variables
per table.

*Table 4. Query fragment*

#table(
  columns: (1fr, 4fr),
  table.header([*Group*], [*Allowed forms and restrictions*]),
  [Patterns], [Allow basic graph patterns (IRIs, literals and variables), groups, joins, `OPTIONAL` including filter conditions, `UNION`, `MINUS`, `FILTER`, `GRAPH` with an IRI or variable, `VALUES` with up to `bounds.rowsPerTable` rows per block and subqueries. `BIND` assigns a variable, constant term or boolean expression to a variable new in the group. Subqueries, `OPTIONAL` and `EXISTS` reading outside bindings require successful compilation by the named release. Exclude correlated aggregates. `Supports` step 8 refuses unsupported forms as `other`.],
  [Paths], [Allow inverse, sequence, alternative, `+`, `*`, `?` and nonempty negated property sets. Exclude nullable sequence steps, `+`, `*` or `?` on paths matching the empty path and paths in `EXISTS` irreducible to triple patterns.],
  [Aggregation], [Allow `GROUP BY` on variables and `HAVING` comparing an aggregate with a numeric constant. Allow `COUNT(*)` and `COUNT`, `SUM`, `AVG`, `MIN`, `MAX` or `SAMPLE` of a variable, each also with `DISTINCT`.],
  [Modifiers], [Allow projection, `DISTINCT`, `REDUCED` per #rref("CIRC-5"), and `LIMIT` and `OFFSET` integers below 2³². Allow `ORDER BY` only on the outermost SELECT without `LIMIT` or `OFFSET`. Use projected variables in the forms `?v`, `ASC(?v)` and `DESC(?v)`.],
  [Expressions], [Allow `=`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`, `!`, `IN` or `NOT IN` with ≤16 constants, `EXISTS` or `NOT EXISTS` as filters, and `+`, `-`, `*` on `xsd:integer` and `xsd:decimal`. Refuse other functions and casts by name or IRI, including `BOUND`, `IF`, `COALESCE` and `sameTerm`.],
  [Value comparison], [Allow `xsd:integer` and its built-in derived types, `xsd:decimal`, `xsd:boolean`, `xsd:string`, `xsd:date` and `xsd:dateTime`.],
  [Constants], [At every nesting level in patterns, `VALUES` and expressions, allow only IRIs or literals without base direction. Strings fit #enc("ENC-2"). Terms are representable under #enc("ENC-1") and #rref("CIRC-30"). Identity follows #cite("RDF12-CONCEPTS").],
)

Under #rref("CIRC-26"), an #dfn[evaluation] applies the full algebra once and
makes one choice at each permitted ambiguity (Definition 2 in #msec("sec-answers")).
Use the implicit timezone `Z` and the `xsd:date` extension.
Evaluate applicable expressions fully for each solution, including both operands of
`&&` and `||` and all membership alternatives. `GRAPH ?g` ranges over credential
graphs and `vcq:verifiedIssuers`. Join, `DISTINCT`, grouping, `MINUS` and `VALUES`
test RDF equality by (`enc`, `kind`, `scope`). Ordering operators use the named SPARQL ordering, including its errors.

For value comparisons under #rref("CIRC-26"), test #rref("CIRC-6") refusals
first. Otherwise apply #mreq("VCQ-ANS-7").
For `=`, `!=`, `IN` and `NOT IN` the #dfn[supported datatypes] are the Table 4 types plus `rdf:langString`,
excluding `xsd:float` and `xsd:double`. Membership uses value `=` with SPARQL
error propagation. On distinct literal terms `sameValue` returns an error for
ill-typed or unrecognized literals. Supported well-typed literals compare
equal exactly when their values agree. Strings, booleans, numbers, each
temporal type and language strings occupy disjoint value spaces.

#rid("CIRC-5") Evaluations MUST follow #mreq("VCQ-ANS-4") with these fixed choices.

- Apply `REDUCED` as `DISTINCT` before the same-level slice (selection by
  `LIMIT` or `OFFSET`), including subqueries.
- Slice each SELECT, even inside ASK, in cell order on its `vars`. Use projection
  order, or in-scope variables by code point for `SELECT *`. Order blank nodes
  by identity and scope.
- For ASK, apply `LIMIT` and `OFFSET` to the number of solutions. The answer
  is true if and only if at least one solution remains.
- Compute integer and decimal sums, differences, products, `SUM` and `AVG` totals
  and `AVG` quotients exactly. Test #rref("CIRC-6") before forming terms.
  Nonterminating quotients exceed 18 fractional digits and stop evaluation without
  a result.
- `SAMPLE` takes the group's first non-error variable value in cell order.
  If none exists, the result is unbound.

#rid("CIRC-6") The closed list under #mreq("VCQ-ANS-6") comprises admission and
evaluation cases. Each condition in #rref("CIRC-23"), #rref("CIRC-32") or
#rref("CIRC-44") is an admission case. There are exactly
two other admission cases. One occurs when two credentials have the same root
`cred:issuer` IRI and equal `S.Content` values. The other occurs under open
issuers when C is nonempty and its trust leaves (#rref("CIRC-15")) have no
canonical set root (#rref("CIRC-14")).
`Prove` MUST refuse an admission case as `not provable`.
It MUST apply `Prove` step 3 (@sec-circ-prove) to the eight evaluation cases
below. These are the query cases of #mreq("VCQ-ANS-6"), tested separately
for each #rref("CIRC-5") evaluation.
It MUST NOT substitute a boolean or an error for a case.
Only evaluation cases enter C10 (@sec-circ-relation).

+ A comparison or arithmetic operand has type `xsd:double` or `xsd:float`.
+ A numeric operand, an arithmetic result, a numeric aggregate result or a
  running total for `SUM` or `AVG` exceeds a numeric limit. A value v exceeds
  a limit if `|v|·10¹⁸ ≥ 2¹¹²` or v has more than 18 fractional digits.
  For each group, apply any aggregate `DISTINCT`, start at zero, add the selected
  values one at a time in ascending cell order and test each total.
+ A well-typed Table 4 comparison literal has unrepresentable class `0x7F`
  (#esec("sec-enc-key-classes")).
+ The operands are an `xsd:date` and an `xsd:dateTime` literal, or two temporal
  literals of which only one has a timezone.
+ `<`, `<=`, `>`, `>=`, `MIN` or `MAX` orders a language string or class `0x07`
  `xsd:string` (over 30 UTF-8 bytes or containing U+0000). Outer `ORDER BY` uses
  full projected values in Check Result (#msec("sec-alg-result")).
+ A #dfn[value read] (lexical interpretation for value comparison, arithmetic
  or aggregation) encounters a dataset literal beyond Table 7's read limit,
  directly or through a solution. Join, `DISTINCT` and grouping propagate dataset
  origin from any contributor. Slicing propagates it from any input tied with
  a retained row in cell order. `MIN`, `MAX` and `SAMPLE` preserve terms.
  A later read through any variable inherits origin if any aggregate input
  supplies that RDF term from the dataset (#enc("ENC-8")). Query constants
  use cells derived by the verifier. Only numeric bounds apply to the results
  of arithmetic, `COUNT`, `SUM` and `AVG`, regardless of storage. Final bindings
  computed by the verifier are exempt from the read limit. Leaves and term
  identity use the capacity of the position. Copying or comparing cells
  reads no lexical bytes.
+ An operator table would exceed the request row limit.
+ Join, `DISTINCT`, grouping, `MINUS` or `VALUES` compares different RDF terms with
  identical (`enc`, `kind`, `scope`).

== Issuance profiles, issuer policy, signature modes <sec-circ-suites>

Table 5 follows #msec("sec-profile-registry") and #mreq("VCQ-MTH-8").
The E codes identify entry points in Table 13 and the V codes identify tests
in Table 11. The implementations and tests use the repository formats at the
commits in #cite("ZKSPARQL-IMPL"). Pending marks work under review at that commit that neither the specification
nor that code establishes.
A dash marks unsupported combinations.

*Table 5. Compatibility and repository coverage*

#{
  set text(size: 9pt)
  table(
    columns: (2.2fr, 2fr, 1.6fr, 1.3fr, auto),
    inset: 4pt,
    table.header([*Profile and identifier*], [*Specified policies and modes*], [*Implementation*], [*Tests*], [*Note*]),
    [#bid("vcq:MerkleRoot") #bid("schnorr-poseidon2-merkle-2026")], [K1, K2, K2P (T and L hidden or revealed, O revealed only)], [Yes E1,E3,E4,E5], [V1,V4,V5], [1],
    [#bid("vcq:MerkleRoot") #bid("schnorr-poseidon2-merkle-pos-2026")], [No (extension) —], [Pending `966c30a83`], [None], [2],
    [#bid("vcq:MerkleRoot") #bid("eddsa-sha256-merkle-2026")], [No —], [No], [None], [3],
    [#bid("vcq:MerkleRoot") #bid("eddsa-sha256-merkle-salted-2026")], [No —], [No], [None], [3],
    [#bid("vcq:MerkleRoot") #bid("mldsa44-sha256-merkle-2026")], [No —], [No], [None], [3],
    [#bid("vcq:MerkleRoot") #bid("lms-poseidon2-merkle-2026")], [K4 (L hidden only)], [Yes E6 since `9e28048d8`], [V16], [10],
    [#bid("vcq:MerkleRoot") #bid("mldsa44-poseidon2-merkle-2026")], [No —], [Yes since `9e28048d8`], [V16 shared checks], [11],
    [#bid("vcq:DataIntegrityRdfc") #bid("ecdsa-rdfc-2019") P-256], [K3 (L hidden or revealed)], [Yes E2,E4 since `4ec3a3c5b122`], [V17], [4],
    [#bid("vcq:DataIntegrityRdfc") #bid("ecdsa-rdfc-2019") P-384], [No —], [No], [None], [5],
    [#bid("vcq:DataIntegrityRdfc") #bid("eddsa-rdfc-2022")], [No —], [No], [None], [5],
    [#bid("vcq:DataIntegrityJcs") #bid("eddsa-jcs-2022")], [No —], [No], [None], [6],
    [#bid("vcq:Columns") #bid("schnorr-poseidon2-columns-v1")], [No —], [No], [None], [12],
    [#bid("vcq:DataIntegritySd") #bid("ecdsa-sd-2023")], [No —], [No], [None], [7],
    [#bid("vcq:DataIntegritySd") #bid("bbs-2023")], [No —], [No], [None], [7],
    [#bid("vcq:JoseCose") `EdDSA`], [No —], [No], [None], [8],
    [#bid("vcq:JoseCose") `ES256`], [No —], [No], [None], [8],
    [#bid("vcq:JoseCose") `ES384`], [No —], [No], [None], [8],
    [#bid("vcq:VcSdJwt") reserved], [No —], [No], [None], [9],
    [#bid("vcq:SdJwtVc") reserved], [No —], [No], [None], [9],
  )
}

#note[
  + K1, K2 and K2P support all four checks (#cite("ZKSPARQL-IMPL")).
  + Indexed reads follow @sec-circ-opened.
  + These suites would need SHA-256 leaf and tree constraints, authenticated cells, a derived word for digests that can equal or exceed r and constraints for hidden Ed25519 or ML-DSA-44 signatures.
  + K3 parses d, checks c, hashes both and constrains hidden signatures (@sec-circ-rdfc). It supports no checks.
  + These profiles need K3 adapted to SHA-384, 96 signed bytes and P-384 or to Ed25519 (#cite("VC-DI-EDDSA")).
  + EdDSA-JCS needs the EdDSA-RDFC adaptation with JSON Canonicalization Scheme hashes (#msec("sec-profile-jcs")) and constrained JSON-LD conversion.
  + #cite("VC-DI-ECDSA") and #cite("VC-DI-BBS") views (#msec("sec-profile-sd")) need derived-graph authentication under the derived proof, contained-only answers (#mreq("VCQ-ANS-2")) and `inputCommitment` refusal (#mreq("VCQ-ANS-3")).
  + #cite("VC-JOSE-COSE") `application/vc+jwt` and `application/vc+cose` need JSON Web Signature input or COSE #link("https://www.rfc-editor.org/rfc/rfc9052#section-4.4")[`Sig_structure`] hashing, constrained payload decoding and conversion, and hidden signature checks.
  + The profiles reserved by #mreq("VCQ-ISS-3") first need conversion and an issuance link (#mreq("VCQ-ISS-4")). The requirements in note 8 then apply.
  + K4 supports only the freshness check. Its issuer records one-time key usage (#sig("SIG-5")).
  + The revealed ML-DSA-44/Poseidon2 suite in #cite("ZKSPARQL-IMPL") lacks MRK registration and needs an encoding for listed keys under #msec("sec-alg-records").
  + #cite("ZK-COLUMNAR-CREDENTIALS") needs the #link("../zk-columnar-credentials/#req-col-16")[COL-16] message authenticated under the #link("../zk-columnar-credentials/#req-col-17")[COL-17] challenge, #link("../zk-columnar-credentials/#req-col-25")[COL-25] through #link("../zk-columnar-credentials/#req-col-30")[COL-30] page openings bound to C9 and #link("../zk-columnar-credentials/#req-col-31")[COL-31] issuer/graph digest pairs for C5.
]

#rid("CIRC-7") Every authorization entry that an operation reads MUST have a
key that passes `S.KeyValid`. Its IRIs MUST meet the length limit of #enc("ENC-2").
The issuer root MUST take at most 16 entries and, except under O, at least one.

#rid("CIRC-46") For K4, `Supports` MUST refuse `holderBinding`, `statusPolicy`
or `validityTime` as `credential check`. It MUST refuse with the reason
`other` if the request uses a trust-list reference or open issuers, or if
`signatureMode` omits hidden mode. `ResultKind` MUST return an error for revealed
mode. C1 MUST require the #rref("CIRC-25") signature-mode word to equal 1.

== Proof method entry <sec-circ-entry>

#rid("CIRC-8") `verificationKey` MUST equal `B.DeriveKey` on the circuit generated
by the `parameters.generator` release for the entry plan and configuration.

#rid("CIRC-9") `parameters` MUST be a #cite("RFC8259") JSON object with exactly
the required and selected optional members of Table 6.

*Table 6. Entry parameters* (required unless marked optional)

#table(
  columns: (1.45fr, 0.85fr, 2.8fr),
  table.header([*Member*], [*Type*], [*Value*]),
  [`inputSuite`], [String], [S identifier],
  [`hash`], [String], [H identifier],
  [`inProofHash`], [String], [This optional identifier for D defaults to #iri("urn:sparq:vcq:hash:sha-256").],
  [`backend`], [String], [B identifier],
  [`generator`], [String], [Release commit in 40 lowercase hexadecimal digits],
  [`planHash`], [String], [Encode the 32-byte plan hash per #mreq("VCQ-DOC-8").],
  [`bounds`], [Object], [Include `credentials`, `quadsPerCredential` and `rowsPerTable`. Include `documentBytes` and `configBytes` if and only if the suite is ECDSA-RDFC. All values are positive integers. No other members are allowed.],
  [#bid("credentialQuadBounds")], [Integer array], [The array gives a quad limit for each of the first `bounds.credentials` slots in order. Each limit is between 1 and `bounds.quadsPerCredential` inclusive.],
  [#bid("tableRowBounds")], [Integer array], [This optional array gives one table row limit per node in node order. Choose from the #rref("CIRC-10") row limits up to `bounds.rowsPerTable`. Each defaults to `bounds.rowsPerTable`.],
  [#bid("openingProfile")], [String], [ECDSA-RDFC requires `ecdsa-rdfc-2019` (#rref("CIRC-42")). Otherwise this optional string selects `solid` (default), `long-objects` or `extended`.],
  [#bid("envelopeFeatures")], [Integer], [Add the values of the requested checks. Use 1 for holder binding, 2 for status, 4 for validity and 8 for freshness.],
)

#rid("CIRC-10") Each capacity MUST equal the smallest listed value that meets
or exceeds the request limit. Choose from 1, 2 or 4 credentials, 4, 8, 16 or
64 quads per credential and 2, 4, 8, 16 or 32 rows per table. `Supports`
MUST refuse a request limit above the largest listed value for that capacity.
Slots with indices from `bounds.credentials` up to but excluding the credential
capacity stay empty and have a capacity of four quads each.

The subject or predicate column counts the bytes of an IRI or, for a subject,
of a canonical blank node label. The object column counts the bytes of an IRI,
a canonical blank node label or a literal's lexical form. Every profile allows
32 bytes for the creation time and 32 bytes for each value read of a dataset literal.

*Table 7. Opening capacities in UTF-8 bytes*

#table(
  columns: (1.4fr, 1fr, auto, 1.25fr, 1fr, 1fr),
  table.header([*Profile*], [*Subject or predicate*], [*Object*], [*Verification method IRI*], [*Datatype IRI*], [*Language tag*]),
  [`solid`], [64], [65], [32], [41], [1],
  [#bid("long-objects")], [64], [137], [32], [41], [1],
  [`extended`], [128], [160], [128], [41], [1],
  [#bid("ecdsa-rdfc-2019")], [64], [65], [128], [53], [16],
)

=== Generator release and plan hash <sec-circ-backends>

#rid("CIRC-11") The release MUST compute the plan hash by applying #cite("BLAKE3")
to its canonical plan bytes. For a fixed release, B and D, equal bytes MUST give
the same circuit. The bytes MUST cover all of the following.

- Include node wiring, variables, row capacities and the release function (@sec-circ-post).
- Include parameter kinds and each expression constant’s class (IRI or blank
  node, numeric, date, date-time, boolean, string or other literal).
- Include credential, quad and row capacities, each slot’s quad capacity and
  the profile’s byte capacities. For K3 include `documentBytes` and `configBytes`.
- Include `envelopeFeatures` and the identifiers of S and H.

The configuration selects B and D separately from the plan bytes. The key distinguishes them.

#rid("CIRC-20") For the same query, parameters and checks the release MUST
produce the same plan interface (the output of @sec-circ-compile), canonical
bytes and circuit across runs and platforms. The nodes, wiring, variables
and node order MUST remain identical with or without `tableRowBounds` and
for every value. Compute row capacities from each compilation’s own limits.

The verifier service prepares the entry under #rref("CIRC-8").

+ Choose a configuration, a release and limits. Check the plan-independent
  rules of #rref("CIRC-9") and #rref("CIRC-10") except for the presence of `planHash`.
+ To set per-node limits, run Compile Plan (@sec-circ-compile) on the query,
  parameters and checks without `tableRowBounds`. Check #rref("CIRC-4") and
  read the node order.
+ Run Compile Plan with the chosen limits. Check #rref("CIRC-4") and the
  length of `tableRowBounds` if supplied. Derive the key and insert the plan
  hash and key into the entry.

== Proof representation <sec-circ-proof>

#rid("CIRC-12") `proofValue` (#msec("sec-presentation-proof")) MUST encode
`B.Prove` output for the entry circuit under #mreq("VCQ-DOC-8"). The proof
MUST contain at most 65536 decoded bytes. Revealed records (#msec("sec-revealed-records"), #mreq("VCQ-PRE-7"))
carry `S.Signed` as `signedMessage` and suite signature bytes as `signatureValue`.

== Method-specific encodings <sec-circ-encodings>

Encodings use the components the entry selects, zero-based indices and unsigned
integers unless a signed range is stated.

=== Cells <sec-circ-cells>

#rid("CIRC-30") Each cell MUST contain eight words in order
(`bound`, `kind`, `enc`, `keyClass`, `key`, `dt`, `lang`, `scope`). For a term t in slot i, set `bound`
to 1, `kind` to 1 for an IRI, 2 for a blank node or 3 for a literal, and `enc`
to the term identity id(t).
For literals, `keyClass`, `key`, `dt` and `lang` give the class, integer comparison
key k(t), datatype identifier and language identifier, respectively (#enc("ENC-3"),
#enc("ENC-10")). For other terms these four words are zero.
Use the scope from @sec-circ-terms for credentials and zero for term parameters. Unbound cells contain eight zeros.

#rid("CIRC-13") A public result cell MUST use the term parameter encoding with
`keyClass` and `key` set to zero. A blank node whose label consists of `b`
followed by a decimal index j MUST have the cell (1,2,j+1,0,0,0,0,0).
This rule also applies to blank nodes used as graph names.

=== Canonical set root <sec-circ-setroot>

#rid("CIRC-14") Components MUST compute canonical set roots and depths as follows.

+ Fail if the set is empty or any member lies outside 1…r−1.
+ Sort the distinct integers in ascending order.
+ Append zeros until the length reaches the smallest sufficient power of two, 2ᵈ.
+ Replace adjacent pairs from the left by H(left,right) until one remains.
+ Fail if the final value is zero. Otherwise return it as the root with depth d.

The #dfn[membership path] for sorted position j consists of its d siblings in
bottom-up order. At level ℓ put the running value on the left if bit ℓ of j
is zero and on the right otherwise. The circuit provides four levels.
The siblings and index bits at levels d and above are zero.

=== Authorization set and trust list <sec-circ-trustenc>

#rid("CIRC-15") The #dfn[issuer root] MUST be the canonical set root (#rref("CIRC-14"))
of the trust leaves of all authorization entries that admit S. For an issuer,
verification method and key K, the #dfn[trust leaf] MUST be
H(`VCQ_EKEY`,e₁,e₂,S.KeyLeaf(K),e₃). To obtain e₁, e₂ and e₃ respectively,
compute the term hashes of the issuer IRI, the verification method IRI and
`https://w3id.org/security#assertionMethod`.
An entry admits S if and only if its profiles (#msec("sec-alg-policy")) include `S.profile`
and, for cryptosuite identifiers, the request's `cryptosuite` lists `S.identifier`
(#mreq("VCQ-REQ-12")). O uses revealed (`issuer`, `verificationMethod.id`, key)
triples. Under O with no records, use root 1 and depth 0 without computing a set root.

#rid("CIRC-16") A trust list MUST be a UTF-8 JSON array of 1…16 distinct
entries with a total size of at most 8192 bytes. Each entry MUST be an array of
three strings in order. The first two are the absolute IRIs of the issuer
and the verification method, respectively. The third encodes the `S.KeyBytes`
of a key that passes `S.KeyValid`, using two lowercase hexadecimal digits per byte.

=== Credential checks <sec-circ-checks>

#rid("CIRC-17") Times MUST be encoded as milliseconds from `1970-01-01T00:00:00Z`.
`Supports` MUST refuse `validityTime` or `earliestCreated` if either includes
fractional milliseconds or falls outside 0…2⁶³−1. Credential times use signed
64-bit milliseconds.

#rid("CIRC-18") Under #mreq("VCQ-CHK-3"), the `sec:publicKeyMultibase` object
MUST be a `sec:multibase` literal whose lexical form encodes an `S.Holder` key
as a Multikey. The holder signature MUST be an `S.Holder` signature by that key
over the holder message H(`VCQ_EHOL`,h₁,h₀). Interpret the first and last 16 bytes of the request digest
as unsigned big-endian integers h₁ and h₀ (#esec("sec-enc-poseidon")).
`Supports` MUST treat `holderBinding.issuer` as a set, ignoring order and repeats
(#mreq("VCQ-REQ-21")). It MUST refuse holder binding in any of these cases.

- The set contains more than four issuers.
- An issuer IRI exceeds the #enc("ENC-2") length limit.
- Two distinct IRIs in the set have equal term hashes.
- The profile’s object capacity is too small for the Multikey encoding of an
  `S.Holder` key, as with `solid`.

#rid("CIRC-19") For #mreq("VCQ-CHK-4") the verifier service MUST check that
each snapshot has a single purpose before adding its digest to a request listing
this method. It MUST NOT list this method for policies needing multi-purpose
snapshots. The service checks the length required by #cite("VC-BITSTRING-STATUS-LIST")
under #mreq("VCQ-CHK-6").
`statusPolicy` MUST list at most 16 digests. `Supports` MUST refuse any digest
that equals zero or is greater than or equal to r.

+ Take eₗ as the term hash of the status list credential URL as an IRI and
  eₚ as the term hash of the purpose as `xsd:string`. For bit count 1 ≤ b < 2³²
  take the least d with b ≤ 2ᵈ.
+ Number the bits βⱼ from zero at the left (#cite("VC-BITSTRING-STATUS-LIST")). For
  j < b form leaves H(`VCQ_ESLF`,βⱼ,0). Append zero leaves to reach 2ᵈ leaves.
  Combine adjacent pairs with H(left,right) until the root t remains.
  The snapshot digest MUST be the word of H(`VCQ_ESNP`,eₗ,eₚ,b,d,t).
+ For an entry at index j, the circuit takes b, d, t and 32 siblings as
  private inputs. Require j < b.
  Recompute t from the zero-bit leaf using the first d siblings oriented per
  #rref("CIRC-14"). Require all later siblings to be zero. Compute the digest with
  the entry’s URL and purpose and prove membership by a path to the accepted digest root.

#rid("CIRC-32") `Prove` MUST refuse a credential in any of these cases.

- The request has `statusPolicy` and the root has multiple `cred:credentialStatus` entries.
- The request has `holderBinding`, the credential is in scope and its key uses
  a scheme other than `S.Holder`.
- A requested check reads a time outside the #rref("CIRC-17") range or with fractional milliseconds.

When a requested check needs a Merkle creation instant (#mreq("VCQ-CHK-7")
without `cred:validFrom` or #mreq("VCQ-CHK-8")), `Prove` MUST refuse the
credential unless `created` is present and passes the #enc("ENC-5") key check
with class `0x03`. The circuit reads the instant only through the key (#mrk("MRK-52")).
For a representable time that fails a check, `Prove` refuses at step 5 under C11.

= Algorithms <sec-circ-algorithms>

Apply #msec("sec-operations"), #mreq("VCQ-MTH-2") and #msec("sec-alg-conventions").
Each operation takes the stored `request` and selected `entry` as its first
two arguments, already parsed under #msec("sec-alg-validate").
Table 7 of Answers specifies the additional inputs. Let h be the 32-byte request
digest (#msec("sec-alg-digest")). Execute the steps in order. The calling step
determines the outcome of an internal failure. R1–R6 identify the vector sets
in Table 12.

The procedure names Create (#msec("sec-alg-create")), Check Result
(#msec("sec-alg-result")), Admit Proof Method Entry (#msec("sec-alg-admit"))
and Resolve Issuer Policy (#msec("sec-alg-policy")) refer to Answers.
Answers also defines Build Input Dataset (#msec("sec-alg-dataset")), Obtain
Credential Graph (#msec("sec-issuance-model")), Convert Payload
(#msec("sec-conversion")), Verify Answer Presentation (#msec("sec-alg-verify"))
and Accept (#cite("ZKSPARQL-ANSWERS")).

== Compile Plan <sec-circ-compile>

Compile Plan (R2) takes `request.query`, `entry.parameters` and requested checks
or the preparation inputs of @sec-circ-backends.

+ Remove `planHash` and supply the effective `inProofHash`.
+ Run the `generator` compiler on the query, adjusted parameters and checks.
  Refuse if the compiler refuses, if a derived term parameter lacks a
  #rref("CIRC-30") cell under the Table 4 rules for constants or if an index
  parameter i falls outside 0 ≤ i < r.
+ Return the plan hash, the nodes in node order with their row capacities,
  the query form (SELECT or ASK) and the ordered (kind, value) parameters.
  Include one term per constant, an index per `LIMIT` or `OFFSET` integer
  and any further parameters the compiler derives from the query. For SELECT, also return these values.
  - Return the released, proved and computed columns (@sec-circ-post).
  - Return the duplicate flag, set exactly for outermost `DISTINCT` or `REDUCED`.
  - Return the result capacity m, the row capacity of the node supplying proved
    rows. Its table holds one row per solution occurrence even without proved columns.

=== The release function <sec-circ-post>

#rid("CIRC-37") The plan interface MUST agree with the release function `post(Q)`
fixed by SELECT query Q. Let V be the variables projected by the outermost SELECT.
Let E be the #cite("SPARQL12-QUERY") §18 algebra expression at `ToList`, before
`OrderBy`, `Project`, `Distinct`, `Reduced` and `Slice`. Find the longest final run of
`Extend` steps in E satisfying both conditions below. Let P₀ be the base
expression of this possibly empty run.

- Each step binds a variable of V outside the `ORDER BY` keys to a constant
  term, a variable or a boolean expression.
- Every variable read belongs to V and is either in scope in P₀ or the target
  of an earlier step in the run.

The released variables form the canonical `vars` list (#msec("sec-canonical-result")). Computed columns pair
the run's variables with their expressions. Proved columns are the remaining
variables in `vars` order. In the context of SELECT results, T denotes the
multiset of solutions restricted to the proved columns. C10 proves T.
To apply `post(Q)`, the verifier extends each solution of T in run order,
leaving targets unbound on error, and produces canonical results. When the duplicate
flag is set, T contains each solution exactly once.

#note[In `SELECT ?x ?y WHERE { VALUES ?x { 1 UNDEF } BIND(?x AS ?y) }`,
`?x` is proved and `?y` computed. The `UNDEF` row binds neither despite `?x`
being in scope.]

== Supports <sec-circ-supports>

`Supports` (R1) takes no additional input. Admit Proof Method Entry maps the
refusal reason `credential check` to `UNSUPPORTED_CREDENTIAL_CHECK_ERROR` and
the default reason `other` to `PROOF_METHOD_NOT_ADMITTED_ERROR`.

+ If `entry.parameters.inputSuite` names ECDSA-RDFC, first refuse any credential check as
  `credential check`, then refuse any violation of #rref("CIRC-42") as `other`.
  If it names HBS-Merkle, apply #rref("CIRC-46") with its stated reasons.
+ Refuse if #rref("CIRC-34") fails, if a plan-independent rule of
  #rref("CIRC-9") or #rref("CIRC-10") is violated or if the configuration,
  release or opening profile is unsupported.
+ Refuse unless some trust requirement names `S.profile` in `securingMechanism`
  (#mreq("VCQ-REQ-11")) and the implementation supports the policy form.
  Where cryptosuite identifiers apply, also refuse unless the request's
  `cryptosuite` lists `S.identifier`.
+ Refuse if `signatureMode` offers neither hidden nor revealed mode, or if
  O applies and it omits revealed mode.
+ For L, refuse if the entries used by #rref("CIRC-15") violate #rref("CIRC-7")
  or the issuer root cannot be computed.
+ Refuse as `credential check` if a requested check is unsupported, if a value
  violates #rref("CIRC-17"), #rref("CIRC-18") or #rref("CIRC-19"), or if the
  request has `statusPolicy` and its accepted digests lack a canonical set root.
+ Refuse an ASK query if `maxResultSize` is zero.
+ Refuse a query outside Table 4. Run Compile Plan. Refuse if compilation fails,
  if the plan exceeds a #rref("CIRC-4") limit or if a supplied `tableRowBounds`
  array has a length different from the node count.
+ Return `ok`.

== ResultKind <sec-circ-resultkind>

`ResultKind` (R1) takes a signature mode IRI for Create and Check Result.

+ Return the exact answer kind for revealed mode except in K4, or for hidden mode under T or L.
+ Otherwise return an error. Check Result raises `SIGNATURE_MODE_ERROR`.

== EstablishKey <sec-circ-key>

`EstablishKey` (R2) takes no additional input. Errors cause `VERIFICATION_KEY_MISMATCH_ERROR`
in Admit Proof Method Entry.

+ Run Compile Plan. Return an error if it refuses or the hash differs from `planHash`.
+ Obtain the key by derivation or catalogue lookup. For derivation, generate
  the circuit with the release and run `B.DeriveKey`. For lookup, retrieve
  the key from a trusted catalogue by (`generator`, effective configuration,
  plan hash) and compare the SHA-256 digest of the key with the stored digest.
  Return an error if the digests differ or neither route completes.
+ Return an error unless the key bytes equal `entry.verificationKey`.
+ Apply #rref("CIRC-45") to any catalogue held.
+ Return `ok`.

#rid("CIRC-28") For each (`generator`, effective configuration, plan hash)
tuple they list, publishers MUST supply the key that the derivation route
outputs. Consumers MUST use only catalogues whose publishers they trust to do so.

#rid("CIRC-45") A catalogue MUST list each key under exactly one configuration.
`EstablishKey` MUST return an error if a held catalogue lists the key under a
configuration different from the entry's.

== DecodeTrustList <sec-circ-decode>

`DecodeTrustList` (R4) takes list bytes. Errors cause `ISSUER_POLICY_ERROR` in Resolve Issuer Policy.

+ Return an error if the list exceeds 8192 bytes.
+ Decode UTF-8 then JSON. Return an error immediately on failure or at the start of a 17th entry.
+ Return an error if the list violates #rref("CIRC-16") or the issuer root cannot be
  computed from the entries that admit the suite under #rref("CIRC-15").
+ Return all (issuer, verification method, key) triples as the authorization
  set. Give each entry the profiles in the trust requirement’s `securingMechanism`.

== Order, GraphName and the issuance link <sec-circ-dataset>

#rid("CIRC-21") At Create step 4, an entry and mode are supported only when
every selected credential matches `S.profile` and `S.identifier`. The holder
service MUST supply only matching credentials for which the suite’s Verify
Proof returned `verified` true (#mrk("MRK-44") under #mrk("MRK-52"), or
#cite("VC-DI-ECDSA")). For an agreed commitment it MUST supply them in the
order used to compute it. Any order based on credential values MUST derive
from the signed message (#mrk("MRK-36")).

A filter or expression-binding `Extend` makes a #dfn[direct value read] when
it reads the value of a matching quad's object from a single credential scan,
is the sole reader of the scan table and lies outside `EXISTS`, `NOT EXISTS`
and patterns that read external bindings. Its expression is evaluated on every
row in every evaluation.

*Order* (R3) takes the mode and the holder’s admitted sequence. Errors cause
`CREDENTIAL_NOT_ADMITTED_ERROR` in Build Input Dataset.

+ Run Compile Plan. Return an error if a credential triggers #rref("CIRC-23"),
  #rref("CIRC-32") or #rref("CIRC-44"), if a direct value read exceeds the
  Table 7 value-read limit or if a trust leaf under O is zero.
+ In either mode, `Order` MUST return C with each admitted credential once
  in input order (#rref("CIRC-21")).

Create step 6 tests single credentials before consent. `Prove` step 2 repeats
these tests and handles multi-credential admission at Create step 12.
`Prove` step 3 handles evaluation-dependent reads (#mreq("VCQ-STM-2")).

#rid("CIRC-22") `GraphName(request, entry, i)` (R3) MUST name credential graph
i under #msec("sec-input") as follows.

+ Split h into h₁,h₀ per #rref("CIRC-18").
+ Return a blank node of kind 2 with `enc`=H(`MS26GRPH`,h₁,h₀,i) and `scope`=i+1.

For #mreq("VCQ-ISS-4") under #rref("CIRC-26"), `S.Open` covers every credential
quad. C9 uses exactly those quads. Merkle constraints reconstruct the leaves,
root and signed message. In both modes, Merkle suites use an issuer-attested configuration
(#mrk("MRK-52")), and the circuit leaves that configuration unopened. The message
covers its digest, creation time, verification method and key. Prior verification
admits only `assertionMethod` and excludes `expires`.

For Merkle suites, groups 2 and 3 of #mrk("MRK-34") follow #mrk("MRK-51")
and #rref("CIRC-25"). Both modes take the configuration digest, its halves
and the creation time as private inputs. Hidden mode also keeps the message, signature, public key and
verification method private. In revealed mode, item 10 of @sec-circ-statement
binds the message, key and verification method as encoded there. The verifier service checks `signatureValue` outside the public inputs
(#msec("sec-alg-records")).

#rid("CIRC-23") `Prove` MUST refuse a credential with an opening string exceeding
its position capacity, a triple term, a `vcq:verifiedIssuer` predicate or a proof
configuration lacking the verification method.

=== Opened scans <sec-circ-opened>

Under #rref("CIRC-34"), `Supports` refuses the indexed suite
#bid("schnorr-poseidon2-merkle-pos-2026"). #cite("ZKSPARQL-CIRCUIT-OPENED-SCANS")
defines partial scans under provisional #iri("urn:sparq:vcq:method:noir-query-pos:v1").

=== Credentials with an ecdsa-rdfc-2019 proof <sec-circ-rdfc>

K3 uses private canonical N-Quads produced by the RDFC-1.0 algorithm of
#cite("RDF-CANON") (#cite("VC-DI-ECDSA"), #msec("sec-profile-rdfc")).
The configuration c encodes the proof without `proofValue` and with the
credential's `@context`. The document d encodes the credential without its proof.

#rid("CIRC-42") An entry naming `ecdsa-rdfc-2019` as `inputSuite` MUST set
`openingProfile` to `ecdsa-rdfc-2019`, `envelopeFeatures` to zero and the
integer limits `bounds.documentBytes` and `bounds.configBytes` to 1…16384 and
1…1024 respectively. Both limits count the final line feeds. The request MUST
use listed keys.

#rid("CIRC-43") ECDSA-RDFC `S.Open` MUST hold if and only if the array, document,
configuration and message conditions below hold. The arrays for d and c
contain exactly `documentBytes` and `configBytes` bytes respectively. Each
string fits its array and all unused bytes are zero. Parse and hash only the
actual strings, including the final line feeds.

The lines of d increase strictly in byte order and encode canonical
default-graph triples with the escapes in Appendix A of #cite("RDF-CANON").
Subjects are IRIs or blank nodes. Predicates are IRIs. Objects are IRIs,
blank nodes or literals. The part of a blank node label after `_:` matches
the ASCII pattern `c14n(0|[1-9][0-9]*)`. Language tags are lowercase.
Use the line order for the quads and scope i+1 for blank nodes in slot i.

The configuration c contains exactly these canonical default-graph lines in order
with subject `_:c14n0` (#msec("sec-profile-rdfc") steps 1 and 3).

+ The optional `http://purl.org/dc/terms/created` line occurs at most once.
  The lexical form of its `xsd:dateTime` literal belongs to the
  `xsd:dateTimeStamp` lexical space and occupies at most 32 bytes
  (#cite("XMLSCHEMA11-2"), #cite("VC-DATA-INTEGRITY") `proof.created`).
+ The `rdf:type` object is `sec:DataIntegrityProof`.
+ The `sec:cryptosuite` object is `"ecdsa-rdfc-2019"^^sec:cryptosuiteString`.
+ The `sec:proofPurpose` object is `sec:assertionMethod`.
+ The `sec:verificationMethod` object is an IRI.

The message word m equals `S.Message` applied to the signed bytes for c and d
in Table 2. It covers the final IRI in c and either the absence of a creation
time or its exact spelling, including fractions. No credential check reads
this time. Table 7 sets the verification method’s capacity.

#rid("CIRC-44") For ECDSA-RDFC, `Prove` MUST refuse a credential if any of the
following conditions holds.

- Either d or c exceeds its byte limit.
- Recanonicalizing the quads of d or c with RDFC-1.0 and SHA-256 produces
  bytes that differ from the corresponding input.
- The document d contains a nondefault graph or a language tag with uppercase letters.
- The configuration c violates #rref("CIRC-43").
- The final object in c differs by code point from the credential's `proof.verificationMethod`.

Under #rref("CIRC-44"), the authorization set and any revealed record name
the verification method identified by the credential's `proof.verificationMethod`.
For issuer signature (ρ,σ) and P-256 order N, a hidden slot encodes the
signature as ρ ∥ min(σ,N−σ), two 32-byte big-endian integers (#enc("ENC-14")).
In revealed mode the signature field contains 64 zero bytes. The record carries
the original issuer signature and signed bytes unchanged. The verifier service
verifies ECDSA/SHA-256 over `signedMessage`
with the resolved key used for `S.KeyWord` (#mreq("VCQ-AUT-6")).

== Commit <sec-circ-commit>

#rid("CIRC-24") `Commit` (R3, #mreq("VCQ-STM-3")) takes the resolved policy,
the mode, C and an optional salt. It reads only the entry's S and D from the
request and ignores the policy. In both modes `Commit` MUST return the outcome
of the following steps. Except for an agreed commitment, the holder service
MUST draw a 32-byte salt uniformly at random per presentation. The holder
service MUST keep the salt private.

+ Return an error if the salt is absent or its length differs from 32 bytes. Accept every 32-byte value.
+ Apply `D.Commit` to the salt and the message words in slot order. Return
  the resulting 32-byte commitment k.

The committed data are the signed bytes `S.Signed(cᵢ)` in order. They exclude
issuer signatures, JSON spelling, profile IRIs and the ECDSA-RDFC issuer key.
C8 costs more for SHA-256 byte hashing
than for field hashing. The verifier computes the result digest once outside
the circuit and never recomputes k.

Under A2 the commitment fixes ordered credential graphs and issuer IRIs up to
blank-node renaming (#mreq("VCQ-REQ-20"), #cite("ZKSPARQL-SECURITY"), “Commitment binding”).

== EncodeResult <sec-circ-result>

An admissible SELECT term is an IRI, a blank node labelled `b` followed by a
decimal index j or a literal without base direction. All strings fit the
#enc("ENC-2") limits. Bound #rref("CIRC-13") cells exist only for admissible terms. ASK uses one row word, 1 for true and 0 for false.

For SELECT, the multiset T (@sec-circ-post) has at most m solutions, where m
is the result capacity from Compile Plan. Each occurrence of a solution gives
one row of #rref("CIRC-13") cells, one per proved column in `vars` order.
Use an unbound cell for an absent binding. If there are no proved columns,
each row consists of one zero cell. Let v be the greater of one and the
number of proved columns. Sort the rows in cell order, append zero cells to
reach m·v cells and append the solution count.

`EncodeResult` (R5, #mreq("VCQ-MTH-10")) takes canonical result bytes.

+ Run Compile Plan or fail. Read canonical JSON per #msec("sec-canonical-result").
+ For ASK, take the boolean row. For SELECT, fail if there are more than m
  solutions or any binding is inadmissible. Encode the rows restricted to
  the proved columns, using the input labels.
+ Append `D.Digest` of the entire input as 32 words, one per byte. Return all words.

Failure propagates through Encode Statement at `Prove` or `Verify` step 4.
Create step 8 produces the canonical result independently.

Under A2 and A8 the digest binds all canonical bytes and row words determine
proved solutions with multiplicities up to blank-node renaming
(#cite("ZKSPARQL-SECURITY"), “Encoding of answers”).

== Check Released Result <sec-circ-release>

Both components run Check Released Result (R5) on a canonical SELECT result.

+ Run Compile Plan or fail.
+ Fail if `vars` differs from the released variables, if there are more than m
  solutions or if any bound term is inadmissible.
+ For each solution, evaluate the computed columns in order on its terms
  under #rref("CIRC-5"). Fail if a #rref("CIRC-6") evaluation case occurs or
  the computed RDF term differs from the binding. An expression error requires
  that column to be unbound in the solution.
+ Fail if the duplicate flag is set and a solution occurs more than once.
+ Return `ok`.

== Encode Statement <sec-circ-statement>

#rid("CIRC-25") Encode Statement (R5) MUST convert statement x to the following
ordered public inputs or fail. Obtain the parameters from Compile Plan.
In this encoding, c denotes the credential capacity. Each number occupies one word.

+ Write the request digest as 32 words, one per byte.
+ Write the dataset commitment as 32 words, one per byte.
+ Write 1 for hidden mode or 0 for revealed mode.
+ Write the request limits `credentials`, `quadsPerCredential` and `rowsPerTable` from `bounds`.
+ Write the term parameter cells in order or one zero cell if there are none.
+ Write the index parameters in order or one zero word if there are none.
+ Append `EncodeResult(x.result)`.
+ Write 17 policy words in the following order. Set a flag to 1 when the
  request has what it names and to 0 otherwise. Zero all words of absent checks.
  - Write the issuer root and depth.
  - Write the holder binding flag, the `issuer` member flag and the count of listed issuers.
    Write the issuer IRI term hashes in ascending order, padding with zeros to four words.
  - Write the status flag, the flag for `allowMissingStatus` being true and the
    canonical set root and depth of the accepted digests.
  - Write the validity flag and `validityTime`.
  - Write the freshness flag and `earliestCreated`.
+ Append `credentialQuadBounds` padded with zeros to c words.
+ In revealed mode, write the `revealedRecords` count n, then four blocks
  in `credentialIndex` order. Pad each block on the right with zeros to c words.
  For each record the blocks hold `S.Message` of `signedMessage`, `S.KeyWord`
  of the key, the term hash of the verification method IRI and the term hash
  of the issuer IRI, respectively. In hidden
  mode, write 4c+1 zero words.
+ Fold all preceding words from `0x4e5153544d5431` and append the resulting binding word.

For T or L, obtain the issuer and key by verification method from `policy`
(#mreq("VCQ-AUT-6")). For O, use each record’s issuer and the key in its Multikey. Use the same source
for the #rref("CIRC-15") root. Encode Statement fails in any of the following cases.

- Compile Plan refuses or `EncodeResult` fails.
- The commitment length differs from 32 bytes.
- A Merkle signed message fails to encode an integer below r in exactly
  32 bytes, or an ECDSA-RDFC signed message has a length other than 64 bytes.
- There are more than c records.
- A required set root fails, or an issuer-root entry or record key violates #rref("CIRC-7").

#rid("CIRC-33") In revealed mode, `Verify` MUST reject and `Prove` MUST refuse a
statement if any record names a profile other than `S.profile` or an identifier
other than `S.identifier`.

== Prove <sec-circ-prove>

`Prove` (R6) takes a statement x and a witness w. The witness contains the
credentials with their issuer proofs, the salt, any requested holder signatures
and the contents of the status snapshots. Create maps `not provable` to
`RESULT_NOT_PROVABLE_ERROR`, `other` to `PROOF_CREATION_ERROR` and `unavailable`
to `BACKEND_UNAVAILABLE_ERROR`.

+ Run Compile Plan. If it refuses, return `other`.
+ Return `not provable` if a #rref("CIRC-6") admission case occurs or a test
  in `Order` step 1 fails. Under O, test the issuer root only if C is nonempty.
+ Consider only #rref("CIRC-5") evaluations on the input dataset. Continue if
  any yields x’s canonical result without a #rref("CIRC-6") evaluation case.
  Otherwise return `not provable` if any yields that result or all meet an
  evaluation case, counting stopped evaluations as meeting one. Else return `other`.
+ Return `other` if #rref("CIRC-33") fails. For SELECT, run Check Released Result
  on `x.result` and return `other` if it fails. Run Encode Statement and return
  `other` if it fails.
+ Build the assignment from the public inputs of step 4, all private values
  in #rref("CIRC-26") and every table the release computes with its C10 evaluation. For Merkle credentials,
  include the tree salt and issuer proof values. For ECDSA-RDFC, include d and c,
  their lengths and the signature from #rref("CIRC-44"). Return `other` if the
  assignment violates the relation.
+ Run `B.Prove`. Return `unavailable` if the backend is unreachable or `other`
  if it failed to run.
+ Return `not provable` if the proof exceeds 65536 bytes. Run `B.Verify` on
  `entry.verificationKey`, the public inputs of step 4 and the proof. Return
  `unavailable` if the backend is unreachable or `other` if it failed to run
  or rejected the proof.
+ Return the proof bytes.

=== The relation of the circuit <sec-circ-relation>

#rid("CIRC-26") For each request and entry, the generated circuit MUST satisfy
both conditions below for the public inputs of #rref("CIRC-25") and the
private values defined here. The #dfn[private values] are the commitment salt,
the check evidence and, per occupied slot, the quads, private proof values,
key, signature and membership path.

- Every satisfying assignment contains private values meeting C1–C11.
- For every combination of public inputs and private values meeting C1–C11,
  the release computes a satisfying assignment and a C10 evaluation from
  those values. Each assigned node table equals its table in that evaluation.

Let n be the number of occupied slots. Item numbers refer to @sec-circ-statement.
Let Q be the request query after substitution of the parameters in items 5 and 6.

*C1. Statement.* The binding fold is correct. K4 satisfies #rref("CIRC-46").
Policy flags are binary. The hashes of the issuers listed for holder binding
increase strictly up to the stated count, which equals the number of listed
issuers. All remaining positions are zero. If the issuer flag is zero, the
count and list are zero. All words for disabled checks are zero. Only C1
uses the digest words of item 7.

*C2. Limits.* The count n does not exceed `credentials`. Each occupied slot i
has 1…`credentialQuadBounds[i]` quads. Every node table in the C10 evaluation
fits the request limits.

*C3. Layout.* Opening strings fit the Table 7 limits and unused bytes are zero. Quad cells
and Merkle leaf salts beyond each quad count are zero. Slots from n onward
are entirely zero.

*C4. Issuance.* In each occupied slot i the key passes `S.KeyValid` and
`S.Open` holds for mᵢ, the quads, the private proof values and the key.
Apply steps 4–6 of Convert Payload. All quads belong to the default graph
and none has the predicate `vcq:verifiedIssuer`. There is one
`cred:VerifiableCredential` root with one `cred:issuer` IRI and at least
one `cred:credentialSubject`.

*C5. Distinctness.* The credentials in any two occupied slots differ in
their root issuer IRIs or their `S.Content` values.

*C6. Signatures.* Occupied ECDSA-RDFC slots encode signatures per #rref("CIRC-44"). In hidden mode, for
each occupied slot i, `S.SigVerify` accepts the signature on the signed
message corresponding to mᵢ under the slot's key. All words of item 10 are
zero. In revealed mode, n equals the record count. For each occupied slot i,
item 10 matches mᵢ, the slot's key word and the term hashes of the covered
verification method and the C7 issuer. Positions from n onward in each block
are zero.

*C7. Authorization.* Each occupied slot has a trust leaf for the root issuer
IRI, the covered verification method and the key. The leaf has a
#rref("CIRC-14") path to the issuer root at the stated depth.

*C8. Commitment.* Item 2 equals the #rref("CIRC-24") commitment for the salt
and the occupied credentials in slot order.

*C9. Dataset.* Scans read exactly the dataset that #msec("sec-input") defines
for the quads in occupied slots. It includes the default graph, the
#rref("CIRC-22") credential graphs and the issuer graph. The issuer graph has
one verified-issuer triple per occupied slot using its C7 issuer.

*C10. Query.* Some #rref("CIRC-5") evaluation of Q on the C9 dataset encounters
no #rref("CIRC-6") evaluation case and yields an answer R under #msec("sec-answers").
For ASK, the row word in item 7 is 1 if and only if R is true. For SELECT,
restrict R to the proved columns to obtain the multiset T. There is a way
to assign distinct #rref("CIRC-13") labels to distinct blank nodes of R
such that the row words for T match item 7.

*C11. Checks.* Every enabled check passes per occupied slot under
#msec("sec-credential-checks") and @sec-circ-checks. Private evidence includes
an `S.Holder` signature by each distinct in-scope key on the holder message
(#rref("CIRC-18")) and
#rref("CIRC-19") paths per status entry.

== Verify <sec-circ-verify>

`Verify` (R6) takes exactly `request`, `entry`, the statement x built by
Verify Answer Presentation and the decoded method proof bytes. The statement
supplies the check times. Use the key admitted under #mreq("VCQ-REQ-15").
Rejection causes `METHOD_PROOF_ERROR` and unavailability causes `BACKEND_UNAVAILABLE_ERROR`.

+ Reject if the proof exceeds 65536 bytes.
+ Reject if #rref("CIRC-33") fails.
+ Run Compile Plan and reject if it refuses. For SELECT, run Check Released
  Result on `x.result` and reject if it fails.
+ Run Encode Statement and reject if it fails.
+ Run `B.Verify` on `entry.verificationKey`, the public inputs of step 4 and
  the proof. Return `unavailable` if the backend is unreachable. Reject if it
  failed to run or rejected the proof.
+ Return `ok`.

#rid("CIRC-31") The prover and verifier component MUST enforce limits at the following times.

#table(
  columns: (1fr, 1.4fr),
  table.header([*When*], [*Limit*]),
  [Before compilation], [Plan-independent #rref("CIRC-9") and #rref("CIRC-10") limits],
  [Before generation or key derivation], [#rref("CIRC-4") and `tableRowBounds` length],
  [Before trust-list decoding], [Byte length],
  [During parsing], [Entry count],
  [Before computing an O root], [At most 16 distinct record triples],
  [Before `B.Verify`], [#rref("CIRC-12")],
)

= Security Considerations <sec-circ-security>

This section is non-normative.

Under #mreq("VCQ-MTH-6"), *proved* denotes a published or mechanized argument,
*proved within bounds* one limited to stated bounds, *tested* only the named
test, kind, configuration and cases, and *assumed* an explicit premise.
Untested extensions of tested cases remain assumed.
#cite("ZKSPARQL-SECURITY") gives arguments and evidence by scope.

== What the verifier trusts <sec-circ-trust>

A1–A6 and A8–A11 are assumptions about the method. A7 concerns the verifier's policy.

*A1.* All five configurations satisfy the backend properties of #rref("CIRC-35")
with an honestly generated reference string.

*A2.* SHA-256, BLAKE3, `D.Digest` and P at every used arity resist collisions.
Effective-salt commitment collisions are infeasible. Issuer and applicable
holder signatures resist forgery.

No published analysis covers the pinned UltraHonk variant, and for K4 A2
assumes separation of complete signature hash inputs from other uses
(#cite("ZKSPARQL-SECURITY"), “Backend and signature premises”).

*A3.* The named release conforms.

*A4.* The specified compilers and the programs for key derivation and verification
preserve the semantics of the release. K1, K3 and K4 use Noir and `bb`.
K2 and K2P use `bb`.

*A5.* Any catalogue used is honest.

*A6.* Issuers use only the contexts in Table 1 row 8a, including indirect loads.
They sign the quads from Convert Payload steps 1–3 with RDFC-1.0 labels.
Merkle issuance uses only conforming processors per #mrk("MRK-52"). K4 processors,
key generators and all signers sharing a key meet #sig("SIG-5") for their
operations. K3 issuers sign the SHA-256 digests of the canonical configuration c
and document d produced by RDFC-1.0 with lowercase language tags and a matching
verification method. The configuration contains the exact creation line if and
only if `proof.created` exists. At step 13 of Verify Answer Presentation, A6
applies to every signer, including those using open keys supplied by the holder.

A6 covers context conversion and canonical label assignment across suites and
the unopened Merkle proof configuration in both modes (#cite("ZKSPARQL-SECURITY"),
“Issuer attestation and canonicalization”).

*A7.* For T or L, the verifier trusts the policy composer to select the correct entries.

*A8.* The prose derivations hold. Each configuration satisfies C1–C11 beyond
the cases tested.

*A9.* Independent, uniform, secret, single-use salts hide the committed words
under RF-SHA256 or, for K2P, RF-P2 on the distribution of reduced salts.
Under RF-P2 a secret uniform tree salt hides the quads in Merkle signed messages.

*A10.* Quantum estimates assume CR-SHA256, CR-P2 and generic salt search under
#msec("sec-premises"). They assume no improvement on generic collision search
for 256-bit BLAKE3 plan hashes. For K4 they also assume HBP/SA2 with
#sig("SIG-5") and A2 separation.

*A11.* For each presentation, the pinned `bb` prover uses a uniformly random
tape independent of the witness and other proofs. The proof bytes omit the
public inputs and have a fixed length across circuits for the verifier target.

Under A1 and A11, proofs are jointly simulatable from keys and public inputs at
the assumed ZK level (#cite("ZKSPARQL-SECURITY"), “Joint simulation of stored presentations”).

== Soundness and completeness <sec-circ-soundness>

For classical adversaries, accepted presentations conditionally establish S1–S4
within the soundness bound, with extraction of credential quads and private
openings in both modes (#cite("ZKSPARQL-SECURITY"), “From service acceptance to witnesses”).

Under A6 the method claim holds at Verify Answer Presentation step 13, with O
requiring a favourable step 14 decision before Accept (#cite("ZKSPARQL-SECURITY"),
“S1 and the step 13 boundary”).

The circuit covers the commitment, proved columns and checks, while service
verification completes result and size validation (#cite("ZKSPARQL-SECURITY"),
“S2 through S4”).

The classical false-acceptance bound sums knowledge, collision, commitment and
signature errors, and no registered configuration meets #mreq("VCQ-STM-1") against quantum
adversaries (#cite("ZKSPARQL-SECURITY"), “Classical soundness bound”).

Table 11 identifies component tests, with full C1, C2–C3 and untested C4–C8
cases assumed under A3 and A8 (#cite("ZKSPARQL-SECURITY"), “Test scope for
statement, issuance and commitment”).

#cite("ZKSPARQL-LEAN") proves operator results and restricted query lowering
for a separate model, with program correspondence and full-fragment
preservation assumed under A3 and A8 (#cite("ZKSPARQL-SECURITY"), “Lean operator and lowering proofs”).

C9–C11 have limited test coverage, leaving the release function, full credential
checks and untested combinations assumed (#cite("ZKSPARQL-SECURITY"), “Test scope
for dataset, evaluation and checks”).

Given #mreq("VCQ-STM-2") premises, shared admission, a qualifying evaluation and
witness, every possible proof within #rref("CIRC-12") and available backend runs,
`Prove` returns a proof and `Verify` accepts it (#cite("ZKSPARQL-SECURITY"),
“Completeness of Prove and Verify”).

With service premises including an in-window clock and confirmed unused challenge,
the exchange returns `verified` true, although repository runs establish only
individual steps (#cite("ZKSPARQL-SECURITY"), “Completeness of the service exchange”).

== Binding, freshness and possession <sec-circ-binding>

*Table 8. Statement binding under #mreq("VCQ-STM-4")* (The table assumes A2
and A8. Item numbers refer to @sec-circ-statement.)

#table(
  columns: (1.4fr, 3fr, 1.2fr),
  table.header([*Field*], [*Encoding dependencies*], [*Collision resistance*]),
  [`request`, `entry`], [Item 1 encodes the request digest byte by byte. The request has a unique entry for this method. Together they determine items 4–6, 8 and 9 except for the issuer root and depth under O.], [SHA-256],
  [`policy`], [For T or L, item 1 binds the policy, including any referenced bytes by digest. Item 8 gives the root and depth. For O, the pair in item 8 comes from the ordered records in item 10 or defaults to (1,0) when there are none.], [SHA-256, H for O],
  [#bid("inputCommitment")], [Item 2 encodes the commitment byte by byte.], [None],
  [`result`], [Item 7 ends with the digest of the canonical result.], [`D.Digest`],
  [#bid("signatureMode")], [Item 3 encodes the mode.], [None],
  [#bid("revealedRecords")], [In item 10, position gives the index. Each record contributes a message word, a key word and separate hashes for the method and issuer. #rref("CIRC-33") fixes the profile and identifier.], [P at all A2 arities],
  [`resultKind`], [The result is an exact answer.], [None],
)

Under A1, A2 and A8 the applicable binding failure and digest collision probabilities
bound reuse of accepted proof bytes across statements (#cite("ZKSPARQL-SECURITY"),
“Binding across statements and verifier procedures”).

The admitted key and public inputs bind the effective D for the commitment and result
digest (#cite("ZKSPARQL-SECURITY"), “Binding of the in-proof hash”).

Under extraction and challenge assumptions the prover has access to hidden
issuer signatures and, with holder binding, each scoped key signed after request
creation, without identifying the sender (#cite("ZKSPARQL-SECURITY"), “Possession after a challenge”).

== Security by configuration <sec-circ-pq>

In the column headings of Tables 9 and 10, C denotes a classical adversary
and Q denotes a quantum adversary who can also attack stored transcripts.
The assessments assume A1, A2, A8–A11 and the listed dependencies within the
bounds of #msec("sec-premises"). In the cells, Y means the property holds
under the listed premises, N means a premise is lost and no guarantee remains,
and F means the property fails. The symbol = gives the same assessment as K1
for the same adversary.

Policy requires A7 or a favourable issuer decision. STORE is the deployment
assumption of an atomic single-use challenge store (#msec("prem-store")).
Shor denotes #cite("SHOR").

The fresh case has one offered entry and mode, a fresh proof, independent new
secret salts and no agreed commitment. Recurring cases cover revealed records,
agreed or repeated commitments, salt reuse (including equal K2P residues for
the same ordered words) and holder selection among entries or modes (@sec-circ-link).

*Table 9. Schnorr-Merkle assessments*

#{
  set text(size: 9pt)
  table(
    columns: (2fr, 1.35fr, 1.45fr, auto, auto, 1.1fr, 1.1fr),
    inset: 3pt,
    table.header([*Property and basis*], [*K1 C*], [*K1 Q*], [*K2 C*], [*K2 Q*], [*K2P C*], [*K2P Q*]),
    [Answer soundness (B knowledge soundness, H, S, service)], [Y A1–A7 as applicable], [N KZG DL-BN254], [=], [=], [=], [=],
    [Issuer authenticity (S DLB SA1 DL-BJJ, H, B)], [Y A1–A6 policy], [F for public keys (Shor), else N], [=], [=], [=], [=],
    [Holder binding (`S.Holder` DLB SA1 DL-BJJ, H, B)], [Y A1–A5], [N Shor], [=], [=], [=], [=],
    [Statement binding (B, SHA-256, H, D)], [Y A1,A2], [N input binding], [=], [=], [Y A1,A2 with P], [=],
    [Replay (STORE, binding)], [Y first use STORE], [At most once with STORE, N for the intended request], [=], [=], [=], [=],
    [Commitment binding (D, suite CR-SHA256/CR-P2)], [Y A2], [Y reduced], [=], [=], [Y residue A2], [Y reduced],
    [Commitment hiding (D, secret salt)], [Y RF-SHA256], [Y salt model, generic search], [=], [=], [Y RF-P2 residue], [Y residue model, generic search],
    [Hidden data (B ZK, commitment)], [Y ZK, salt], [N ZK type], [=], [=], [=], [=],
    [Quad privacy in revealed mode (S RF-P2, B, commitment)], [Y ZK, salts], [N ZK, salts], [=], [=], [=], [=],
    [Hidden unlinkability, fresh], [Y hiding, ZK, A11], [N hiding], [=], [=], [Y residue hiding, ZK, A11], [=],
    [Unlinkability, recurring], [F linkable], [F], [F], [F], [F], [F],
    [Key identifies circuit (derivation/catalogue)], [Y key premises], [Reproducible, N uniqueness], [=], [=], [=], [=],
  )
}

For properties omitted from Table 10, K3 and K4 inherit the K1 assessments,
including commitment hiding and hidden proof privacy. A dash means that the
property falls outside the configuration.

*Table 10. K3 and K4 differences*

#table(
  columns: (1.4fr, 1.3fr, 1fr, 1.3fr, 1.3fr),
  table.header([*Property*], [*K3 C*], [*K3 Q*], [*K4 C*], [*K4 Q*]),
  [Issuer authenticity (S,H,B,A6,L, C4/C6/C7)], [Y DL-P256, SHA-256, message binding, A1/A3–A5], [F for public keys (Shor), N proof], [Y HBP, #sig("SIG-5"), A2 MA2/SA3 CR-P2, A1/A3–A5], [N KZG DL-BN254, signature alone Y reduced under A10],
  [Holder binding], [—], [—], [—], [—],
  [Commitment binding], [Y A2 CR-SHA256/CR-P2], [Y A10 reduced], [=], [=],
  [Quad privacy in revealed mode], [F document test], [F same], [—], [—],
  [Unlinkability], [Hidden both K1 rows, revealed F document hash], [Hidden as K1, revealed F], [Hidden as K1, revealed —], [Hidden as K1, revealed —],
)

All five configurations rely on the same backend security for answer soundness,
including K4 with its hash-based issuer signature (#cite("ZKSPARQL-SECURITY"),
“Shor, backend dependence and migration”).

Quantum hash assessments assume reduced margins and model only generic salt
search for hiding (#cite("ZKSPARQL-SECURITY"), “Quantum hash and hiding limits”).

STORE limits acceptance to once even if binding fails, while attachment to
the intended request and unique circuit identification lack quantum guarantees
(#cite("ZKSPARQL-SECURITY"), “Replay and reproducible setup”).

== Resource exhaustion <sec-circ-limits>

The method bounds inputs and tables but leaves compilation time unbounded, so
services deriving keys for others apply local limits first or use a catalogue
(#cite("ZKSPARQL-SECURITY"), “Compiler and setup resource risks”).

== Key and parameter handling <sec-circ-keys>

Before selecting credentials the holder service independently establishes
the key, using full configurations for catalogue lookups (#cite("ZKSPARQL-SECURITY"),
“Substitution of a circuit”).

== Agility <sec-circ-agility>

Verifiers cease listing affected components and releases. Replacements follow
#rref("CIRC-36") for components and #rref("CIRC-29") for releases.

Treat presentations as evidence only if verified before a capable quantum
adversary exists (#cite("ZKSPARQL-SECURITY"), “Timing of quantum compromise”).

= Privacy Considerations <sec-circ-privacy>

This section is non-normative.

== What the verifier learns <sec-circ-learns>

Hidden mode exposes the statement and the disclosures in Table 1 row 7.
Revealed mode adds the credential count and each signed message, signature,
verification method and issuer. Under O, the holder discloses the public key
and states the controller. Under T or L, the verifier resolves the key.

The result can disclose credential count even in hidden mode, and refusals can
disclose size or evaluation constraints (#cite("ZKSPARQL-SECURITY"), “Count and refusal inference”).

== What stays hidden <sec-circ-hiding>

Subject to Tables 9–10, hidden-mode privacy covers only witness values and
authorization choices left undetermined by public inputs (#cite("ZKSPARQL-SECURITY"),
“Inference from policy and public inputs”).

== Linkability <sec-circ-link>

Under #mreq("VCQ-MTH-11") a #dfn[request-determined] value depends only on
configuration and request. Fresh values follow the distributions specified below. Other observables are #dfn[recurring] and can
identify holders or credentials. A Table 5 combination is unlinkable if and only if every
observable except the result is request-determined or fresh. The presentation
carries the proof separately from reconstructed #rref("CIRC-25") words passed to B.

In all modes the result, including the digest in item 7, is recurring and
potentially identifying. The request fixes `@context`, the presentation and proof types,
`proof.proofPurpose`, `requestDigest`, `proof.challenge`, `proof.domain` and
`reuseMode` set to `freshProof` exactly when requested (#mreq("VCQ-DOC-2"),
#mreq("VCQ-PRE-1"), #mreq("VCQ-PRE-8"), #mreq("VCQ-PRE-11")).
If the request fixes `proof.proofMethod` or `signatureMode`, the corresponding
value is request-determined. Otherwise it is a recurring selection. The selected
stored entry supplies the key, plan hash, release and configuration. The request
and selections determine items 1, 3–6 and 9 and the authorization set words in item 8.

`proofValue` contains only `bb` proof bytes. Its length is request-determined.
Given the key and public inputs, the proof bytes are fresh under A1 and A11.
`inputCommitment` and item 2 are fresh under A9 with a fresh proof
(#msec("sec-reuse")), a new secret salt
(#mreq("VCQ-ALG-9")) and no agreement. Agreed or repeated commitments recur.
For K2P, equal effective salts repeat the commitment for the same ordered
message words. Under T, `trustListContent` and the resulting item 8 root
are request-determined under CR-SHA256.

In revealed mode under T or L, the holder chooses the record count, order
and `credentialIndex` values. These choices recur, as do `signedMessage`,
`signatureValue`, `verificationMethod` and the corresponding values in item 10.
#rref("CIRC-33") makes `securingMechanism` and `cryptosuite`
request-determined. Records omit `issuer` (#msec("sec-alg-records") step 2).
Under O, the additional recurring values are `issuer`, the `verificationMethod`
Multikey and the derived root and depth. The Multikey includes `id`,
`publicKeyMultibase` and the `controller` stated by the holder (#mreq("VCQ-PRE-6")).
For K3, the last 32 bytes of the signed message identify the document across
issuer proofs.

Under A1, A2, A9 and A11, hidden mode under T or L is unlinkable with one
offered entry and mode, a fresh proof, an independent secret salt and no
agreed commitment, while revealed records, repeated or agreed commitments,
salt reuse and discretionary selections
are linkable (#cite("ZKSPARQL-SECURITY"), “Recurrence across presentations”).

== The holder’s choices <sec-circ-choices>

The holder chooses credentials and order unless fixed by agreement, and that
order can affect even a hidden answer (#cite("ZKSPARQL-SECURITY"), “Effects of holder choice”).

== Proving outside the holder service <sec-circ-third>

An outside prover receives credential witnesses and may answer later requests,
limited by binding only for scoped credentials while the holder retains its key
(#cite("ZKSPARQL-SECURITY"), “Exposure to a third-party prover”).

= Appendix A. Test vectors <sec-circ-vectors>

This section is non-normative.

Repository tests V are separate from the #mreq("VCQ-MTH-7") conformance vectors R,
which are keyed to requirement identifiers. #cite("ZKSPARQL-IMPL") gives names,
locations, coverage and planned inputs and expected values. See
#link("https://w3id.org/sparq/vcq/vectors/index.json")[`index.json`] for publication
status. Answers formats pair inputs with expected outputs or errors. Randomized
proofs include one accepted instance and deterministic reproduction inputs.

*Table 11. Repository coverage*

#table(
  columns: (auto, 1.3fr, 3fr),
  table.header([*Test*], [*Operation*], [*Cases*]),
  [V1], [K1 Prove/Verify], [Hidden L, reconstructed inputs, changed commitment rejected],
  [V2], [Encode Statement host], [Issuer and snapshot roots, request times],
  [V3], [Canonical set root], [Set roots],
  [V4], [K1 Prove/Verify], [Revealed],
  [V5], [K1 Prove/Verify], [T/O proofs, incomplete issuer sets refused],
  [V6], [DecodeTrustList], [Bytes and digest],
  [V7], [Compile Plan], [Example pairs, hashes and programs],
  [V8], [Encode Statement C1], [Host layout and fold before item 10, Noir fixed ASK prefix],
  [V9], [K1 Prove/Verify], [Engine comparison except `slice`, altered result rejected],
  [V10], [K1 C4,C6,C7,C9,C11], [Opening fixture, revealed C7 control, checks and admission gadgets],
  [V11], [K1 C10], [Fragment acceptance and refusal, differential operator execution],
  [V12], [K2,K2P,K1], [K2 C4,C5,C8–C11, K1 C5, K2P hidden C5 and C8–C10 components],
  [V13], [—], [Withdrawn],
  [V14], [EstablishKey catalogue], [SHA-256 program and key pins],
  [V15], [Solution order], [Implementation and engine sequences],
  [V16], [K4 relation, Prove/Verify], [One request each for K4 and unregistered ML-DSA-44 Poseidon2, six programs with repository holder check, reversed C7 only for ML-DSA, #sig("SIG-3") fixtures],
  [V17], [K3 `S.Open`, `S.SigVerify`, relation], [#cite("VC-DI-ECDSA") credential program, request with unzoned creation time],
)

*Table 12. Conformance vector plan*

#table(
  columns: (auto, 1.4fr, 3fr),
  table.header([*Set*], [*Operations*], [*Inputs and expected values*]),
  [R1], [Supports, ResultKind], [Accepted requests and modes, every refusal including K4, uncompiled correlated subquery at step 8 giving `other` and #bid("PROOF_METHOD_NOT_ADMITTED_ERROR")],
  [R2], [Compile Plan, EstablishKey], [Hash and key per configuration by both routes, mismatch, key under another configuration],
  [R3], [Order, GraphName, Commit], [Credentials, signed messages, graph names, salts, commitments, K2P salts at or above r, every credential refusal],
  [R4], [DecodeTrustList], [List bytes, digest, leaves, root, paths, each error and size limits],
  [R5], [EncodeResult, Check Released Result, Encode Statement], [Cells, digest per D, wordwise inputs per mode, each result failure],
  [R6], [Prove, Verify], [Full exchange per configuration, supported mode and policy, each rejection branch, closed list, limits, service errors and ASK slices],
)

= Appendix B. Implementation status <sec-circ-status>

This section is non-normative.

The code falls short of full draft conformance. The sparq project tracks gaps
by requirement identifier. #cite("ZKSPARQL-IMPL") lists capabilities per entry point.

*Table 13. Entry points*

#table(
  columns: (auto, 1fr, 1.5fr),
  table.header([*Code*], [*Implementation*], [*Path*]),
  [E1], [Rust K1], [`crates/sparq-zk-query`],
  [E2], [Rust K3], [`crates/sparq-zk-query`],
  [E3], [Rust K2], [`crates/sparq-zk-acir`],
  [E4], [Answers adapter K1 and K3], [`proof-methods/answers`],
  [E5], [Node with plan catalogue], [`js/zk-query`],
  [E6], [Rust K4], [`crates/sparq-zk-query`],
)

= Appendix C. Requirement index <sec-circ-req-index>

This section is non-normative.

#table(
  columns: (auto, 1fr, 1.7fr),
  table.header([*Identifier*], [*Section or owner*], [*Subject*]),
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
  [CIRC-27], [—], [The identifier was withdrawn (D28) and remains unused. No operative rule carries forward.],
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
  [#oreq("CIRC-38")], [Opened scans extension], [Indexed profiles and opening choice],
  [#oreq("CIRC-39")], [Opened scans extension], [Range selectors and run limit],
  [#oreq("CIRC-40")], [Opened scans extension], [Path-opened ASK],
  [#oreq("CIRC-41")], [Opened scans extension], [Relation for opened scans],
  [#rref("CIRC-42")], [@sec-circ-rdfc], [K3 entry],
  [#rref("CIRC-43")], [@sec-circ-rdfc], [K3 canonical byte constraints],
  [#rref("CIRC-44")], [@sec-circ-rdfc], [K3 refusals and signature bytes],
  [#rref("CIRC-45")], [@sec-circ-key], [Catalogue separation by configuration],
  [#rref("CIRC-46")], [@sec-circ-suites], [K4 policy forms, mode and checks],
  [#rref("CIRC-47")], [@sec-circ-config], [Evidence for a backend registered against the quantum adversary],
)

= Appendix D. Revision history <sec-circ-revisions>

This section is non-normative.

#table(
  columns: (auto, 1fr),
  table.header([*December 2026*], [*Decision*]),
  [14], [The draft became a standalone document and K1P was withdrawn.],
  [15], [The first v1 registration replaces the provisional comparison value with the Merkle content digest.],
  [16], [The draft now uses shared encodings and signatures, cites the implementation report and opened scans extension and states the security premises explicitly. See @sec-circ-req-index for the operative rules.],
)

= References <sec-circ-refs>

== Normative references <sec-circ-refs-normative>

#references((
  ("BARRETENBERG", [Aztec Protocol. #link("https://github.com/AztecProtocol/aztec-packages/releases/tag/v5.0.0-nightly.20260324")[Barretenberg]. `aztec-packages` release `v5.0.0-nightly.20260324`, directory `barretenberg`.]),
  ("BLAKE3", [J. O'Connor, J.-P. Aumasson, S. Neves and Z. Wilcox-O'Hearn. #link("https://github.com/BLAKE3-team/BLAKE3-specs")[BLAKE3, one function, fast everywhere]. BLAKE3 specification, 2020.]),
  ("FIPS180-4", [National Institute of Standards and Technology. #link("https://doi.org/10.6028/NIST.FIPS.180-4")[Secure Hash Standard (SHS)]. FIPS 180-4, August 2015.]),
  ("NOIR", [Noir contributors. #link("https://github.com/noir-lang/noir/tree/v1.0.0-beta.21")[Noir compiler and ACIR]. Release `1.0.0-beta.21`.]),
  ("RDF-CANON", [World Wide Web Consortium. #link("https://www.w3.org/TR/2024/REC-rdf-canon-20240521/")[RDF Dataset Canonicalization]. W3C Recommendation, 21 May 2024. Algorithm RDFC-1.0.]),
  ("RDF12-CONCEPTS", [World Wide Web Consortium. #link("https://www.w3.org/TR/2026/CR-rdf12-concepts-20260407/")[RDF 1.2 Concepts and Abstract Data Model]. W3C Candidate Recommendation Snapshot, 7 April 2026.]),
  ("RFC2119", [S. Bradner. #link("https://www.rfc-editor.org/rfc/rfc2119")[Key words for use in RFCs to Indicate Requirement Levels]. IETF, BCP 14, RFC 2119, March 1997.]),
  ("RFC8174", [B. Leiba. #link("https://www.rfc-editor.org/rfc/rfc8174")[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words]. IETF, BCP 14, RFC 8174, May 2017.]),
  ("RFC8259", [T. Bray, editor. #link("https://www.rfc-editor.org/rfc/rfc8259")[The JavaScript Object Notation (JSON) Data Interchange Format]. IETF, STD 90, RFC 8259, December 2017.]),
  ("SPARQ-GENERATOR", [sparq project. #link("https://github.com/sparq-org/sparq")[Circuit generator for SPARQL query answers]. Directories `crates/sparq-zk-query`, `crates/sparq-zk-acir` and `zk/noir-query` at the commit named by `parameters.generator`.]),
  ("SPARQL12-QUERY", [World Wide Web Consortium. #link("https://www.w3.org/TR/2026/WD-sparql12-query-20261008/")[SPARQL 1.2 Query Language]. W3C Working Draft, 8 October 2026.]),
  ("VC-BITSTRING-STATUS-LIST", [World Wide Web Consortium. #link("https://www.w3.org/TR/2025/REC-vc-bitstring-status-list-20250515/")[Bitstring Status List v1.0]. W3C Recommendation, 15 May 2025.]),
  ("VC-DATA-INTEGRITY", [World Wide Web Consortium. #link("https://www.w3.org/TR/2025/REC-vc-data-integrity-20250515/")[Verifiable Credential Data Integrity 1.0]. W3C Recommendation, 15 May 2025.]),
  ("VC-DI-ECDSA", [World Wide Web Consortium. #link("https://www.w3.org/TR/2025/REC-vc-di-ecdsa-20250515/")[Data Integrity ECDSA Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.]),
  ("XMLSCHEMA11-2", [World Wide Web Consortium. #link("https://www.w3.org/TR/2012/REC-xmlschema11-2-20120405/")[W3C XML Schema Definition Language (XSD) 1.1 Part 2: Datatypes]. W3C Recommendation, 5 April 2012.]),
  ("ZK-MERKLE-CRYPTOSUITE", [sparq project. #link("../zk-merkle-cryptosuite/")[Merkle-Root Cryptosuites for RDF Verifiable Credentials]. Unofficial Proposal Draft, 14 December 2026, revision of 16 December 2026.]),
  ("ZK-SIGNATURE-ALGORITHMS", [sparq project. #link("../zk-signature-algorithms/")[Poseidon2 Signature Algorithms for Verifiable Credentials]. Unofficial Proposal Draft, 16 December 2026.]),
  ("ZK-TERM-ENCODINGS", [sparq project. #link("../zk-term-encodings/")[RDF Term Encodings and Primitive Profiles for Zero-Knowledge Proofs]. Unofficial Proposal Draft, 16 December 2026.]),
  ("ZKSPARQL-ANSWERS", [sparq project. #link("../zksparql-answers/")[SPARQL Query Answers over Verifiable Credentials]. Unofficial Proposal Draft, 14 December 2026, revision of 16 December 2026.]),
))

== Informative references <sec-circ-refs-informative>

This section is non-normative.

#references((
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL
    Specifications]. Informative. Published on this site as `zksparql-security`,
    #link("../zksparql-security/").]),
  ("KZG", [A. Kate, G. M. Zaverucha and I. Goldberg. #link("https://doi.org/10.1007/978-3-642-17373-8_11")[Constant-Size Commitments to Polynomials and Their Applications]. ASIACRYPT 2010, LNCS 6477, Springer, 2010.]),
  ("SHOR", [P. W. Shor. #link("https://doi.org/10.1137/S0097539795293172")[Polynomial-Time Algorithms for Prime Factorization and Discrete Logarithms on a Quantum Computer]. SIAM Journal on Computing 26(5), 1997.]),
  ("VC-DI-BBS", [World Wide Web Consortium. #link("https://www.w3.org/TR/2026/CRD-vc-di-bbs-20260910/")[Data Integrity BBS Cryptosuites v1.0]. W3C Candidate Recommendation Draft, 10 September 2026.]),
  ("VC-DI-EDDSA", [World Wide Web Consortium. #link("https://www.w3.org/TR/2025/REC-vc-di-eddsa-20250515/")[Data Integrity EdDSA Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.]),
  ("VC-JOSE-COSE", [World Wide Web Consortium. #link("https://www.w3.org/TR/2026/REC-vc-jose-cose-20261013/")[Securing Verifiable Credentials using JOSE and COSE]. W3C Recommendation, 13 October 2026.]),
  ("ZK-COLUMNAR-CREDENTIALS", [sparq project. #link("../zk-columnar-credentials/")[Columnar Credentials for Zero-Knowledge Proofs over RDF]. Unofficial Proposal Draft, 16 December 2026.]),
  ("ZKSPARQL-CIRCUIT-OPENED-SCANS", [sparq project. #link("../zksparql-circuit-opened-scans/")[Opened Scans: an Extension of the Circuit Proof Method for Indexed Merkle-Root Credentials]. Unofficial Proposal Draft, 16 December 2026.]),
  ("ZKSPARQL-IMPL", [sparq project. #link("../zksparql-implementation-report/")[Implementation Report for SPARQL Query Answers over Verifiable Credentials]. Non-normative report, 16 December 2026.]),
  ("ZKSPARQL-LEAN", [sparq project. #link("https://github.com/sparq-org/sparq/tree/93c687c67dbbc9d5c9f6a64a86f6c8fbba986375/formal/zk-sparql-lean")[Lean 4 model of the SPARQL operator checks]. `formal/zk-sparql-lean`, commit `93c687c67dbbc9d5c9f6a64a86f6c8fbba986375`, 13 December 2026.]),
))
