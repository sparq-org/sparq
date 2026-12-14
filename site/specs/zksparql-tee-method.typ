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

// A Rust path of the implementation: in HTML the exact identifier, in PDF with a line
// break after the module prefix, so that a narrow table cell can hold it.
#let modpath(prefix, name) = context {
  if target() == "html" { raw(prefix + "::" + name) } else [#raw(prefix + "::")#linebreak()#raw(name)]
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
  attestation document: a statement, signed with a key of the platform vendor, that names
  the program by a digest and carries a digest of the statement of the presentation. The
  method proof is that document. The verifier receives the result, a commitment to the
  credentials used and the document, and checks the signature, the program digest, the age
  of the document and the statement digest. An entry of a query request selects a
  configuration: the platform, of which this version registers AWS Nitro Enclaves
  #cite("NITRO-ENCLAVES") and Google Cloud Confidential Space #cite("GCP-CS"), and the
  cryptosuite of the credentials, which is `eddsa-rdfc-2022` #cite("VC-DI-EDDSA") or
  `ecdsa-rdfc-2019` #cite("VC-DI-ECDSA") with a P-256 key. The method has listed keys with hidden mode and proves exact answers.
]

#sotd()

This document describes a research prototype. It has had no external security audit.

The text was written against revision `1777000` of the sparq repository, which implements
both platforms. @sec-tee-status lists where the code differs from
this document.

The method has no feature at risk of its own. It inherits CONSTRUCT queries, which are at
risk in #cite("ZKSPARQL-ANSWERS"). Open issues are marked "Issue" with a number. Issue 2
records that the test vectors which #mreq("VCQ-MTH-7") requires are still to be published.

= Introduction <sec-tee-intro>

This section is non-normative.

A verifier lists this method in a query request when it wants an exact answer to a query
with aggregates, property paths, subqueries or `ORDER BY`, over credentials whose issuers
sign RDF, when the holder is to produce the method proof by evaluating the query as an
ordinary program does, and when the verifier accepts the trust of @sec-tee-trust, at whose
centre stands the vendor of a computing platform.

A #emph[trusted execution environment] is a facility of a computing platform that runs a
program in memory which the platform's hardware and its lowest software layer keep apart
from every other program on the machine, the operating system and the administrator of
the machine included. One running instance is an #emph[enclave]. The platform computes a
#emph[measurement], a digest over the software in the file from which it starts the
enclave. On request of the software inside, a component of the platform signs an
#emph[attestation document] that carries the measurement together with bytes that the
software chose. The vendor publishes the public keys under which the signature is
verified: a root certificate at which the certificate chain of the signing key ends, or
the signing keys themselves. A party that trusts the vendor and knows which software has a
given measurement thus learns, from a document alone, that this software produced the
bytes.

The method uses that mechanism as follows. The holder service evaluates the query on its
own machine and shows the holder the result. When the holder consents, the service forms
the input that the zkVM method #cite("ZKSPARQL-ZKVM") gives to its guest program, which
holds values of the request, the credentials and a salt, and sends it to an enclave on a
machine that it operates or controls, over a channel that it controls.
The software of the enclave, the #emph[enclave program], enforces the conditions of the
zkVM method on that input: it verifies each issuer signature against the issuer keys of
the request, builds the dataset, evaluates the query again and forms the journal, the
byte sequence that states the request, the dataset commitment and the result. It obtains
an attestation document whose program-chosen bytes are a digest of the journal and the
request digest, and answers with the journal and the document. The holder service
compares the journal with the one that it expects, and sends the verifier the result, the
commitment and, as the method proof, the document. The verifier service computes the
journal that it expects, and accepts
when the signature of the document verifies under the vendor's keys that it holds, the
measurement equals the `verificationKey` of the entry, the document is recent, and it
carries the digest of the expected journal. The enclave reads the credentials\; the
verifier receives the statement and the document alone.

This version registers two platforms. On AWS Nitro Enclaves the component that signs
belongs to the hypervisor of AWS, and its key has a certificate chain to a root
certificate of AWS. On Google Cloud Confidential Space the enclave is a container on a
virtual machine of the kind that Google Cloud calls a Confidential VM, and the
attestation document is a signed token that an attestation service of Google issues for
that container. On both, the enclave program enforces the same conditions and the
document carries the same two digests. The platforms differ in who signs the document and
in how a verifier obtains the signer's key.

== Terminology <sec-tee-terms>

This document uses the terms and the prefixes of #cite("ZKSPARQL-ANSWERS"),
#msec("sec-terminology"). From #cite("ZKSPARQL-ZKVM"), #zsec("sec-zkvm-terms"), it uses
tag, guest input, guest request with its nonce, journal, credential suite, proof
configuration, authorization table, document hash, identity value, capacity and evaluation
limits. CBOR terms, such as
data item, map, array, byte string, text string and tag number, are those of
#cite("RFC8949"). Three lists follow: the terms of every platform, the terms of
`aws-nitro` and the terms of `gcp-confidential-space`. The paragraph after the lists states
the form that each general term takes on each platform.

/ #dfn[trusted execution environment] (TEE): A facility of a computing platform that runs a
  program in memory and processor state which the platform reserves for that program, and
  that issues signed statements about the program.
/ #dfn[platform]: A TEE product of one vendor, with its format of signed statement. A row
  of Table 2.
/ #dfn[enclave]: One running instance of a program in a TEE.
/ #dfn[hypervisor]: The software layer of a machine that runs virtual machines on it and
  assigns memory and processors to each.
/ #dfn[host]: The machine, physical or virtual, with which a party starts an enclave.
/ #dfn[enclave image]: The stored software from which a platform starts an enclave, in the
  format of the platform.
/ #dfn[production mode]: The way of starting an enclave in which the platform isolates the
  enclave from every other party, the party that operates its host included.
/ #dfn[debug mode]: A way of starting an enclave for development, in which the platform
  opens the enclave to inspection by the party that operates its host.
/ #dfn[measurement]: A digest, formed by a rule of the platform over contents of an enclave
  image, that the platform reports for an enclave which it started from that image in
  production mode.
/ #dfn[measured software]: The contents of an enclave image that its measurement covers.
/ #dfn[attesting module]: The component of a platform that signs statements about an
  enclave when the software of the enclave asks for one by the call `Attest`
  (@sec-tee-platforms).
/ #dfn[attestation document]: The byte string that an attesting module produces and signs
  in answer to a call of `Attest`. Its #dfn[authenticated fields] are the part that the
  signature covers. They carry the measurement of the calling enclave, the time, and two
  byte strings that the caller chose: the #dfn[user data] and the #dfn[document nonce].
/ #dfn[enclave program]: The measured software of an enclave image, taken as one
  program that receives a guest input and answers with a journal and an attestation
  document, or with a refusal (@sec-tee-relation). It enforces the conditions that the
  guest program of #cite("ZKSPARQL-ZKVM") enforces.
/ #dfn[local channel]: The connection over which a prover sends a guest input to an enclave
  and receives the answer. Its two #dfn[endpoints] are the prover, which hands a message to
  the connection, and the enclave program, which takes it (#rref("TEE-20")).
/ #dfn[trust anchor]: The public keys of a platform vendor against which `Chain`
  (@sec-tee-platforms) verifies the signature of an attestation document, in the copy that
  a prover or a verifier component holds.
/ #dfn[approved enclave image]: An enclave image, with its measurement, that the operator
  of a prover or of a verifier component approves under #rref("TEE-11"), and on
  `gcp-confidential-space` also under #rref("TEE-29") (@sec-tee-key).
/ #dfn[statement digest]: The 32 bytes $D(J)$ that this method computes from a journal $J$
  (@sec-tee-digest).
/ #dfn[configuration]: A pair of a platform and a credential suite that this method
  registers (@sec-tee-configurations). The platform and the suite of an entry are those
  that its `parameters` name.

The terms of `aws-nitro` are the following.

/ #dfn[parent instance]: A virtual machine of AWS that starts an enclave, lends it memory
  and processors, and holds one end of the socket connection to the enclave.
/ #dfn[enclave image file]: One file that holds all software of an enclave, which is the
  kernel, the bootstrap and the application, and beside the software a description of the
  file and, in a signed file, a signature.
/ #dfn[platform configuration register] (PCR): A numbered value in which the platform
  reports a measurement of an enclave or a digest that identifies part of the enclave's
  surroundings.
/ #dfn[signer certificate]: The X.509 certificate #cite("RFC5280") that contains the public
  key with which the signature of an attestation document is verified.
/ #dfn[vendor root certificate]: The self-signed X.509 certificate that AWS publishes as
  the end of the certificate chain of every attestation document. A verifier component
  holds its own copy, the #dfn[pinned root].

The terms of `gcp-confidential-space` are the following.

/ #dfn[container]: A group of processes that the operating system of a machine runs apart
  from its other processes, with files of their own, started from a container image.
/ #dfn[container image]: The files and the settings from which a container starts, in the
  form of #cite("OCI-IMAGE"). Its #dfn[image manifest] is a JSON object that names, each
  by its SHA-256 digest, a configuration, which holds the settings of the image such as
  its command, its environment and its labels, and the layers, which hold its files. A
  #dfn[container registry] is a server that stores container images and serves the
  manifest, the configuration and each layer under its digest.
/ #dfn[JSON Web Signature] (JWS): A signed message of #cite("RFC7515"). In its
  #dfn[compact serialization] it is three strings joined by two periods. The first two are
  the base64url encodings without padding (#cite("RFC7515"), section 2) of the
  #dfn[JOSE header], a JSON object that names the signature algorithm (`alg`) and, in the
  tokens of this platform, the key (`kid`), and of the signed content, the payload. The
  third is the encoding of the signature, which covers the #dfn[signing input]: the first
  two strings with the period between them. #dfn[RS256] is the signature algorithm
  RSASSA-PKCS1-v1_5 with SHA-256 (#cite("RFC7518"), section 3.3).
/ #dfn[JSON Web Token] (JWT): A message of #cite("RFC7519") that carries a JSON object, the
  #dfn[claims set]. This document uses the form in which the message is a JWS and the
  claims set its payload. Each member of the claims set is a #dfn[token claim]: a
  statement of the signer under a name, registered or private, such as the time of issue
  (`iat`) or the intended recipient (`aud`).
/ #dfn[JSON Web Key Set] (JWKS): A JSON object whose member `keys` is an array of public
  keys, each a JSON object with a key type (`kty`) and, where it has one, a key identifier
  (`kid`) #cite("RFC7517").
/ #dfn[OpenID Connect] (OIDC): A protocol in which a server, the #dfn[token issuer], signs
  JWTs #cite("OIDC-CORE"). A token issuer is named by an HTTPS URL. At the path
  `/.well-known/openid-configuration` below that URL it publishes a JSON object, the
  #dfn[discovery document], whose member `jwks_uri` is the URL of the token issuer's JWKS
  #cite("OIDC-DISCOVERY").
/ #dfn[Confidential VM]: A virtual machine of Google Cloud whose processor protects it
  from the hypervisor under a hardware model of the processor. The #dfn[hardware models]
  that this method admits are the three of K6 (#rref("TEE-25")) #cite("GCP-CVM-ATTEST"). Under
  AMD SEV the processor encrypts the memory of the machine with a key of that machine
  alone, and under AMD SEV-ES it also encrypts the state of its registers when the
  hypervisor takes over the processor #cite("AMD-SNP-WP"). Under Intel TDX the processor
  runs the machine as a trust domain #cite("INTEL-TDX").
/ #dfn[virtual TPM]: A device that the hypervisor of Google gives a Confidential VM, in the
  manner of a Trusted Platform Module: it records digests of the software that the machine
  starts and signs reports of them #cite("GCP-CVM-ATTEST").
/ #dfn[guest firmware]: The firmware with which the hypervisor of Google starts a
  Confidential VM, the first software of the machine.
/ #dfn[Confidential Space image]: The operating system image of Google with which a
  Confidential VM of this platform starts #cite("GCP-CS"). Its #dfn[launcher] is the
  program of that image that starts one container on the machine, the workload, and
  obtains attestation tokens for it.
/ #dfn[workload]: The container that the launcher starts. The #dfn[workload image] is the
  container image from which the launcher starts it, and the #dfn[image digest] is the
  SHA-256 digest of its image manifest.
/ #dfn[attestation token]: A JWT in JWS compact serialization with an RS256 signature that
  the attestation service of Google issues when the launcher requests a custom token of
  the token type `OIDC` for the workload #cite("GCP-CS-EXTERNAL"). Its authenticated fields
  are the JOSE header and the claims set.
/ #dfn[launch policy]: The settings of a workload image, in labels of its configuration,
  that state which settings of the launcher the party that operates the Confidential VM
  may change, among them whether that party may replace the command of the image and
  which variables of its environment it may set #cite("GCP-CS-LAUNCH").
/ #dfn[pinned key set]: The keys that a prover or a verifier component holds from the JWKS
  of the token issuer of attestation tokens (#rref("TEE-26")).
/ #dfn[audience policy]: The list of pairs that a holder service keeps, each of a verifier,
  named by the `domain` of a request (#mreq("VCQ-REQ-18")), and an audience that the
  holder service permits as the recipient of the attestation tokens of this method in
  presentations to that verifier (#rref("TEE-27")).
/ #dfn[entry audience]: The member `audience` of the `parameters` of an entry (Table 5),
  which $h$ covers.
/ #dfn[approved audience]: The entry audience where the audience policy of the holder
  service has the pair of the `domain` of the request and that string (#rref("TEE-27")).
/ #dfn[authorized prover]: The prover of the holder service that operates or controls the
  host of a workload (#rref("TEE-20")), as the workload authenticates it on the local
  channel.
/ #dfn[reserved audiences]: The strings `https://sts.googleapis.com`, the default audience
  of the tokens of Google #cite("GCP-CS"), and `https://sts.google.com`, which
  #cite("GCP-CS-EXTERNAL") excludes as the audience of a custom token. The two sources name
  different hosts, and this method reserves both.
/ #dfn[release approval]: The approval of the holder at `decide` (#mreq("VCQ-ALG-8")), for
  the single presentation or as a rule that covers it, read as the values of a token that
  the holder releases: for each name of a member of the JOSE header or of the claims set,
  the values that the approval covers (#rref("TEE-32")).

On `aws-nitro` the host is a parent instance and the local channel a socket connection
between the parent instance and the enclave. The enclave image is an enclave image file,
the measurement PCR0, the trust anchor the pinned root, and the attesting module the
attestation service of the Nitro Hypervisor, which the software of an enclave reaches
through the Nitro Secure Module, the enclave's device for requests to that service. The
authenticated fields also carry the other PCRs of the enclave, the signer certificate and
the certificates of the authorities above it. On `gcp-confidential-space` the host is a
Confidential VM, the enclave the workload, the enclave image the workload image, the
measurement the image digest, the trust anchor the pinned key set, the attesting module the
attestation service of Google, which the software of a workload reaches through the
launcher, and the attestation document an attestation token.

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

Demonstration of conformance by test vectors is pending: Issue 2 states which vectors are
planned. With them, a verifier component returns the stated output for each vector at the
test clock of the vector, and `Verify` accepts what a prover returns for a positive one.

/ Conforming entry (E): A proof method entry of a query request.
/ Conforming method proof (MP): A byte sequence for which `Verify` (@sec-tee-verify)
  returns ok, relative to a request, an entry, a statement and a time.
/ Conforming prover (P): Software that implements `Supports`, `EstablishKey`, `ResultKind`,
  `Order`, `GraphName`, `Commit`, `EncodeResult`, `DecodeResult`, `Evaluate` and `Prove`.
/ Conforming verifier component (V): Software that implements `Supports`, `EstablishKey`,
  `ResultKind`, `DecodeTrustList`, `EncodeResult`, `DecodeResult` and `Verify`.
/ Conforming enclave program (EP): The measured software of an enclave image.

#rid("TEE-1")
For every input of `Prove`, a prover #strong[MUST] return a method proof that is conforming
for the given request, entry and statement at the return time, which step 6 of `Prove`
reads from the prover's clock, or raise the error that @sec-tee-prove names.

#rid("TEE-2")
A product #strong[MUST] return, for every operation of its class and every input, an output
that the algorithm of this document returns for that input. A verifier component thus
returns ok from `Verify` for exactly the inputs for which @sec-tee-verify returns ok.

#rid("TEE-3")
A prover or verifier component #strong[MUST] implement at least one configuration.
`Supports` of a product #strong[MUST] fail for an entry whose configuration the product
lacks.

The requirements of one platform bind a product that implements that platform, within the
classes that @sec-tee-req-index assigns: #rref("TEE-16") to #rref("TEE-18") a product that
implements `aws-nitro`, and #rref("TEE-22") to #rref("TEE-32") a product that implements
`gcp-confidential-space`. A product that implements one platform alone meets
#rref("TEE-3") for the entries of the other by the failure of `Supports`.

= Data Model <sec-tee-data>

== Declaration <sec-tee-declaration>

#table(
  columns: (0.45fr, 1.3fr, 3.4fr),
  table.header[\#][Item][Value],
  [#decl("1")], [IRI], [`urn:sparq:vcq:method:tee-attestation:v1`],
  [#decl("2")], [Kind of proof], [Attestation: an attestation document of the platform of
    the entry (@sec-tee-platforms).],
  [#decl("3")], [Who can verify], [Anyone who has the request, the statement, the method
    proof and the trust anchor of the platform, for as long as the time-dependent checks of
    `Verify` allow: step 6, and C2 and C5 on `aws-nitro` or K3 and K4 on
    `gcp-confidential-space` (@sec-tee-verify). The holder
    produces the method proof with an enclave, without the verifier.],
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
    `parameters` (@sec-tee-entry)\; the capacities of Table 9 of #cite("ZKSPARQL-ZKVM"),
    the document limits of Table 6 and the limits of #rref("TEE-23") and #rref("TEE-24"),
    which this version fixes.],
  [#decl("9")], [Entry], [`verificationKey` is the measurement of the enclave image, 48
    bytes on `aws-nitro` and 32 bytes on `gcp-confidential-space`, and `parameters` has the
    members of Table 5 (@sec-tee-entry, @sec-tee-key).],
  [#decl("10")], [Fixed choices among permitted results], [The result of the query
    evaluation procedure of the approved enclave image of the entry (#rref("TEE-5")).],
  [#decl("11")], [Public inputs and binding], [The values of the signed document that
    `Verify` compares: the measurement, the user data, the document nonce and the time, and
    on `gcp-confidential-space` also the audience, which K2 compares with
    `parameters.audience`. The statement digest occupies the user data and the request
    digest the document nonce. On `aws-nitro` the two are the fields `user_data` and
    `nonce` of the signed payload, and on `gcp-confidential-space` the first and the second
    member of the token claim `eat_nonce`, among the signed inputs of #rref("TEE-23") to
    #rref("TEE-25") (@sec-tee-digest, @sec-tee-binding).],
  [#decl("12")], [Dataset commitment], [#zreq("ZKVM-22") (@sec-tee-shared)],
  [#decl("13")], [`proofValue`], [The byte-string encoding of an attestation document of at
    most 16384 bytes: at most 21847 characters (@sec-tee-proof).],
  [#decl("14")], [Issuance link], [The enclave program recomputes each signed message from
    the quads that the query reads (#zsec("sec-zkvm-dataset")).],
  [#decl("15")], [Possession], [Shown in part. For an accepted presentation, under the
    trust of @sec-tee-trust, the measured software of the approved image processed a
    witness for the request, and the document was created after the request digest
    existed. The document dates its own creation alone: the claim has no bound on when the
    program received the credentials or last held them, and it names neither the operator
    of the enclave nor the presenter, so a presentation can be forwarded
    (@sec-tee-binding).],
  [#decl("16")], [Entry points], [`Evaluate`, `Prove` and `Verify`\; for the
    implementation, @sec-tee-status.],
  [#decl("17")], [Soundness and completeness], [@sec-tee-soundness],
  [#decl("18")], [Limits before expensive work], [The size limit of row 13, the limits of
    Table 6 and of #rref("TEE-23"), and @sec-tee-limits],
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
that the query evaluation procedure of the measured software of the approved enclave image
of the entry returns for the query, the input dataset and the evaluation limits. The
choice is thus fixed for every such dataset, also for one whose guest input an enclave
program rejects and for one that has no guest input. `Evaluate` runs that procedure on the
holder service (@sec-tee-prove), and an enclave program #strong[MUST] use it when it
reaches step 2 of #rref("TEE-14"). Which SELECT results are ordered, and what the order of
the solutions of the others means, is as #zreq("ZKVM-6") states.

The closed list of cases that the method refuses (#mreq("VCQ-ANS-6")) is that of
#zreq("ZKVM-7"). `Evaluate` (@sec-tee-prove) states the error, and the ordered rule of
#rref("TEE-14") the refusal, for each of them and for a result that has no canonical
result.

== Configurations <sec-tee-configurations>

An entry names one platform and one credential suite. Every credential of a presentation
under that entry is secured with the suite, and the method proof is a document of the
platform.

=== Platforms <sec-tee-platforms>

A platform provides the following items.

- Its identifier, by which an entry selects it.
- Its trust anchor, with the way in which a prover and a verifier component obtain and
  test their copy.
- The length of a measurement, which is the length of `verificationKey`.
- Its time granularity: the number of milliseconds in the unit in which its documents
  state their time.
- To a prover and its enclave program: the way to start an enclave from an enclave image
  in production mode\; the local channel from the prover to the enclave\; and, inside
  the enclave, the call `Attest(userData, nonce)`, by which the enclave program obtains
  from the attesting module an attestation document with these two byte strings.
- To a prover and a verifier component, the seven functions below and the platform
  conditions. `Measure`, `UserData`, `Nonce`, `Time` and `Debug` read the authenticated
  fields alone.

/ `Parse(bytes)`: The attestation document that the bytes encode, or a failure.
/ `Chain(doc, now)`: Ok when the signature of `doc` verifies over its authenticated fields
  under a public key that the trust anchor authenticates, by the signature and trust
  checks of the platform, which can read the time of the document and the time `now`. A
  failure otherwise.
/ `Measure(doc)`: The value that `doc` reports as the measurement of the calling enclave,
  which for an enclave in production mode is the measurement of its enclave image, or
  a failure for a document without one.
/ `UserData(doc)`, `Nonce(doc)`: The user data and the document nonce: the two arguments of
  the call of `Attest` that produced `doc`, each a byte string or absent.
/ `Time(doc)`: The time at which the attesting module created `doc`, by the clock of the
  module, in milliseconds since 1970-01-01T00:00:00Z.
/ `Debug(doc)`: The rejection test of the platform for evidence of a production launch:
  false when the authenticated fields of `doc` show, by the rule of the platform, that the
  platform started the calling enclave in production mode under conditions that the
  platform admits, and true for every other document.
/ Platform conditions: Conditions on `doc`, the entry and `now` that the section of the
  platform states beside the seven functions. `gcp-confidential-space` has eight
  (#rref("TEE-25")), and `aws-nitro` has none.

#rid("TEE-6")
A prover and a verifier component #strong[MUST] use the platform of the entry through these
functions and conditions, with the trust anchor that Table 2 names for the platform, and
#strong[MUST] treat an identifier outside Table 2 as a platform that they lack.

A row of Table 2 is registered with the properties A1 to A5 stated, each with its
assurance (@sec-tee-pq).

/ A1, evidence of a measured program: Take a document for which `Chain` returns ok, the
  platform conditions hold, `Measure` returns $m$, and `UserData` and `Nonce` return byte
  strings $u$ and $v$. Except where its producer forged a signature of the certification
  path or of the document, broke the isolation of an enclave or, on
  `gcp-confidential-space`, placed in the pinned key set a key outside the token issuer's
  authorized signing keys, the attesting module wrote the authenticated fields of the document in
  answer to a call of `Attest` with the arguments $u$ and $v$ from an enclave that the
  platform started from an enclave image, and $m$ is the value that the platform reports for that enclave. Every
  way in which the measured software of that image can obtain such a document is a call
  of `Attest`, which #rref("TEE-14") governs.
/ A2, program-chosen fields: The authenticated fields hold the user data and the document
  nonce, which together have room for at least 64 bytes. For every document that a call
  `Attest(u, v)` with byte strings $u$ and $v$ within that room returns, `UserData` returns
  $u$ and `Nonce` returns $v$, unchanged.
/ A3, debug indicator: `Debug` returns true for every document of an enclave in debug mode.
  A document for which A1 gives an origin and `Debug` returns false thus comes from an
  enclave in production mode, so $m$ is the measurement of its enclave image. A3 gives no
  origin of its own.
/ A4, published trust anchor: The vendor publishes the keys of the trust anchor, and
  anyone who holds a copy verifies a document against it without interaction and without
  a secret.
/ A5, authenticated time: The authenticated fields hold the time at which the attesting
  module created the document, and `Time` returns it.

#[
#set text(size: 9.5pt)
#show raw: set text(size: 8pt)
#table(
  columns: (2.3fr, 2.1fr, 1.3fr, 2fr, 1.6fr),
  table.header[Identifier][Attestation document][Measurement][Trust anchor][Status],
  [`aws-nitro`], [The attestation document of AWS Nitro Enclaves #cite("NITRO-ENCLAVES"): a
    COSE_Sign1 structure #cite("RFC9052") with an ES384 signature (@sec-tee-nitro).], [PCR0,
    48 bytes (#rref("TEE-7")).], [The pinned root: the AWS Nitro Enclaves root certificate
    G1, with the digest that follows this table (#rref("TEE-18")).], [Specified and
    implemented, with the differences of @sec-tee-status.],
  [`gcp-confidential-space`], [The attestation token of Google Cloud Confidential Space
    #cite("GCP-CS"): a JWT #cite("RFC7519") in JWS compact serialization with an RS256
    signature (@sec-tee-gcp).], [The image digest of the workload image, 32 bytes
    (#rref("TEE-7")).], [The pinned key set: keys of the JWKS of the token issuer
    `https://confidentialcomputing.googleapis.com` (#rref("TEE-26")).], [Specified and
    implemented, with the differences of @sec-tee-status.],
)
]

Table 2: the registered platforms.

The time granularity is 1 on `aws-nitro` and 1000 on `gcp-confidential-space`. The pinned
root is identified by the SHA-256 digest #cite("FIPS180-4") of the certificate's encoding
in the Distinguished Encoding Rules (DER). The digest of the DER encoding of the AWS Nitro
Enclaves root certificate G1, as AWS publishes it #cite("NITRO-ENCLAVES"), is the following
64 hexadecimal digits, read across the two lines.

```
641a0321a3e244efe456463195d60631
7ed7cdcc3c1756e09893f3c68f79bb5b
```

The token issuer of `gcp-confidential-space` replaces the keys of its JWKS over time, so the
pinned key set is identified by the token issuer and by the way of #rref("TEE-26") to obtain it,
and has no fixed digest.

A later version of this document registers a further platform by a new row of Table 2 with
these items and a section that defines its seven functions as @sec-tee-nitro and
@sec-tee-gcp do. The new row leaves the registered rows and the method IRI unchanged. A change to a registered row
takes a new identifier for the row, and a change to an algorithm of @sec-tee-algorithms,
to #rref("TEE-14") or to #rref("TEE-15") takes a new method IRI (#mreq("VCQ-MTH-1")).
Table 3 gives partial mappings for platforms that this version leaves unregistered: what
each platform offers for the items above, and what a row still needs. This document
states no security property for them. Its rows for Intel TDX and AMD SEV-SNP describe a
document that the processor's own key signs and that carries no signed time.
`gcp-confidential-space` runs on processors of both vendors and has A5 from the attestation
service of Google, which signs the time of issue into its token. Its hardware models
include AMD SEV and AMD SEV-ES, which the row of Table 3 for AMD SEV-SNP does not cover, so
that row lends `gcp-confidential-space` no property (@sec-tee-gcp).

#[
#set text(size: 9pt)
#table(
  columns: (0.9fr, 1.3fr, 1.3fr, 2.4fr, 2fr),
  table.header[Platform][Attestation document][Measurement][Mapping][Outstanding for a row],
  [Intel TDX], [The TD quote, the signed statement of the platform #cite("INTEL-TDX") for
    a trust domain (TD), the virtual machine that the platform isolates.],
    [The initial measurement of the TD (MRTD) and its four runtime measurement registers
    (RTMR[0] to RTMR[3]) #cite("INTEL-TDVF").], [The 64 bytes of the field REPORTDATA hold
    the statement digest followed by the nonce of the guest request. `Chain` validates the
    quote with the verification collateral of the Intel provisioning certification
    service: the platform status, the identity of the quoting enclave and the certificate
    revocation information with which a quote is verified.], [A5: the
    quote has no signed time of its creation #cite("INTEL-TDX"), and the mapping fills
    REPORTDATA. The definitions of the seven functions.],
  [AMD SEV-SNP], [The attestation report #cite("AMD-SNP").], [The field MEASUREMENT of the
    report.], [The mapping covers a report that the guest requests with the message
    `SNP_MSG_REPORT_REQ` and whose field SIGNING_KEY is 0, the Versioned Chip Endorsement
    Key (VCEK) in its legacy form. The guest puts the statement digest followed by the
    nonce into the 64 bytes of the field REPORT_DATA. `Chain` validates the report under
    the certificate of that key and the chain of that certificate to the AMD root.],
    [A5: the report has no signed time of its creation #cite("AMD-SNP"), and the mapping
    fills REPORT_DATA. The other values of SIGNING_KEY, and a report that the host
    requests. The definitions of the seven functions.],
  [Arm CCA], [The realm token.], [The realm initial measurement.], [The challenge of the
    token holds the statement digest followed by the nonce.], [A stable verifier library
    for the token, and on it the definitions of the seven functions.],
)
]

Table 3: partial mappings for platforms without a row in Table 2.

=== Credential suites, issuer policy and signature modes <sec-tee-suites>

The registered credential suites are the rows `eddsa-rdfc-2022` and `ecdsa-rdfc-2019` of
Table 4 of #cite("ZKSPARQL-ZKVM"), each with the items that #zsec("sec-zkvm-suite-registry")
defines for it: the key of a row, the signed message, the document hash, the identity
value, the signature rule (#zreq("ZKVM-29") for Ed25519), the string in the policy digest
(#zreq("ZKVM-15")) and the number in the guest request. For both, this method has one form of issuer policy,
listed keys, with one signature mode, hidden. The authorization table is the one that
Table 5 of #cite("ZKSPARQL-ZKVM") defines for listed keys, under #zreq("ZKVM-8"). A later
version registers a further suite of that table by naming it here, on the terms that
@sec-tee-platforms states for a platform.

Open issuers and revealed mode are outside this version. A revealed signature record needs
the checks of #msec("sec-alg-records") on the verifier's side and a journal that lists the
signed messages. The construction that adds both is the revealed journal of
#zreq("ZKVM-23") together with those checks.

== Compatibility table <sec-tee-compat>

Table 4 is the compatibility table (#mreq("VCQ-MTH-8")), with one row per identifier of
each issuance profile of #msec("sec-profile-registry") and per member of
#cite("ZK-MERKLE-CRYPTOSUITE"). "Specified" gives the forms of issuer policy and the
signature modes, which hold on both platforms. "Implemented" describes revision `1777000`
of the sparq repository and names the entry points (@sec-tee-status). "Fixture tests" names the tests of
@sec-tee-vectors that exercise the row on the implementation's own structures, and
"Vector" states whether a published vector on the documents of #cite("ZKSPARQL-ANSWERS")
covers it. For a row that the method leaves unsupported, the last column gives the reason
and the construction that would support it.

#[
#set text(size: 8pt)
#show raw: set text(size: 7pt)
#table(
  columns: (2.4fr, 1.2fr, 2.6fr, 1.6fr, 0.8fr, 2.7fr),
  table.header[Identifier][Specified][Implemented][Fixture tests][Vector][Reason and
    construction],
  table.cell(colspan: 6)[#strong[Profile `vcq:DataIntegrityRdfc`]],
  [`eddsa-rdfc-2022`], [yes: listed keys, hidden mode], [`aws-nitro`: yes, `protocol::handle`
    and `verify`. `gcp-confidential-space`: yes,
    `protocol::evaluate`, `protocol::attest` and #modpath("confidential_space", "verify")],
    [`aws-nitro`: conformance, with a test chain. `gcp-confidential-space`: conformance,
    with test keys], [none], [],
  [`ecdsa-rdfc-2019`, P-256 key], [yes: listed keys, hidden mode], [in part: the relation
    code that `protocol::handle` calls, which the `gcp-confidential-space` path
    calls as well], [none], [none], [],
  [`ecdsa-rdfc-2019`, P-384 key], [no], [no], [none], [none], [The suite registry of
    #cite("ZKSPARQL-ZKVM") has no row for the curve. A row there with a name of its own,
    registered here, with ECDSA over P-384 and SHA-384 in the enclave program.],
  table.cell(colspan: 6)[#strong[Profile `vcq:DataIntegrityJcs`]],
  [`eddsa-jcs-2022`], [no], [no], [none], [none], [The signed message is two hashes over
    JCS forms of JSON, and the enclave program reads quads. An enclave program that parses
    the JSON document and converts it to RDF with fixed contexts.],
  table.cell(colspan: 6)[#strong[Profile `vcq:DataIntegritySd`]],
  [`ecdsa-sd-2023`], [no], [no], [none], [none], [A derived proof secures a view, and this
    method proves exact answers over whole credentials. A relation for contained results,
    with the verification of the derived proof of `ecdsa-sd-2023` in the enclave program.],
  [`bbs-2023`], [no], [no], [none], [none], [The reason of `ecdsa-sd-2023`. The same
    relation, with the verification of a BBS proof in the enclave program.],
  table.cell(colspan: 6)[#strong[Profile `vcq:JoseCose`]],
  [`EdDSA`], [no], [no], [none], [none], [The issuer signs a JWS signing input or a COSE
    signature structure over a JSON payload, and the enclave program reads quads. An
    enclave program that verifies an Ed25519 signature over that input, parses the payload
    and converts it to RDF with fixed contexts.],
  [`ES256`], [no], [no], [none], [none], [The reason and the construction of `EdDSA`, with
    ECDSA over P-256 and SHA-256.],
  [`ES384`], [no], [no], [none], [none], [The reason and the construction of `EdDSA`, with
    ECDSA over P-384 and SHA-384.],
  table.cell(colspan: 6)[#strong[Profile `vcq:MerkleRoot`]],
  [`eddsa-sha256-merkle-2026`], [no], [no], [none], [none], [The suite is a row of
    #cite("ZKSPARQL-ZKVM") that this method leaves unregistered: its credential records
    carry a tree salt beside the signature. Registration here, with the proof bytes of
    Table 11 of that document.],
  [`eddsa-sha256-merkle-salted-2026`], [no], [no], [none], [none], [#cite("ZKSPARQL-ZKVM")
    has no suite row. A row there with the leaf rule of the member and its salts in the
    guest input, then registration here.],
  [`schnorr-poseidon2-merkle-2026`], [no], [no], [none], [none], [#cite("ZKSPARQL-ZKVM")
    has no suite row. A row there with the Poseidon2 hash and the Schnorr verification of
    the member in the enclave program, then registration here.],
  [`mldsa44-sha256-merkle-2026`], [no], [no], [none], [none], [#cite("ZKSPARQL-ZKVM") has
    no suite row. A row there with the leaves and the root of `eddsa-sha256-merkle-2026`
    and ML-DSA-44 verification in the enclave program, then registration here.],
  [`schnorr-poseidon2-merkle-pos-2026`], [no], [no], [none], [none],
    [#cite("ZKSPARQL-ZKVM") has no suite row, and #cite("ZK-MERKLE-CRYPTOSUITE") marks the
    member as provisional. A row there that recomputes the roots of the member, its index
    tree included, from all quads of the credential, then registration here.],
  table.cell(colspan: 6)[#strong[Reserved profiles]],
  [`vcq:VcSdJwt`], [no], [no], [none], [none], [#cite("ZKSPARQL-ANSWERS") reserves the IRI
    and defines no conversion for it. A profile there first.],
  [`vcq:SdJwtVc`], [no], [no], [none], [none], [As for `vcq:VcSdJwt`.],
)
]

Table 4: compatibility with the issuance profiles of #cite("ZKSPARQL-ANSWERS"),
#msec("sec-profile-registry"), and the members of #cite("ZK-MERKLE-CRYPTOSUITE").

== Proof method entry <sec-tee-entry>

#rid("TEE-7")
On `aws-nitro` the `verificationKey` of an entry #strong[MUST] be the 48 bytes of PCR0 of
an enclave image file. On `gcp-confidential-space` it #strong[MUST] be the 32 bytes of the
SHA-256 digest of the image manifest of a workload image, an image manifest of
#cite("OCI-IMAGE") for one platform.

PCR0 is the measurement that AWS defines for an enclave image file #cite("NITRO-EIF"), and
the value that the command `nitro-cli build-enclave` reports for the file that it builds.
It covers the measured sections of the file and leaves out the metadata and the signature
of the file. A registry can also name a workload image by an image index, a list of
manifests for several platforms with a digest of its own\; the key is the digest of the
one manifest from which the Confidential VM starts the workload, and `Verify` accepts a
token only where its image digest is that manifest's (@sec-tee-gcp). The image digest of
a token is the string `sha256:` followed by 64 hexadecimal digits, and the key holds the
32 bytes that the digits encode. The manifest names the configuration and the layers by
their digests, so the image digest covers the files and the settings of the image, its
launch policy included\; that the launcher starts the workload from the configuration and
the layers which match those digests is an assumption of @sec-tee-trust. On both
platforms the key thus identifies the measured software, and `parameters` needs no second
digest. In a query request the key has the byte-string
encoding of
#mreq("VCQ-DOC-8"). A request has one entry per method IRI (#mreq("VCQ-REQ-14")), so a
verifier that accepts several measurements sends one request for each.

#rid("TEE-8")
The `parameters` of an entry #strong[MUST] be a JSON object with the first three members of
Table 5, with `audience` exactly when `platform` is `gcp-confidential-space`, with or
without `limits`, and with no other member.

#table(
  columns: (1.2fr, 0.8fr, 3.7fr),
  table.header[Member][Type][Value],
  [`platform`], [string], [An identifier of Table 2.],
  [`cryptosuite`], [string], [`eddsa-rdfc-2022` or `ecdsa-rdfc-2019`.],
  [`maxAge`], [number], [An integer from 1 to 600000: the largest tested age
    (@sec-tee-verify), in milliseconds, of an attestation document that `Verify` accepts.],
  [`audience`], [string], [A string whose UTF-8 encoding has from 1 to 512 bytes, which the
    verifier proposes to name itself, such as the URL of its service, and which is a URI
    #cite("RFC3986") where it contains the character `:`, as the type StringOrURI of
    #cite("RFC7519"), section 2, requires, and is none of the reserved audiences. It is the
    approved audience where the audience policy of the holder service permits it
    (#rref("TEE-27")), and an attestation token names it as its one recipient in the token
    claim `aud` (K2 of #rref("TEE-25")).],
  [`limits`], [object], [The evaluation limits, as #zreq("ZKVM-12") defines the value.
    Without the member, every limit has its largest value.],
)

Table 5: the members of `parameters`.

An entry is #dfn[well formed] when its `parameters` meet #rref("TEE-8") and its
`verificationKey` has the length of a measurement of the platform that `parameters`
names. The capacities of Table 9 of #cite("ZKSPARQL-ZKVM") hold for every request, as
request limits that this version fixes.

== Proof representation <sec-tee-proof>

#rid("TEE-9")
A method proof #strong[MUST] be a byte sequence of at most 16384 bytes for which `Parse` of
the platform of the entry returns an attestation document. On `aws-nitro` it is the CBOR
encoding #cite("RFC8949") of a COSE_Sign1 structure #cite("RFC9052"), with or without the
tag number 18 (#rref("TEE-16")). On `gcp-confidential-space` it is the characters of an
attestation token in JWS compact serialization, one byte each (#rref("TEE-23")).

For a method proof of $n$ bytes, `proofValue` has the letter `u` and $ceil(4n \/ 3)$
further characters (#mreq("VCQ-DOC-8")). A statement can have several method proofs: an
enclave answers each call of `Attest` with a new document, and on `aws-nitro` the tag
number 18 is optional. No step of this document relies on a single one.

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
+ If `entry` is not well formed (@sec-tee-entry), fail.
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
+ If every byte of $h$ is zero, fail.
+ At a prover, if `platform` is `gcp-confidential-space`, and the holder service has not
  established that the request comes from the verifier that its `domain` names, or the
  audience policy of the holder service lacks the pair of that `domain` and
  `parameters.audience` (#rref("TEE-27")), fail. A verifier component omits this step.
+ Return ok.

Step 12 applies the audience policy at the holder's admission of the entry
(#msec("sec-alg-admit")), before the selection of credentials and before `decide`: an
entry whose verifier the holder service has not identified, or whose audience the policy
lacks, ends in `PROOF_METHOD_NOT_ADMITTED_ERROR` and is set
aside. The admission at the verifier reads no state of the holder service. Of
`verificationKey`, `Supports` reads the length alone. Which image the bytes name is the
test of `EstablishKey`, so a well-formed entry with a key outside the approved images of a
product ends in `VERIFICATION_KEY_MISMATCH_ERROR` at every such product
(#msec("sec-alg-admit")).

== DecodeTrustList <sec-tee-decode>

`DecodeTrustList(request, entry, bytes)` returns an error for every input, because
`Supports` fails for a request with a trust-list reference.

== EstablishKey <sec-tee-key>

Inputs: `request`\; `entry`, which `Supports` accepted. Output: ok, or a failure.

+ If every byte of `entry.verificationKey` is zero, fail.
+ If none of the product's approved enclave images for the platform has the measurement
  `entry.verificationKey`, fail.
+ Return ok.

#rid("TEE-11")
A prover and a verifier component #strong[MUST] treat an enclave image as approved
only on a decision of their operator that its measured software, in every part, conforms
to #rref("TEE-14") and #rref("TEE-15"), on `gcp-confidential-space` also to
#rref("TEE-22") and #rref("TEE-28"), and #strong[MUST] take the measurement of an
approved image from the publication that gave them the image or its source, or from a
build of that source which the operator made.

#rid("TEE-12")
A prover #strong[MUST] send a guest input to an enclave only when the enclave was started
from an approved enclave image in production mode.

#rid("TEE-20")
A prover #strong[MUST] send a guest input to an enclave only when the holder service
operates or controls the host and controls the local channel at the layer of its endpoints
and of its security, and #strong[MUST] establish this before it sends an input. On
`gcp-confidential-space` the local channel #strong[MUST] also protect the confidentiality
and the integrity of what it carries and authenticate each endpoint to the other.

Control at that layer means that the holder service decides which software holds each
endpoint and how the channel protects what it carries: for example, a channel that the
holder service authenticates and encrypts end to end to the enclave program. The choice of
a transport that meets these conditions stays with the prover. The networks
that carry such a channel, those of the provider of the host included, are trusted for its
availability alone. On `aws-nitro` the channel runs from the prover through the parent
instance, the host, and over the socket connection that the hypervisor carries to the
enclave. On `gcp-confidential-space` it runs from the prover to the network port of the
Confidential VM at which the workload receives it.

An operator bases the decision of #rref("TEE-11") on the source of the measured software
and on a build that it trusts. The decision covers every part of that software, because
#rref("TEE-14") binds each call of `Attest`, whichever part makes it. A verifier component
needs the measurement alone\; a prover also needs the image. #rref("TEE-12") and
#rref("TEE-20") protect the holder. The enclave program reads the witness, so the holder
relies on that software to keep it inside the enclave: #rref("TEE-12") confines the
witness to an image that the operator of the prover approved, whichever measurement a
request names. The documents of an enclave in debug mode fail step 7 of `Verify`, and on
`aws-nitro` such an enclave shows its parent instance what its program prints to the
console. This document leaves the form of the protection of the local channel to the
prover, and no attestation document of this method ties a key of the channel to the
enclave. On `aws-nitro` the parent instance, which the holder service operates or
controls, handles every guest input in the clear before the enclave does. On
`gcp-confidential-space` the protection that the holder service controls under
#rref("TEE-20") keeps a guest input from the networks between the endpoints\; this
document states no property of a particular transport. A guest input holds the values that #mreq("VCQ-MOD-1") keeps with the holder,
so an enclave service on a host or a channel of another party is outside this version
(@sec-tee-third, Issue 3).

== Order, GraphName, Commit, EncodeResult and DecodeResult <sec-tee-shared>

#rid("TEE-13")
A prover and a verifier component #strong[MUST] compute the following as
#cite("ZKSPARQL-ZKVM") defines them, read as @sec-tee-terms states: `EncodeResult` and
`DecodeResult`, by the algorithms of #zsec("sec-zkvm-statement"), with the normal form of
a result (#zreq("ZKVM-32"))\; the guest request, formed by the three steps of that
section, with its digest (#zreq("ZKVM-16"))\; and the expected journal
(#zreq("ZKVM-23")). A prover #strong[MUST] also compute `GraphName`
(#zreq("ZKVM-20")), the labels of blank nodes (#zreq("ZKVM-30")), the guest input
(#zreq("ZKVM-18")), and `Order` and `Commit`, which this section defines.

A verifier component forms the guest request and the expected journal from the statement,
which holds the credentials and the salt through the dataset commitment alone. The nonce
of the guest request is $h$.

`Order`. Inputs: `request`\; `entry`\; `credentials` (the admitted credentials, each with
its credential graph, its proof configuration and its issuer record). Output: the
sequence $C$\; or a failure, for which #msec("sec-alg-dataset") raises
`CREDENTIAL_NOT_ADMITTED_ERROR` (#mreq("VCQ-MTH-2")).

#rid("TEE-21")
`Order` #strong[MUST] fail in each case of #zreq("ZKVM-19"), for a credential whose proof
configuration fails #zreq("ZKVM-9"), and for a credential in a case of #zreq("ZKVM-21").
In every other case it #strong[MUST] return the credentials in ascending order of their
document hashes, compared as byte strings.

The tests of #zreq("ZKVM-9") and #zreq("ZKVM-21") make the eligibility of a credential
part of `Order`, and with it of the premises of #mreq("VCQ-STM-2"): a credential whose
`created` value has a fraction of a second, which its cryptosuite accepts, ends in
`CREDENTIAL_NOT_ADMITTED_ERROR` before `Evaluate` runs. An enclave program tests the same
conditions on its own, as the conditions G4 and G7 of #zreq("ZKVM-24").

`Commit`. Inputs: `request`\; `entry`\; `policy` (the resolved policy of
#msec("sec-alg-policy"))\; `mode`\; $C$ (the output of `Order`, with the issuer records)\;
`salt`. Output: $k$ (32 bytes)\; or a failure.

+ If `mode` is other than hidden, fail.
+ If `salt` has another length than 32 bytes, or consists of zero bytes, fail.
+ Let the authorization table be the one that Table 5 of #cite("ZKSPARQL-ZKVM") defines
  for listed keys, read from `policy`. If it fails #zreq("ZKVM-8"), fail.
+ Return the value of #zreq("ZKVM-22") for that table, hidden mode, the suite and the
  evaluation limits of `entry`, `salt` and $C$.

A prover draws the salt of a presentation as #zreq("ZKVM-28") states, so step 2 fails for
the salt of an agreed dataset commitment alone, and `Evaluate` then returns the result
without $k$ (@sec-tee-prove).

The dataset text and the issuance link are those of #zsec("sec-zkvm-dataset"). For the same
credentials, salt, suite, authorization table and evaluation limits, the dataset
commitment of this method equals the hidden-mode commitment of the zkVM method. A request
with an agreed dataset commitment and the one signature mode hidden can thus list an entry
of this method beside an entry of the zkVM method. Under the conditions of
#zsec("sec-zkvm-commit") the commitment also equals the full-disclosure commitment of
#cite("ZKSPARQL-DISCLOSURE"). Full disclosure takes the signature mode disclosed, which
step 8 of `Supports` excludes from a request of this method with an agreed commitment, so
the same commitment serves full disclosure in a request of its own.

#issue(4)[
  This method inherits two open issues of #cite("ZKSPARQL-ZKVM") through
  #rref("TEE-13") and #rref("TEE-14"). Issue 1 there: Table 2 of that document describes
  the admitted queries more coarsely than two implementations need in order to admit the
  same set. Issue 6 there: the query runs over the union of the credential graphs, so a
  solution leaves open which accepted issuer signed a given triple. Each closes here when
  it closes in that document.
]

== Evaluate and Prove <sec-tee-prove>

`Evaluate` gives the holder service the result and the dataset commitment. It runs on the
holder service alone, with no enclave and no call of `Attest`. In Create Answer
Presentation (#msec("sec-alg-create")) it supplies $R$ in step 8 and $k$ in step 9, and
this method keeps the order of the two steps: Create applies the tests of step 8 to the
result, and step 9 then raises `INPUT_COMMITMENT_MISMATCH_ERROR` for a $k$ that is absent
or differs from an agreed dataset commitment. The holder service obtains the salt of step
9 before step 8, which #mreq("VCQ-ALG-1") permits for work that returns what the given
order returns, and uses that one salt in `Evaluate`, in step 9 and in `Prove`. An error
of `Evaluate` ends Create in step 8, before `decide`\; for `PROOF_CREATION_ERROR`, Table 8
of #cite("ZKSPARQL-ANSWERS") names step 12 alone (Issue 6). `Prove`, in step 12, is the
one operation that sends a guest input to an enclave.

`Evaluate`. Inputs: `request`\; `entry`\; `policy` (the resolved policy of step 5 of
Create)\; `mode`\; the witness, which is the credentials of $C$ with their credential
graphs, proof configurations, issuer records and issuer signatures, and the salt. Output:
the bytes of a canonical result, with $k$ or without it\; or an error.

+ If `mode` is other than hidden, or `Supports` or `EstablishKey` fails for `request` and
  `entry`, raise `PROOF_CREATION_ERROR`.
+ For each credential of $C$ in order, form its credential record (Table 10 of
  #cite("ZKSPARQL-ZKVM")). If the formation fails, raise `PROOF_CREATION_ERROR`.
+ Let $T$ be the authorization table that step 3 of `Commit` reads from `policy`, with the
  rows in ascending order of their verification method IRIs. If the credential records
  and $T$ fail one of G3 to G5, G7, G8 and G10 of #zreq("ZKVM-24"), or an issuer
  signature fails the rule of the suite (G6), raise `PROOF_CREATION_ERROR`.
+ Evaluate the query of `request` over the graph of the dataset text of $C$, within the
  evaluation limits of `entry`, with the query evaluation procedure of #rref("TEE-5"), run
  on the holder service. If a case
  of #zreq("ZKVM-7") applies, or the result has no canonical result
  (#msec("sec-alg-create"), step 8), raise `RESULT_NOT_PROVABLE_ERROR`. If the evaluation
  fails for another reason, raise `PROOF_CREATION_ERROR`.
+ Let $r$ be the canonical result of the answer in normal form (#zreq("ZKVM-32")). Let $k$
  be `Commit(request, entry, policy, mode, C, salt)`, and absent when `Commit` fails.
+ Return $r$, with $k$ where there is one.

`Run`. Inputs: `entry`\; a guest input\; on `gcp-confidential-space`, the `domain` of the
request and the approved audience (#rref("TEE-27")). Output: a journal with an
attestation document\; a refusal with its status (#rref("TEE-14"))\; or a failure.

+ Select an enclave that meets #rref("TEE-12") and #rref("TEE-20") for the approved enclave
  image whose measurement is `entry.verificationKey`, starting one where none runs. If
  there is none, fail.
+ On `gcp-confidential-space`, immediately before the send of step 3, if the audience
  policy of the holder service no longer has the pair of `domain` and the approved
  audience (#rref("TEE-27")), fail without sending.
+ Send the guest input over the local channel of the platform, on
  `gcp-confidential-space` together with the approved audience and with the entry
  audience of `entry`, and wait for the answer within the prover's bound on a run. If
  none arrives, fail.
+ Return the answer.

The encoding of the guest input on the local channel is a matter between a prover and the
enclave program that it runs, and stays outside this document.

`Prove`. Inputs: `request`\; `entry`\; the statement $x$\; the witness of `Evaluate`.
Output: a method proof\; a refusal, for which #msec("sec-alg-create") raises
`RESULT_NOT_PROVABLE_ERROR`\; or a failure, for which it raises `PROOF_CREATION_ERROR`.

+ If `x.signatureMode` is other than hidden, fail. Apply steps 1 to 3 of `Evaluate` with
  `x.policy` as the policy. If a step raises an error, fail.
+ Form the guest input from the guest request of `request`, `entry`, hidden mode and $T$\;
  the credential records in the order of $C$\; and the salt. If that fails, or the input
  fails #zreq("ZKVM-18"), fail.
+ Call `Run` with `entry`, the guest input and, on `gcp-confidential-space`, the `domain`
  of `request` and `parameters.audience` as the approved audience. On a refusal of the status not provable, refuse. On a failure or a refusal
  of the status rejected, fail.
+ If the journal of the answer differs from the expected journal of `request`, `entry` and
  $x$, fail. On `gcp-confidential-space`, if the document of the answer fails the release
  test of #rref("TEE-32"), fail.
+ Read the prover's clock, and let $a$ be the output of `Verify` for `request`, `entry`,
  $x$ and the document of the answer, with that value as `now`. Where $a$ is ok on
  `aws-nitro`, retain the path with which C5 held.
+ Where $a$ is ok, read the prover's clock again: its value $n$ is the #emph[return time].
  Let $b$ be ok when the time-dependent checks of `Verify` pass for $n$ as `now`: the
  interval of step 6 of `Verify`, and on `aws-nitro` C2 and C5, which hold when the
  validity periods of the pinned root and of every certificate of the path that step 5
  retained contain $n$, in seconds as #rref("TEE-17") counts them, and on
  `gcp-confidential-space` K3 and K4 of #rref("TEE-25"), with the pinned key set of step 5
  (#rref("TEE-31")).
+ If $a$ and $b$ are ok, return the bytes of the document.
+ For the first answer of this operation, repeat steps 3 to 7 once. For the second, fail.

Step 6 tests the time-dependent checks of `Verify`, so the document that step 7 returns
passes `Verify` at the return time with the trust anchor of step 5.

== The conditions on an enclave program <sec-tee-relation>

#rid("TEE-14")
The measured software of an enclave image #strong[MUST] call `Attest` only as this
requirement states, whichever of its parts makes the call. Every call #strong[MUST] belong
to one guest input that the enclave program received over the local channel and to one
journal $J$, such that the conditions G1 to G10 and G12 of #zreq("ZKVM-24") hold for that
input and $J$, the suite of the guest request is registered for this method
(@sec-tee-suites), its signature mode is hidden and, for a query that passes
#zreq("ZKVM-4"), G11 holds and no case of #zreq("ZKVM-7") applies. The call
#strong[MUST] have $D(J)$ (#rref("TEE-10")) as the user data and the nonce of the guest
request as the document nonce, and the software #strong[MUST] make at most one call for
each guest input that it receives.

For a guest input whose query passes #zreq("ZKVM-4"), an enclave program #strong[MUST]
decide its answer in three steps, in this order.

+ It tests G1 to G5, G7, G8 and G10, the suite and the signature mode that this
  requirement names, each issuer signature by the rule of the suite (G6) and, on
  `gcp-confidential-space`, the audiences of #rref("TEE-28"). It computes
  the value $k$ of #zreq("ZKVM-22") for $C$, the salt and the values of the guest request,
  and compares $k$ with the agreed dataset commitment where the guest request has one. If
  a test fails or the two differ, it answers with a refusal of the status
  #emph[rejected].
+ If a case of #zreq("ZKVM-7") applies, or the result of the query has no canonical
  result, which holds for an empty CONSTRUCT result and for every other CONSTRUCT result
  that `resultGraph` cannot carry (#msec("sec-alg-create"), step 8), it answers with a
  refusal of the status #emph[not provable].
+ In every other case it forms the journal $J$ of G12 with $k$ as the dataset commitment
  and with an empty list of signed messages, which gives G6 and G9 for $J$. It calls
  `Attest`, and answers with $J$ and the document that the call returns, or with a
  refusal of the status rejected when the call fails.

#rid("TEE-15")
An enclave program #strong[MUST] keep inside the enclave every value that it derives from
the credential records or the salt of a guest input, with three exceptions: the journal,
the user data of the call of `Attest`, and the status of a refusal, which is one of the
two values of #rref("TEE-14"). Its answer #strong[MUST] consist of the journal and the
document, or of a refusal with its status alone. On `aws-nitro` the call of `Attest`
#strong[MUST] leave the field `public_key` absent.

`Prove` and `Verify` test #zreq("ZKVM-4") before they rely on an enclave program, so no
accepted method proof depends on the answer of an enclave program for another query.
#rref("TEE-14") gives every document that the measured
software of a conforming image obtains a user data that is the statement digest of a
journal for which the conditions held, which is what the soundness argument uses
(@sec-tee-soundness).

== Platform aws-nitro <sec-tee-nitro>

This section defines the seven functions of @sec-tee-platforms for `aws-nitro`, on the
attestation document that #cite("NITRO-ENCLAVES") and #cite("NITRO-NSM") describe.
On AWS Nitro, `Attest` is the Nitro Secure Module's attestation request. The local channel is a
socket connection between a parent instance and its enclave, which the hypervisor carries
(a vsock connection). The command `nitro-cli run-enclave` starts an enclave with settings
that it takes either from the individual options of its command line or from the JSON
file that its option `--config` names #cite("NITRO-ENCLAVES"). The enclave is in debug
mode when the effective settings turn on debug mode or the console, by the option
`--debug-mode` or `--attach-console` or by the member `debug_mode` or `attach_console` of
the file, and in production mode when both are off. In debug mode the parent instance
reads the console output of the enclave, which holds what the software of the enclave
prints, and the documents of the enclave report PCRs of zero bytes in the place of its
measurements. The authenticated fields are the protected header and the payload.

#rid("TEE-16")
`Parse(bytes)` #strong[MUST] return a document only when all of N1 to N4 hold, and a
failure otherwise.

/ N1, size: `bytes` has at most 16384 bytes.
/ N2, COSE_Sign1: `bytes` is one CBOR data item with no further byte, and that item is an
  array of four members, or the tag number 18 on such an array. The members are, in
  order, a byte string (the protected header), a map with no entry (the unprotected
  header), a byte string (the payload) and a byte string (the signature).
/ N3, protected header: The content of the protected header is one CBOR data item with no
  further byte, a map with exactly one entry, whose key is the integer 1 and whose value
  is the integer $-35$, the identifier of ES384 #cite("RFC9053").
/ N4, payload: The content of the payload is one CBOR data item with no further byte, a
  map. Each of its keys is a text string and a name of Table 6, each name occurs at most
  once, each required name occurs, and each value is as Table 6 states.

N2 and N3 are the header profile of this method. The two map shapes are those of the
documents that the platform produces #cite("NITRO-VALIDATION"). As a consequence of the
profile each header map has unique labels, which #cite("RFC9052"), section 3, requires,
and has no `crit` parameter, so the processing of section 3.1 of that document has no
case.

#table(
  columns: (1.5fr, 0.9fr, 3.6fr),
  table.header[Key][Presence][Value],
  [`module_id`], [required], [A text string, the identifier of the enclave.],
  [`timestamp`], [required], [An unsigned integer below $2^64$: `Time(doc)`, the time of
    creation of the document.],
  [`digest`], [required], [The text string `SHA384`.],
  [`pcrs`], [required], [A map of at most 32 entries. Each key is an unsigned integer below
    32, the index of a PCR, and occurs once. Each value is a byte string of 32, 48 or 64
    bytes.],
  [`certificate`], [required], [A byte string of 1 to 1024 bytes: the DER encoding of the
    signer certificate, an X.509 certificate.],
  [`cabundle`], [required], [An array of 1 to 8 byte strings, each of 1 to 1024 bytes: DER
    encodings of X.509 certificates. The first is a copy of the vendor root certificate,
    and the others are certificates of the vendor's certification authorities.],
  [`user_data`, `nonce`, `public_key`], [optional], [Null, or a byte string of at most 1024
    bytes. A field that is null counts as absent. `UserData(doc)` is `user_data` and
    `Nonce(doc)` is `nonce`.],
)

Table 6: the payload of an attestation document of `aws-nitro`, with the limits of this
method.

`Measure(doc)` is the value of the entry of `pcrs` with the index 0, and a failure for a
document without that entry. `Debug(doc)` is true when every byte of that value is zero,
the value that the platform reports for an enclave in debug mode #cite("NITRO-ENCLAVES").
Table 7 lists the PCRs to which the platform gives a meaning.

#table(
  columns: (0.6fr, 4fr),
  table.header[Index][Digest of],
  [0], [The measured sections of the enclave image file (#rref("TEE-7")).],
  [1], [The kernel and the bootstrap of the enclave image file.],
  [2], [The application of the enclave image file.],
  [3], [The IAM role of the parent instance: the AWS identity whose permissions the
    instance uses when it calls AWS services.],
  [4], [The instance ID of the parent instance: the identifier that AWS gives the
    instance.],
  [6], [The enclave image file through its defined extent, metadata included, for a file
    that sets its `PCIE` flag #cite("NITRO-EIF").],
  [8], [The signing certificate of the enclave image file, for a signed file.],
)

Table 7: the PCRs of `aws-nitro` #cite("NITRO-ENCLAVES") #cite("NITRO-EIF"). This method
reads PCR0.

#rid("TEE-17")
`Chain(doc, now)` #strong[MUST] return ok only when all of C1 to C6 hold, and a failure
otherwise. Let $t$ be `Time(doc)` and $n$ be `now`, each divided by 1000 and rounded down:
two times in seconds.

/ C1, root: The first member of `cabundle`, the copy of the root that the document
  carries, equals the DER encoding of the pinned root in every byte.
/ C2, root validity: The validity period of the pinned root contains $t$ and $n$, its two
  ends included.
/ C3, authorities: Every member of `cabundle`, whether or not the path of C5 uses it, is a
  certificate with a basic constraints extension that marks a certification authority and
  with a key usage extension that has `keyCertSign`.
/ C4, signer: The signer certificate is an end-entity certificate: its basic constraints
  extension, where it has one, leaves the mark of a certification authority unset. Where
  it has a key usage extension, the extension has `digitalSignature`.
/ C5, path: A certification path leads from the pinned root, as the trust anchor, through
  members of `cabundle` after the first, each at most once and in any order, to the signer
  certificate, and passes the path validation below for the time $t$ and for the time $n$.
/ C6, signature: The subject public key of the signer certificate is a point of P-384. The
  signature member of the COSE_Sign1 is 96 bytes, the integers $r$ and $s$ of 48 bytes
  each with the most significant byte first, and is a valid ECDSA signature with SHA-384
  #cite("FIPS186-5") under that key over the CBOR encoding, with definite lengths in their
  shortest form, of the array of #cite("RFC9052"), section 4.4: the text string
  `Signature1`, the bytes of the protected header as received, an empty byte string, and
  the bytes of the payload as received.

The path validation of C5 is that of #cite("RFC5280"), section 6, with the following
settings and departures.

- Checks. For every certificate of the path: its signature, which is an ECDSA signature
  over P-384 with SHA-384 #cite("FIPS186-5")\; its validity period, which contains the
  time, the two ends included\; the match of its issuer name with the subject name of the
  certificate above it\; and the basic constraints, the path length constraints and the
  name constraints of the certificates above it.
- Revocation. The validation determines no revocation status and reads no certificate
  revocation list, a departure from section 6.1.3 of #cite("RFC5280"). The validation
  rules of the platform disable revocation lists for this chain #cite("NITRO-NSM").
- Certificate policies. The validation processes no certificate policy, a departure from
  the policy steps of section 6.1. A policy extension that is marked critical fails under
  the next item, and another one has no effect.
- Critical extensions. A certificate fails when it has a critical extension other than key
  usage, subject alternative name, basic constraints, name constraints, CRL distribution
  points and extended key usage.
- Extended key usage. Every well-formed extended key usage extension passes, whatever
  purposes it lists, a departure from section 4.2.1.12 of #cite("RFC5280"): the profile of
  the platform gives the extension no meaning.
- Candidates. A member of `cabundle` that the path leaves unused is tested by C3 alone.
  Its validity period stays untested: C2 and C5 require validity of the pinned root and
  of the certificates of the path.

#rid("TEE-18")
A verifier component #strong[MUST] hold the pinned root as part of its own configuration,
and #strong[MUST] test, when it loads the root, that the SHA-256 digest of the DER encoding
equals the digest that @sec-tee-platforms gives for the platform.

The limits of Table 6 are limits of this method. A document within them that the platform
produces passes N1 to N4\; a later version of the platform that exceeds one takes a new
row of Table 2.

== Platform gcp-confidential-space <sec-tee-gcp>

This section defines the seven functions and the platform conditions of
@sec-tee-platforms for `gcp-confidential-space`, on the attestation token of Google Cloud
Confidential Space #cite("GCP-CS"). What it states about the launcher, about the
attestation service and about the meaning of a token claim is what Google documents in
#cite("GCP-CS"), #cite("GCP-CS-SECURITY"), #cite("GCP-CS-EXTERNAL"), #cite("GCP-CS-LAUNCH")
and #cite("GCP-CVM-ATTEST"), and, on a point that these leave open, what the
implementation states (@sec-tee-status).

The attestation token is a custom token of Google that the launcher requests with the
token type `OIDC`. This method takes from #cite("RFC7515"), #cite("RFC7518") and
#cite("RFC7519") the compact serialization, RS256 and the names of the registered token
claims, and from #cite("OIDC-DISCOVERY") the members `issuer` and `jwks_uri` of the
discovery document. A token is checked by W1 to W4, R1, R2, K1 to K8 and steps 6 to 9 of
`Verify`, and by no validation rule for the ID tokens of #cite("OIDC-CORE").

A prover starts an enclave by creating a Confidential VM that runs the Confidential Space
image and that names the workload image by the digest of its image manifest\; the launcher
then starts the workload from that image. Google publishes production images of
Confidential Space and a debug image, which has debugging enabled. The enclave is in
production mode on a production image and in debug mode on the debug image. The token
claim `dbgstat` reports the debug status of the Confidential Space image that the machine
runs, and the token claim `support_attributes` its support status #cite("GCP-CS"). A token
shows an #dfn[eligible production launch] when it states the debug status
`disabled-since-boot` and the support attribute `STABLE`. The local channel is a connection from the prover to the workload
(#rref("TEE-20")), whose form this document leaves to the prover, as it does the
encoding of the guest input (@sec-tee-prove).

`Attest` is a request of the workload to the launcher for a custom token: an HTTP `POST`
to the path `/v1/token` on the socket `/run/container_launcher/teeserver.sock` of the
workload, with the body of #rref("TEE-22") #cite("GCP-CS-EXTERNAL"). The launcher has the
attestation service of Google issue a token for the workload and answers with it. Google
describes the token claim `eat_nonce` as the strings of `nonces` of the request
#cite("GCP-CS"), in a token that states the image digest of the workload that made the
request. That the service keeps their order is an assumption of @sec-tee-trust, and
`UserData` and `Nonce` accept the order of #rref("TEE-22") alone. Google admits up to six
nonces of 10 to 74 bytes each in a request #cite("GCP-CS-EXTERNAL"), and
#cite("RFC9711"), section 4.1, admits 8 to 88 bytes for a nonce of its JSON form\; each
string of this method has 64 ASCII characters, within both ranges. The two strings are the
digits of $D(J)$ and of $h$, which the method computes deterministically.
#cite("RFC9711"), section 4.1, requires at least 64 bits of entropy in a nonce\; here it
comes from the challenge of the request, at least 16 bytes that the verifier service draws
at random for that request (#mreq("VCQ-REQ-17")), which $h$ covers. The randomness is thus
per request: the repetition in step 8 of `Prove` sends the same two strings. This method
assigns no identifier unique to an attempt\; the challenge store of the verifier service
(#msec("sec-sec-replay")) governs single acceptance.

What the attestation service checks before it signs depends on the hardware model that the
token claim `hwmodel` states. Two groups of components take part. Google counts its
hypervisor, the virtual TPM of the Confidential VM, the guest firmware and the attestation
service among the components that Confidential Space trusts #cite("GCP-CS-SECURITY"), and
this method trusts all four on every model. The #dfn[report producers] of a model are the
components that produce the report of the start of the machine that the service checks.
Under `GCP_AMD_SEV` the guest firmware and the virtual TPM record the measured start of
the machine, and the virtual TPM signs the report #cite("GCP-CVM-ATTEST"). Under
`GCP_AMD_SEV_ES`, a value of `hwmodel` that the claims reference lists #cite("GCP-CS"),
this method assumes the same report producers, pending a source that states the report
that the service checks for that model. Under `GCP_INTEL_TDX` the TDX module of the
processor measures the trust domain, and the quoting enclave of Intel signs the quote that
carries those measurements #cite("GCP-CVM-ATTEST"). Under the two AMD models the processor
encrypts the memory of the machine, under `GCP_AMD_SEV_ES` also the state of its
registers, and leaves the integrity of that memory against the hypervisor unprotected: AMD
adds that protection in SEV-SNP #cite("AMD-SNP-WP"). This document states for the platform
the guarantee that holds for every model of K6: the isolation of the workload rests on the
hypervisor, the virtual TPM and the guest firmware of Google together with the processor,
and the protection of the workload inside the machine on the Confidential Space image and
its launcher (@sec-tee-trust). A property that Intel TDX adds holds for a token with
`GCP_INTEL_TDX` alone, and `Verify` accepts the three models alike.

#rid("TEE-22")
On `gcp-confidential-space`, the call `Attest(userData, nonce)` of an enclave program
#strong[MUST] be a request to the launcher whose body is a JSON object with exactly three
members: `audience`, the approved audience that the prover sent with the guest input,
after the test of #rref("TEE-28")\; `token_type`, the string `OIDC`\; and `nonces`, an
array of exactly two strings, the 64 lowercase hexadecimal digits of `userData` followed by
the 64 lowercase hexadecimal digits of `nonce`.

#rid("TEE-27")
On `gcp-confidential-space`, a prover #strong[MUST] hold an audience policy of the holder
service, #strong[MUST] admit an entry only where the holder service has established,
through the protocol that carries the request or an equivalent trusted association, that
the request comes from the verifier that its `domain` names, and that policy has the pair
of that `domain` and `parameters.audience` of the entry (step 12 of `Supports`),
#strong[MUST] show the holder the approved audience before `decide`
(#msec("sec-alg-create")), and #strong[MUST], immediately before each send of a guest
input, a repeated one included, check that the policy still has that pair and fail `Run`
without sending where it lacks it (step 2 of `Run`).

#rid("TEE-28")
On `gcp-confidential-space`, an enclave program #strong[MUST] answer with a refusal of the
status rejected, without a call of `Attest`, unless it received the approved audience
together with the guest input from its authorized prover, authenticated on the local
channel (#rref("TEE-20")), the approved audience and the entry audience that it received
with that input are equal as sequences of Unicode scalar values, of equal length, and the
approved audience is none of the reserved audiences.

The audience is a value of the platform that the entry of the verifier proposes, and the
`domain` of the request names the verifier as the request states it. A token is evidence
for every service that accepts its audience, and a service other than the verifier can
grant access on the strength of a token of Google #cite("GCP-CS-EXTERNAL"), so the holder
service decides under its audience policy whether a token for that audience may go to that
verifier, at the admission of the entry and again before each send of `Run`. That
decision rests on the identity of the verifier that the holder service establishes under
`domain`, and the workload takes its authority from the authentication of the authorized
prover on the local channel (#rref("TEE-20")). The audiences lie outside the guest input, so the conditions of
#rref("TEE-14") on that input hold or fail whatever their values, and #rref("TEE-28") is a
further test of step 1 of that requirement.

#rid("TEE-29")
On `gcp-confidential-space`, a prover and a verifier component #strong[MUST] treat a
workload image as approved (#rref("TEE-11")) only when its launch policy lets no party
replace its command or set a variable of its environment: the label
`tee.launch_policy.allow_cmd_override` of its configuration is absent or has a value that
the launcher reads as false, and the label `tee.launch_policy.allow_env_override` is absent
or names no variable #cite("GCP-CS-LAUNCH"). The decision of #rref("TEE-11") #strong[MUST]
cover #rref("TEE-14"), #rref("TEE-15"), #rref("TEE-22") and #rref("TEE-28") for every
other setting of the launcher that the launch policy lets the party that operates the
Confidential VM choose.

The image digest fixes the launch policy (#rref("TEE-7")), so the approval of a digest
approves the policy with it. A launcher refuses to start a workload with an override that
the launch policy of its image forbids #cite("GCP-CS-LAUNCH"). A token reports an override
in the token claims `cmd_override` and `env_override` of `submods.container`
#cite("GCP-CS"), and K8 refuses a token that reports one.

#rid("TEE-30")
On `gcp-confidential-space`, a prover #strong[MUST] keep every part of a guest input, and
every value that it derives from the credential records or the salt, out of the settings
with which it creates a Confidential VM and starts a workload, the metadata of the machine
and the arguments and the environment of the workload included.

A token can carry the settings of the machine and of the workload (@sec-tee-learns), and
the verifier receives the token whole.

#rid("TEE-32")
On `gcp-confidential-space`, a prover #strong[MUST] apply the following #dfn[release test]
to a token before `Prove` returns it (step 4 of `Prove`), and #strong[MUST] fail without
returning the token where the test fails or where the prover cannot establish its outcome.
The test passes when `aud` is the approved audience, as a string or as an array whose one
member it is, and when every occurrence of every member of the JOSE header and of the
claims set, at every depth, inside arrays included, and whether or not `Parse` reads its
name, has a value that the release approval covers. The test reads the header bytes and
the claims bytes of W2 as decoded, before any member is set aside: a null value is a
value, and each occurrence of a repeated name is tested. Its strings are sequences of
Unicode scalar values as the JSON reading rule states.

The release approval is what the holder approved at `decide`, before the token exists, so
the test confines the token to that approval. A token that the test refuses ends Create in
`PROOF_CREATION_ERROR`. #rref("TEE-30") keeps the guest input out of the token, and
#mreq("VCQ-MOD-1") states what a presentation in hidden mode keeps with the holder whatever
the approval (Issue 11).

#rref("TEE-23") and #rref("TEE-26") read each JSON text by the #dfn[JSON reading rule], in
the following order. Bytes are a JSON text when they are the UTF-8 encoding of a JSON text
of #cite("RFC8259"). In each object that a step reads, every occurrence of each name that
the step reads is counted over the member names after their escapes are decoded, and a
name that occurs more than once fails the step. Then a member of such a name whose value is
null counts as absent, a rule
of this method that applies to `crit` as well, whose form in #cite("RFC7515"), section
4.1.11, is an array. Then the type of each value is tested, and then a step selects among
the members, as #rref("TEE-26") selects the candidate keys. A string that a step reads, as
a name or as a value, is a sequence of Unicode scalar values, and one that holds the escape
of an unpaired surrogate (#cite("RFC8259"), section 8.2) fails the step. Strings are
compared as such sequences.

#rid("TEE-23")
`Parse(bytes)` #strong[MUST] return a document only when all of W1 to W4 hold under the
JSON reading rule, and a failure otherwise. A member with a name that this section leaves
unread has no effect on `Parse`, and the release test of #rref("TEE-32") covers each of
its occurrences.

/ W1, size: `bytes` has at most 16384 bytes.
/ W2, compact serialization: `bytes` is the UTF-8 encoding of a string with exactly two
  periods, which divide it into three strings. Each of the three is the base64url encoding
  without padding (#cite("RFC7515"), section 2) of a byte sequence: in order, the header
  bytes, the claims bytes and the signature.
/ W3, header: The header bytes are a JSON text whose value is a JSON object, the JOSE
  header. Each of the names `alg`, `kid` and `crit` occurs in it at most once. `alg` is
  the string `RS256`, `kid` is a string, and `crit` is absent.
/ W4, claims: The claims bytes are a JSON text whose value is a JSON object, the claims
  set. Each name of the list below occurs at most once in its object and, where it is
  present, has a value of the stated type. `iat`, `nbf` and `exp` are present.

The token claims that this method reads are the following. A whole number is a JSON number
from 0 to $2^64 - 1$ that is written with digits alone.

/ `iss`: A string, the token issuer.
/ `aud`: A string, the form that Google documents #cite("GCP-CS"), or an array of strings,
  a form that #cite("RFC7519") also admits: the recipients that the token names. K2
  admits one recipient, so the StringOrURI syntax of Table 5 applies to that one string.
/ `iat`, `nbf`, `exp`: Whole numbers, each a time in seconds since 1970-01-01T00:00:00Z: the
  time at which the token issuer issued the token, the time before which a recipient
  refuses it, and the time from which a recipient refuses it #cite("RFC7519").
/ `swname`, `hwmodel`: Strings, which name the software of the machine and its hardware
  model.
/ `secboot`: A boolean, true for a machine that started with secure boot.
/ `dbgstat`: A string, the debug status of #cite("RFC9711"), section 4.2.9, that the token
  states for the Confidential Space image which the machine runs. Its value
  `disabled-since-boot` states that debugging of that image is disabled and has been since
  the machine started. What the workload itself opens to inspection is a matter of its
  image and of the approval of that image (#rref("TEE-11")).
/ `eat_nonce`: A string, or an array of strings.
/ `submods`: An object. Its member `container` is an object with three members that this
  method reads: `image_digest`, a string, the image digest of the workload image\;
  `cmd_override`, an array of strings, the command with which the party that operates the
  Confidential VM replaced the command of the image\; and `env_override`, an object, the
  variables of the environment that that party set #cite("GCP-CS"). Its member
  `confidential_space` is an object whose member `support_attributes` is an array of
  strings, the support status of the Confidential Space image\; the string `STABLE` in it
  marks an image under stable support.

W1 to W4 decide the form that `Parse` accepts. A token within that form can fail a later
step: an `eat_nonce` that is one string leaves `UserData` and `Nonce` absent, an
`image_digest` in another form or a token without one fails `Measure`, and a token without
`dbgstat` or `support_attributes` has `Debug` true.

`Time(doc)` is `iat` multiplied by 1000. `Measure(doc)` is the 32 bytes that 64 lowercase
hexadecimal digits encode when `image_digest` is the string `sha256:` followed by those
digits and by no further character, and a failure for every other token. `Debug(doc)` is
false when the token shows an eligible production launch, and true for every other token,
one that lacks either token claim and one of a production image that has left stable
support included. `UserData(doc)` and `Nonce(doc)` are the 32
bytes that the first and the second member of `eat_nonce` encode, when `eat_nonce` is an
array of exactly two strings and each is 64 lowercase hexadecimal digits\; for every other
token both are absent.

#rid("TEE-24")
`Chain(doc, now)` #strong[MUST] return ok only when R1 and R2 hold, and a failure
otherwise.

/ R1, key: One key of the pinned key set has the `kid` of the JOSE header as its `kid`.
/ R2, signature: The modulus of that key has from 2048 to 8192 bits, and the signature of
  the token is a valid RS256 signature under that key over the signing input, which is the
  bytes of the first two of the three strings of W2 as received, with the period between
  them.

Neither condition reads `now` or a time of the token\; the conditions on time are K3 and
K4 and step 6 of `Verify`. R1 selects a key by its identifier alone (#rref("TEE-31")).

#rid("TEE-25")
A prover and a verifier component #strong[MUST] take the platform conditions to hold for
`doc`, `entry` and `now` exactly when all of K1 to K8 hold. Let $n$ be `now` divided by
1000 and rounded down, a time in seconds.

/ K1, token issuer: `iss` is the string `https://confidentialcomputing.googleapis.com`.
/ K2, audience: `aud` is exactly `parameters.audience` of `entry`: that string, or an
  array whose one member is that string.
/ K3, end: `exp` is greater than $n$.
/ K4, start: `nbf` is at most $n + 60$.
/ K5, software: `swname` is the string `CONFIDENTIAL_SPACE`.
/ K6, hardware: `hwmodel` is one of the strings `GCP_AMD_SEV`, `GCP_AMD_SEV_ES` and
  `GCP_INTEL_TDX`, the hardware models AMD SEV, AMD SEV-ES and Intel TDX.
/ K7, secure boot: `secboot` is true.
/ K8, no override: `cmd_override` of `submods.container`, where present, is an array with
  no member, and `env_override` of `submods.container`, where present, is an object with no
  member.

The row of the platform fixes the set of K6, and an entry that names the platform selects
that set. Strings are compared as the JSON reading rule states.

#rid("TEE-26")
A prover and a verifier component #strong[MUST] form the pinned key set from a JWKS that
they obtained from the URL which the member `jwks_uri` of the discovery document names,
after they obtained that document from
`https://confidentialcomputing.googleapis.com/.well-known/openid-configuration`, each over
HTTPS with the validation of the server certificate chain and of the server identity for
the host of the URL (#cite("OIDC-DISCOVERY"), section 7.1). The member `issuer` of the
discovery document #strong[MUST] be the string of K1 and its `jwks_uri` #strong[MUST]
begin with `https://`. They #strong[MUST] read the discovery document, the JWKS and each
member of `keys` by the JSON reading rule, so that a name that this requirement reads
occurs at most once. The pinned key set #strong[MUST] hold exactly the
#dfn[candidate keys]: the members of `keys` whose `kty` is `RSA`, whose `alg`, where
present, is `RS256`, and whose `use`, where present, is `sig`. Each candidate key
#strong[MUST] have a string `kid`, and a modulus `n` and an exponent `e` that are each a
Base64urlUInt of #cite("RFC7518"), section 2: the base64url encoding without padding of the
unsigned big-endian integer in the fewest bytes, as section 6.3.1 of that document
requires for RSA keys. Each member of `keys` #strong[MUST] be a JSON object in which `kty`
is a string and each of `kid`, `alg`, `use`, `n` and `e`, where present, is a string. A
discovery document or a JWKS that breaks one of these rules, a
JWKS in which two candidate keys have one `kid`, and a JWKS with no candidate key
#strong[MUST] give no new key set. A component #strong[MUST] run `Verify` with a key set
that it formed by this rule and still trusts (Issue 10), and fails `Chain` for every
document where it holds none.

The members of `keys` other than the candidate keys leave the key set before the test of
the identifiers, and have no further effect. A retrieval that fails leaves a key set that
the component holds as it is.

#rid("TEE-31")
A prover and a verifier component #strong[MUST] use one pinned key set, unchanged, in every
step of one run of `Verify`, and a prover #strong[MUST] use the pinned key set of step 5
of `Prove` in its step 6 as well.

A component obtains the JWKS before it runs `Verify`, which opens no connection. The pinned
key set is local verification state: the output of `Verify`, and with it the conformance
of a method proof (#rref("TEE-1"), #rref("TEE-2")), is relative to the key set of the run.
A token passes R1 and R2 at a component whose key set holds, under the `kid` of the token,
the key that signed it. It fails R1 where the key set lacks that identifier, and R2 where
the key set holds other key material under it, as after a token issuer gives the
identifier of a withdrawn key to a new key (#cite("RFC7517"), section 4.5)\; the same key
under another identifier fails R1. The token issuer replaces its keys, so the same bytes
can pass at one component and fail at another, and a token that passed once passes again
only while R1 and R2 hold for the key set of the later run, its tested age is within
`maxAge` and the time is before its `exp`. `maxAge` bounds the age of a token, whatever
the age of the key that signed it. When
a component obtains a JWKS again, when a copy ceases to be trusted and what a component
does when it cannot obtain one are policies of the component outside `Verify` (Issue 10).
That a JWKS is the token issuer's rests on the two HTTPS origins, of the discovery
document and of the JWKS, which a component authenticates by their server certificates,
and on the integrity of the copy while the component holds it (@sec-tee-trust).

#issue(10)[
  A rule for the refresh and the withdrawal of a key set that prover and verifier
  components share is open (#cite("OIDC-CORE"), section 10.1.1, describes the rollover of
  signing keys). Its adoption in this document, with the vectors of Issue 2 that change the
  key set between two runs, closes this issue.
]

A token that the platform issues with more than 16384 bytes or with another signature
algorithm fails `Parse`, and one with another form of the token claims above fails
`Parse` or a later step, as W1 to W4 and the functions above state\; a later version of
the platform that issues such tokens takes a new row of Table 2.

== Verify <sec-tee-verify>

Inputs: `request`\; `entry`\; the statement $x$ that #msec("sec-alg-verify") builds\; the
method proof, a byte sequence. Output: ok\; or a failure, for which that algorithm raises
`METHOD_PROOF_ERROR`.

`Verify` reads the clock once, when it begins. `now` is the value that the function `now`
of #msec("sec-alg-verify") returns at that moment, in milliseconds since
1970-01-01T00:00:00Z, and every step uses this one value. Let $g$ be the time granularity
of the platform. The #dfn[tested age] of a document at `now` is
$floor(#raw("now") \/ g) dot g$ − `Time(doc)`, in milliseconds.

+ If the method proof has more than 16384 bytes, fail.
+ If the query of `request` fails #zreq("ZKVM-4"), fail.
+ If `entry` is not well formed (@sec-tee-entry), the product lacks the configuration of
  `entry`, or `x.signatureMode` is other than hidden, fail.
+ Let $J$ be the expected journal of `request`, `entry` and $x$ (#rref("TEE-13")). If its
  computation fails, fail.
+ Let `doc` be `Parse` of the method proof. If `Parse` or `Chain(doc, now)` fails, or a
  platform condition fails for `doc`, `entry` and `now`, fail.
+ If the tested age of `doc` at `now` lies outside the interval from −60000 to
  `parameters.maxAge`, the two ends included, fail.
+ If `Measure(doc)` fails, `Debug(doc)` is true, or `Measure(doc)` differs from
  `entry.verificationKey`, fail.
+ If `UserData(doc)` is absent or differs from $D(J)$ (#rref("TEE-10")), fail.
+ If `Nonce(doc)` is absent or differs from the nonce of the guest request of step 4, fail.
+ Return ok.

#rid("TEE-19")
A verifier component #strong[MUST] run `Verify` with the entry of the stored request, for
which `EstablishKey` returned ok before the request was sent, and with a time from its own
clock.

Step 6 compares two clocks: `Time(doc)` comes from the clock of the attesting module (A5),
and `now` from the clock of the verifier component. The method assumes that both follow
UTC. The 60000 milliseconds admit a verifier clock that is behind the clock of the module
by up to that amount\; a verifier clock that is ahead shortens the accepted age by its
lead. On `aws-nitro` $g$ is 1, and the tested age is `now` − `Time(doc)`. On
`gcp-confidential-space` $g$ is 1000, so both sides of the comparison are whole seconds:
the tested age leaves out the fraction of a second of `now`, and can be up to 999
milliseconds less than `now` − `Time(doc)`.

A failure that depends on `now` is of two kinds. A document with a tested age above
`maxAge`, with a
certificate past the end of its validity or, on `gcp-confidential-space`, at or past its
`exp` fails at every later time. A document dated more than 60000 milliseconds ahead of
`now`, with a certificate before the start of its validity or with an `nbf` more than 60
seconds ahead can pass a later run of `Verify` on the same input. Both kinds end in
`METHOD_PROOF_ERROR`, which the retry rule of #msec("sec-error-types") counts among the
errors that recur for the same input (Issue 6).

A document passes `Verify` again, for the same request, entry and statement, while its
tested age is within `maxAge` and, on `aws-nitro`, the pinned root and the certificates of
its path are within their validity periods or, on `gcp-confidential-space`, the time is
before `exp` and R1 and R2 hold under the pinned key set of the run, whichever ends
first. One acceptance per request is the work of the
challenge store of the verifier service (#msec("sec-sec-replay")), and the document nonce
ties the document to $h$.

= Security Considerations <sec-tee-security>

This section is non-normative, except for @sec-tee-trust, which is the declaration of row
6 of Table 1. Each claim carries an assurance word of #mreq("VCQ-MTH-6").

== What the verifier has to trust <sec-tee-trust>

- The platform vendor, for A1 to A5. For `aws-nitro`: that AWS keeps secret the private
  keys of the root certificate and of every certificate below it, that the hypervisor and
  the Nitro Secure Module report the true PCR0 of an enclave and the user data and
  document nonce that its program passed, and that the clock of the module follows UTC.
  For `gcp-confidential-space`: that the attestation service of Google issues a token only
  after it has checked the evidence of the hardware model that the token states
  (@sec-tee-gcp) and the measured start of the Confidential Space image and of the
  workload, and only with token claims that are true, among them an `iat` from a clock
  that follows UTC\; that it puts the strings of a token request of the workload into
  `eat_nonce` in their order and unchanged, in a token that states the image digest of
  the workload that made the request\; that Google keeps secret the private keys of its
  JWKS\; that the report producers of each hardware model (@sec-tee-gcp), the virtual TPM
  with the guest firmware under AMD SEV and, by assumption, under AMD SEV-ES, and the TDX
  module with the quoting enclave of Intel under Intel TDX, report the start of the
  machine truly\; and that the hypervisor, the virtual TPM and the guest firmware of
  Google, which this method trusts on every model, act as Google describes them
  #cite("GCP-CS-SECURITY").
- The Confidential Space image, on `gcp-confidential-space`: that its launcher starts the
  workload from the configuration and the layers whose digests the image manifest names,
  applies the launch policy of the image, passes the strings of a token request on
  unchanged, and that a production image opens the workload to no party.
- The pinned key set, on `gcp-confidential-space`: that the two HTTPS origins of
  #rref("TEE-26") serve the keys of Google, on the validation of their server certificate
  chains and server identities for both retrievals and on the certification authorities
  that a component accepts, that the copy keeps its integrity while the component holds
  it, and that each of its keys remains a signing key of Google for as long as the
  component uses it.
- The isolation of an enclave from the party that operates its host and from the other
  tenants of the machine, side channels included. On `aws-nitro` the hypervisor of AWS
  provides it. On `gcp-confidential-space` the isolation of the Confidential VM rests on
  the processor of AMD or of Intel, under the hardware model that `hwmodel` names, and on
  the hypervisor, the virtual TPM and the guest firmware of Google\; under AMD SEV and AMD
  SEV-ES the processor encrypts the memory of the machine without protecting its integrity
  against the hypervisor (@sec-tee-gcp). The isolation of the workload inside the machine
  rests on the Confidential Space image and its launcher. On `aws-nitro` one party, AWS,
  stands behind this item and the first\; on `gcp-confidential-space` Google and the maker
  of the processor do, and the certification authorities of the HTTPS origins stand behind
  the pinned key set.
- The operator's approval of the enclave image (#rref("TEE-11")): that the measured
  software with the measurement of the entry meets #rref("TEE-14") and #rref("TEE-15"),
  and on `gcp-confidential-space` also #rref("TEE-22") and #rref("TEE-28").
  No proof covers the program's code.
- SHA-256 and the signature scheme of the suite\; on `aws-nitro` also SHA-384 and ECDSA
  over P-384, and on `gcp-confidential-space` RS256.
- Each issuer, for the conversion of its JSON document to the quads that it signed
  (#zsec("sec-zkvm-dataset")), and for the content.
- Its own verifier service, for the checks of #cite("ZKSPARQL-ANSWERS") that
  @sec-tee-soundness names, and its own clock.

== Soundness and completeness <sec-tee-soundness>

Soundness (#mreq("VCQ-STM-1")) is stated for the classical adversary\; Table 9 gives the
rows that fail against the quantum adversary. Suppose Verify Answer Presentation
(#msec("sec-alg-verify")) returns `verified` true with an entry of this method. Suppose
further that A1, A2, A3 and A5 hold for the platform, and that the measured software with
the measurement of the entry meets #rref("TEE-14"), the #emph[measurement assumption].
Then a witness exists for which S1 to S4 of #msec("sec-statement") hold, except where the
producer forged a signature of the certification path or of the document, broke the
isolation of an enclave, placed in the pinned key set of `gcp-confidential-space` a key
outside the token issuer's authorized signing keys, found a SHA-256 collision or forged an issuer
signature. The first three exceptions are those of A1.

+ `Verify` returned ok, so the method proof parses to a document for which `Chain` returns
  ok and the platform conditions hold, whose time lies in the interval of step 6, which
  has the measurement of the entry and for which `Debug` returns false (step 7), and which
  carries $D(J)$ for the expected journal $J$ and the nonce $h$ (steps 8 and 9).
  Assurance on `aws-nitro`: tested, by conformance tests against a chain made for the
  tests, for the checks that @sec-tee-vectors lists\; assumed for the others, among them
  the profile of N2 and N3, and the comparisons of steps 8 and 9 on the digest of
  #rref("TEE-10") and on the expected journal of the documents of
  #cite("ZKSPARQL-ANSWERS") (Issue 2). Assurance on `gcp-confidential-space`: assumed
  (Issue 2)\; the fixture tests of @sec-tee-vectors run against keys made for the tests.
+ `UserData` and `Nonce` returned $D(J)$ and $h$ (steps 8 and 9), so A1 applies. Outside
  its exceptions, the attesting module wrote the document in answer to a call
  of `Attest` with the user data $D(J)$ and the document nonce $h$, in that order, from an
  enclave that the platform started from an enclave image, and the measurement of the
  entry is the value that the platform reports for that enclave. `Debug` returned false,
  so by A3 that enclave was in production mode, and the measurement of the entry is the
  measurement of its image. Assurance: assumed (Issue 1).
+ By the measurement assumption, that call belongs to one guest input and one journal $J'$
  for which the conditions of #rref("TEE-14") hold, with $D(J')$ as the user data. The
  preimage of $D$ is the tag followed by the journal, so $D(J') = D(J)$ gives $J' = J$
  short of a collision. Assurance: assumed, on the operator's approval (Issue 1).
+ By G12, $J'$ carries the digest of the guest request of that input, and $J$ carries the
  digest of the guest request that step 4 of `Verify` forms from `request`, `entry` and
  $x$. The preimage of that digest is injective (#zsec("sec-zkvm-binding")), so the two
  guest requests are equal short of a collision: the input has the query, the limits, the
  suite, the authorization table, the mode, the agreed commitment and the nonce of the
  statement. That query passes #zreq("ZKVM-4") (step 2 of `Verify`), so G11 holds for the
  input and no case of #zreq("ZKVM-7") applied. Assurance: assumed (Issue 5).
+ From G1 to G12, steps 2 and 3 of the argument of #zsec("sec-zkvm-soundness") give S1 to
  S4 for the credentials of that input, in hidden mode under listed keys. Assurance:
  assumed (Issue 5).

Every step is assumed in whole or in part, so the property is conditional on each of them
(#mreq("VCQ-MTH-6")), and no bound on the probability of the exceptions is derived
(Issue 1).

Completeness (#mreq("VCQ-STM-2")). Take a request and an entry of this method for which
`Supports` and `EstablishKey` return ok at both parties, hidden mode, and a statement $x$
and a witness $w$ with $cal(R)(x, w)$ (#msec("sec-statement")), where $C$ is in the order
of `Order` (#rref("TEE-21")) and within the capacities, `x.result` is the canonical result
in normal form of the result that #rref("TEE-5") fixes, no case of #zreq("ZKVM-7")
applies, and `x.inputCommitment` equals the `inputCommitment` of the request where it has
one. `Prove` calls `Run` once, or twice when its step 8 repeats. The #emph[candidate] of a
call is the document of the enclave's answer to it, as `Prove` receives it. `doc` is the
first candidate where steps 5 and 6 of `Prove` return ok for it, and the second
otherwise. On the premises T1 to T5, `Evaluate` returns `x.result` with
`x.inputCommitment`, `Prove` returns `doc`, `Verify` accepts it, and Create Answer
Presentation with these values produces a presentation that Verify Answer Presentation
accepts on the premises of #mreq("VCQ-STM-2").

/ T1, run: For each call of `Run`, an enclave that meets #rref("TEE-12") and
  #rref("TEE-20") is available, its measured software meets #rref("TEE-5") and
  #rref("TEE-14"), and on `gcp-confidential-space` #rref("TEE-22") and #rref("TEE-28"),
  it answers within the prover's bound on a run, and its call of `Attest` succeeds. On
  `gcp-confidential-space` the holder service has established the identity of the
  verifier under `domain`, and the audience policy of the holder service keeps the pair
  that step 12 of `Supports` found from the admission of the entry to the last send of
  `Run` (#rref("TEE-27")). The holder service has a local evaluator that runs the procedure of
  #rref("TEE-5") to completion within the declared limits.
/ T2, evidence: A2 and A5 hold for each candidate, so `UserData` and `Nonce` return the
  arguments $D(J)$ and $h$ of the call of `Attest` of #rref("TEE-14") that produced it.
  For each candidate, `Measure` returns `entry.verificationKey` and `Debug` returns false,
  on both platforms, and the candidate passes the following checks. On `aws-nitro` these
  are N1 to N4, C1, C3, C4, C6 and, in C5, every check other than the validity periods.
  On `gcp-confidential-space` they are W1 to W4, K1, K2 and K5 to K8, and the release
  test of #rref("TEE-32").
/ T3, prover's clock: Each of the two values $n$ that `Prove` reads from its clock for
  `doc`, in its steps 5 and 6, gives `doc` a tested age (@sec-tee-verify) of at least
  −60000 and at most `maxAge`.
/ T4, verifier's clock: The value `now` of the verifier's `Verify` gives `doc` a tested age
  within the same two bounds. The tested age holds the transport of the presentation, the
  steps of the verifier service before `Verify` and the lead of one clock over the other,
  which can make it negative.
/ T5, validity: On `aws-nitro`, the pinned root and every certificate of one path of `doc`
  that meets T2 are valid at `Time(doc)` and at the first value of T3, and the pinned root
  and every certificate of the path that step 5 of `Prove` retains are valid at the second
  value of T3 and at the `now` of T4. A signer certificate can end its validity while the
  document is within `maxAge`. On `gcp-confidential-space`, K3 and K4 hold for `doc` at
  the two values of T3 and at the `now` of T4, and R1 and R2 hold for `doc` under the
  pinned key set that the prover uses in steps 5 and 6 of `Prove` (#rref("TEE-31")) and
  under the one that the verifier component uses in `Verify`\; a token can reach its
  `exp`, and its signing key can leave a JWKS, while the token is within `maxAge`.

`Evaluate` runs the procedure of #rref("TEE-5"), so under T1 each enclave of `Prove` finds
the conditions of #rref("TEE-14") true and answers with the expected journal of $x$ and
with a candidate. By T2 the candidate passes step 4 of `Prove`, `Parse` and the checks
that T2 lists, step 7 of `Verify` passes, and `UserData` and `Nonce` return $D(J)$ and
$h$, so steps 8 and 9 pass. For
`doc`, T3 and T5 carry steps 5 and 6 of `Prove`, and T4 and T5 carry steps 5 and 6 of
`Verify` at the verifier. `Order` excludes a credential that
its cryptosuite accepts and #zreq("ZKVM-9"), #zreq("ZKVM-21") or #zreq("ZKVM-29") refuses,
a declared limit of the method. Assurance: assumed, for the argument and for the premises
T1 and T2 (Issue 6). The conformance tests cover a round trip on the implementation's own
request structure\; none covers the operations on the documents of
#cite("ZKSPARQL-ANSWERS") (Issue 2).

#issue(1)[
  Steps 2 and 3 of the soundness argument rest on the platform vendor and on the
  operator's approval. No published proof covers the isolation of an enclave, the vendor's
  handling of its keys or the absence of side channels, the enclave program has had no
  audit against #rref("TEE-14") and #rref("TEE-15"), on `gcp-confidential-space` also
  against #rref("TEE-22") and #rref("TEE-28"), and no error bound is derived
  (#mreq("VCQ-STM-1")). On `aws-nitro`, A3 rests on the vendor's description of debug
  mode, since the fixture test with a PCR0 of zero bytes exercises step 7 of `Verify` and
  no debug launch of the platform, and A4 rests on AWS for the publication of the root and
  for verification without interaction. On `gcp-confidential-space`, A1, A3 and A5 rest on
  the attestation service of Google, on the hypervisor, the virtual TPM and the guest
  firmware of Google, on the report producers of each hardware model and on the
  Confidential Space image, as Google describes them #cite("GCP-CS-SECURITY")
  #cite("GCP-CVM-ATTEST"). The cited reviews cover individual components. This document
  assumes A1, A3 and A5 for the complete method on each admitted model. For
  `GCP_AMD_SEV_ES` the report producers are assumed (@sec-tee-gcp). Under AMD SEV and AMD SEV-ES the memory of the machine has no integrity
  protection against the hypervisor, so on these two models the integrity of the run
  rests on the hypervisor of Google\; a row whose K6 admits only hardware models with that
  protection is a new row of Table 2. On that platform the use of A1, and any bound,
  are also conditional on the validation of the server certificate chain and of the
  server identity in both retrievals of #rref("TEE-26"), on the integrity of the copy of
  the key set while a component holds it, and on the trust in each of its keys for as long
  as the component uses it\; these rest on certification authorities apart from Google
  and from the maker of the processor. An independent evaluation of each platform, an
  audit of the measured software of an approved enclave image, and a reviewed bound that
  adds the advantages against the signature scheme of the attestation document, ECDSA over
  P-384 or RS256, against the authentication of the key set, against SHA-256 and against
  the signature scheme of the suite close this issue.
]

#issue(5)[
  Steps 4 and 5 of the soundness argument and the binding argument of @sec-tee-binding
  rest on the derivation of S1 to S4 from G1 to G12 and on the injectivity of the
  encodings of #cite("ZKSPARQL-ZKVM"). Issue 2 of that document records that neither has
  a review outside the project or a machine-checked proof. This issue closes when that
  one closes and the five steps above have a review as an argument for this method.
]

#issue(6)[
  Completeness in the sense of #mreq("VCQ-STM-2") is open, and the argument above has no
  review. The premises T1 to T5 are outside the list of that requirement. T1 and T2 assume
  that the holder can complete local evaluation in step 8 of Create, that an enclave is
  available for each call of `Run`, and that the platform produces documents
  within the profile of N1 to N4 and of the conditions of `Chain` that are independent of
  time\; a genuine document outside that profile, such as one with a critical extension
  that C5 refuses in a certificate of its path, would fail at both parties. The same holds
  on `gcp-confidential-space` for a genuine token outside W1 to W4 or K8. T2 also assumes
  that `Measure` returns the key and `Debug` false, which W1 to W4 leave open: a genuine
  token with an image digest in another form, or of a production image that has left
  stable support, fails at both parties. For T3 to T5, a request within its validity
  window can outlive `maxAge` in tested age, a certificate of the path, the `exp` of a
  token or the presence of its signing key in a JWKS, and a clock can read outside the
  bounds of T3 or T4. The pinned key sets of the two parties can differ, so the signing
  key of a token can be in the one and absent from the other (Issue 10). On
  `gcp-confidential-space` T1 and T2 also assume that the audience policy keeps its pair
  until the last send of `Run` and that the release approval covers each candidate (#rref("TEE-27"),
  #rref("TEE-32"))\; a withdrawn pair or a token outside the approval ends `Prove` in
  `PROOF_CREATION_ERROR`. `Prove` or `Verify` then fails for a presentation that meets
  every premise of that requirement.

  Three rules of #cite("ZKSPARQL-ANSWERS") are in conflict with this method, and each
  entry proposes a change to that document.

  - Step 8 of #msec("sec-alg-create") has no error for a failed evaluation of the method,
    and Table 8 there names step 12 alone for `PROOF_CREATION_ERROR`, which `Evaluate`
    raises in step 8. Proposed: a branch of step 8 that raises that error when the
    evaluation of the method fails, before `decide`, and step 8 in the row of the type.
    The refusal, the result-size error and the commitment error of steps 8 and 9 stay as
    they are.
  - The retry rule of #msec("sec-error-types") lets the same input succeed after two error
    types alone. A run that passes the prover's bound, and a call of `Attest` that fails,
    end in `PROOF_CREATION_ERROR` at a prover that can be reached, and a new run of Create
    with the same request and choices can succeed while the request is valid. Proposed:
    the rule covers a transient failure of proof generation, with the error type of step
    12 unchanged.
  - A document dated ahead of the accepted interval ends in `METHOD_PROOF_ERROR` and can
    pass a later run of `Verify` on the same input, which the retry rule excludes, and so
    can a token that fails R1 or R2 once a component obtains a new key set, even at a
    fixed clock. An expired document fails at every later run, as the rule states\; a new
    run of Create replaces it with a new document. Proposed: the rule covers a failure
    that depends on the time of method verification or on the local verification state
    of the verifier component, such as its pinned key set (#rref("TEE-31")).

  The issue closes when #cite("ZKSPARQL-ANSWERS") admits premises of a method on the
  availability, the format, the clocks, the age and the validity of its evidence and on
  the holder's policy and approval for that evidence, adopts
  the three changes, and the argument has a review.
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
    documents `Parse` and `Chain` accept, `maxAge` which ages, and `audience` which tokens
    K2 accepts. A request has one entry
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
of Table 8 by the argument of #zsec("sec-zkvm-binding"). For `result` that argument is the
round trip of #zreq("ZKVM-32"): `DecodeResult` inverts `EncodeResult` on normal forms, and
`Verify` fails for a result outside normal form, which gives the injectivity on accepted
results that #mreq("VCQ-MTH-10") requires. Assurance: for the encodings, assumed
(Issue 5)\; for the signature link, assumed (Issue 1). The signature covers the
authenticated fields. The tag number 18 lies outside them, so one statement has several
method proofs (@sec-tee-proof): the binding runs from the method proof to the statement
and leaves the converse open.

Freshness has two sources. The challenge of the request, whose single use is a duty of the
verifier service (#msec("sec-sec-replay")), bounds the number of acceptances. The time of
the document bounds its age by the interval of step 6 of `Verify`, on A5 and on the
clocks of @sec-tee-verify, whatever the validity window of the request.

Possession. Take a presentation that Verify Answer Presentation accepts for the stored
request. Steps 2 to 5 of the soundness argument, with their exceptions, give a guest input
that has the guest request of the statement and holds a witness for it, credentials and a
salt for which G1 to G12 hold: the measured software of the approved image processed that
witness. The document nonce is $h$, so the call of `Attest` came after the request
existed, short of a guess of $h$. The time of the document dates its creation. The receipt
of the credentials has no date in the authenticated fields, and #rref("TEE-14") sets no
time between receipt, evaluation and the call of `Attest`, so the claim has no bound on
when the program received the credentials or last held them. The party that sent the
guest input is unnamed in the document, and the document passes `Verify` for anyone who
presents it, so the method leaves holder identity to `holderBinding` of
#cite("ZKSPARQL-ANSWERS"), which this version of the method lacks (`Supports`, step 1).

== Resource exhaustion <sec-tee-limits>

A verifier component tests the length of a method proof before it parses a byte (`Verify`
step 1), and computes the expected journal before it parses, at a cost that the request,
the capacities and the two limits of `EncodeResult` bound. On `aws-nitro`, Table 6
bounds every part of a parsed document: 32 PCRs of at most 64 bytes, 8 certificates of the chain and one of the
signer, each of at most 1024 bytes, and three fields of at most 1024 bytes. `Chain`
therefore parses at most 9 certificates and runs two path validations over at most 7
candidate intermediate certificates and one signature verification. On
`gcp-confidential-space` a token has at most 16384 bytes, `Chain` selects one key by its
`kid` and runs one RSA verification under a modulus of at most 8192 bits, and no step of
`Verify` opens a connection. A component bounds the size of the discovery document and of
the JWKS when it obtains them, which is outside `Verify`. A prover bounds a run
by the capacities, by the evaluation limits and by a bound of its own, and tests the size
of the guest input before it calls `Run`.

== Key and image handling <sec-tee-keys>

A verifier that took a measurement of a holder's choosing would accept the document of a
program of that holder's choosing, such as one that attests the expected journal for
credentials that no issuer signed. A measurement identifies the measured software of an
image, so the parties of an exchange use the measurement of one published image, or each
takes it from a build of its own (#rref("TEE-11")). On `aws-nitro`, when the replacement
of an approved image changes PCR0, the verifier sends requests with the new measurement, and documents
of the old image then fail step 7 of `Verify`. A replacement that changes the signature
of the file alone keeps PCR0, and documents of the old file still pass that step. The
pinned root is configuration of the verifier component, checked against its published
digest (#rref("TEE-18")). The copy of the root that a document carries in `cabundle` is
compared with the pinned root (C1) and tested as an authority (C3). On
`gcp-confidential-space` every change of the image manifest changes the image digest, and
so does every change of the configuration or of a layer, whose digests the manifest names,
the launch policy included\; a replaced image takes a new entry. A change outside them,
such as a new tag of the image in a registry, keeps the digest. The pinned key set has no
published digest: a component relies on the HTTPS origins of #rref("TEE-26") each time it
obtains a JWKS. A stale copy can lack a new key and retain an old one. #rref("TEE-26")
governs which copy the component can use, and `Verify` applies R1, R2 and the time
checks.

== Cryptographic agility and lifetime <sec-tee-agility>

@sec-tee-platforms states which changes keep the method IRI\; a new enclave image for the
same conditions takes a new entry alone. On `aws-nitro` the vendor root certificate has an
end of validity,
after which `Chain` fails for every document (C2)\; a successor root is a change to a
registered row and takes a new platform identifier. `Chain` reads no revocation status
(@sec-tee-nitro), so a verifier that withdraws its trust in a certificate of the chain
stops listing the platform. On `gcp-confidential-space` the row names the token issuer
and the way to its JWKS, so a replacement of keys by the token issuer leaves the row as it
is, and a component follows it by obtaining the JWKS again\; a change of the token issuer,
of the signature algorithm or of the token claims of K1 to K8 is a change to the row. An
attestation document proves nothing after its tested age passes `maxAge`, so a
verifier that relies on a method proof later records when it verified it and with which
result. When an assumption of Table 9 on which soundness rests fails, a document that is
first verified afterwards is no evidence. When a hiding assumption fails, recorded
presentations reveal more, and what they proved stands.

== Security against classical and quantum adversaries <sec-tee-pq>

The classical and the quantum adversary are those of #msec("sec-adversaries"). The four
registered configurations pair each of the two platforms with each of the two credential
suites. The rows under a platform hold for its two configurations, which differ in the
row on issuer authenticity alone. Soundness of an answer
needs the rows on unforgeability, on the integrity of the run, on issuer authenticity and
on binding, and on `gcp-confidential-space` also the row on the authenticity of the pinned
key set. #emph[Assumed] is the assurance word of #mreq("VCQ-MTH-6"): the cell rests on
the named assumption, no analysis covers the platform or the parameters in use, and the
cell names the issue that records it. #emph[Fails] marks a property that the adversary
breaks.

#[
#set text(size: 8.5pt)
#table(
  columns: (2.2fr, 2.4fr, 2.4fr),
  table.header[Property, and what it rests on][Classical adversary][Quantum adversary],
  table.cell(colspan: 3)[#strong[Platform: `aws-nitro`]],
  [Unforgeability of the authenticated fields of an attestation document (A1, A2, A5):
    unforgeability of ECDSA over P-384 for every key of the chain, and the secrecy of the
    vendor's private keys], [Assumed (Issue 1).], [Fails: #cite("SHOR") computes the
    private key of every certificate of the chain from its public key.],
  [Debug indicator (A3): the platform reports PCRs of zero bytes for every enclave in
    debug mode], [Assumed (Issue 1), on the vendor's description of debug mode.], [As for
    the classical adversary: the property uses no computational assumption.],
  [Published trust anchor (A4): the vendor's publication of the root certificate and its
    digest, and verification without interaction and without a secret], [Tested for the
    comparison of the embedded root with the published digest (@sec-tee-vectors). Assumed
    (Issue 1) for the publication and for verification without interaction.], [As for the
    classical adversary. The signatures below the root fail with the first row.],
  [Integrity of the run, and confidentiality of the memory of the enclave towards the
    parent instance and the other tenants of the machine: the isolation of the enclave by
    hardware and hypervisor], [Assumed (Issue 1), side channels included in the
    assumption.], [Assumed on the same ground (Issue 1): the isolation argument uses no
    computational assumption.],
  [Confidentiality of the guest input on the local channel and in the parent instance: the
    parent instance handles the input in the clear, so the property rests on the holder's
    operation or control of the parent instance and its control of the channel
    (#rref("TEE-20"))], [Assumed (Issue 7) for a deployment that meets #rref("TEE-20").
    Outside #rref("TEE-20") confidentiality is not assured, and whoever controls the
    parent instance reads the input in the clear (Issue 3).], [As for the classical
    adversary where the channel uses no cryptography.],
  table.cell(colspan: 3)[#strong[Platform: `gcp-confidential-space`]],
  [Unforgeability of the authenticated fields of an attestation token (A1, A2, A5):
    unforgeability of RS256 for every key of the pinned key set, the secrecy of Google's
    private keys, the checks that the attestation service makes before it signs on the
    evidence of the hardware model (@sec-tee-gcp), the report producers of that model, of
    which those of AMD SEV-ES are assumed, and the hypervisor, the virtual TPM and the
    guest firmware of Google, which this method trusts on every model],
    [Assumed (Issue 1).], [Fails: #cite("SHOR") computes the private key of every key of
    the set from its public key.],
  [Authenticity of the pinned key set: the validation of the server certificate chains
    and server identities of the two HTTPS origins from which a component obtained the
    discovery document and the JWKS (#rref("TEE-26")), the integrity of the copy while the
    component holds it, and the trust in each of its keys for as long as the component
    uses it], [Assumed (Issue 1), on the certification authorities that the
    component accepts.], [Fails for a JWKS that a component obtains while the adversary
    acts, where those certificates carry RSA or elliptic-curve signatures
    #cite("SHOR").],
  [Debug indicator (A3): the attestation service states `dbgstat` and
    `support_attributes` truly for the Confidential Space image that the machine runs],
    [Assumed (Issue 1), on Google's description of the two token claims #cite("GCP-CS").],
    [The reporting by the service holds as for the classical adversary. Once the first row
    fails, a verifier can no longer authenticate the report: a forged token can state both
    token claims.],
  [Published trust anchor (A4): Google's publication of the JWKS at the `jwks_uri` of the
    discovery document, and verification against a held copy without interaction and
    without a secret], [Assumed (Issue 1). Fixture tests cover the selection of
    keys from a JWKS and a token of a key outside the set (@sec-tee-vectors).], [As for
    the classical adversary. The signatures under the keys fail with the first row.],
  [Integrity of the run, and confidentiality of the memory of the workload towards the
    party that operates the Confidential VM and the other tenants of the machine: the
    isolation of the Confidential VM by the processor under the hardware model of K6,
    together with the hypervisor, the virtual TPM and the guest firmware of Google\; and a
    production Confidential Space image, with its launcher, that opens the workload to no
    party. Under AMD SEV and AMD SEV-ES the processor encrypts the memory without
    protecting its integrity against the hypervisor (@sec-tee-gcp).], [Assumed (Issue 1),
    side channels included in the assumption. An entry admits the three hardware models
    (K6), so the cell holds at the level of AMD SEV, where the integrity of the run rests
    on the hypervisor of Google.], [Assumed on the same ground (Issue 1).],
  [Confidentiality of the guest input on the local channel: the prover chooses the form of
    the channel, and no attestation token of this method ties a key of it to the workload,
    so the property rests on the holder's operation or control of the Confidential VM and
    its control of the channel at the layer of its endpoints and of its security
    (#rref("TEE-20"))], [Assumed (Issue 7) for a deployment that meets #rref("TEE-20"), in
    which the networks between the endpoints carry the input under the protection that
    the holder service controls. Outside #rref("TEE-20") this method assures no confidentiality:
    a party that operates the Confidential VM, or that reads the channel, can read the
    input where it receives the plaintext or controls an endpoint at which the channel is
    decrypted (Issue 3).], [As for the classical
    adversary where the channel uses no cryptography. This document states no property of
    a cipher that a prover adds to the channel.],
  table.cell(colspan: 3)[#strong[Credential suite]],
  [Issuer authenticity (S1): unforgeability of Ed25519 #cite("ED25519-SEC") or of ECDSA
    over P-256 #cite("VC-DI-ECDSA"), with G6 checked by the enclave program], [Assumed
    (Issue 1).], [Fails for both registered suites #cite("SHOR").],
  table.cell(colspan: 3)[#strong[Every configuration]],
  [Binding of the statement to the authenticated fields of a document: the encodings of
    @sec-tee-binding and the collision resistance of SHA-256. Binding of the dataset
    commitment to the canonical documents and proof configurations: the same], [Assumed
    (Issue 5).], [Assumed (Issue 5), with a lower margin #cite("BHT")\; no bound is
    derived. The link from the document to its signer fails with the first row.],
  [Hiding of the credentials from the verifier: the approved enclave program
    (#rref("TEE-15")), on `gcp-confidential-space` the settings of #rref("TEE-30") and the
    release test of #rref("TEE-32"), and for the dataset commitment a secret salt drawn as
    #zreq("ZKVM-28") states, with SHA-256 as a random function], [Assumed (Issue 7) for a
    salt that the holder draws, and for an agreed salt that its author drew from the same
    distribution and keeps secret. A party that has an agreed salt, or can guess it,
    tests candidate credentials.], [As for the classical adversary, with a lower margin
    #cite("GROVER"), also for a recorded presentation.],
  [Absence of a link between two presentations of one credential through their dataset
    commitments, for new secret salts (@sec-tee-link). The result and the fields of the
    document are disclosed and link as that section states], [Assumed (Issue 8), on the
    hiding row.], [As for the classical adversary, with the margin of the hiding row.],
  [Replay resistance, one acceptance per challenge: the binding row, and a challenge store
    of the verifier service that accepts each challenge once across its instances
    (#msec("sec-sec-replay"))], [Holds on the two. Assurance for the store: assumed
    (Issue 9).], [As for the classical adversary, while the binding row holds.],
)
]

Table 9: the security of the registered configurations against the two adversaries.

The method has no configuration that resists a quantum adversary: the attestation
signature rests on elliptic-curve discrete logarithms on `aws-nitro` and on RSA on
`gcp-confidential-space`, and both issuer suites rest on elliptic-curve discrete
logarithms. Such a
configuration needs a platform whose vendor signs attestation documents with a
post-quantum signature scheme, and a credential suite with a post-quantum issuer
signature.

#issue(9)[
  Replay resistance rests on the challenge store, which #cite("ZKSPARQL-ANSWERS") requires
  of a verifier service (#msec("sec-alg-accept")) and which this method assumes. A
  conformance test of a verifier service against that section closes the issue for the
  service.
]

= Privacy Considerations <sec-tee-privacy>

This section is non-normative.

== What the verifier learns <sec-tee-learns>

The statement carries the result and the dataset commitment. Beyond it the verifier
learns the attestation document, in the clear. On `aws-nitro` the document holds the
first four items below, on `gcp-confidential-space` the next three, and the last item
holds on both.

- `module_id`, the identifier of the enclave #cite("AWS-KMS-NITRO"), which contains the
  instance ID of the parent instance #cite("NITRO-ENCLAVES")\;
- `timestamp`, the time of creation of the document to the millisecond\;
- every PCR that the attesting module reports, among them those of Table 7, each on the
  condition that the table states\;
- `certificate`, the signer certificate, which the platform issues for a short time
  #cite("NITRO-VALIDATION"), and the certificates of `cabundle`: the copy of the vendor root
  certificate and the vendor's certification authorities between the root and the signer\;
- `kid`, the identifier of the key of Google that signed the token, with every other
  member of the JOSE header\;
- the token claims that this method reads (#rref("TEE-23")): the token issuer, the
  audience, the three times to the second, the names of the software and of the hardware
  model, the secure boot flag, the debug status, the support attributes, the image digest
  and the overrides of the launch\;
- every other token claim, since the verifier receives the claims set whole. Google
  documents token claims that identify the Confidential VM and the Google Cloud project to
  which it belongs, the service accounts of the machine, and the configuration of the
  workload, among it its arguments and the variables of its environment
  #cite("GCP-CS"), and, where the machine has GPUs attached, the token claim `ueid` of
  each member of `submods.nvidia_gpu.gpus`, a unique identifier of a device
  #cite("GCP-CS")\; a token can carry token claims beyond that documentation. These
  carry whole values, and #rref("TEE-30") keeps the guest input out of them\;
- the length of the method proof, and whether and when an answer arrives. The time can
  grow with the work of the enclave program, and a holder service can mask its errors
  (#mreq("VCQ-ALG-14")).

== What stays hidden, and on what assumption <sec-tee-hiding>

The method proof is hardware evidence and contains no zero-knowledge proof. What it hides
follows from what the document is computed from: the statement digest, $h$ and values of
the platform. The quads of the credentials, the issuer signatures, the number of
credentials, the row of each credential in the authorization table and the salt stay with
the holder service, the host and the enclave. This holds under these assumptions (Table
9): the approved enclave program meets #rref("TEE-15"), the enclave is isolated, the
holder service operates or controls the host and controls the local channel
(#rref("TEE-20")), on `gcp-confidential-space` the prover keeps the guest input out of
the settings of the machine (#rref("TEE-30")) and releases a token only within the
release approval (#rref("TEE-32")), and the dataset commitment hides its inputs. The exceptions are those
of #zsec("sec-zkvm-hiding"): the row, when the authorization table has one\; the salt of
an agreed dataset commitment that the verifier knows\; and, with that salt, whether a
guessed set of credentials is the committed one. An agreed salt hides as a salt of the
holder does when it is secret and drawn from the distribution of #zreq("ZKVM-28"): a
verifier that can guess the salt, such as one of a few known values, tests a guessed set
of credentials under each guess. The status of a refusal tells the holder service which
of the two kinds of #rref("TEE-14") applied. The result reveals what the query selects,
so a verifier who writes the query decides how much it learns
(#msec("sec-priv-exposed")).

#issue(7)[
  The hiding claims are assumed. No audit covers an enclave program against
  #rref("TEE-15"), no published analysis covers the isolation of an enclave, side channels
  included, and the hiding of the dataset commitment treats SHA-256 as a random function
  without an analysis of the commitment. For an agreed salt the claim has a further
  premise, a secret salt of the distribution of #zreq("ZKVM-28"), of which the method
  tests the length and the presence of a nonzero byte alone. An audit of the measured
  software of an approved image, an independent evaluation of the platform and a reviewed
  argument for the commitment, with a rule for the generation of an agreed salt, close
  this issue.
]

== Linkability <sec-tee-link>

On `aws-nitro` the fields of the document recur at six levels, whatever the salt.

- The enclave. `module_id` recurs across the presentations that one enclave produces. The
  signer certificate recurs across those that fall within the time for which the platform
  uses one certificate.
- The parent instance. The part of `module_id` that is the instance ID, and PCR4, recur
  across the presentations of every enclave of one parent instance, a new enclave
  included.
- The role. PCR3 recurs across the parent instances that have one IAM role.
- The signer of the image. PCR8 recurs across the image files that one certificate signed,
  whatever software they hold.
- The image file. PCR6, where a document reports it, recurs across the enclaves of files
  that agree in the bytes which it covers, and tells apart two files with one PCR0 whose
  covered bytes differ, as in their metadata.
- The image. PCR0, PCR1 and PCR2 recur for every holder that uses the approved image.

On `gcp-confidential-space` the signed fields of a token, in its JOSE header and its
claims set, recur at nine levels, whatever the salt. Google signs each of them.

- The machine. Token claims that identify a Confidential VM recur across the
  presentations that the workload of one machine produces.
- The project. Token claims that identify a Google Cloud project recur across the
  machines of one project.
- The service account. Token claims that name a service account of the machine recur
  across the machines that use it, a new machine and another project included.
- The configuration. Token claims of the arguments and the environment of the workload and
  of the settings of the machine recur across the machines that start with them\; one
  project can run several configurations.
- The workload image. The image digest recurs for every holder that uses the approved
  image.
- The Confidential Space image. The name of the software and the support attributes recur
  across the machines whose Confidential Space image has one support status, and the
  support attributes change with that status while the image digest stays. The name of
  the hardware model recurs across the machines of one model.
- The device. Where a token carries the `ueid` of a GPU, it recurs across the
  presentations made with that device, a new Confidential VM included, and across the
  holders that use the device.
- The audience. The audience recurs across the presentations whose tokens name it. A
  verifier can propose different audiences, and the audience policy of the holder service
  decides which it permits.
- The signing key. `kid` names a key within one key set (#cite("RFC7517"), section 4.5).
  It recurs across the tokens that the token issuer signs with the key that it names,
  whoever the holder is, and one identifier in two key sets can name two keys
  (#rref("TEE-31")).

No field of an `aws-nitro` document names the holder. A token names the holder as far as
one of its token claims does, which the identifier of a machine, of a project, of a service
account or of a configuration can do. A holder is told apart from others as far as an
enclave, a host, a role, a signing certificate, a project, a service account or a
configuration is its own. Under an agreed dataset
commitment the commitment recurs as well. Verifiers who compare such values, or results
that identify a person, correlate the holder (#msec("sec-priv-correlation")). For two
presentations of one credential with new secret salts (#zreq("ZKVM-28")), the claim of
this method is confined to the dataset commitments: they carry no link that depends on
the credential, on the hiding row of Table 9. The results and the fields above are
disclosed and link the presentations as stated.

On `gcp-confidential-space` Google observes the issuance of each token. At the request of
the launcher it receives the audience and the two strings of `nonces`, observes the
context of the workload that the token claims state and assigns `iat`. The operator of
the Confidential VM selects its project, its service accounts and the workload image, and
the author of the image supplies the configuration of the image. The two strings are the digits
of $D(J)$ and of $h$, so Google can match the issuance to a presentation whose statement or
request it sees, and to the other tokens of the same guest input, such as the second
answer of step 8 of `Prove`, which carry the same strings\; it receives no credential and
no salt. The retrieval of the discovery document and of the JWKS (#rref("TEE-26")) is a
separate exchange: it sends a request for each document and shows the operators of the
two HTTPS origins the network address of the component and the time of the retrieval. It
carries no value of a presentation\; where a component retrieves a key set at the time at
which it verifies, that time can correlate the retrieval with a presentation.

#issue(8)[
  The claim on dataset commitments is assumed, on the hiding of the commitment (Issue 7).
  This document gives no analysis of what the fields of an attestation document reveal in
  combination, and a platform can add fields, PCRs or token claims. For
  `gcp-confidential-space` the document names the categories of token claims that Google
  documents beyond those that it reads, and a token can carry others. A reviewed analysis
  of each document format against the levels above closes this issue.
]

== The holder's choices <sec-tee-choices>

The holder service shows the holder the result of `Evaluate` and what the document reveals
before `decide` (#msec("sec-priv-consent")), and `Prove` runs after `decide`. On
`aws-nitro` a new enclave for each presentation changes the part of `module_id` that is
particular to the enclave. A new parent instance for each presentation also changes the
instance ID in `module_id` and PCR4. PCR3 then still links presentations made under one
IAM role, PCR8 those made with image files of one signing certificate, and PCR0 to PCR2,
with PCR6 where a document reports it, those made with one image, so new enclaves and new
parent instances reduce the links and leave those of the role, the signer and the image.
On `gcp-confidential-space` the holder service tells the holder, before `decide`, that the
verifier receives the whole token, that the token carries the token claims of
@sec-tee-learns, among them identifiers of the machine, of the project and of the service
accounts, the configuration of the workload, where the machine has GPUs the identifier of
each, and the approved audience, and that it can carry token claims which this document
does not list. `Prove` returns the token only
where the release approval covers each of its values (#rref("TEE-32")). A new Confidential VM for
each presentation changes the token claims of the machine, a Google Cloud project and
service accounts that have no tie to the holder keep those token claims from naming the
holder, and presentations made in one project, with one service account or with one
configuration stay linked through them, and all of them through the image.

#issue(11)[
  On `gcp-confidential-space` the token that the verifier receives exists only after
  `decide`, so the holder approves a description of its token claims, and the release
  test of #rref("TEE-32") confines the token to that approval. A second decision of the
  holder on the token itself, after it exists, and the place of that decision in Create,
  consistent with #mreq("VCQ-ALG-1"), are open. A rule for that decision, adopted in this
  document and in #cite("ZKSPARQL-ANSWERS") where it needs a change there, closes this
  issue.
]

== The enclave's host and third parties <sec-tee-third>

On `aws-nitro` the parent instance receives the guest input before the enclave does, in
the clear, so whoever controls the parent instance reads the credentials, the issuer
signatures and the salt of every call of `Prove`. On `gcp-confidential-space` the guest
input reaches the workload over a channel whose transport the prover chooses and that no
attestation token of this method ties to the workload. #rref("TEE-20") therefore has the
holder service operate or control the host and control the channel at the layer of its
endpoints and of its security: the holder then discloses the guest input to its own host
and to the enclave, the networks between the endpoints carry it under the protection that
the holder service controls, and the holder relies on the vendor for the isolation of the
enclave. An enclave service of another party could read what
#mreq("VCQ-MOD-1") keeps with the holder where it receives the plaintext or controls an
endpoint at which the channel is decrypted, and stays outside this version until the
method has a channel that is encrypted to the enclave (Issue 3). Third parties named in a
credential are exposed through the result (#msec("sec-priv-third")).

#issue(3)[
  The method defines no encrypted channel from a holder to an enclave, so
  #rref("TEE-20") confines it to holder services that operate or control a host and
  control its channel. A construction that closes this issue is a separate operation before
  `Prove`, in which an enclave program creates a key pair, attests the public key in a
  document bound to a nonce of the holder, on `aws-nitro` in the field `public_key`, and
  then decrypts a guest input that the holder encrypted to that key. That document belongs
  to no guest input and no journal, so the operation changes #rref("TEE-14") and
  #rref("TEE-15"), and on `gcp-confidential-space` the fixed request of #rref("TEE-22"),
  and with them the method IRI. For `gcp-confidential-space` the place of the public key in
  a token is part of the open work.
]

= Appendix A: Test vectors <sec-tee-vectors>

This section is non-normative.

#issue(2)[
  #mreq("VCQ-MTH-7") requires test vectors that cover each operation. None is published on
  the documents of #cite("ZKSPARQL-ANSWERS"): no entry point takes those documents
  (@sec-tee-status), and the repository holds no attestation document from an enclave of
  a registered platform. Two sets of positive vectors are planned, P1 for
  `eddsa-rdfc-2022` and P2 for `ecdsa-rdfc-2019`. Each gives, for every operation, the
  inputs, the intermediate byte strings, among them the guest request, the journal and the
  statement digest, and the expected output or error. Each holds, for each platform, an attestation document
  that an enclave of an approved image produced under the trust anchor of Table 2, with a
  test clock at which the document verifies, because such a document passes `Verify` for
  a limited time, and for `gcp-confidential-space` the JWKS under which it verifies. One
  negative vector is planned per failing step of `Verify`, per
  condition N1 to N4, C1 to C6, W1 to W4, R1, R2 and K1 to K8, per case of #zreq("ZKVM-7"), per limit of Table 6, and
  for a call of `Attest` that fails in `Prove`. One covers an evaluation that fails in
  `Evaluate`, with no call of `Run`. On `gcp-confidential-space`, ten cover the
  audiences: one that the audience policy refuses at the admission of the entry\; one
  whose pair the policy withdraws before the first send of `Run`, and one whose pair it
  withdraws between the two calls of `Run`\; equal approved and entry audiences, none of
  them reserved, from a sender that the workload has not authenticated as its authorized
  prover, which the enclave program refuses (#rref("TEE-28"))\; each of the two reserved
  audiences at the admission of the entry and again at the enclave program\; an approved
  audience that differs from the entry audience, which the enclave program refuses
  (#rref("TEE-28"))\; and a token whose `aud` names a further recipient, which K2 and the
  release test of #rref("TEE-32") refuse. Three cover the release test: a token with a value
  outside the release approval, one with an unapproved member whose value is null, and
  one with a name outside the token claims that this method reads that occurs twice with
  only one value approved (#rref("TEE-32")). Three change the pinned key set between two runs of `Verify` on the
  same token: one adds its signing key, one removes it, and one replaces it by other key
  material under the same `kid` (#rref("TEE-31")). One has a tested age at `maxAge` with a
  fraction of a second in `now`, and one a duplicate name of which one occurrence is null
  (the JSON reading rule). Two have a test clock that crosses a boundary between
  steps 5 and 6 of `Prove`, the end of `maxAge` in one and the end of validity of a
  certificate of the path in the other, each with the repetition that follows. One has a
  `cabundle` with two paths to the signer that end their validity at different times. Three more
  cover the order of steps 8 and
  9 of Create (@sec-tee-prove): a commitment that differs from the agreed one with a
  result over `maxResultSize`, for which step 8 raises its error\; the same with a result
  within `maxResultSize`, for which step 9 raises its error\; and an agreed salt of 32
  zero bytes with a query that step 8 refuses.
]

The conformance tests of revision `1777000`, for `aws-nitro`, are in
`proof-methods/tee/tests/tee.rs`. They sign documents with a certificate chain that the tests create, under a root of their own
in the place of the pinned root, and run the enclave handler outside an enclave. They are
fixture tests on the implementation's own structures, and stand apart from the vectors
that Issue 2 plans.

- Accepted: five fixture queries over one and over four `eddsa-rdfc-2022` credentials,
  each with the statement that the relation code computes without an enclave.
- Rejected by `Verify`: a changed result\; another request nonce, root or measurement\; a
  document that is too old or dated ahead of the clock\; a changed byte\; another document
  nonce\; an algorithm other than ES384\; a PCR0 of zero bytes\; a signer certificate
  outside the chain\; a document over the size limit\; a signature mode other than hidden.
- Rejected by `Chain`: an exceeded path length constraint\; a certification authority
  without `keyCertSign`\; a critical extension that the validation leaves unprocessed\; a
  signer certificate or a root that is valid at one of the two times alone.
- The enclave handler answers a `DESCRIBE` query with a rejection, which comes from the
  admission of the query before any evaluation. No test reaches a refusal of the
  evaluation, the cases of #zreq("ZKVM-7").
- The embedded root certificate has the digest that @sec-tee-platforms gives.

The tests of `gcp-confidential-space` are in
`proof-methods/tee/tests/confidential_space.rs`. They sign tokens with two RSA keys that
were made for the tests, under a JWKS of their own in the place of the pinned key set,
with a claims set that the tests compose and a stand-in for the launcher, and run the
relation code outside a Confidential VM. They are fixture tests on the implementation's
own structures as well. No test verifies a token that the attestation service of Google
signed.

- Accepted: the five fixture queries over one and over four `eddsa-rdfc-2022`
  credentials, each with the statement that the relation code computes without an
  enclave\; a token whose `aud` is an array with the audience among its members\; each of
  the three values of K6.
- Serialization: with a fixture audience, the body of the token request has the members of
  #rref("TEE-22"), and its two strings are the digits of the user data and of the document
  nonce that the `aws-nitro` handler passes to its attesting module for the same
  request.
- Rejected for the header or the signature: six other values of `alg`, among them `none`,
  and a token with `alg` `none` and an empty signature\; a signature of another key under the `kid` of a
  key of the set\; a changed character of the signature\; a claims set changed after
  signing\; a `kid` outside the set, and a header without `kid`\; a header with `crit`.
- Rejected for a token claim: another token issuer, and a token without `iss`\; another audience, as
  a string and as an array\; an `exp` in the past, and a clock at `exp`\; an `nbf` or an
  `iat` ahead of the clock by more than the 60 seconds\; a token older than the largest
  age\; a token without `nbf`\; another `swname`\; another `hwmodel`, and a token without
  one\; `secboot` false\; a `dbgstat` other than `disabled-since-boot`\; support
  attributes without `STABLE`, and a token without them\; another image digest, and a
  token without one.
- Rejected for `eat_nonce`: another first or second string\; the two strings in the other
  order\; a single string\; an array of one, of three and of no strings\; a token without
  the claim\; a changed result in the statement.
- Rejected for the form: a token of two and of four strings\; a token over the size
  limit\; a header that is no JSON text\; another version or platform of the proof, in
  both directions between the two platforms\; a signature mode other than hidden.
- The launcher's stand-in refuses a request, or answers with no token: the attesting step
  reports a failure.
- Key sets: keys with another `use`, `alg` or `kty` stay outside the set\; a token of a
  key that has left the JWKS is rejected\; a JWKS with a repeated `kid`, with no usable
  key, with a key that lacks `kid` or with a padded exponent gives no set\; the
  `jwks_uri` is taken from a discovery document of the token issuer, and a document of
  another token issuer or with a `jwks_uri` outside HTTPS is refused.

= Appendix B: Implementation status <sec-tee-status>

This section is non-normative. It describes revision `1777000`, which implements both
platforms. The normative text states the
intended method.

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
  table.cell(colspan: 2)[#strong[For `gcp-confidential-space`]],
  [#modpath("confidential_space", "verify_token")], [`Parse`, `Chain`, K1 to K7, the
    freshness test of `Verify`, `Debug` and the comparison of the image digest, with the
    key set as an argument, subject to the differences below for K2, K8, W3, W4 and the
    image digest. It counts `exp`, `nbf` and `iat` in whole seconds, as K3, K4 and step 6
    of `Verify` do.],
  [#modpath("confidential_space", "verify"), `verify_attested`], [The remaining steps of `Verify`, in
    hidden mode.],
  [`protocol::evaluate`, `protocol::attest` with #modpath("confidential_space", "TokenAttester")],
    [The relation code that `protocol::handle` calls, and the serialization of the token
    request of #rref("TEE-22"), with the audience of the differences below.],
  [#modpath("confidential_space", "jwks_uri"), `Jwks::from_json`], [The tests on the discovery document
    and the candidate filtering of #rref("TEE-26"), subject to the difference below for
    the shortest encoding.],
  [`sparq-vcq-tee-cs`], [The program of the workload image. It obtains the JWKS over
    HTTPS, forms fixture requests, evaluates each, requests a token for it and verifies
    the token.],
  [`gcp/build-image.sh`, `gcp/run.sh`], [Build the workload image, push it to a container
    registry and print its image digest\; run the image on one Confidential VM and collect
    its output.],
)

Table 10: the implementation, a mapping of its parts to this document, subject to the
differences listed below it.

Eight differences from the normative text are recorded here.

- The method proof is a JSON object with the members `version`, `platform` and
  `attestation`, of which the last holds the attestation document (#rref("TEE-9")).
- The statement digest is the SHA-256 digest of the tag
  `sparq:vcq:tee-attestation:statement:v1` followed by a JSON encoding of the journal
  record (#rref("TEE-10")).
- The verifier takes a trust policy with a root, a set of PCR0 values and a largest age,
  in the place of an entry with `parameters` (#rref("TEE-7"), #rref("TEE-8")).
- The verifier and the enclave handler take the implementation's own request structure, in
  the place of the documents of #cite("ZKSPARQL-ANSWERS") (#rref("TEE-13")).
- The parser of the attestation document reads the first CBOR data item of each of three
  byte sequences, the `attestation` member, the content of the protected header and the
  content of the payload, and accepts bytes after it (#rref("TEE-16")).
- The parser accepts a protected header with further entries beside the algorithm, of
  which it reads the first entry with the key 1, and an unprotected header with entries
  (#rref("TEE-16"), N2 and N3).
- The path validator builds paths with at most six intermediate certificates, where
  #rref("TEE-16") admits a `cabundle` of up to eight certificates (#rref("TEE-17")).
- The method identifier is the string `urn:sparq:vcq:method:tee-attestation`, with the
  version as a separate number (row 1 of Table 1).

The code for `gcp-confidential-space` shares the first, the second, the fourth
and the eighth of these differences, with the attestation token in the member
`attestation`. Eleven more are recorded for it.

- The verifier takes a trust policy with a key set, a token issuer, an audience, a set of image
  digests, a set of hardware models and a largest age, in the place of an entry with
  `parameters` and of a pinned key set that the component formed (#rref("TEE-7"),
  #rref("TEE-8"), #rref("TEE-26")). The token issuer and the hardware models have the values of
  K1 and K6 unless the caller sets others (#rref("TEE-25")).
- The audience of a token request is a setting of the operator of the workload, and is
  the unversioned identifier `urn:sparq:vcq:method:tee-attestation` where the operator
  sets none\; the normative text takes the approved audience from `parameters.audience` of
  the entry under the audience policy of the holder service, and the workload compares it
  with the entry audience and the reserved audiences before its token request
  (#rref("TEE-8"), #rref("TEE-22"), #rref("TEE-27"), #rref("TEE-28")).
- The verifier tests that the audience is a member of `aud`, so it accepts an array that
  names further recipients beside it, where K2 requires the audience as the one recipient
  (#rref("TEE-25")).
- The code has no holder service, so the identification of the verifier under `domain`,
  the audience policy at the admission of an entry and before each send, and the release
  test of a token before its release have no counterpart in it (#rref("TEE-27"),
  #rref("TEE-32")).
- The verifier reads neither `cmd_override` nor `env_override` of `submods.container`,
  which W4 types and K8 tests (#rref("TEE-23"), #rref("TEE-25")).
- The configuration that `gcp/build-image.sh` writes sets the label
  `tee.launch_policy.allow_env_override` to three variables, `REPS`, `IMAGE_DIGEST` and
  `AUDIENCE`, from which the program of the workload image takes its settings
  (#rref("TEE-29")).
- The key-set parser decodes `n` and `e` without a test of their shortest form
  (#rref("TEE-26")).
- The verifier compares the image digest of a token with the accepted digests as strings,
  so it accepts a digest in any form that equals an accepted string in every character,
  where `Measure` requires 64 lowercase hexadecimal digits and `Verify` compares 32 bytes
  (#rref("TEE-7")).
- The trust policy has a switch for tests that skips both tests of `Debug`, the debug
  status and the support attribute `STABLE`, so that it accepts a token for which `Debug`
  returns true (step 7 of `Verify`).
- The parser also reads a JSON array in the place of the JOSE header, of the claims set
  and of each object of `submods`, where the members of the array are the values of the
  names that the code reads, in the order of its declarations (#rref("TEE-23"), W3 and
  W4).
- The program of the workload image forms its fixture requests itself and takes its
  audience from its settings: it has no local channel on which a prover sends a guest
  input, and it authenticates no prover (#rref("TEE-14"), #rref("TEE-20"),
  #rref("TEE-28"), `Run`).

The code does not yet meet every requirement of this draft. The sparq project records each
place where the code differs from this draft as an implementation task, named by the
requirement identifiers of this document.

= Appendix C: Requirement index <sec-tee-req-index>

Table 11 assigns each requirement to the classes of products that it binds: E (entry), MP
(method proof), P (prover), V (verifier component) and EP (enclave program).
#rref("TEE-16") to #rref("TEE-18") bind a product that implements `aws-nitro`, and
#rref("TEE-22") to #rref("TEE-32") a product that implements `gcp-confidential-space`,
each within the classes below (@sec-tee-conformance).

#table(
  columns: (1fr, 3.4fr),
  table.header[Classes][Requirements `TEE-<n>`, by $n$],
  [E], [7, 8],
  [MP, P, V], [9],
  [P], [1, 12, 20, 21, 27, 30, 32],
  [V], [18, 19],
  [EP], [14, 15, 22, 28],
  [P, V], [2, 3, 4, 6, 11, 13, 16, 17, 23, 24, 25, 26, 29, 31],
  [P, EP], [5],
  [P, V, EP], [10],
)

Table 11: the requirements by class.

= Appendix D: Revision history <sec-tee-revisions>

This section is non-normative.

- 14 December 2026: first version, written as a proof method specification of
  #cite("ZKSPARQL-ANSWERS").
- 14 December 2026: the platform `gcp-confidential-space` is registered, with
  #rref("TEE-22") to #rref("TEE-26"), the member `audience` of `parameters` and the
  general terms host, enclave image and trust anchor.
- 14 December 2026: after a review of the platform `gcp-confidential-space`, the trust of
  that platform is stated per hardware model, the audience of a token follows an audience
  policy of the holder service (#rref("TEE-27"), #rref("TEE-28")), the launch policy of an
  approved workload image forbids overrides (#rref("TEE-29"), K8), a prover keeps guest
  inputs out of the settings of a machine (#rref("TEE-30")), one pinned key set serves a
  run (#rref("TEE-31")), the host and the whole local channel are the holder service's
  (#rref("TEE-20")), the tested age is defined, and Issues 10 and 11 are added.
- 14 December 2026: after a second review of the platform `gcp-confidential-space`, the
  holder service applies its audience policy at the admission of an entry, K2 requires
  the approved audience as the one recipient, both reserved audiences are excluded, a
  prover releases a token only within the release approval (#rref("TEE-32")), the local
  channel runs from the prover to the enclave program under the control of the holder
  service (#rref("TEE-20")), one JSON reading rule serves the token and the key set, and
  the report producers of each hardware model are named.
- 14 December 2026: after a third review of the platform `gcp-confidential-space`, the
  holder service identifies the verifier under `domain` before it admits an entry, the
  local channel of that platform authenticates both endpoints and the workload accepts
  the audience from its authorized prover alone (#rref("TEE-20"), #rref("TEE-27"),
  #rref("TEE-28")), the audience policy is checked before each send of `Run`, and the
  release test reads the token as decoded (#rref("TEE-32")).

= References <sec-tee-refs>

== Normative references <sec-tee-refs-normative>

#references((
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
  ("FIPS186-5", [NIST. #emph[Digital Signature Standard (DSS)]. FIPS PUB 186-5, February
    2023.]),
  ("GCP-CS", [Google Cloud. #emph[Confidential Space] documentation, with its reference
    page on the claims of an attestation token.
    https://cloud.google.com/confidential-computing/confidential-space/docs and
    https://cloud.google.com/confidential-computing/confidential-space/docs/reference/token-claims.]),
  ("GCP-CS-EXTERNAL", [Google Cloud. #emph[Access resources not managed by Google Cloud
    IAM]. Confidential Space documentation: the request for a custom attestation token, its
    audience and its nonces.
    https://cloud.google.com/confidential-computing/confidential-space/docs/connect-external-resources.]),
  ("GCP-CS-LAUNCH", [Google Cloud. #emph[Launch policies]. Confidential Space documentation.
    https://cloud.google.com/confidential-computing/confidential-space/docs/reference/launch-policies.]),
  ("NITRO-EIF", [Amazon Web Services. #emph[AWS Nitro Enclaves Image Format], section "EIF
    Measurements". https://github.com/aws/aws-nitro-enclaves-image-format.]),
  ("NITRO-ENCLAVES", [Amazon Web Services. #emph[AWS Nitro Enclaves User Guide], sections
    "Cryptographic attestation", "Verifying the root of trust", "Nitro Enclaves concepts",
    "nitro-cli run-enclave" and "nitro-cli console".
    https://docs.aws.amazon.com/enclaves/latest/user/.]),
  ("NITRO-NSM", [Amazon Web Services. #emph[AWS Nitro Enclaves NSM API], document
    "Attestation process".
    https://github.com/aws/aws-nitro-enclaves-nsm-api/blob/main/docs/attestation_process.md.]),
  ("OCI-IMAGE", [Open Container Initiative. #emph[OCI Image Format Specification], the
    image manifest and the image index.
    https://github.com/opencontainers/image-spec/blob/main/manifest.md.]),
  ("OIDC-CORE", [Sakimura, N.; Bradley, J.; Jones, M.; de Medeiros, B.; Mortimore, C.
    #emph[OpenID Connect Core 1.0 incorporating errata set 2]. OpenID Foundation, 15
    December 2023. https://openid.net/specs/openid-connect-core-1_0.html.]),
  ("OIDC-DISCOVERY", [Sakimura, N.; Bradley, J.; Jones, M.; Jay, E. #emph[OpenID Connect
    Discovery 1.0 incorporating errata set 2]. OpenID Foundation, 15 December 2023.
    https://openid.net/specs/openid-connect-discovery-1_0.html.]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997. https://www.rfc-editor.org/rfc/rfc2119.]),
  ("RFC3986", [Berners-Lee, T.; Fielding, R.; Masinter, L. #emph[Uniform Resource
    Identifier (URI): Generic Syntax]. RFC 3986, IETF, January 2005.
    https://www.rfc-editor.org/rfc/rfc3986.]),
  ("RFC5280", [Cooper, D.; Santesson, S.; Farrell, S.; Boeyen, S.; Housley, R.; Polk, W.
    #emph[Internet X.509 Public Key Infrastructure Certificate and Certificate Revocation
    List (CRL) Profile]. RFC 5280, IETF, May 2008.
    https://www.rfc-editor.org/rfc/rfc5280.]),
  ("RFC7515", [Jones, M.; Bradley, J.; Sakimura, N. #emph[JSON Web Signature (JWS)]. RFC
    7515, IETF, May 2015. https://www.rfc-editor.org/rfc/rfc7515.]),
  ("RFC7517", [Jones, M. #emph[JSON Web Key (JWK)]. RFC 7517, IETF, May 2015.
    https://www.rfc-editor.org/rfc/rfc7517.]),
  ("RFC7518", [Jones, M. #emph[JSON Web Algorithms (JWA)]. RFC 7518, IETF, May 2015.
    https://www.rfc-editor.org/rfc/rfc7518.]),
  ("RFC7519", [Jones, M.; Bradley, J.; Sakimura, N. #emph[JSON Web Token (JWT)]. RFC 7519,
    IETF, May 2015. https://www.rfc-editor.org/rfc/rfc7519.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174.]),
  ("RFC8259", [Bray, T. (ed). #emph[The JavaScript Object Notation (JSON) Data Interchange
    Format]. RFC 8259, IETF, December 2017. https://www.rfc-editor.org/rfc/rfc8259.]),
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
  ("AMD-SNP", [AMD. #emph[SEV Secure Nested Paging Firmware ABI Specification],
    publication 56860, revision 1.60, Table 27, the attestation report.
    https://docs.amd.com/api/khub/documents/NJQrpYY7KZGtlxDEdBGtzA/content.]),
  ("AMD-SNP-WP", [AMD. #emph[AMD SEV-SNP: Strengthening VM Isolation with Integrity
    Protection and More]. White paper, document 70366, January 2020.
    https://docs.amd.com/v/u/en-US/SEV-SNP-strengthening-vm-isolation-with-integrity-protection-and-more.]),
  ("AWS-KMS-NITRO", [Amazon Web Services. #emph[AWS Key Management Service Developer Guide],
    section "Monitoring requests for Nitro enclaves".
    https://docs.aws.amazon.com/kms/latest/developerguide/ct-nitro-enclave.html.]),
  ("BHT", [Brassard, G.; Høyer, P.; Tapp, A. Quantum cryptanalysis of hash and claw-free
    functions. #emph[ACM SIGACT News] 28(2), 1997. https://doi.org/10.1145/261342.261346.]),
  ("ED25519-SEC", [Brendel, J.; Cremers, C.; Jackson, D.; Zhao, M. The Provable Security of
    Ed25519: Theory and Practice. #emph[IEEE Symposium on Security and Privacy], 2021.
    https://doi.org/10.1109/SP40001.2021.00042.]),
  ("GCP-CS-SECURITY", [Google Cloud. #emph[Confidential Space security overview].
    https://cloud.google.com/docs/security/confidential-space.]),
  ("GCP-CVM-ATTEST", [Google Cloud. #emph[Remote attestation overview]. Confidential VM
    documentation.
    https://cloud.google.com/confidential-computing/confidential-vm/docs/attestation-overview.]),
  ("GROVER", [Grover, L. K. A fast quantum mechanical algorithm for database search.
    #emph[STOC 1996]. https://doi.org/10.1145/237814.237866.]),
  ("INTEL-TDX", [Intel. #emph[TDX Migration TD Design Guide], revision 0.9.2, Figure 4-3,
    the layout of a TD quote.
    https://cdrdv2-public.intel.com/733580/TDX%20Migration%20TD%20Design%20Guide%20Rev%200.9.2.pdf.]),
  ("INTEL-TDVF", [Intel. #emph[TDX Virtual Firmware Design Guide], revision 004, section
    8.1, the measurement of a TD.
    https://cdrdv2-public.intel.com/733585/tdx-virtual-firmware-design-guide-rev-004-20231206.pdf.]),
  ("NITRO-VALIDATION", [Amazon Web Services. Validating attestation documents produced by
    AWS Nitro Enclaves. #emph[AWS Compute Blog].
    https://aws.amazon.com/blogs/compute/validating-attestation-documents-produced-by-aws-nitro-enclaves/.]),
  ("RFC9711", [Lundblade, L.; Mandyam, G.; O'Donoghue, J.; Wallace, C. #emph[The Entity
    Attestation Token (EAT)]. RFC 9711, IETF, April 2025.
    https://www.rfc-editor.org/rfc/rfc9711.]),
  ("SHOR", [Shor, P. W. Polynomial-Time Algorithms for Prime Factorization and Discrete
    Logarithms on a Quantum Computer. #emph[SIAM Journal on Computing] 26(5), 1997.
    https://doi.org/10.1137/S0097539795293172.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 2026. Published on this site as
    `zk-merkle-cryptosuite`.]),
  ("ZKSPARQL-DISCLOSURE", [The sparq project. #emph[Disclosure Proof Methods for SPARQL
    Query Answers]. Proof method specification of this set. Published on this site as
    `zksparql-disclosure-methods`.]),
))
