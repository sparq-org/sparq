// Trusted execution proof method for SPARQL query answers over verifiable credentials: the
// proof method tee-attestation:v1 of the main specification (zksparql-answers). One measured
// program, run inside an isolated execution environment, enforces the conditions of the zkVM
// method (zksparql-zkvm-method) and obtains a signed attestation document that carries a
// digest of the statement; the verifier checks that document.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "Trusted Execution Proof Method for SPARQL Query Answers")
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

// A section and a requirement of the zkVM method specification (zksparql-zkvm-method), whose
// relation, journal and encodings this method reuses. Same form as `msec` and `mreq`.
#let zsec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-zkvm-method/#" + name))[#raw(name)]
  } else [#cite("ZKSPARQL-ZKVM") #raw("<" + name + ">")]
}
#let zreq(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-zkvm-method/#req-" + lower(id)))[#id]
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
  This specification defines the proof method `urn:sparq:vcq:method:tee-attestation:v1` for
  the answer presentations of #cite("ZKSPARQL-ANSWERS"). One fixed program runs inside an
  execution environment that the hardware of a computing platform isolates from the rest of
  the machine. The program reads the holder's credentials, checks each issuer signature,
  builds the dataset and evaluates the verifier's SELECT, ASK or CONSTRUCT query under the
  conditions of the zkVM method #cite("ZKSPARQL-ZKVM"). It then obtains from the platform an
  attestation document: a statement, signed under the platform vendor's root certificate,
  that names the program by a digest and carries a digest of the statement of the
  presentation. The method proof is that document. The verifier receives the result, a
  commitment to the credentials used and the document, and checks the signature chain, the
  program digest, the age of the document and the statement digest. An entry of a query
  request selects a configuration: the platform, of which this version registers AWS Nitro
  Enclaves #cite("NITRO-ENCLAVES"), and the cryptosuite of the credentials, which is
  `eddsa-rdfc-2022` #cite("VC-DI-EDDSA") or `ecdsa-rdfc-2019` #cite("VC-DI-ECDSA") with a
  P-256 key. The method has listed keys with hidden mode and proves exact answers.
]

#sotd()

This document describes a research prototype. It has had no external security audit.

The text was written against revision `c2ef9d4` of the sparq repository. @sec-tee-status
lists where the code of that revision differs from this document.

The method has no feature at risk of its own. It inherits CONSTRUCT queries, which are at
risk in #cite("ZKSPARQL-ANSWERS"). Open issues are marked "Issue" with a number. Issue 2
records that the test vectors which #mreq("VCQ-MTH-7") requires are still to be published.

= Introduction <sec-tee-intro>

This section is non-normative.

A verifier lists this method in a query request when it wants an exact answer to a query
with aggregates, property paths, subqueries or `ORDER BY`, over credentials whose issuers
sign RDF, when the holder is to produce the method proof by one ordinary evaluation of the
query, and when the verifier accepts the trust of @sec-tee-trust, at whose centre stands
the vendor of a computing platform.

A #emph[trusted execution environment] is a facility of a computing platform that runs a
program in memory which the platform's hardware and its lowest software layer keep apart
from every other program on the machine, the operating system and the administrator of
the machine included. One running instance is an #emph[enclave]. When the platform starts
an enclave it computes a #emph[measurement], a digest of the file that holds the enclave's
software. On request of the software inside, a component of the platform signs an
#emph[attestation document] that carries the measurement together with bytes that the
software chose. The signing key has a certificate chain that ends at a root certificate
which the vendor publishes. A party that trusts the vendor and knows which software has a
given measurement thus learns, from a document alone, that this software produced the
bytes.

The method uses that mechanism in four steps. The holder service forms the input that the
zkVM method #cite("ZKSPARQL-ZKVM") gives to its guest program, which holds values of the
request, the credentials and a salt, and sends it to an enclave that it operates or rents.
The software of the enclave, the #emph[enclave program], enforces the conditions of the
zkVM method on that input: it verifies each issuer signature against the issuer keys of
the request, builds the dataset, evaluates the query and forms the journal, the byte
sequence that states the request, the dataset commitment and the result. It obtains an
attestation document whose program-chosen bytes are a digest of the journal and the
request digest, and the holder service sends the result, the commitment and the document
to the verifier. The verifier service computes the journal that it expects, and accepts
when the document's chain ends at the vendor root that it holds, the measurement equals
the `verificationKey` of the entry, the document is recent, and it carries the digest of
the expected journal. The enclave reads the credentials\; the verifier receives the
statement and the document alone.

== Terminology <sec-tee-terms>

This document uses the terms and the prefixes of #cite("ZKSPARQL-ANSWERS"),
#msec("sec-terminology"). From #cite("ZKSPARQL-ZKVM"), #zsec("sec-zkvm-terms"), it uses
tag, guest input, guest request with its nonce, journal, credential suite, authorization
table, document hash, identity value, capacity and evaluation limits. CBOR terms, such as
data item, map, array, byte string, text string and tag number, are those of
#cite("RFC8949").

/ #dfn[trusted execution environment] (TEE): A facility of a computing platform that runs a
  program in memory and processor state which the platform reserves for that program, and
  that issues signed statements about the program.
/ #dfn[platform]: A TEE product of one vendor, with its format of signed statement. A row
  of Table 2.
/ #dfn[enclave]: One running instance of a program in a TEE.
/ #dfn[parent instance]: The machine, physical or virtual, that starts an enclave, lends it
  memory and processors, and holds the local channel over which the enclave exchanges
  messages.
/ #dfn[enclave image file]: The file from which a platform starts an enclave. It holds all
  software of the enclave: the kernel, the bootstrap and the application.
/ #dfn[enclave program]: The software of an enclave image file, taken as one program that
  receives a guest input and answers with a journal and an attestation document
  (@sec-tee-relation). It enforces the conditions that the guest program of
  #cite("ZKSPARQL-ZKVM") enforces.
/ #dfn[measurement]: A digest that a platform computes over an enclave image file, or over
  a part of it, when it starts an enclave from the file.
/ #dfn[platform configuration register] (PCR): A numbered value in which a platform reports
  a measurement of an enclave or a digest that identifies part of the enclave's
  surroundings.
/ #dfn[attesting module]: The component of a platform that an enclave program calls to
  obtain an attestation document, and that signs the document. On `aws-nitro` it is the
  Nitro Secure Module.
/ #dfn[attestation document]: A byte string that an attesting module signs for the enclave
  that calls it. It carries the PCRs of that enclave, the time, the certificates of the
  signing key, and byte strings that the enclave program chose: the #dfn[user data] and the
  #dfn[document nonce].
/ #dfn[vendor root certificate]: The self-signed X.509 certificate #cite("RFC5280") that a
  platform vendor publishes as the end of the certificate chain of every attestation
  document. A verifier component holds its own copy, the #dfn[pinned root].
/ #dfn[debug mode]: A way of starting an enclave for development, in which the platform
  gives the parent instance insight into the enclave. An enclave started in the other way
  runs in #dfn[production mode].
/ #dfn[approved enclave image]: An enclave image file that a party accepts as an
  implementation of #rref("TEE-14") and #rref("TEE-15"), with its measurement
  (@sec-tee-key).
/ #dfn[statement digest]: The 32 bytes $D(J)$ that this method computes from a journal $J$
  (@sec-tee-digest).
/ #dfn[configuration]: A pair of a platform and a credential suite that this method
  registers (@sec-tee-configurations). The platform and the suite of an entry are those
  that its `parameters` name.

A requirement, table or section of #cite("ZKSPARQL-ZKVM") that this document cites is read
as follows. The enclave program stands for the guest program: "ends normally and publishes
$J$" stands for "calls `Attest` and answers with $J$", and "ends abnormally" for "answers
with a refusal". The entry is the entry of this method, so that the suite of the entry is
the row which `parameters.cryptosuite` names, and the evaluation limits are
`parameters.limits` or, without that member, the largest values. The form of issuer policy
is listed keys, and the signature mode is hidden.

== Conformance <sec-tee-conformance>

The Abstract, the Status of This Document, the sections marked as non-normative, and all
examples, notes and issues in this specification are non-normative. Everything else is
normative, including @sec-tee-terms, this section and @sec-tee-req-index: the marker of
@sec-tee-intro covers the text before @sec-tee-terms.

The key word #strong[MUST] in this document is to be interpreted as described in BCP 14
#cite("RFC2119") #cite("RFC8174") when, and only when, it appears in all capitals, as shown
here.

Each requirement is a passage with that key word that begins with its identifier, of the
form `TEE-<n>`, in brackets. @sec-tee-req-index assigns each identifier to the classes of
products that it binds. A product conforms when it meets every requirement assigned to its
class, relative to the method IRI, an entry, a statement and the representation of
@sec-tee-proof (#mreq("VCQ-MTH-9")).

Conformance is demonstrated on the vectors that Issue 2 plans: a verifier component returns
the stated output for each, and `Verify` accepts what a prover returns for a positive one.

/ Conforming entry (E): A proof method entry of a query request.
/ Conforming method proof (MP): A byte sequence for which `Verify` (@sec-tee-verify)
  returns ok, relative to a request, an entry, a statement and a time.
/ Conforming prover (P): Software that implements `Supports`, `EstablishKey`, `ResultKind`,
  `Order`, `GraphName`, `Commit`, `EncodeResult`, `DecodeResult`, `Evaluate` and `Prove`.
/ Conforming verifier component (V): Software that implements `Supports`, `EstablishKey`,
  `ResultKind`, `DecodeTrustList`, `EncodeResult`, `DecodeResult` and `Verify`.
/ Conforming enclave program (EP): The software of an enclave image file.

#rid("TEE-1")
For every input of `Prove`, a prover #strong[MUST] return a method proof that is conforming
for the given request, entry and statement at the time of the return, or raise the error
that @sec-tee-prove names.

#rid("TEE-2")
A product #strong[MUST] return, for every operation of its class and every input, an output
that the algorithm of this document returns for that input. A verifier component thus
returns ok from `Verify` for exactly the inputs for which @sec-tee-verify returns ok.

#rid("TEE-3")
A prover or verifier component #strong[MUST] implement at least one configuration.
`Supports` of a product #strong[MUST] fail for an entry whose configuration the product
lacks.

= Data Model <sec-tee-data>

== Declaration <sec-tee-declaration>

#table(
  columns: (0.45fr, 1.3fr, 3.4fr),
  table.header[\#][Item][Value],
  [#decl("1")], [IRI], [`urn:sparq:vcq:method:tee-attestation:v1`],
  [#decl("2")], [Kind of proof], [Attestation: an attestation document of the platform of
    the entry (@sec-tee-platforms).],
  [#decl("3")], [Who can verify], [Anyone who has the request, the statement, the method
    proof and the pinned root of the platform, while the document is within `maxAge` of the
    entry. The holder produces the method proof with an enclave, without the verifier.],
  [#decl("4")], [Queries], [SELECT, ASK and CONSTRUCT of SPARQL 1.2 over the default graph,
    under simple entailment: Table 2 of #cite("ZKSPARQL-ZKVM"), with the refused cases of
    #zreq("ZKVM-7") (@sec-tee-queries).],
  [#decl("5")], [Result kind], [Exact answer (#rref("TEE-4")).],
  [#decl("6")], [What the verifier has to trust], [@sec-tee-trust and, per configuration,
    @sec-tee-pq],
  [#decl("7")], [What the verifier learns beyond the statement], [@sec-tee-learns],
  [#decl("8a")], [Compatibility], [Table 4 (@sec-tee-compat). The set of context copies is
    empty: the method reads quads.],
  [#decl("8b")], [Dataset], [Whole credentials in ascending order of document hash, with the
    graph names `g0`, `g1` and so on\; a repeated identity value is refused
    (@sec-tee-shared).],
  [#decl("8c")], [Issuer policy and modes], [Listed keys with hidden mode, for each
    registered credential suite (@sec-tee-suites).],
  [#decl("8d")], [Credential checks, trust lists, status], [Outside the method: `Supports`
    fails for a request that has one (@sec-tee-supports).],
  [#decl("8e")], [Request limits and capacities], [`maxAge` and the evaluation limits in
    `parameters` (@sec-tee-entry)\; the capacities of Table 9 of #cite("ZKSPARQL-ZKVM")
    and the document limits of Table 6, which this version fixes.],
  [#decl("9")], [Entry], [`verificationKey` is the measurement of the enclave image file,
    48 bytes on `aws-nitro`, and `parameters` has the members of Table 5 (@sec-tee-entry,
    @sec-tee-key).],
  [#decl("10")], [Fixed choices among permitted results], [The result that the approved
    enclave image of the entry computes (#rref("TEE-5")).],
  [#decl("11")], [Public inputs and binding], [The values of the signed document that
    `Verify` compares: the measurement, the user data, the document nonce and the time. The
    statement digest occupies the user data, which on `aws-nitro` is the field `user_data`
    of the signed payload, and the request digest occupies the field `nonce`
    (@sec-tee-digest, @sec-tee-binding).],
  [#decl("12")], [Dataset commitment], [#zreq("ZKVM-22") (@sec-tee-shared)],
  [#decl("13")], [`proofValue`], [The byte-string encoding of an attestation document of at
    most 16384 bytes: at most 21847 characters (@sec-tee-proof).],
  [#decl("14")], [Issuance link], [The enclave program recomputes each signed message from
    the quads that the query reads (#zsec("sec-zkvm-dataset")).],
  [#decl("15")], [Possession], [Shown in part. Under the trust of @sec-tee-trust, an enclave
    that ran the approved image received the credentials after the request digest existed
    and at most `maxAge` before the verification. Who operates that enclave and who
    presents the document stay open, and a presentation can be forwarded
    (@sec-tee-binding).],
  [#decl("16")], [Entry points], [`Evaluate`, `Prove` and `Verify`\; for the
    implementation, @sec-tee-status.],
  [#decl("17")], [Soundness and completeness], [@sec-tee-soundness],
  [#decl("18")], [Limits before expensive work], [The size limit of row 13, the limits of
    Table 6, and @sec-tee-limits],
  [], [Test vectors], [@sec-tee-vectors],
)

Table 1: the declaration of this method.

== Supported queries and results <sec-tee-queries>

The supported queries are those that pass #zreq("ZKVM-4"): the constructs of Table 2 of
#cite("ZKSPARQL-ZKVM") within its size limits, with the datatypes, the value spaces and the
number representations that #zsec("sec-zkvm-queries") states.

#rid("TEE-4")
`ResultKind(request, entry, mode)` #strong[MUST] return exact answer when `mode` is hidden
and the product implements the configuration of `entry`. It #strong[MUST] return an error in
every other case.

#rid("TEE-5")
A result #strong[MUST] be an answer for the query over the input dataset. Where SPARQL
permits several, the method fixes the choice (#mreq("VCQ-ANS-4")): the result is the one
that the approved enclave image of the entry computes for the guest input that `Evaluate`
forms (@sec-tee-prove). Which SELECT results are ordered, and what the order of the
solutions of the others means, is as #zreq("ZKVM-6") states.

The closed list of cases that the method refuses (#mreq("VCQ-ANS-6")) is that of
#zreq("ZKVM-7"). In each of them an enclave program answers with a refusal and `Evaluate`
raises `RESULT_NOT_PROVABLE_ERROR` (#rref("TEE-14"), @sec-tee-prove).

== Configurations <sec-tee-configurations>

An entry names one platform and one credential suite. Every credential of a presentation
under that entry is secured with the suite, and the method proof is a document of the
platform.

=== Platforms <sec-tee-platforms>

A platform provides the following items.

- Its identifier, by which an entry selects it.
- Its pinned root, identified by the SHA-256 digest #cite("FIPS180-4") of the certificate's
  DER encoding.
- The length of a measurement, which is the length of `verificationKey`.
- To a prover and its enclave program: the way to start an enclave from an enclave image
  file in production mode\; the local channel between the parent instance and the
  enclave\; and, inside the enclave, the call `Attest(userData, nonce)`, by which the
  enclave program obtains from the attesting module an attestation document with these two
  byte strings.
- To a prover and a verifier component, the six functions below.

/ `Parse(bytes)`: The attestation document that the bytes encode, or a failure.
/ `Chain(doc, now)`: Ok when the signature of `doc` verifies under a key that a certificate
  chain ties to the pinned root, with every certificate valid at the time of the document
  and at the time `now`. A failure otherwise.
/ `Measure(doc)`: The measurement that identifies the enclave image file from which the
  enclave that called `Attest` was started, or a failure for a document without one.
/ `UserData(doc)`, `Nonce(doc)`: The user data and the document nonce: the two arguments of
  the call of `Attest` that produced `doc`, each a byte string or absent.
/ `Time(doc)`: The time at which the attesting module produced `doc`, in milliseconds since
  1970-01-01T00:00:00Z.
/ `Debug(doc)`: True when `doc` comes from an enclave in debug mode, and false otherwise.

#rid("TEE-6")
A prover and a verifier component #strong[MUST] use the platform of the entry through these
functions, with the pinned root that Table 2 gives for the platform, and #strong[MUST]
treat an identifier outside Table 2 as a platform that they lack.

A row of Table 2 is registered with the properties A1 to A4 stated, each with its
assurance (@sec-tee-pq).

/ A1, evidence of a measured program: Except where the producer forged a signature of the
  chain or broke the isolation of an enclave, a document for which `Chain` returns ok,
  `Debug` returns false and `Measure` returns $m$ was produced by a call of `Attest` from
  an enclave in production mode that the platform started from an enclave image file with
  the measurement $m$.
/ A2, program-chosen fields: The signature of the document covers the user data and the
  document nonce, which together hold at least 64 bytes, and `UserData` and `Nonce` return
  the arguments of that call unchanged.
/ A3, debug indicator: `Debug` returns true for every document of an enclave in debug mode.
/ A4, published root: The vendor publishes the vendor root certificate and its digest, and
  anyone verifies a document against it without interaction and without a secret.

#table(
  columns: (0.9fr, 1.9fr, 1.6fr, 2.3fr, 1.1fr),
  table.header[Identifier][Attestation document][Measurement][Pinned root][Status],
  [`aws-nitro`], [The attestation document of AWS Nitro Enclaves #cite("NITRO-ENCLAVES"): a
    COSE_Sign1 structure #cite("RFC9052") with an ES384 signature (@sec-tee-nitro).], [PCR0:
    the SHA-384 measurement of the enclave image file, 48 bytes.], [The AWS Nitro Enclaves
    root certificate G1, with the SHA-256 digest, in hexadecimal,
    `641a0321a3e244efe456463195d606317ed7cdcc3c1756e09893f3c68f79bb5b`, as AWS publishes it
    #cite("NITRO-ENCLAVES").], [Specified and implemented.],
)

Table 2: the registered platforms.

A later version of this document registers a further platform by a new row of Table 2 with
these items and a section that defines its six functions as @sec-tee-nitro does. The new
row leaves the registered rows and the method IRI unchanged. A change to a registered row
takes a new identifier for the row, and a change to an algorithm of @sec-tee-algorithms,
to #rref("TEE-14") or to #rref("TEE-15") takes a new method IRI (#mreq("VCQ-MTH-1")). Table 3 names platforms that this version leaves unregistered, with
the construction that would register each. This document states no security property for
them.

#table(
  columns: (1.1fr, 1.5fr, 1.6fr, 2.6fr),
  table.header[Platform][Attestation document][Measurement][Construction of a row],
  [Intel TDX], [TD quote], [MRTD and the RTMR values], [The 64 bytes of REPORTDATA hold the
    statement digest followed by the nonce of the guest request. `Chain` validates the quote
    with the collateral of the Intel provisioning certification service.],
  [AMD SEV-SNP], [Attestation report], [MEASUREMENT], [The 64 bytes of REPORT_DATA hold the
    statement digest followed by the nonce. `Chain` validates the report under the VCEK
    certificate and its chain to the AMD root.],
  [Arm CCA], [Realm token], [Realm initial measurement], [The challenge of the token holds
    the statement digest followed by the nonce. Pending a stable verifier library for the
    token.],
)

Table 3: platforms without a row in Table 2.

=== Credential suites, issuer policy and signature modes <sec-tee-suites>

The registered credential suites are the rows `eddsa-rdfc-2022` and `ecdsa-rdfc-2019` of
Table 4 of #cite("ZKSPARQL-ZKVM"), each with the items that #zsec("sec-zkvm-suite-registry")
defines for it: the key of a row, the signed message, the document hash, the identity
value, the signature rule (#zreq("ZKVM-29") for Ed25519), the string in the policy digest
and the number in the guest request. For both, this method has one form of issuer policy,
listed keys, with one signature mode, hidden. The authorization table is the one that
Table 5 of #cite("ZKSPARQL-ZKVM") defines for listed keys, under #zreq("ZKVM-8"). A later
version registers a further suite of that table by naming it here, on the terms that
@sec-tee-platforms states for a platform.

Open issuers and revealed mode are outside this version. A revealed signature record needs
the checks of #msec("sec-alg-records") on the verifier's side and a journal that lists the
signed messages. The construction that adds both is the revealed journal of
#zreq("ZKVM-23") together with those checks.

== Compatibility table <sec-tee-compat>

Table 4 is the compatibility table (#mreq("VCQ-MTH-8")). Every supported row has listed
keys and hidden mode. "Implemented" describes revision `c2ef9d4` of the sparq repository,
with the entry points of @sec-tee-status. "Tests" names the tests of @sec-tee-vectors that
cover the row\; no row has a vector on the documents of #cite("ZKSPARQL-ANSWERS"). For a row
that the method leaves unsupported, the last column gives the reason and the construction
that would support it.

#[
#set text(size: 8pt)
#table(
  columns: (3.1fr, 2fr, 1.2fr, 1.8fr, 1.1fr, 2.8fr),
  table.header[Profile][Identifier][Specified][Implemented][Tests][Reason and construction],
  [`vcq:DataIntegrityRdfc`], [`eddsa-rdfc-2022`], [yes], [yes: enclave handler and
    verifier], [conformance, with a test chain], [],
  [`vcq:DataIntegrityRdfc`], [`ecdsa-rdfc-2019`, P-256 key], [yes], [in the relation code
    that the enclave handler calls\; untested through this method], [none], [],
  [`vcq:DataIntegrityRdfc`], [`ecdsa-rdfc-2019`, P-384 key], [no], [no], [none], [The suite
    registry of #cite("ZKSPARQL-ZKVM") has no row for the curve. A row there with a name of
    its own, registered here, with ECDSA over P-384 and SHA-384 in the enclave program.],
  [`vcq:DataIntegrityJcs`], [`eddsa-jcs-2022`], [no], [no], [none], [The signed message is
    two hashes over JCS forms of JSON, and the enclave program reads quads. An enclave
    program that parses the JSON document and converts it to RDF with fixed contexts.],
  [`vcq:DataIntegritySd`], [`ecdsa-sd-2023`, `bbs-2023`], [no], [no], [none], [A derived
    proof secures a view, and this method proves exact answers over whole credentials. A
    relation for contained results, with the verification of the suite's derived proof in
    the enclave program.],
  [`vcq:JoseCose`], [`EdDSA`, `ES256`, `ES384`], [no], [no], [none], [The issuer signs a
    JWS signing input or a COSE signature structure over a JSON payload, and the enclave
    program reads quads. An enclave program that verifies the signature over that input,
    parses the payload and converts it to RDF with fixed contexts.],
  [`vcq:MerkleRoot`], [`eddsa-sha256-merkle-2026`], [no], [no], [none], [The suite is a row
    of #cite("ZKSPARQL-ZKVM") that this method leaves unregistered: its credential records
    carry a tree salt beside the signature. Registration here, with the proof bytes of
    Table 11 of that document.],
  [`vcq:MerkleRoot`], [every other member], [no], [no], [none], [No suite row in
    #cite("ZKSPARQL-ZKVM"). A row there first, then registration here.],
  [`vcq:VcSdJwt`, `vcq:SdJwtVc`], [reserved], [no], [no], [none],
    [#cite("ZKSPARQL-ANSWERS") defines no conversion for them. A profile there first.],
)
]

Table 4: compatibility with the issuance profiles of #cite("ZKSPARQL-ANSWERS"),
#msec("sec-profile-registry").

== Proof method entry <sec-tee-entry>

#rid("TEE-7")
The `verificationKey` of an entry #strong[MUST] be a measurement of the platform of the
entry. On `aws-nitro` it #strong[MUST] be the 48 bytes of PCR0 of an enclave image file.

PCR0 is the SHA-384 digest #cite("FIPS180-4") that the platform computes over the enclave
image file as a whole #cite("NITRO-ENCLAVES"), so the key identifies the file without a
second digest in `parameters`. In a query request the key has the byte-string encoding of
#mreq("VCQ-DOC-8"). A verifier that accepts several enclave images sends them in several
requests, because a request has one entry per method IRI (#mreq("VCQ-REQ-14")).

#rid("TEE-8")
The `parameters` of an entry #strong[MUST] be a JSON object with the first three members of
Table 5, with or without `limits`, and with no other member.

#table(
  columns: (1.2fr, 0.8fr, 3.7fr),
  table.header[Member][Type][Value],
  [`platform`], [string], [An identifier of Table 2.],
  [`cryptosuite`], [string], [`eddsa-rdfc-2022` or `ecdsa-rdfc-2019`.],
  [`maxAge`], [number], [An integer from 1 to 600000: the largest age, in milliseconds, of
    an attestation document that `Verify` accepts.],
  [`limits`], [object], [The evaluation limits, as #zreq("ZKVM-12") defines the value.
    Without the member, every limit has its largest value.],
)

Table 5: the members of `parameters`.

The capacities of Table 9 of #cite("ZKSPARQL-ZKVM") hold for every request, as request
limits that this version fixes.

== Proof representation <sec-tee-proof>

#rid("TEE-9")
A method proof #strong[MUST] be a byte sequence of at most 16384 bytes for which `Parse` of
the platform of the entry returns an attestation document. On `aws-nitro` it is the CBOR
encoding #cite("RFC8949") of a COSE_Sign1 structure #cite("RFC9052"), with or without the
tag number 18 (#rref("TEE-16")).

For a method proof of $n$ bytes, `proofValue` has the letter `u` and $ceil(4n \/ 3)$
further characters (#mreq("VCQ-DOC-8")). A statement can have several method proofs: an
enclave answers each call of `Attest` with a new document, and CBOR gives one data item
several encodings. No step of this document
relies on a single one.

== Statement digest <sec-tee-digest>

#rid("TEE-10")
The statement digest $D(J)$ of a journal $J$ (#zreq("ZKVM-17")) #strong[MUST] be the
SHA-256 digest #cite("FIPS180-4") of the tag `sparq:vcq:tee-attestation:journal:v1`
followed by the bytes of $J$.

The tag is used for this digest alone, so the preimage of $D$ differs in its first bytes
from the preimage of every digest of #cite("ZKSPARQL-ZKVM"). The statement enters the
attestation document through $D$: `Verify` computes the expected journal of the statement
(#zreq("ZKVM-23")) and compares $D$ of it with the user data (#mreq("VCQ-STM-6")).

= Algorithms <sec-tee-algorithms>

This section defines the operations of #msec("sec-operations") (#mreq("VCQ-MTH-2")), with
the conventions of #msec("sec-alg-conventions"). `request` is the request that Validate
Query Request (#msec("sec-alg-validate")) returns for the stored request, `entry` one of
its entries and $h$ the request digest. The platform and the suite are those of `entry`. A
step that fails ends the operation, and the algorithm of #cite("ZKSPARQL-ANSWERS") that
called it raises the error which that algorithm names.

== Supports <sec-tee-supports>

Inputs: `request`\; `entry`. Output: ok, or a failure, which is either a failure on a
credential check or another failure (#msec("sec-alg-admit")).

+ If `request` has `holderBinding`, `statusPolicy`, `validityTime` or `earliestCreated`, fail
  on a credential check.
+ If `entry` fails #rref("TEE-7") or #rref("TEE-8"), fail.
+ If #rref("TEE-3") requires a failure, fail.
+ If the issuer policy has another form than listed keys, fail.
+ If the `signatureMode` of `request` lacks hidden, fail.
+ If no trust requirement names the profile of the suite, or `cryptosuite` of the request
  lacks the name of the suite, fail.
+ If the authorization table fails #zreq("ZKVM-8"), fail.
+ If `request` has `inputCommitment` and lists more than one signature mode, fail.
+ If the query fails #zreq("ZKVM-4"), fail.
+ If `maxPresentationBytes` is 0, or the query is an ASK or CONSTRUCT query and
  `maxResultSize` is 0, fail.
+ Return ok.

== DecodeTrustList <sec-tee-decode>

`DecodeTrustList(request, entry, bytes)` returns an error for every input, because
`Supports` fails for a request with a trust-list reference.

== EstablishKey <sec-tee-key>

Inputs: `request`\; `entry`. Output: ok, or a failure.

+ If `entry` fails #rref("TEE-7") or #rref("TEE-8"), fail.
+ If every byte of `entry.verificationKey` is zero, fail.
+ If none of the product's approved enclave images for the platform has the measurement
  `entry.verificationKey`, fail.
+ Return ok.

#rid("TEE-11")
A prover and a verifier component #strong[MUST] treat an enclave image file as approved
only on a decision of their operator that its software conforms to #rref("TEE-14") and
#rref("TEE-15"), and #strong[MUST] take the measurement of an approved image from the
publication that gave them the file or its source, or from a build of that source which
the operator made.

#rid("TEE-12")
A prover #strong[MUST] send a guest input to an enclave only when the enclave was started
from an approved enclave image in production mode.

An operator bases the decision on the source of the enclave program and on a build that it
trusts: its own, or a published one that a reproducible build confirms. A verifier
component needs the measurement alone\; a prover also needs the file. #rref("TEE-12")
protects the holder, because an enclave program of a verifier's choosing could hand the
credentials to its parent instance, and an enclave in debug mode opens them to that
instance.

== Order, GraphName, Commit, EncodeResult and DecodeResult <sec-tee-shared>

#rid("TEE-13")
A prover and a verifier component #strong[MUST] compute the following as
#cite("ZKSPARQL-ZKVM") defines them, read as @sec-tee-terms states: `Order`
(#zreq("ZKVM-19")), `GraphName` (#zreq("ZKVM-20")), the labels of blank nodes
(#zreq("ZKVM-30")), `Commit` (#zreq("ZKVM-22")) with the salt of #zreq("ZKVM-28"),
`EncodeResult` and `DecodeResult` with the normal form of a result (#zreq("ZKVM-32")), the
guest input (#zreq("ZKVM-18")), the guest request with its digest (#zreq("ZKVM-16")), and
the expected journal (#zreq("ZKVM-23")).

The nonce of the guest request is therefore $h$. The dataset text, the issuance link and
the cases in which `Prove` fails for a credential (#zreq("ZKVM-9"), #zreq("ZKVM-21")) are
those of #zsec("sec-zkvm-dataset"). For the same credentials, salt, suite, authorization
table and evaluation limits, the dataset commitment of this method equals the hidden-mode
commitment of the zkVM method, and under the conditions of #zsec("sec-zkvm-commit") the
full-disclosure commitment of #cite("ZKSPARQL-DISCLOSURE"). A request with an agreed
dataset commitment can thus list entries of these methods side by side.

#issue(4)[
  This method inherits three open issues of #cite("ZKSPARQL-ZKVM") through
  #rref("TEE-13") and #rref("TEE-14"). Issue 1 there: Table 2 of that document describes
  the admitted queries more coarsely than two implementations need in order to admit the
  same set. Issue 5 there: `EncodeResult` is injective on normal forms alone. Issue 6
  there: the query runs over the union of the credential graphs, so a solution leaves open
  which accepted issuer signed a given triple. The part of Issue 2 there that concerns the
  injectivity of the encodings applies as well. Each closes here when it closes in that
  document.
]

== Evaluate and Prove <sec-tee-prove>

`Evaluate` gives the holder service the result and the dataset commitment, and takes the
place in Create Answer Presentation (#msec("sec-alg-create")) that
#zsec("sec-zkvm-prove") describes. Both operations use `Run`.

`Run`. Inputs: `entry`\; a guest input. Output: a journal with an attestation document\; a
refusal\; or a failure.

+ Select an enclave that meets #rref("TEE-12") for the approved enclave image whose
  measurement is `entry.verificationKey`, starting one where none runs. If there is none,
  fail.
+ Send the guest input over the local channel of the platform, and wait for the answer
  within the prover's bound on a run. If none arrives, fail.
+ Return the answer.

The encoding of the guest input on the local channel is a matter between a prover and the
enclave program that it runs, and stays outside this document.

`Evaluate`. Inputs: `request`\; `entry`\; `mode`\; the witness, which is the credentials of
$C$ with their credential graphs, proof configurations, issuer records and issuer
signatures, and the salt. Output: the bytes of a canonical result and $k$\; or an error.

+ If `mode` is other than hidden, raise `PROOF_CREATION_ERROR`.
+ Form $k$ and the guest input by steps 1 to 4 of `Evaluate` of
  #zsec("sec-zkvm-prove"), with `Supports` and `EstablishKey` of this document, and raise
  the errors that those steps name.
+ Call `Run`. On a failure, raise `PROOF_CREATION_ERROR`. On a refusal, raise
  `RESULT_NOT_PROVABLE_ERROR`: after step 2 and Build Input Dataset, #rref("TEE-14") leaves
  the cases of #zreq("ZKVM-7") alone.
+ Let $J$ be the journal of the answer and $r$ `DecodeResult` of its result member. If that
  fails, $r$ is outside normal form, or the dataset commitment of $J$ differs from $k$,
  raise `PROOF_CREATION_ERROR`.
+ Return $r$ and $k$.

A prover that holds the software of the approved image can obtain $J$ in step 3 by running
that software outside an enclave, which gives the same journal and no document.

`Prove`. Inputs: `request`\; `entry`\; the statement $x$\; the witness of `Evaluate`.
Output: a method proof\; or a failure, for which #msec("sec-alg-create") raises
`PROOF_CREATION_ERROR`.

+ If `x.signatureMode` is other than hidden, fail. Form the guest input by step 2 of
  `Evaluate`. If a step raises an error, fail.
+ Call `Run`, or take the answer of the call by which `Evaluate` obtained `x.result` for
  this guest input. On a failure or a refusal, fail.
+ If the journal of the answer differs from the expected journal of `request`, `entry` and
  $x$, fail.
+ If `Verify` fails for `request`, `entry`, $x$ and the document of the answer at the
  prover's time, fail.
+ Return the bytes of the document.

== The conditions on an enclave program <sec-tee-relation>

#rid("TEE-14")
An enclave program #strong[MUST] call `Attest` for a guest input that it received only when
the conditions G1 to G10 and G12 of #zreq("ZKVM-24") hold for that input and a journal $J$,
the suite of the guest request is registered for this method (@sec-tee-suites), its
signature mode is hidden and, for a query that passes #zreq("ZKVM-4"), G11 holds. It
#strong[MUST] then call `Attest` once, with $D(J)$ (#rref("TEE-10")) as the user data and
the nonce of the guest request as the document nonce, and answer with $J$ and the
document that the call returns. For a query that passes #zreq("ZKVM-4") it #strong[MUST]
answer with a refusal, without a call of `Attest`, in every other case, and when the
conditions hold it #strong[MUST] answer with $J$ unless a case of #zreq("ZKVM-7") applies.

#rid("TEE-15")
An enclave program #strong[MUST] keep inside the enclave every value that it derives from
the credential records or the salt of a guest input, with two exceptions: the journal, and
the user data of the call of `Attest`. Its answer #strong[MUST] consist of the journal and
the document, or of a refusal that names the failed condition. On `aws-nitro` the call of
`Attest` #strong[MUST] leave the field `public_key` absent.

`Evaluate`, `Prove` and `Verify` test #zreq("ZKVM-4") before they rely on an enclave
program, so no accepted method proof depends on the answer of an enclave program for
another query. #rref("TEE-14") gives every document of a conforming enclave program a user
data that is the statement digest of a journal for which the conditions held, which is
what the soundness argument uses (@sec-tee-soundness).

== Platform aws-nitro <sec-tee-nitro>

This section defines the six functions of @sec-tee-platforms for `aws-nitro`, on the
attestation document that #cite("NITRO-ENCLAVES") describes. `Attest` is the attestation
request of the Nitro Secure Module, and the local channel is a vsock connection between a
parent instance and its enclave.

#rid("TEE-16")
`Parse(bytes)` #strong[MUST] return a document only when all of N1 to N4 hold, and a
failure otherwise.

/ N1, size: `bytes` has at most 16384 bytes.
/ N2, COSE_Sign1: `bytes` is one CBOR data item with no further byte, and that item is an
  array of four members, or the tag number 18 on such an array. The members are, in order, a byte string (the protected
  header), a map (the unprotected header), a byte string (the payload) and a byte string
  (the signature).
/ N3, algorithm: The content of the protected header is one CBOR data item with no further
  byte, a map whose first entry with the integer key 1 has the integer value $-35$, the identifier of ES384
  #cite("RFC9053").
/ N4, payload: The content of the payload is one CBOR data item with no further byte, a
  map. Each of its keys is a
  text string and a name of Table 6, each name occurs at most once, each required name
  occurs, and each value is as Table 6 states.

#table(
  columns: (1.5fr, 0.9fr, 3.6fr),
  table.header[Key][Presence][Value],
  [`module_id`], [required], [A text string, which names the enclave.],
  [`timestamp`], [required], [An unsigned integer below $2^64$: `Time(doc)`.],
  [`digest`], [required], [The text string `SHA384`.],
  [`pcrs`], [required], [A map of at most 32 entries. Each key is an unsigned integer below
    32, the index of a PCR, and occurs once. Each value is a byte string of 32, 48 or 64
    bytes.],
  [`certificate`], [required], [A byte string of 1 to 1024 bytes: the DER encoding of the
    X.509 certificate of the key that signed the document.],
  [`cabundle`], [required], [An array of 1 to 8 byte strings, each of 1 to 1024 bytes: DER
    encodings of X.509 certificates, of which the first is the vendor root certificate.],
  [`user_data`, `nonce`, `public_key`], [optional], [Null, or a byte string of at most 1024
    bytes. A field that is null counts as absent. `UserData(doc)` is `user_data` and
    `Nonce(doc)` is `nonce`.],
)

Table 6: the payload of an attestation document of `aws-nitro`, with the limits of this
method.

`Measure(doc)` is the value of the entry of `pcrs` with the index 0, and a failure for a
document without that entry. `Debug(doc)` is true when every byte of that value is zero: an
enclave in debug mode has PCRs of zero bytes #cite("NITRO-ENCLAVES"). Table 7 lists the
PCRs to which the platform gives a meaning.

#table(
  columns: (0.6fr, 4fr),
  table.header[Index][Digest of],
  [0], [The enclave image file.],
  [1], [The kernel and the bootstrap of the enclave image file.],
  [2], [The application of the enclave image file.],
  [3], [The IAM role of the parent instance.],
  [4], [The instance ID of the parent instance.],
  [8], [The signing certificate of the enclave image file.],
)

Table 7: the PCRs of `aws-nitro` #cite("NITRO-ENCLAVES"). This method reads PCR0.

#rid("TEE-17")
`Chain(doc, now)` #strong[MUST] return ok only when all of C1 to C6 hold, and a failure
otherwise. Let $t$ be `Time(doc)` and $n$ be `now`, each divided by 1000 and rounded down:
two times in seconds.

/ C1, root: The first member of `cabundle` equals the DER encoding of the pinned root in
  every byte.
/ C2, root validity: The validity period of the pinned root contains $t$ and $n$, its two
  ends included.
/ C3, authorities: Every member of `cabundle` is a certificate with a basic constraints
  extension that marks a certification authority and with a key usage extension that has
  `keyCertSign`.
/ C4, signer: Where `certificate` has a key usage extension, the extension has
  `digitalSignature`.
/ C5, path: The certification path validation of #cite("RFC5280"), section 6, succeeds
  twice, for the time $t$ and for the time $n$, with the pinned root as the trust anchor,
  `certificate` as the target and the members of `cabundle` after the first as the
  candidate intermediate certificates. Every signature on the path is an ECDSA signature
  over P-384 with SHA-384 #cite("FIPS186-5"). The validation applies the validity periods,
  the basic constraints and the path length constraints, and fails for a certificate with
  a critical extension that it leaves unprocessed. It accepts every well-formed extended
  key usage.
/ C6, signature: The subject public key of `certificate` is a point of P-384. The
  signature member of the COSE_Sign1 is 96 bytes, the integers $r$ and $s$ of 48 bytes
  each with the most significant byte first, and is a valid ECDSA signature with SHA-384
  #cite("FIPS186-5") under that key over the CBOR encoding, with definite lengths in their
  shortest form, of the array of #cite("RFC9052"), section 4.4: the text string
  `Signature1`, the protected header as received, an empty byte string, and the payload as
  received.

#rid("TEE-18")
A verifier component #strong[MUST] hold the pinned root as part of its own configuration,
and #strong[MUST] test, when it loads the root, that the SHA-256 digest of the DER encoding
equals the digest of Table 2.

The limits of Table 6 are limits of this method. A document within them that the platform
produces passes N1 to N4\; a later version of the platform that exceeds one takes a new
row of Table 2.

== Verify <sec-tee-verify>

Inputs: `request`\; `entry`\; the statement $x$ that #msec("sec-alg-verify") builds\; the
method proof, a byte sequence\; `now`, the time that the function `now` of that algorithm
returns, in milliseconds since 1970-01-01T00:00:00Z. Output: ok\; or a failure, for which
that algorithm raises `METHOD_PROOF_ERROR`.

+ If the method proof has more than 16384 bytes, fail.
+ If the query of `request` fails #zreq("ZKVM-4"), fail.
+ If `entry` fails #rref("TEE-7") or #rref("TEE-8"), the product lacks the configuration
  of `entry`, or `x.signatureMode` is other than hidden, fail.
+ Let $J$ be the expected journal of `request`, `entry` and $x$ (#rref("TEE-13")). If its
  computation fails, fail.
+ Let `doc` be `Parse` of the method proof. If `Parse` or `Chain(doc, now)` fails, fail.
+ If `Time(doc)` is greater than `now` + 60000, or `now` − `Time(doc)` is greater than
  `parameters.maxAge`, fail.
+ If `Measure(doc)` fails, `Debug(doc)` is true, or `Measure(doc)` differs from
  `entry.verificationKey`, fail.
+ If `UserData(doc)` is absent or differs from $D(J)$ (#rref("TEE-10")), fail.
+ If `Nonce(doc)` is absent or differs from the nonce of the guest request of step 4, fail.
+ Return ok.

#rid("TEE-19")
A verifier component #strong[MUST] run `Verify` with the entry of the stored request, for
which `EstablishKey` returned ok before the request was sent, and with a time from its own
clock.

A document passes `Verify` again until its age exceeds `maxAge`. One acceptance per request
is the work of the challenge store of the verifier service (#msec("sec-sec-replay")), and
the document nonce ties the document to $h$.

= Security Considerations <sec-tee-security>

This section is non-normative, except for @sec-tee-trust, which is the declaration of row
6 of Table 1. Each claim carries an assurance word of #mreq("VCQ-MTH-6").

== What the verifier has to trust <sec-tee-trust>

- The platform vendor, for A1 to A4: for `aws-nitro`, that AWS keeps secret the private
  keys of the root certificate and of every certificate below it, and that the hypervisor
  and the Nitro Secure Module report the true PCR0 of an enclave and the user data and
  document nonce that its program passed.
- The isolation of an enclave from its parent instance and from the other tenants of the
  machine, side channels included.
- The operator's approval of the enclave image (#rref("TEE-11")): that the software with
  the measurement of the entry meets #rref("TEE-14") and #rref("TEE-15"). No proof covers
  the program's code.
- SHA-256, SHA-384, ECDSA over P-384, and the signature scheme of the suite.
- Each issuer, for the conversion of its JSON document to the quads that it signed
  (#zsec("sec-zkvm-dataset")), and for the content.
- Its own verifier service, for the checks of #cite("ZKSPARQL-ANSWERS") that
  @sec-tee-soundness names, and its own clock.

== Soundness and completeness <sec-tee-soundness>

Soundness (#mreq("VCQ-STM-1")). Suppose Verify Answer Presentation
(#msec("sec-alg-verify")) returns `verified` true with an entry of this method, the
approved enclave image of the entry meets #rref("TEE-14"), and A1 to A3 hold for the
platform. Then, except where the producer found a SHA-256 collision or forged an issuer
signature, a witness exists for which S1 to S4 of #msec("sec-statement") hold.

+ `Verify` returned ok, so the method proof parses to a document whose signature chain
  ends at the pinned root (`Chain`), which is recent (step 6), has the measurement of the
  entry and comes from production mode (step 7), and carries $D(J)$ for the expected
  journal $J$ and the nonce $h$ (steps 8 and 9). Assurance: tested, by conformance tests of
  the implementation's document checks against a chain made for the tests
  (@sec-tee-vectors).
+ By A1 and A2, an enclave that the platform started in production mode from the approved
  enclave image called `Attest` with the user data $D(J)$. Assurance: assumed (Issue 1).
+ By #rref("TEE-14") the enclave program made that call for a guest input and a journal
  $J'$ with $D(J') = D(J)$ for which G1 to G12 hold. The preimage of $D$ is the tag
  followed by the journal, so $J'$ equals $J$ short of a collision, and by
  @sec-tee-binding the guest request of that input is the one of `request`, `entry` and
  the statement $x$. Assurance: assumed, on the operator's approval.
+ From G1 to G12, steps 2 and 3 of the argument of #zsec("sec-zkvm-soundness") give S1 to
  S4 for the credentials of that input, in hidden mode under listed keys. Assurance: that
  of #cite("ZKSPARQL-ZKVM"), assumed (Issue 4).

Every step is tested or assumed, so the property is conditional on each of them
(#mreq("VCQ-MTH-6")), and no bound on the probability of the exception is derived.

Completeness (#mreq("VCQ-STM-2")). For a request that passes `Supports`, an enclave image
that both parties approved, and a witness whose credentials pass #zreq("ZKVM-9"),
#zreq("ZKVM-21"), `Order` and the limits, `Evaluate` returns a result and `Prove` a method
proof that `Verify` accepts, outside the cases of #zreq("ZKVM-7") and on four premises: the
enclave answers within the prover's bound\; the verifier's clock is at most 60000
milliseconds behind the clock of the attesting module\; the verification falls within
`maxAge` of the document's time\; and the pinned root and the certificates of the document
are valid at that time. `Order` excludes a credential whose signature its cryptosuite
accepts and #zreq("ZKVM-29") refuses, a declared limit of the method. Assurance: assumed.
The conformance tests cover a round trip on the implementation's own request structure\;
none covers the operations on the documents of #cite("ZKSPARQL-ANSWERS") (Issue 2).

#issue(1)[
  Steps 2 and 3 of the soundness argument rest on the platform vendor and on the
  operator's approval. No published proof covers the isolation of an enclave, the vendor's
  handling of its keys or the absence of side channels, the enclave program has had no
  audit against #rref("TEE-14") and #rref("TEE-15"), and no error bound is derived
  (#mreq("VCQ-STM-1")). An independent evaluation of the platform, an audit of an approved
  enclave image with a reproducible build of it, and a reviewed bound that adds the
  advantages against ECDSA over P-384, SHA-256 and the signature scheme of the suite
  close this issue.
]

Issuer attribution is as #zsec("sec-zkvm-soundness") describes it for listed keys: a
solution attests that each matched triple comes from a credential of an issuer of the
authorization table, and a verifier that needs a claim from one particular issuer lists
the keys of that issuer alone (Issue 4).

== Binding, freshness and possession <sec-tee-binding>

Binding (#mreq("VCQ-STM-4")) has three links. The expected journal fixes every field of
the statement (Table 8). The statement digest fixes the journal, by the collision
resistance of SHA-256. The signature of the document covers the user data, by A2.

#table(
  columns: (1.1fr, 4.4fr),
  table.header[Field of the statement][Bound by],
  [`request`], [The nonce $h$ inside the guest request digest of $J$, and again as the
    document nonce\; the query text is also a direct input of that digest.],
  [`entry`], [The measurement, which `Verify` compares with `verificationKey`\; the suite's
    string and the limits text inside the policy digest of $J$. `platform` decides which
    documents `Parse` and `Chain` accept, and `maxAge` which ages. A request has one entry
    of this method (#mreq("VCQ-REQ-14")), which comes from the stored request
    (#mreq("VCQ-STM-5")), so $h$ fixes all of it.],
  [`policy`], [The rows inside the policy digest, which are the entries of `x.policy` that
    the authorization table selects\; $h$ binds the other entries.],
  [`inputCommitment`], [The dataset commitment member of $J$.],
  [`result`], [The result member of $J$, for a result in normal form.],
  [`signatureMode`], [Constant: hidden. The policy digest of $J$ is that of hidden mode.],
  [`revealedRecords`], [Constant: empty. $J$ lists no signed message.],
  [`resultKind`], [Constant: exact answer.],
)

Table 8: how the expected journal binds each field of the statement (#mreq("VCQ-STM-4"),
#mreq("VCQ-STM-6")).

Two statements that `Verify` accepts with one document have one user data, hence one
journal or a SHA-256 collision, and two statements with one journal agree in every field
of Table 8 by the argument of #zsec("sec-zkvm-binding"). Assurance: for the journal
encoding, that of #cite("ZKSPARQL-ZKVM"), assumed (Issue 4)\; for the signature link,
assumed (Issue 1). Because a statement has several method proofs (@sec-tee-proof), the
binding runs from the method proof to the statement and leaves the converse open.

Freshness has two sources. The challenge of the request, whose single use is a duty of the
verifier service (#msec("sec-sec-replay")), bounds the number of acceptances. The time of
the document bounds its age: a document that was made more than `maxAge` before the
verification fails step 6, whatever the validity window of the request.

Possession. A document with the nonce $h$ was made after the request existed, short of a
guess of $h$, and its time places the run of the enclave at most `maxAge` before the
verification. Under A1 it shows that an enclave with the approved image held the
credentials in that interval. The party that sent the guest input to the enclave is
unnamed in the document, and the document passes `Verify` for anyone who presents it, so
the method leaves holder identity to `holderBinding` of #cite("ZKSPARQL-ANSWERS"), which
this version of the method lacks (`Supports`, step 1).

== Resource exhaustion <sec-tee-limits>

A verifier component tests the length of a method proof before it parses a byte (`Verify`
step 1), and computes the expected journal before it parses, at a cost that the request,
the capacities and the two limits of `EncodeResult` bound. Table 6 bounds every part of a
parsed document: 32 PCRs of at most 64 bytes, 8 certificates of the chain and one of the
signer, each of at most 1024 bytes, and three fields of at most 1024 bytes. `Chain`
therefore parses at most 9 certificates and runs two path validations over at most 7
candidate intermediate certificates and one signature verification. A prover bounds a run
by the capacities, by the evaluation limits and by a bound of its own, and tests the size
of the guest input before it calls `Run`.

== Key and image handling <sec-tee-keys>

A verifier that took a measurement of a holder's choosing would accept the document of a
program of that holder's choosing, such as one that attests the expected journal for
credentials that no issuer signed. The measurement changes with every byte of the enclave
image file, so two builds of one source agree in PCR0 only when the build is reproducible,
and the parties of an exchange use one published image or one reproducible build
(#rref("TEE-11")). A verifier that replaces an approved image sends requests with the new
measurement\; documents of the old image then fail step 7 of `Verify`. The pinned root is
configuration of the verifier component, checked against its published digest
(#rref("TEE-18")), and a presentation supplies only the certificates below it.

== Cryptographic agility and lifetime <sec-tee-agility>

@sec-tee-platforms states which changes keep the method IRI\; a new enclave image for the
same conditions takes a new entry alone. A vendor root certificate has an end of validity,
after which `Chain` fails for every document (C2)\; a successor root is a change to a
registered row and takes a new platform identifier. An attestation document proves
nothing after `maxAge`, so a verifier that relies on a method proof later records when it
verified it and with which result. When an assumption of Table 9 on which soundness
rests fails, a document that is first verified afterwards is no evidence. When a hiding
assumption fails, recorded presentations reveal more, and what they proved stands.

== Security against classical and quantum adversaries <sec-tee-pq>

The classical and the quantum adversary are those of #msec("sec-adversaries"). The two
registered configurations, `aws-nitro` with `eddsa-rdfc-2022` and `aws-nitro` with
`ecdsa-rdfc-2019`, differ in the row on issuer authenticity alone. Soundness of an answer
needs the first two rows, issuer authenticity and binding. #emph[Assumed] is the assurance
word of #mreq("VCQ-MTH-6"): the cell rests on the named assumption, and no analysis covers
the platform or the parameters in use (Issue 1). #emph[Fails] marks a property that the
adversary breaks.

#[
#set text(size: 8.5pt)
#table(
  columns: (2.2fr, 2.4fr, 2.4fr),
  table.header[Property, and what it rests on][Classical adversary][Quantum adversary],
  table.cell(colspan: 3)[#strong[Platform: `aws-nitro`]],
  [Unforgeability of an attestation document (A1, A2): unforgeability of ECDSA over P-384
    for every key of the chain, and the secrecy of the vendor's private keys], [Assumed
    (Issue 1).], [Fails: #cite("SHOR") computes the private key of every certificate of
    the chain from its public key.],
  [Integrity of the run, and confidentiality of the guest input towards the parent
    instance and the other tenants of the machine: the isolation of the enclave by hardware
    and hypervisor], [Assumed (Issue 1), side channels included in
    the assumption. Towards the parent instance, confidentiality in transit needs the
    construction of Issue 3.], [Assumed on the same ground: the isolation argument uses no
    computational assumption. The local channel carries the guest input without
    cryptography, so the quantum adversary gains nothing there.],
  table.cell(colspan: 3)[#strong[Credential suite]],
  [Issuer authenticity (S1): unforgeability of Ed25519 #cite("ED25519-SEC") or of ECDSA
    over P-256 #cite("VC-DI-ECDSA"), with G6 checked by the enclave program], [Assumed.],
    [Fails for both registered suites #cite("SHOR").],
  table.cell(colspan: 3)[#strong[Every configuration]],
  [Binding of the statement to a document: the encodings of @sec-tee-binding and the
    collision resistance of SHA-256. Binding of the dataset commitment to the canonical
    documents and proof configurations: the same], [Assumed (Issue 4).], [Assumed, with a
    lower margin #cite("BHT")\; no bound is derived. The link from the document to its
    signer fails with the first row.],
  [Hiding of the credentials from the verifier: the approved enclave program
    (#rref("TEE-15")), and for the dataset commitment the salt, with SHA-256 as a random
    function], [Assumed for a salt of the holder's choosing. An agreed salt hides from a
    party that lacks it\; a party that has it tests candidate credentials.], [As for the
    classical adversary, with a lower margin #cite("GROVER"), also for a recorded
    presentation.],
  [Unlinkability of two presentations of one credential (@sec-tee-link)], [Fails for
    presentations that share an enclave or a parent instance. Assumed, on the hiding row,
    for presentations with new salts from enclaves that share neither.], [As for the
    classical adversary.],
  [Replay resistance, one acceptance per challenge: the challenge store of the verifier
    service (#msec("sec-sec-replay"))], [Holds by that store.], [Holds.],
)
]

Table 9: the security of the registered configurations against the two adversaries.

The method has no configuration that resists a quantum adversary: the attestation
signature and both issuer suites rest on elliptic-curve discrete logarithms. Such a
configuration needs a platform whose vendor signs attestation documents with a
post-quantum signature scheme, and a credential suite with a post-quantum issuer
signature.

= Privacy Considerations <sec-tee-privacy>

This section is non-normative.

== What the verifier learns <sec-tee-learns>

The statement carries the result and the dataset commitment. Beyond it the verifier
learns the attestation document, in the clear:

- `module_id`, which names the enclave\;
- `timestamp`, the time of the run to the millisecond\;
- every PCR that the attesting module reports: with those of Table 7, the software of the
  enclave, the IAM role and the instance ID of the parent instance as digests, and the
  signing certificate of the image file as a digest\;
- `certificate`, the signer certificate, which is particular to the enclave, and the
  certificates of `cabundle`, the vendor's certification authorities between the root and
  the signer\;
- the length of the method proof, and whether and when an answer arrives. The time can
  grow with the work of the enclave program, and a holder service can mask its errors
  (#mreq("VCQ-ALG-14")).

== What stays hidden, and on what assumption <sec-tee-hiding>

The method proof is hardware evidence and contains no zero-knowledge proof. What it hides
follows from what the document is computed from: the statement digest, $h$ and values of
the platform. The quads of the credentials, the issuer signatures, the number of
credentials, the row of each credential in the authorization table and the salt stay
inside the enclave and with the holder. This holds under three assumptions (Table 9): the
approved enclave program meets #rref("TEE-15"), the enclave is isolated, and the dataset
commitment hides its inputs. The exceptions are those of #zsec("sec-zkvm-hiding"): the
row, when the authorization table has one\; the salt of an agreed dataset commitment that
the verifier knows\; and, with that salt, whether a guessed set of credentials is the
committed one. The result reveals what the query selects, so a verifier who writes the
query decides how much it learns (#msec("sec-priv-exposed")).

== Linkability <sec-tee-link>

Three groups of values recur, whatever the salt. `module_id` and `certificate` recur
across the presentations that one enclave produces, and link them to each other. PCR3 and
PCR4 recur across the presentations of every enclave of one parent instance, and link them
to that instance and to the account context of its IAM role. PCR0, PCR1, PCR2 and PCR8
recur for every holder that uses the approved image, and tell holders apart only as far as
they use different images. Under an agreed dataset commitment the commitment recurs as
well. Verifiers who compare such values, or results that identify a person, correlate the
holder (#msec("sec-priv-correlation")). Two presentations of one credential with new salts
(#zreq("ZKVM-28")), from enclaves that share neither an instance nor a parent instance,
share what their results and the observables of @sec-tee-learns carry, and no further
value.

== The holder's choices <sec-tee-choices>

The holder service shows the holder the result of `Evaluate` and what the document reveals
before it calls `Prove` (#msec("sec-priv-consent")). A holder that starts a new enclave for
each presentation removes `module_id` and `certificate` as links. PCR3 and PCR4 then still
link the presentations of one parent instance\; a new parent instance per presentation, or
an enclave service that many holders share, removes that link or spreads it over the
service's users.

== The enclave's host and third parties <sec-tee-third>

The parent instance receives the guest input before the enclave does, so whoever controls
the parent instance reads the credentials and the salt. A holder that runs the parent
instance itself discloses them to the enclave alone and relies on the vendor for the
isolation of both. A holder that uses the parent instance of another party discloses them
to that party, unless it encrypts the guest input to a key that the enclave attests
(Issue 3). Third parties named in a credential are exposed through the result
(#msec("sec-priv-third")).

#issue(3)[
  The method defines no encrypted channel from a holder to an enclave, so a holder that
  uses an enclave service of another party trusts that party with its credentials. An
  enclave program that creates a key pair, attests the public key in the field
  `public_key` of a first document bound to a nonce of the holder, and decrypts a guest
  input that the holder encrypted to that key closes this issue\; it changes
  #rref("TEE-15") and with it the method IRI.
]

= Appendix A: Test vectors <sec-tee-vectors>

This section is non-normative.

#issue(2)[
  #mreq("VCQ-MTH-7") requires test vectors that cover each operation. None is published on
  the documents of #cite("ZKSPARQL-ANSWERS"): no entry point takes those documents
  (@sec-tee-status), and the repository holds no attestation document from an enclave of
  the registered platform. The planned positive vectors are P1, `eddsa-rdfc-2022`, and P2,
  `ecdsa-rdfc-2019`, each with the inputs and outputs of every operation, the journal, the
  statement digest, and a document of an approved enclave image with the time at which it
  verifies. One negative vector is planned per failing step of `Verify`, per condition N1
  to N4 and C1 to C6, per case of #zreq("ZKVM-7") and per limit of Table 6.
]

The conformance tests of revision `c2ef9d4` are in `proof-methods/tee/tests/tee.rs`. They
sign documents with a certificate chain that the tests create, under a root of their own
in the place of the pinned root, and run the enclave handler outside an enclave.

- Accepted: five fixture queries over one and over four `eddsa-rdfc-2022` credentials,
  each with the statement that the relation code computes without an enclave.
- Rejected by `Verify`: a changed result\; another request nonce, root or measurement\; a
  document that is too old or dated ahead of the clock\; a changed byte\; another document
  nonce\; an algorithm other than ES384\; a PCR0 of zero bytes\; a signer certificate
  outside the chain\; a document over the size limit\; a signature mode other than hidden.
- Rejected by `Chain`: an exceeded path length constraint\; a certification authority
  without `keyCertSign`\; a critical extension that the validation leaves unprocessed\; a
  signer certificate or a root that is valid at one of the two times alone.
- The enclave handler refuses a query that the relation refuses, and the embedded root
  certificate has the digest of Table 2.

= Appendix B: Implementation status <sec-tee-status>

This section is non-normative. It describes revision `c2ef9d4`. The normative text states
the intended method.

#table(
  columns: (1.6fr, 3.2fr),
  table.header[Part of the crate `sparq-vcq-tee` (`proof-methods/tee`)][What it does],
  [`nitro::verify`], [`Parse`, `Chain` and the freshness test of `Verify` for `aws-nitro`,
    with the root as an argument.],
  [`verify`], [The remaining steps of `Verify`, in hidden mode.],
  [`protocol::handle`], [The enclave program's handling of one guest input: it calls the
    relation code that the zkVM guest program runs (`proof-methods/disclosed`), then the
    attesting module.],
  [`sparq-vcq-tee-enclave`, `sparq-vcq-tee-holder`], [The program of the enclave image,
    which serves one guest input per connection of the local channel, and a holder-side
    driver that sends fixture requests and verifies the answers.],
  [`nitro/run.sh`], [Builds the enclave image, starts it and runs the driver. It needs an
    EC2 instance with Nitro Enclaves enabled.],
)

Table 10: the implementation.

The code differs from the normative text in six places.

- The method proof is a JSON object with the members `version`, `platform` and
  `attestation`, of which the last holds the attestation document (#rref("TEE-9")).
- The statement digest is the SHA-256 digest of the tag
  `sparq:vcq:tee-attestation:statement:v1` followed by a JSON encoding of the journal
  record (#rref("TEE-10")).
- The verifier takes a trust policy with a root, a set of PCR0 values and a largest age,
  in the place of an entry with `parameters` (#rref("TEE-7"), #rref("TEE-8")).
- The verifier and the enclave handler take the implementation's own request structure, in
  the place of the documents of #cite("ZKSPARQL-ANSWERS") (#rref("TEE-13")).
- The parser of the attestation document reads the first CBOR data item of the method
  proof, of the protected header and of the payload, and accepts bytes after it
  (#rref("TEE-16")).
- The method identifier is the string `urn:sparq:vcq:method:tee-attestation`, with the
  version as a separate number (row 1 of Table 1).

The code does not yet meet every requirement of this draft. The sparq project records each
place where the code differs from this draft as an implementation task, named by the
requirement identifiers of this document.

= Appendix C: Requirement index <sec-tee-req-index>

Table 11 assigns each requirement to the classes of products that it binds: E (entry), MP
(method proof), P (prover), V (verifier component) and EP (enclave program).

#table(
  columns: (1fr, 3.4fr),
  table.header[Classes][Requirements `TEE-<n>`, by $n$],
  [E], [7, 8],
  [MP, P, V], [9],
  [P], [1, 12],
  [V], [18, 19],
  [EP], [14, 15],
  [P, V], [2, 3, 4, 6, 11, 13, 16, 17],
  [P, EP], [5],
  [P, V, EP], [10],
)

Table 11: the requirements by class.

= Appendix D: Revision history <sec-tee-revisions>

This section is non-normative.

- 14 December 2026: first version, written as a proof method specification of
  #cite("ZKSPARQL-ANSWERS").

= References <sec-tee-refs>

== Normative references <sec-tee-refs-normative>

#references((
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
  ("FIPS186-5", [NIST. #emph[Digital Signature Standard (DSS)]. FIPS PUB 186-5, February
    2023.]),
  ("NITRO-ENCLAVES", [Amazon Web Services. #emph[AWS Nitro Enclaves User Guide], sections
    "Cryptographic attestation" and "Verifying the root of trust".
    https://docs.aws.amazon.com/enclaves/latest/user/.]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997. https://www.rfc-editor.org/rfc/rfc2119.]),
  ("RFC5280", [Cooper, D.; Santesson, S.; Farrell, S.; Boeyen, S.; Housley, R.; Polk, W.
    #emph[Internet X.509 Public Key Infrastructure Certificate and Certificate Revocation
    List (CRL) Profile]. RFC 5280, IETF, May 2008.
    https://www.rfc-editor.org/rfc/rfc5280.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174.]),
  ("RFC8949", [Bormann, C.; Hoffman, P. #emph[Concise Binary Object Representation
    (CBOR)]. RFC 8949, IETF, December 2020. https://www.rfc-editor.org/rfc/rfc8949.]),
  ("RFC9052", [Schaad, J. #emph[CBOR Object Signing and Encryption (COSE): Structures and
    Process]. RFC 9052, IETF, August 2022. https://www.rfc-editor.org/rfc/rfc9052.]),
  ("RFC9053", [Schaad, J. #emph[CBOR Object Signing and Encryption (COSE): Initial
    Algorithms]. RFC 9053, IETF, August 2022. https://www.rfc-editor.org/rfc/rfc9053.]),
  ("VC-DI-ECDSA", [Sporny, M.; Longley, D.; Bernstein, G. (eds). #emph[Data Integrity ECDSA
    Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-ecdsa-20250515/.]),
  ("VC-DI-EDDSA", [Sporny, M.; Bernstein, G.; Thibodeau Jr, T. (eds). #emph[Data Integrity
    EdDSA Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-eddsa-20250515/.]),
  ("ZKSPARQL-ANSWERS", [The sparq project. #emph[SPARQL Query Answers over Verifiable
    Credentials]. Unofficial Proposal Draft, 2026. Published on this site as
    `zksparql-answers`.]),
  ("ZKSPARQL-ZKVM", [The sparq project. #emph[zkVM Proof Method for SPARQL Query Answers].
    Proof method specification of this set. Published on this site as
    `zksparql-zkvm-method`.]),
))

== Informative references <sec-tee-refs-informative>

#references((
  ("BHT", [Brassard, G.; Høyer, P.; Tapp, A. Quantum cryptanalysis of hash and claw-free
    functions. #emph[ACM SIGACT News] 28(2), 1997. https://doi.org/10.1145/261342.261346.]),
  ("ED25519-SEC", [Brendel, J.; Cremers, C.; Jackson, D.; Zhao, M. The Provable Security of
    Ed25519: Theory and Practice. #emph[IEEE Symposium on Security and Privacy], 2021.
    https://doi.org/10.1109/SP40001.2021.00042.]),
  ("GROVER", [Grover, L. K. A fast quantum mechanical algorithm for database search.
    #emph[STOC 1996]. https://doi.org/10.1145/237814.237866.]),
  ("SHOR", [Shor, P. W. Polynomial-Time Algorithms for Prime Factorization and Discrete
    Logarithms on a Quantum Computer. #emph[SIAM Journal on Computing] 26(5), 1997.
    https://doi.org/10.1137/S0097539795293172.]),
  ("ZKSPARQL-DISCLOSURE", [The sparq project. #emph[Disclosure Proof Methods for SPARQL
    Query Answers]. Proof method specification of this set. Published on this site as
    `zksparql-disclosure-methods`.]),
))
