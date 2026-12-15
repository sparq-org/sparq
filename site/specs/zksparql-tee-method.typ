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
  conditions of the zero-knowledge virtual machine (zkVM) method #cite("ZKSPARQL-ZKVM"). It then obtains from the platform an
  attestation document: a statement, signed with a key of the platform vendor, that names
  the program by a digest and carries a digest of the statement of the presentation. The
  method proof is that document. The verifier receives the result, a commitment to the
  credentials used and the document, and checks, among the other steps of its algorithm,
  the signature, the program digest, the age of the document and the statement digest. An
  entry of a query request selects a platform, of which this version registers AWS Nitro
  Enclaves #cite("NITRO-ENCLAVES") and Google Cloud Confidential Space #cite("GCP-CS"), and
  a cryptosuite of the credentials, which is `eddsa-rdfc-2022` #cite("VC-DI-EDDSA") or
  `ecdsa-rdfc-2019` #cite("VC-DI-ECDSA") with a P-256 key. In each of the four resulting
  configurations the holder and verifier services hash the request, the isolated program
  hashes the credential data to compute the commitment, and the program and the verifier
  each compute the digest of the statement of the presentation, all with SHA-256. The
  verifier lists in its request the issuer
  keys that it accepts, the issuer signatures stay with the holder and the isolated program,
  and the method proves exact answers.
]

#sotd()

This document describes a research prototype. It has had no external security audit.

The text was written against revision `569345c` of the sparq repository, which implements
both platforms. @sec-tee-status lists where the code differs from
this document.

The method has no feature at risk of its own. It inherits CONSTRUCT queries, which are at
risk in #cite("ZKSPARQL-ANSWERS"). Open issues are marked "Issue" with a number. Issue 2
records that the test vectors which #mreq("VCQ-MTH-7") requires are still to be published.

= Introduction <sec-tee-intro>

This section is non-normative.

The method serves a verifier that wants an exact answer over credentials whose issuers sign
RDF, to a query that may use aggregates, property paths, subqueries or `ORDER BY`. The
holder produces the method proof by evaluating the query with conventional software, run
in an isolated environment of a computing platform.

Such a verifier lists the method when it accepts the trust of @sec-tee-trust, at whose
centre stands the vendor of a computing platform. In #emph[production mode] the platform
runs a program apart from every other program on the machine, the operating system and the
administrator of the machine included, computes a digest of the software from which it starts that program, and
on request of the program signs a statement that carries the digest together with bytes
that the program chose (@sec-tee-terms). The vendor publishes the public keys under which
the signature is verified: a root certificate at which the certificate chain of the signing
key ends, or the signing keys themselves.

The method uses that mechanism as follows. The holder service evaluates the query on its
own machine and shows the holder the result. When the holder consents, the prover of the
holder service forms and checks the input that the zkVM method #cite("ZKSPARQL-ZKVM") gives
to the program that its virtual machine runs. That input holds values of the request, the
credentials and the salt, a random value used in the commitment. The prover then repeats
the evaluation, checks the result that it is to prove and sends the input to an isolated
running program, an enclave, on a
machine that the holder service operates or controls, over a channel that it controls.
The software of the enclave, the #emph[enclave program], enforces the conditions of the
zkVM method on that input on its own: it verifies each issuer signature against the issuer
keys of the request, builds the dataset, evaluates the query again and forms the journal,
the byte sequence that states the request, the dataset commitment and the result. It
obtains an attestation document whose program-chosen bytes are a digest of the journal and
the request digest, and answers with the journal and the document. The prover compares
the journal with the one that it expects, and the holder service sends the verifier the
result, the commitment and, as the method proof, the document. The verifier service
computes the journal that it expects. Among the steps of `Verify` (@sec-tee-verify) and of
Verify Answer Presentation (#msec("sec-alg-verify")), it checks that the signature of the
document verifies under the vendor's keys that it holds, that the software digest that it
reports equals the `verificationKey` of the entry, that it reports a launch in production
mode, that it is recent, and that it carries both digests: the digest of the expected
journal and the request digest. A verifier that trusts the vendor, knows which software
has the digest of the entry and accepts the platform properties of @sec-tee-platforms
concludes from these checks that the platform issued the signed fields of the document in
answer to a request of that software, run as an enclave in production mode. The enclave
reads the credentials\; the verifier receives the statement and the document alone.

This version registers two platforms. On AWS Nitro Enclaves the component that signs
belongs to the virtualization layer of AWS, and its key has a certificate chain to a root
certificate of AWS. On Google Cloud Confidential Space the enclave is an isolated program on
a protected virtual machine of Google Cloud, and the attestation document is a signed
token that an attestation service of Google issues for that program.

== Terminology <sec-tee-terms>

This document uses the terms and the prefixes of #cite("ZKSPARQL-ANSWERS"),
#msec("sec-terminology"). Write $h$ for the request digest, $x$ for the statement and $C$
for the ordered credentials. From #cite("ZKSPARQL-ZKVM"), #zsec("sec-zkvm-terms"), it uses
guest program, tag, guest input, guest request with its nonce and its guest request
digest, credential record, journal, result member, credential suite, proof configuration,
configuration hash, authorization table, document hash, identity value, capacity,
evaluation limits, policy digest, round trip, normal form, limit failure, dataset text and
result table, from #zsec("sec-zkvm-words") the word encoding (#zreq("ZKVM-14")), and from
#zsec("sec-zkvm-statement") the test of the result limits.
The terms of the Concise Binary Object Representation (CBOR), such as data item, map,
array, byte string, text string and tag number, are those of #cite("RFC8949").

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
  signature covers. For a call `Attest(u, v)` from an enclave in production mode
  (#rref("TEE-14")) they carry the measurement of the enclave image, the time of creation,
  and the two byte strings that the caller chose: the #dfn[user data] $u$ and the
  #dfn[document nonce] $v$. The functions of @sec-tee-platforms state what other
  documents carry, such as the values of debug mode and absent fields.
/ #dfn[enclave program]: The measured software of an enclave image, taken as one
  program that receives a guest input and answers with a journal and an attestation
  document, or with a refusal, a reply of a status alone, either rejected or not provable
  (@sec-tee-relation). It enforces the conditions that the
  guest program of #cite("ZKSPARQL-ZKVM") enforces.
/ #dfn[local channel]: The connection over which a prover sends a guest input to an enclave
  and receives the answer. Its two #dfn[endpoints] are the prover, which hands a message to
  the connection, and the enclave program, which takes it (#rref("TEE-20")).
/ #dfn[trust anchor]: The public keys of a platform vendor against which `Chain`
  (@sec-tee-platforms) verifies the signature of an attestation document, in the copy that
  a prover or a verifier component holds.
/ #dfn[approved enclave image]: An enclave image, with its measurement, that the operator
  of a prover or of a verifier component approves under #rref("TEE-11") (@sec-tee-key), and
  on `gcp-confidential-space` also under #rref("TEE-29") (@sec-tee-gcp).
/ #dfn[statement digest]: The 32 bytes $D(J)$ that this method computes from a journal $J$
  (@sec-tee-digest).
/ #dfn[configuration]: A selection of a platform, a credential suite and the effective
  in-proof hash of #msec("sec-in-proof-hash"), which an entry makes through its `parameters`
  (@sec-tee-configurations).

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
/ #dfn[vendor root certificate]: The self-signed X.509 certificate, the AWS Nitro Enclaves
  root certificate G1, that AWS publishes for its commercial partitions as the root of the
  certificate chains of attestation documents. A prover and a verifier component each hold
  their own copy, the #dfn[pinned root] (#rref("TEE-18")), and the row `aws-nitro` accepts
  chains to that certificate alone.

The terms of `gcp-confidential-space` are the following.

/ #dfn[container image]: Files and settings from which an operating system starts a group
  of processes, in the form of #cite("OCI-IMAGE"). Its #dfn[image manifest] is a JSON
  object that names a configuration, which holds the settings of the image such as its
  command, its environment and its labels, and the layers, which hold its files, each by a
  descriptor that carries a digest of the referenced content under a digest algorithm that
  the descriptor names #cite("OCI-IMAGE"). A #dfn[container registry] is a server that
  stores container images and serves the manifest, the configuration and each layer under
  its digest.
/ #dfn[container]: A group of processes that the operating system of a machine runs apart
  from its other processes, with files of their own, started from a container image.
/ #dfn[JSON Web Signature] (JWS): A signed message of #cite("RFC7515"). In its
  #dfn[compact serialization] it is three strings joined by two periods. The first two are
  the base64url encodings without padding (#cite("RFC7515"), section 2) of the
  #dfn[JOSE header], the header of JSON Object Signing and Encryption (JOSE), a JSON object that names the signature algorithm (`alg`) and, in the
  tokens of this platform, the key (`kid`), and of the signed content, the payload. The
  third is the encoding of the signature, which covers the #dfn[signing input]: the first
  two strings with the period between them. #dfn[RS256] is the signature algorithm
  RSASSA-PKCS1-v1_5 with SHA-256 (#cite("RFC7518"), section 3.3).
/ #dfn[JSON Web Token] (JWT): A message of #cite("RFC7519") that carries a JSON object, the
  #dfn[claims set]. This document uses the form in which the message is a JWS and the
  claims set its payload. Each member of the claims set is a #dfn[token claim]: a
  statement of the signer under a name, such as the time of issue
  (`iat`) or the intended recipient (`aud`). An #dfn[audience] is a string that identifies
  an intended recipient of a token in `aud`.
/ #dfn[JSON Web Key Set] (JWKS): A JSON object whose member `keys` is an array of keys,
  each a JSON object with a key type (`kty`) and, where it has one, a key identifier
  (`kid`) #cite("RFC7517").
/ #dfn[OpenID Connect] (OIDC): An identity layer over OAuth 2.0 with which a server
  authenticates end users and asserts that authentication to its clients
  #cite("OIDC-CORE"). The #dfn[token issuer] of this method is the server, named by an
  HTTPS URL, that signs the attestation tokens defined below. Under #rref("TEE-26") a
  product retrieves from the path `/.well-known/openid-configuration` below that URL a JSON
  object that the token issuer publishes, the #dfn[discovery document], whose member
  `jwks_uri` is the URL of the JWKS that the token issuer publishes, which holds the public
  keys for its signatures and no private or symmetric key #cite("OIDC-DISCOVERY").
/ #dfn[Confidential VM]: A virtual machine of Google Cloud whose processor protects it
  from the hypervisor under a hardware model of the processor. The #dfn[hardware models]
  that this method admits are the three of K6 (#rref("TEE-25")) #cite("GCP-CVM-ATTEST"). Under
  AMD Secure Encrypted Virtualization (SEV) the processor encrypts the memory of the
  machine with a key of that machine alone, and under its Encrypted State extension
  (SEV-ES) it also encrypts the state of its registers when the hypervisor takes over the
  processor #cite("AMD-SNP-WP"). Under Intel Trust Domain Extensions (TDX) the processor
  runs the machine as a trust domain (TD), a virtual machine that the processor isolates from
  the hypervisor #cite("INTEL-TDX").
/ #dfn[virtual TPM]: A device that the hypervisor of Google gives a Confidential VM, in the
  manner of a Trusted Platform Module: it records digests of the software that the machine
  starts and signs reports of them #cite("GCP-CVM-ATTEST").
/ #dfn[guest firmware]: The firmware with which the hypervisor of Google starts a
  Confidential VM, the first software of the machine.
/ #dfn[Confidential Space image]: The operating system image of Google with which a
  Confidential VM of this platform starts #cite("GCP-CS"). Its #dfn[launcher] is the
  program of that image that starts one container on the machine, the #dfn[workload], and
  obtains for it signed tokens from an attestation service of Google, the attestation
  tokens defined below.
/ #dfn[workload image]: The container image from which the launcher starts the workload.
  Its #dfn[image digest] is the SHA-256 digest of its image manifest.
/ #dfn[attestation token]: A JWT in JWS compact serialization with an RS256 signature that
  the attestation service of Google issues when the launcher requests a custom token of
  the token type `OIDC` for the workload #cite("GCP-CS-EXTERNAL"). Its authenticated fields
  are the JOSE header and the claims set. W1 to W4 (#rref("TEE-23")) specify which
  encodings this method accepts.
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
  the single presentation or as a rule that covers it, which `Prove` takes as Table 7 of
  #cite("ZKSPARQL-ANSWERS") states, read as a predicate on the member
  occurrences of a token that the holder releases. The predicate takes a root, which is
  the JOSE header or the claims set, a path from that root of member names and array
  positions, the position of the occurrence among the occurrences of its name in its
  object, and the value, and holds when the approval covers that occurrence
  (#rref("TEE-32")).

On `aws-nitro` the host is a parent instance, and the local channel reaches the enclave
over a socket connection between the parent instance and the enclave. The enclave image is an enclave image file,
the measurement PCR0, the trust anchor the pinned root, and the attesting module the
attestation service of the Nitro Hypervisor, which the software of an enclave reaches
through the Nitro Secure Module, the enclave's device for requests to that service. The
authenticated fields also carry the other PCRs of the enclave, the signer certificate and
the certificates of the authorities above it. On `gcp-confidential-space` the host is a
Confidential VM, the enclave the workload, the enclave image the workload image, the
measurement the image digest, the trust anchor the pinned key set, the attesting module the
attestation service of Google, which the software of a workload reaches through the
launcher, and the attestation document an attestation token.

The #dfn[trust state] of a prover or a verifier component for a platform is, on
`aws-nitro`, its pinned root. On `gcp-confidential-space` it is one of two cases: its
pinned key set together with its decision, taken for a run under #rref("TEE-31"), whether
it trusts that set\; or, where no run of the steps of #rref("TEE-26") has formed a set,
the record that it holds none.

A #dfn[verification context] consists of a request, an entry, a statement, the
configurations that the verifying product implements, an instant `now`, and the trust
state of the verifying product for the platform of the entry (#rref("TEE-6")). An
#dfn[accepted issuer] of a request is the issuer of a row of its resolved policy
(#msec("sec-alg-policy")).

A requirement, table or section of #cite("ZKSPARQL-ZKVM") that this document cites is read
as follows. The enclave program stands for the guest program. The entry is the entry of
this method, so that the suite of the entry is the row which `parameters.cryptosuite`
names, and the evaluation limits are `parameters.limits` or, without that member, the
largest values. The form of issuer policy is listed keys, and the signature mode is hidden.
Of three requirements this document takes a part alone: of #zreq("ZKVM-6") the paragraphs
on ordered SELECT results and on the starting instant of an `xsd:date`, of
#zreq("ZKVM-7") its numbered cases, and of #zreq("ZKVM-24") the conditions G1 to G12 as
predicates on a guest input and a journal. #rref("TEE-5"), `Evaluate` (@sec-tee-prove) and
#rref("TEE-14") alone fix the choice among permitted results, the errors, the order of the
refusals and the call of `Attest`, in the place of what those requirements say about
ending normally, ending abnormally, publishing and raising errors.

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
@sec-tee-proof (#mreq("VCQ-MTH-9")), and a method proof relative to a verification context
as well (#rref("TEE-33")).

/ Conforming entry (E): A proof method entry of a query request.
/ Conforming method proof (MP): A byte sequence that meets #rref("TEE-9") and
  #rref("TEE-33") in a verification context.
/ Conforming prover (P): Software that implements `Supports`, `EstablishKey`, `ResultKind`,
  `Order`, `GraphName`, `Commit`, `EncodeResult`, `DecodeResult`, `Evaluate` and `Prove`.
/ Conforming verifier component (V): Software that implements `Supports`, `EstablishKey`,
  `ResultKind`, `DecodeTrustList`, `EncodeResult`, `DecodeResult` and `Verify`.
/ Conforming enclave program (EP): The measured software of an enclave image.

Demonstration of conformance by test vectors is pending: Issue 2 states which vectors are
planned. With them, each vector names the operation that it tests and the configuration and
approved enclave images that it assumes. A vector of `Run`, the exchange in which a prover sends a guest input to an enclave and
receives its answer (@sec-tee-prove), tests class P: where an answer arrives within the
prover's bound on a run, it compares the output of `Run` with the answer that the vector
supplies or records on the local channel, and otherwise it checks that `Run` fails after
the number of sends that the vector states. A vector of the
answer of an enclave program to a guest input (#rref("TEE-14")) tests class EP: it
compares the answer with the status or the journal bytes that the vector states, checks
the number of calls of `Attest` that the vector states and the arguments of each call, a
failed one included, against #rref("TEE-14"), and, for a journal, compares the returned
document with the output of that call. A
vector of an algorithm of #cite("ZKSPARQL-ANSWERS") tests the calls of operations of this
document that the algorithm makes\; its other outcomes, and a vector that ends before any
such call, test the service that runs the algorithm. A product returns the stated output,
at the test clock of the vector, for each vector of an operation of its class whose
configuration it implements with those approved enclave images. For a CONSTRUCT query,
with the graph $R$ that the vector expects and its canonical N-Quads bytes $r$, a
test of an output of `Evaluate`, whose `form` is the value of `resultGraph` that
`Evaluate` returns, accepts any `form` that meets #mreq("VCQ-PRE-3") and the rules for that
value in an answer presentation, #mreq("VCQ-DOC-1"), #mreq("VCQ-DOC-2") and
#mreq("VCQ-DOC-4"), whose graph is $R$ up to blank node renaming and whose bytes under
`CanonicalResult` are $r$. It requires the bytes that `Evaluate` returns to equal $r$,
checks that $k$ is present exactly where the vector states one, and compares the bytes of
$k$ where it is. For a successful call of `Prove`, the prover forms the intermediate byte
strings that the vector states, and the method
proof that it returns passes `Verify` of a verifier component that implements the
configuration of the vector, in the verification context of the vector, with the
clock readings and the trust state that the vector states. The bytes of a method proof are
compared only in a test that supplies the answer of the enclave program. For a
configuration that it does not implement, the applicable vectors test the failure of
`Supports` and the error of `ResultKind`. For any other input each operation returns what
its own rule gives: for a request that lists hidden and revealed modes and has no
`inputCommitment`, `Supports` returns ok when the other checks pass, and `ResultKind`
returns exact answer for hidden mode and an error for revealed mode.

#rid("TEE-1")
For every input of `Prove`, a prover #strong[MUST] return one of the outputs that `Prove`
(@sec-tee-prove) defines: a method proof that is conforming in the verification context of
the given request, entry and statement, the return time, which step 6 of `Prove` reads
from the prover's clock, the configurations of the prover and the trust state that step 5
retains\; a refusal, for which Create raises `RESULT_NOT_PROVABLE_ERROR`\; or a failure,
for which it raises `PROOF_CREATION_ERROR`. Step 3 of `Prove` states which of the two a
refusal of the enclave program gives.

#rid("TEE-2")
A product #strong[MUST] return, for every operation of its class and every input, an output
that the algorithm of this document returns for that input.

#rid("TEE-33")
A method proof #strong[MUST] be a byte sequence that passes the check of `Verify`
(@sec-tee-verify) in a given verification context (@sec-tee-terms).

A verification context fixes every input of the check except the method proof under test.
At the prover, steps 5 and 6 of `Prove` supply it from the statement of the prover, its
clock readings and the trust state that step 5 retains. At the verifier,
#rref("TEE-19") supplies it from the stored request, the configurations of the verifier
component and the verifier environment, whose local state is the trust state of the
verifier component (@sec-tee-verify). The same bytes can
conform in one context and fail in another, at a later time, under another key set or
after the withdrawal of trust in a key set.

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

A verifier selects the image and configuration in a query request. The
answer presentation carries the method proof in `proofValue`. The journal
connects the statement in the presentation to the signed document.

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
  [#decl("7")], [What the verifier learns beyond the statement], [The entire attestation
    document, proof length and response behaviour. See @sec-tee-learns and @sec-tee-link
    for recurring values.],
  [#decl("8a")], [Compatibility], [Table 4 (@sec-tee-compat). The enclave program reads
    RDF quads. The holder service obtains each credential graph with the whole
    of Obtain Credential Graph (#mreq("VCQ-ISS-1")): the profile steps, whose Verify Proof
    converts the document to RDF, and Convert Payload (#msec("sec-conversion")). Both load
    every context through the context loader (#msec("sec-issuance-model")), which holds the
    two protocol contexts with the digests of #mreq("VCQ-DOC-3"), among them
    `https://www.w3.org/ns/credentials/v2` with the digest that #msec("sec-vocab-defs")
    gives. This version declares no further context copy, so the first attempt to load any
    other context, whether the `@context` of the credential, a node object, a scoped
    context or `@import` names it, fails, and Obtain Credential Graph raises
    `CREDENTIAL_NOT_ADMITTED_ERROR`.],
  [#decl("8b")], [Dataset], [Whole credentials in ascending order of document hash, with the
    graph names `g0`, `g1` and so on\; a repeated identity value is refused
    (@sec-tee-shared).],
  [#decl("8c")], [Issuer policy and modes], [Listed keys with hidden mode, for each
    registered credential suite (@sec-tee-suites).],
  [#decl("8d")], [Credential checks, trust lists, status], [`Supports` fails for a request
    that has any of them (@sec-tee-supports).],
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
    the quads of the proof configuration and the credential graph it uses, and tests on
    those quads the conditions that #zreq("ZKVM-21") states for steps 4 to 6 of Convert
    Payload (@sec-tee-relation). The holder service runs the whole of Obtain Credential
    Graph on each JSON document, with the context copies of row 8a, and the verifier relies
    on each accepted issuer for the steps on that document (@sec-tee-trust).],
  [#decl("15")], [Possession], [Shown in part. For an accepted presentation, under the
    trust of @sec-tee-trust, once the request digest was available, barring a guess of it,
    the measured software of the approved image obtained evidence for a computation on a
    witness for the request. The document dates its own creation alone and sets no time
    for the receipt of the credentials or their last possession. It authenticates no party
    in the role of presenter, so a presentation can be forwarded, although platform
    metadata in it can identify a party (@sec-tee-binding, @sec-tee-learns). Acceptance
    entails access to the hidden issuer signatures in this sense: under the same trust, the
    measured software received each in the guest input and checked it (G6 of
    #zreq("ZKVM-24")), with the assurance of steps 2 to 5 of @sec-tee-soundness (assumed,
    Issues 1 and 5).],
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
#cite("ZKSPARQL-ZKVM") within its size limits, with the operator rules and the number
representations that #zsec("sec-zkvm-queries") states. The list of the datatypes that the
evaluation handles, with their value spaces, is open there, and with it whether `sameValue`
compares two different literals by value or gives a type error (Issue 4).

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
the solutions of the others means, is as #zreq("ZKVM-6") states. The canonical result of
the fixed result, with its bytes in normal form, is the one that step 5 of `Evaluate`
forms.

The closed list of cases that the method refuses (#mreq("VCQ-ANS-6")) is that of
#zreq("ZKVM-7"), with a result that has no canonical result and one for which step 5 of
`Evaluate` forms no canonical result in normal form. Step 5 of `Evaluate` applies case 1
of #zreq("ZKVM-7") to the canonical result before and after its round trip. The method
tests these cases on its
one evaluation, by the procedure of #rref("TEE-5"), and refuses when that evaluation meets
one, also where another evaluation that gives the result would meet none (Issue 6).
`Evaluate` (@sec-tee-prove) states the error, and the ordered rule of #rref("TEE-14") the
refusal, for each of them. Step 1 of `Evaluate` tests case 2 of #zreq("ZKVM-7"), the one
case that depends on the credentials, before it repeats the admission checks, and steps 4
and 5 test every case of the list, so the method assigns each case to step 8 of Create
(#mreq("VCQ-STM-2")). Step 1 of `Prove` refuses on case 2 before it repeats those checks. The credentials that `Order`
refuses (#rref("TEE-21")) end Create in step 6 with `CREDENTIAL_NOT_ADMITTED_ERROR`,
outside this list. Steps 2 and 3 of `Prove` state when a call refuses and when it fails
for a result that it supplies (#mreq("VCQ-ANS-6")): before any run, and on a refusal of
the enclave program with the status not provable.

== Configurations <sec-tee-configurations>

Each platform in Table 2 pairs with either suite in @sec-tee-suites.
All four configurations use `urn:sparq:vcq:hash:sha-256`. This is the
default of #mreq("VCQ-HASH-2") and the only hash admitted by the journal
rules of #zreq("ZKVM-34"). The effective value applies to the policy digest,
guest request digest, dataset commitment and statement digest
(#zreq("ZKVM-33"), #mreq("VCQ-HASH-1")). The request digest follows
#mreq("VCQ-DOC-9"). Issuer proofs and platform measurements retain their
respective hash rules. A Poseidon2 configuration would change the program
conditions and verification algorithm and requires a new method IRI
(zkVM Issue 7 in #zsec("sec-zkvm-hash")).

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
  module, in whole milliseconds since 1970-01-01T00:00:00Z. The #dfn[tested age] of `doc`
  at an instant `now`, a clock reading in whole milliseconds since that origin, is the
  number of milliseconds $floor(#raw("now") \/ g) dot g$ − `Time(doc)`, where $g$ is the
  time granularity of the platform: `now` is rounded down to a whole unit of $g$
  milliseconds, and the age stays in milliseconds.
/ `Debug(doc)`: The rejection test of the platform for evidence of a production launch:
  false when the authenticated fields of `doc` show, by the rule of the platform, that the
  platform started the calling enclave in production mode under conditions that the
  platform admits, and true for every other document.
/ Platform conditions: Conditions on `doc`, the entry and `now` that the section of the
  platform states beside the seven functions. `gcp-confidential-space` has eight
  (#rref("TEE-25")), and `aws-nitro` has none.

#rid("TEE-6")
A prover and a verifier component #strong[MUST] use the platform of the entry through these
functions and conditions, with the trust anchor that Table 2 names for the platform as
their trust state holds it, and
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
    COSE_Sign1 structure, the single-signer structure of CBOR Object Signing and Encryption
    (COSE) (#cite("RFC9052"), section 4.2), with an ES384 signature, which is the Elliptic
    Curve Digital Signature Algorithm (ECDSA) over P-384 with SHA-384 (@sec-tee-nitro).], [PCR0,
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

The time granularity is 1 on `aws-nitro` and 1000 on `gcp-confidential-space`. The
following two lines give the digest that identifies the pinned root: the SHA-256 digest
#cite("FIPS180-4") of the AWS Nitro Enclaves root certificate G1 encoded under the
Distinguished Encoding Rules (DER), as AWS publishes it #cite("NITRO-ENCLAVES"). Read the
hexadecimal digits across both lines.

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
states no security property for them. Its rows for Intel TDX and for AMD SEV with Secure
Nested Paging (SEV-SNP), which adds hardware protection of the integrity of the memory
against changes by the hypervisor #cite("AMD-SNP-WP"), describe documents that carry no
signed time of their creation. Their signing keys differ: the
attestation key of the Intel quoting enclave signs a TD quote, and the Provisioning
Certification Enclave certifies that key: with the Provisioning Certification Key of the
platform it signs a report of the quoting enclave that contains a hash of the public
attestation key #cite("INTEL-TDX-GUIDE")\; a key of the
processor, the Versioned Chip Endorsement Key (VCEK), signs an AMD SEV-SNP report #cite("AMD-SNP"). The row for the Arm
Confidential Compute Architecture (CCA) is a proposal on a draft token format. Under CCA a
#dfn[Realm] is an isolated execution environment for a virtual machine, and the Realm token
is evidence of its state, which a platform token of the platform that hosts the Realm
binds to the evidence of that platform (#cite("CCA-TOKEN"), sections 2 and 3). The
hardware models that K6 admits for `gcp-confidential-space` use AMD or Intel processors.
`gcp-confidential-space` has A5 from the attestation service of Google, which signs the
time of issue into its token. Its hardware models
include AMD SEV and AMD SEV-ES, which the row of Table 3 for AMD SEV-SNP does not cover, so
that row lends `gcp-confidential-space` no property (@sec-tee-gcp).

#[
#set text(size: 9pt)
#table(
  columns: (0.9fr, 1.3fr, 1.3fr, 2.4fr, 2fr),
  table.header[Platform][Attestation document][Measurement][Mapping][Outstanding for a row],
  [Intel TDX], [The TD quote, the signed statement of the platform #cite("INTEL-TDX") for
    a trust domain (TD).],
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
    `SNP_MSG_REPORT_REQ` and whose field SIGNING_KEY is 0, the VCEK in its legacy form. The guest puts the statement digest followed by the
    nonce into the 64 bytes of the field REPORT_DATA. `Chain` validates the report under
    the certificate of that key and the chain of that certificate to the AMD root.],
    [A5: the report has no signed time of its creation #cite("AMD-SNP"), and the mapping
    fills REPORT_DATA. The other values of SIGNING_KEY, and a report that the host
    requests. The definitions of the seven functions.],
  [Arm CCA], [The CCA attestation token of #cite("CCA-TOKEN"): a bundle of a Realm token,
    which the Realm requests, and a platform token.], [The Realm initial measurement.],
    [Proposed: the Realm challenge holds the statement digest followed by the nonce.], [A5:
    the Realm challenge
    is a value of the relying party and gives no authenticated time of creation. The
    attestation model of #cite("CCA-TOKEN") that a row adopts, the trust path from the
    platform token to a root of the vendor, and the definitions of the seven functions.],
)
]

Table 3: partial mappings for platforms without a row in Table 2.

=== Credential suites, issuer policy and signature modes <sec-tee-suites>

The registered credential suites, the #dfn[RDFC suites], are the rows `eddsa-rdfc-2022` and
`ecdsa-rdfc-2019`, the latter for P-256, of Table 4 of #cite("ZKSPARQL-ZKVM"), each with the items that #zsec("sec-zkvm-suite-registry")
defines for it: the key of a row, the signed message, the document hash, the identity
value, the signature rule (#zreq("ZKVM-29") for Ed25519), the string in the policy digest
(#zreq("ZKVM-15")) and the number in the guest request. Every credential uses the one suite named by the
entry. For both, this method has one form of issuer policy,
listed keys, with one signature mode, hidden. The authorization table is the one that
Table 5 of #cite("ZKSPARQL-ZKVM") defines for listed keys, under #zreq("ZKVM-8"). A later
version registers a further suite from Table 4 of #cite("ZKSPARQL-ZKVM") by naming it here,
on the terms that @sec-tee-platforms states for a platform.

Open issuers and revealed mode would add a journal that lists the signed messages, the
revealed journal of #zreq("ZKVM-23"), together with the checks of
#msec("sec-alg-records") on the verifier's side.

== Compatibility table <sec-tee-compat>

Table 4 is the compatibility table (#mreq("VCQ-MTH-8")), with one row per identifier of
each issuance profile of #msec("sec-profile-registry") and per member of
#cite("ZK-MERKLE-CRYPTOSUITE"). "Specified" gives the forms of issuer policy and the
signature modes, which hold on both platforms. "Implemented" describes revision `569345c`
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
    `protocol::evaluate`, `protocol::attest` and #modpath("confidential_space", "verify").
    Both through `TeeAttestation` of `sparq-zk-answers`],
    [`aws-nitro`: conformance, with a test chain. `gcp-confidential-space`: conformance,
    with test keys. Both: the tests of `TeeAttestation`], [none], [],
  [`ecdsa-rdfc-2019`, P-256 key], [yes: listed keys, hidden mode], [in part: the relation
    code that `protocol::handle` calls, which the `gcp-confidential-space` path
    calls as well], [none], [none], [],
  [`ecdsa-rdfc-2019`, P-384 key], [no], [no], [none], [none], [The suite registry of
    #cite("ZKSPARQL-ZKVM") has no row for the curve. A row there with a name of its own,
    registered here, with ECDSA over P-384 and SHA-384 in the enclave program.],
  table.cell(colspan: 6)[#strong[Profile `vcq:DataIntegrityJcs`]],
  [`eddsa-jcs-2022`], [no], [no], [none], [none], [The signed message is two hashes over
    forms of JSON in the JSON Canonicalization Scheme (JCS, #mreq("VCQ-DOC-12")), and the
    enclave program reads quads. An enclave program that parses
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
    no suite row. A row there that recomputes the leaves and the root under the original
    SHA-256 profile of #cite("ZK-MERKLE-CRYPTOSUITE") with the base key profile and
    timezones read as XML Schema defines them, whose leaves can differ from those of
    `eddsa-sha256-merkle-2026` where the legacy reading of MRK-11 changes the key of a
    literal (A.4 of #cite("ZK-MERKLE-CRYPTOSUITE")), and ML-DSA-44 verification in the
    enclave program, then registration here.],
  [`schnorr-poseidon2-merkle-pos-2026`], [no], [no], [none], [none],
    [#cite("ZKSPARQL-ZKVM") has no suite row, and #cite("ZK-MERKLE-CRYPTOSUITE") marks the
    member as provisional. A row in the suite registry of #cite("ZKSPARQL-ZKVM") that
    recomputes the roots of the member, its index tree included, from all quads of the
    credential, then registration here.],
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
It covers the measured sections of the file and the header flags that `fold(flags)` of
#cite("NITRO-EIF") adds, and leaves out the metadata and the signature of the file. A registry can also name a workload image by an image index, a list of
manifests for several platforms with a digest of its own\; the key is the digest of the
one manifest from which the Confidential VM starts the workload, and `Verify` accepts a
token only where its image digest is that manifest's (@sec-tee-gcp). The image digest of
a token is the string `sha256:` followed by 64 hexadecimal digits, and the key holds the
32 bytes that the digits encode. The manifest names the configuration and the layers by
their digests, which #rref("TEE-29") requires to be SHA-256 digests, so short of a
SHA-256 collision at either level the image digest covers the files and the settings of
the image, its launch policy included\; that the launcher starts the workload from the configuration and
the layers which match those digests is an assumption of @sec-tee-trust. On both
platforms the key thus identifies the measured software, and `parameters` needs no second
digest. In a query request the key has the byte-string
encoding of
#mreq("VCQ-DOC-8"). A request has one entry per method IRI (#mreq("VCQ-REQ-14")), so a
verifier that accepts several measurements sends one request for each.

#rid("TEE-8")
The `parameters` of an entry #strong[MUST] be a JSON object with the first three members of
Table 5, with `audience` exactly when `platform` is `gcp-confidential-space`, with or
without `limits`, and with no other member. Each present value #strong[MUST] meet its row.
With this closed member set, the effective in-proof hash is always the default in
@sec-tee-configurations.

#table(
  columns: (1.2fr, 0.8fr, 3.7fr),
  table.header[Member][Type][Value],
  [`platform`], [string], [An identifier of Table 2.],
  [`cryptosuite`], [string], [`eddsa-rdfc-2022` or `ecdsa-rdfc-2019`.],
  [`maxAge`], [number], [An integer from 1 to 600000: the inclusive upper bound, in
    milliseconds, on the tested age (@sec-tee-platforms) of an attestation document that
    `Verify` accepts.],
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
further characters (#mreq("VCQ-DOC-8")). A statement can have several method proofs: separate
calls can give different documents for one statement, and on `aws-nitro` the tag
number 18 is optional. No step of this document relies on a single one. Whether a method
proof conforms depends on its verification context (#rref("TEE-33")) as well as on its
bytes.

== Statement digest <sec-tee-digest>

#rid("TEE-10") For journal bytes $J$ under #zreq("ZKVM-17"), the prover,
verifier component and enclave program #strong[MUST] compute $D(J)$ as
SHA-256 #cite("FIPS180-4") of the concatenation, in order, of

+ the ASCII bytes of `sparq:vcq:tee-attestation:journal:v1`,
+ one byte `0x00`, and
+ $J$ in its entirety.

The first two parts form a tag distinct from each zkVM digest tag.
`Verify` computes this digest on the expected journal of #zreq("ZKVM-23")
and compares it with the authenticated user data (#mreq("VCQ-STM-6")).

= Algorithms <sec-tee-algorithms>

These algorithms supply the operations of #msec("sec-operations")
(#mreq("VCQ-MTH-2")). Each takes `request` from Validate Query Request
(#msec("sec-alg-validate")) and the selected `entry`. At the verifier
these come from the stored request. A failure ends the operation at the
first failing step. The calling algorithm raises the error it assigns to
that failure unless a step handles the failure here
(#msec("sec-alg-conventions")). @sec-tee-vectors describes the tests for
these operations.

== Supports <sec-tee-supports>

Inputs: `request`\; `entry`\; at a prover on `gcp-confidential-space`, the
authenticated sender of the request and the current audience policy of the holder service
(#rref("TEE-27")), which are outside the statement. Output: ok, or a failure, which is
either a failure on a credential check or another failure (#msec("sec-alg-admit")).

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
+ Only for a prover on `gcp-confidential-space`, establish from the authenticated sender
  the verifier's identity under `domain` and check the pair of that identity and the entry
  audience under #rref("TEE-27"). Fail if either check fails. A verifier component omits
  this step.
+ Return ok.

Step 12 applies the audience policy at the holder's admission of the entry
(#msec("sec-alg-admit")), before the selection of credentials and before `decide`: an
entry whose verifier the holder service has not identified, or whose audience the policy
lacks, ends in `PROOF_METHOD_NOT_ADMITTED_ERROR` and is set
aside. The admission at the verifier reads no state of the holder service. Of
`verificationKey`, `Supports` reads the length alone. Which image the bytes name is the
test of `EstablishKey`, so an entry that passed `Supports` at a product, with a key outside
the approved images of that product, makes Admit raise `VERIFICATION_KEY_MISMATCH_ERROR`
(#msec("sec-alg-admit")), and Create sets the entry aside.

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
to #rref("TEE-5"), #rref("TEE-14") and #rref("TEE-15"), on `gcp-confidential-space` also to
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
and the integrity of what it carries and authenticate each endpoint to the other. On
`aws-nitro`, where the prover runs on another machine than the parent instance, the local
channel #strong[MUST] protect the confidentiality and the integrity of what it carries from
the prover at least to the parent instance, and authenticate to each other the prover and
the software at which that protection ends, on the parent instance or in the enclave. On
either platform the prover #strong[MUST] run the calls of `Order`, `Commit` and `Evaluate`
that a holder service makes on the machine of that holder service, and keep their
arguments and outputs on that machine before `decide`. Where the prover runs `Prove` on
another machine than the holder service that calls it, the part of the prover on the
machine of the holder service #strong[MUST] run steps 1 and 2 of `Prove` there\; for a
call that passes them, the arguments of the call, the witness and the release approval
included, and the guest input and the expected journal of step 2 #strong[MUST] travel over
a connection that protects their confidentiality and integrity and authenticates the
holder service and the prover to each other, and that part #strong[MUST] establish the
connection before it sends any of them and, where it cannot, send none and fail `Prove`.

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
#rref("TEE-14") binds each call of `Attest`, whichever part makes it, and it covers the
query evaluation procedure that fixes the choice among permitted results
(#rref("TEE-5")). A verifier component
needs the measurement alone\; a prover also needs the image. #rref("TEE-12") and
#rref("TEE-20") protect the holder. The enclave program reads the witness, so the holder
relies on that software to keep it inside the enclave: #rref("TEE-12") confines the
witness to an image that the operator of the prover approved, whichever measurement a
request names. On `aws-nitro` an enclave in debug mode shows its parent instance what its
program prints to the console (@sec-tee-nitro). No attestation document of this method
ties a key of the channel to the enclave. On `aws-nitro` every guest input passes through
the parent instance, which the holder service operates or controls, and the parent
instance can read it where it hosts the prover, holds an endpoint at which the channel is
decrypted, or carries the input unencrypted. On
`gcp-confidential-space`, and on `aws-nitro` up to the end of the protection, the
protection that the holder service controls under #rref("TEE-20") keeps a guest input
from the networks that carry the channel, the protected call of `Prove` keeps the
witness from the networks between the holder service and a prover on another machine, and
the credentials, signatures and salt that `Order`, `Commit` and `Evaluate` take before
`decide` stay on the machine of the holder service, wherever `Prove` runs\; this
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
(#zreq("ZKVM-18")), the test of the result limits of #zsec("sec-zkvm-statement"), and
`Order` and `Commit`, which this section defines.

A verifier component forms the guest request and the expected journal from the statement,
which holds the credentials and the salt through the dataset commitment alone. The nonce
of the guest request is $h$.

`Order`. Inputs: `request`\; `entry`\; `mode` (the selected signature mode, which step 2
of #msec("sec-alg-dataset") passes)\; `credentials` (the admitted credentials, each with
the credential graph and the issuer record that Obtain Credential Graph returns, and with
the private value that the holder service prepares from the secured credential as
#zsec("sec-zkvm-order") states, which for the suites of @sec-tee-suites is its proof
configuration). Output: the
sequence $C$\; or a failure, for which #msec("sec-alg-dataset") raises
`CREDENTIAL_NOT_ADMITTED_ERROR` (#mreq("VCQ-MTH-2")).

#rid("TEE-21")
`Order` #strong[MUST] apply #zreq("ZKVM-19"), read as @sec-tee-terms states.

The tests of #zreq("ZKVM-9") and #zreq("ZKVM-21") make the eligibility of a credential
part of `Order`, and with it of the premises of #mreq("VCQ-STM-2"): a credential whose
`created` value has a fraction of a second, which its cryptosuite accepts, ends in
`CREDENTIAL_NOT_ADMITTED_ERROR` before `Evaluate` runs. An enclave program tests the same
conditions on its own, as the conditions G4 and G7 of #zreq("ZKVM-24").
Rejection of repeated identity values enforces #mreq("VCQ-DAT-5"): `Order` refuses a
credential whose signed message differs from the one that it computes from the converted
graph, whose language tags are in lower case, and the enclave program refuses a document
with an upper-case language tag (G1, #zreq("ZKVM-18")).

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

The committed data of $C$ (#mreq("VCQ-STM-3")) are those that #zsec("sec-zkvm-commit")
declares for the suite of the entry: for each credential of $C$ in order, its document and
its proof configuration as canonical N-Quads. The issuer signatures and the JSON
documents from which the profile obtained the graphs are outside them. The hashes that
digest them are SHA-256, as the document hash and the configuration hash of each
credential (#zsec("sec-zkvm-suite-registry")) and as the in-proof hash of #zreq("ZKVM-22")
(@sec-tee-configurations).

A failure of `EncodeResult` (#mreq("VCQ-MTH-10")) raises `RESULT_NOT_PROVABLE_ERROR` in
step 5 of `Evaluate`\; makes `Prove`, in step 2, refuse or fail as that step states for
such an error of step 5, so that Create raises `RESULT_NOT_PROVABLE_ERROR` or
`PROOF_CREATION_ERROR`\; and makes `Verify` fail in step 4, so that Verify Answer
Presentation raises `METHOD_PROOF_ERROR`.

The dataset text and the issuance link are those of #zsec("sec-zkvm-dataset"). For the same
credentials, salt, suite, authorization table and evaluation limits, the dataset
commitment of this method equals the hidden-mode commitment of the zkVM method. A request
with an agreed dataset commitment and the one signature mode hidden can thus list an entry
of this method beside an entry of the zkVM method. Under the conditions of
#zsec("sec-zkvm-commit") (including the same effective in-proof hash) the commitment also
equals the full-disclosure commitment of
#cite("ZKSPARQL-DISCLOSURE"). Full disclosure takes the signature mode disclosed, which
step 8 of `Supports` excludes from a request of this method with an agreed commitment, so
the same commitment serves full disclosure in a request of its own. Equality needs the same
salt, and a full-disclosure proof gives its recipient that salt and every credential, the
opening of $k$. A recipient of both presentations can therefore link them by $k$ and holds
the opening of the commitment of this method: the hiding of @sec-tee-hiding holds only
against parties without that opening (Issues 7 and 8). A holder service that means two
releases to stay unlinkable uses independent salts and commitments for them.

#issue(4)[
  This method inherits three open issues of #cite("ZKSPARQL-ZKVM") through
  #rref("TEE-13"), #rref("TEE-14") and #rref("TEE-21"), and one of
  #cite("ZKSPARQL-ANSWERS"). zkVM Issue 1: Table 2 of #cite("ZKSPARQL-ZKVM") describes the
  admitted queries more coarsely than two implementations need in order to admit the same
  set, and the work budgets of the engine, the counts behind `canonHashCalls` and
  `canonPermutationSteps`, and the blank-node labels with which `canonInputBytes` counts a
  CONSTRUCT graph that has blank nodes have no definition that two implementations share. zkVM Issue 6: the
  query runs over the union of the credential graphs, so a solution leaves open which
  accepted issuer signed a given triple. zkVM Issue 11, with Issue 7 of
  #cite("ZKSPARQL-ANSWERS"): the datatypes that the evaluation handles, with their value
  spaces, are unlisted, so whether `sameValue` compares two different literals by value or
  gives a type error, and with it which solutions a filter keeps, is open.

  zkVM Issues 1 and 6 close here when they close in #cite("ZKSPARQL-ZKVM"). The datatype
  question closes here when zkVM Issue 11 and Issue 7 of #cite("ZKSPARQL-ANSWERS") both
  close, with one shared list of the handled datatypes with value spaces and error
  behaviour, and comparison vectors that include one that tells a false comparison from an
  error under negation.
]

== Evaluate and Prove <sec-tee-prove>

`Evaluate` gives the holder service the result and the dataset commitment. It runs on the
holder service alone, with no enclave and no call of `Attest`. In Create Answer
Presentation (#msec("sec-alg-create")) it supplies $R$ and `form` in step 8 and $k$ in
step 9. Create uses $R$ for the tests of step 8 and for `decide`, and `form` for the
statement and the presentation. This method keeps the order of the two steps: Create
applies the tests of step 8 to the result, and step 9 then raises
`INPUT_COMMITMENT_MISMATCH_ERROR` for a $k$ that differs from an agreed dataset commitment
and for an absent one, where `Commit` failed on the agreed salt. The holder service obtains
the salt of step 9 before step 8, as step 8 permits, and uses that one salt in `Evaluate`,
in step 9 and in `Prove`. An error of `Evaluate` ends Create in step 8, before `decide`:
a refusal as `RESULT_NOT_PROVABLE_ERROR`, any other error as `PROOF_CREATION_ERROR`.
`Prove`, in step 12, is the one operation that sends a guest input to an enclave.

`Evaluate`. Inputs: `request`\; `entry`\; `policy` (the resolved policy of step 5 of
Create)\; `mode`\; the witness, which is the credentials of $C$ with their credential
graphs, proof configurations, issuer records and issuer signatures, and the salt\; on
`gcp-confidential-space`, the authenticated sender and the current audience policy that
`Supports` takes. Output: the answer $R$, its canonical form `form` with the bytes $r$ of
that form, and $k$ or no $k$\; or an error.

+ If the query of `request` passes #zreq("ZKVM-4") and case 2 of #zreq("ZKVM-7") holds,
  raise `RESULT_NOT_PROVABLE_ERROR`. If `mode` is other than hidden, or `Supports` or
  `EstablishKey` fails for `request` and `entry`, with those two further inputs of `Supports` on `gcp-confidential-space`, raise
  `PROOF_CREATION_ERROR`.
+ For each credential of $C$ in order, form its credential record (Table 10 of
  #cite("ZKSPARQL-ZKVM")) with the proof bytes of Table 11 of that document for hidden
  mode, and with the document and the proof configuration as canonical N-Quads, as step 3
  of `Evaluate` of #zsec("sec-zkvm-prove") states for the RDFC suites. These strings
  depend on the credential graph and the proof configuration alone, and the tests of the
  next step count their UTF-8 bytes and lines. If the formation fails, raise
  `PROOF_CREATION_ERROR`.
+ Let $T$ be the authorization table that step 3 of `Commit` reads from `policy`, with the
  rows in ascending order of their verification method IRIs. If the credential records
  and $T$ fail one of G3 to G5, G7, G8 and G10 of #zreq("ZKVM-24"), or an issuer
  signature fails the rule of the suite (G6), raise `PROOF_CREATION_ERROR`.
+ Evaluate the query of `request` over the graph of the dataset text of $C$, within the
  evaluation limits of `entry`, with the query evaluation procedure of #rref("TEE-5"), run
  on the holder service. If one of cases 2 to 9
  of #zreq("ZKVM-7") applies, or the result has no canonical result
  (#msec("sec-alg-create"), step 8), raise `RESULT_NOT_PROVABLE_ERROR`. If the evaluation
  fails for another reason, raise `PROOF_CREATION_ERROR`.
+ Let $R$ be the result. Let $f_0$ be a canonical form of $R$ (#msec("sec-canonical-result"))
  that keeps, among solutions that stay tied in its canonical row order, the order in which
  the procedure of #rref("TEE-5") returns them, and $r_0$ its bytes, the form $f$ of case 1
  of #zreq("ZKVM-7").
  Let $r$ be `DecodeResult(request, entry, EncodeResult(request, entry, r_0))`
  (#zsec("sec-zkvm-statement")). If the test of the result limits
  (#zsec("sec-zkvm-statement")) on $r_0$ or $r$, or either operation, reports a limit
  failure, such as an exceeded `canonHashCalls` or `canonPermutationSteps`, which alone is
  case 1 of #zreq("ZKVM-7"), raise `RESULT_NOT_PROVABLE_ERROR`. If that test or either
  operation fails otherwise, or $r$ is outside normal form (#zreq("ZKVM-32")), step 5 forms no canonical result in
  normal form, a case of the closed list of @sec-tee-queries: raise
  `RESULT_NOT_PROVABLE_ERROR`. For SELECT or ASK, let `form` be the canonical form whose
  bytes are $r$\; for CONSTRUCT, let `form` be $f_0$, chosen as a value of `resultGraph` that meets
  #mreq("VCQ-PRE-3") and the rules for that value in an answer presentation,
  #mreq("VCQ-DOC-1"), #mreq("VCQ-DOC-2") and #mreq("VCQ-DOC-4"), and that represents $R$,
  whose bytes $r_0$ equal $r$.
+ Let $k$ be `Commit(request, entry, policy, mode, C, salt)`, and absent when `Commit`
  fails.
+ Return $R$, `form` and $r$, with $k$ where there is one.

`Run`. Inputs: `entry`\; a guest input\; on `gcp-confidential-space`, the `domain` of the
request and the approved audience (#rref("TEE-27")). Output: a journal with an
attestation document\; a refusal with its status, rejected or not provable
(#rref("TEE-14"))\; or a failure.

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

The framing in which the local channel carries a guest input is a matter between a prover
and the enclave program that it runs, and stays outside this document. The framing carries
the word encoding of #zreq("ZKVM-18") unchanged, and the enclave program applies its tests,
G3 among them, to the strings of that encoding.

`Prove`. Inputs: `request`\; `entry`\; the statement $x$, whose `result`, in a call from
Create, is the canonical result of the `form` of `Evaluate`\; the witness of `Evaluate`\; and, on
`gcp-confidential-space`, the release approval of Table 7 of #cite("ZKSPARQL-ANSWERS")
(#msec("sec-operations")), which Create obtained at `decide` in step 11. Output: a method
proof\; a refusal, for which #msec("sec-alg-create") raises `RESULT_NOT_PROVABLE_ERROR`\;
or a failure, for which it raises `PROOF_CREATION_ERROR`. On `gcp-confidential-space` the
part of the prover on the machine of the holder service also reads two values outside
these arguments, which stay on that machine: the authenticated sender that the holder
service associated, on receipt, with the delivery of `request` for which it makes the
call, and the current audience policy of the holder service (#rref("TEE-27")).

The prover uses the release approval for that call alone and keeps one approval, unchanged,
for every token that `Run` returns in step 3, a repeated run included. Where the prover
runs on another machine than the holder service, its part on the machine of the holder
service runs steps 1 and 2 (#rref("TEE-20")), and where either step refuses or fails,
nothing is sent. Otherwise the release approval travels with the other arguments, the
guest input and the expected journal in the protected call of #rref("TEE-20"), and the
other part runs steps 3 to 8. On `gcp-confidential-space` that transfer takes place also
where the audience policy withdraws the pair after steps 1 and 2 pass and before the
transfer\; where the pair is still absent at the first check of step 2 of `Run`, `Run`
then fails before anything is sent to the workload, and a withdrawal between two runs
prevents the second send. Where that prover is reachable and the connection cannot be
established, `Prove` fails before anything is sent, and Create raises
`PROOF_CREATION_ERROR` in step 12\; where the prover cannot be reached, Create raises
`BACKEND_UNAVAILABLE_ERROR` in that step (#msec("sec-alg-create")).

+ Apply the first test of step 1 of `Evaluate`, on case 2 of #zreq("ZKVM-7"), and refuse
  where it holds. If `x.signatureMode` is other than hidden, fail. On
  `gcp-confidential-space`, if the call has no authenticated delivery of `request`, fail.
  Apply the rest of step 1 of `Evaluate` and its steps 2 and 3
  with `x.policy` as the policy and, on `gcp-confidential-space`, with that sender and that
  audience policy as the further inputs of `Supports`. If a step raises an error, fail.
+ Form the guest input from the guest request of `request`, `entry`, hidden mode and $T$\;
  the credential records of step 1, which are those of `Evaluate`, in the order of $C$\;
  and the salt. If that fails, or the input
  fails #zreq("ZKVM-18"), fail. Apply steps 4 and 5 of `Evaluate` to $C$. If a step raises
  `PROOF_CREATION_ERROR`, fail. If a step raises `RESULT_NOT_PROVABLE_ERROR`, or
  `x.result` is other than the canonical result of the `form` of step 5 of `Evaluate`,
  refuse where an
  evaluation of the query over the graph of the dataset text of $C$ gives the result of
  $x$ or every evaluation meets a case of the closed list of @sec-tee-queries, and fail
  where neither holds (#mreq("VCQ-ANS-6"), Issue 6). Form the expected journal of
  `request`, `entry` and $x$. If that fails, fail.
+ Call `Run` with `entry`, the guest input and, on `gcp-confidential-space`, the `domain`
  of `request` and `parameters.audience` as the approved audience. On a refusal of the
  status not provable, refuse or fail for the result of $x$ by the rule of step 2
  (#mreq("VCQ-ANS-6")). On a failure or a refusal
  of the status rejected, fail.
+ If the result member of the journal of the answer differs from that of the expected
  journal of step 2, refuse: by step 2 the evaluation of `Evaluate` gives the result of
  $x$, for which the approved enclave image has no proof (#mreq("VCQ-ANS-6")). If the
  journal of the answer differs from the expected journal in another byte, fail.
  On `gcp-confidential-space`, if `Prove` has no release
  approval, or the document of the answer fails the release test of #rref("TEE-32") under
  it, fail.
+ Read the prover's clock, and let $a$ be the output of the check of `Verify`
  (@sec-tee-verify) for the document of the answer in the verification context of
  `request`, `entry`, $x$, the configurations of the prover, that value as `now`, and the
  trust state of the prover for the platform of `entry`, which the prover retains for
  step 6. Where $a$ is ok on `aws-nitro`,
  retain, among the paths with which C5 held, the one whose earliest end of validity,
  over the pinned root and the certificates of the path, is latest, and among several
  such paths the first in the order of the positions of their certificates in
  `cabundle`.
+ Where $a$ is ok, read the prover's clock again: its value $n$ is the #emph[return time].
  Let $b$ be ok when the time-dependent checks of `Verify` pass for $n$ as `now`: the
  interval of step 6 of `Verify`, and on `aws-nitro` C2 and C5, which hold when the
  validity periods of the pinned root and of every certificate of the path that step 5
  retained contain $n$, in seconds as #rref("TEE-17") counts them, and on
  `gcp-confidential-space` K3 and K4 of #rref("TEE-25"), with the pinned key set and the
  decision of step 5 (#rref("TEE-31")).
+ If $a$ and $b$ are ok, return the bytes of the document.
+ For the first answer of this operation, repeat steps 3 to 7 once. For the second, fail.

Step 6 tests the time-dependent checks of `Verify`, so the document that step 7 returns
passes the check of `Verify` in the verification context of the return time and the trust
state of step 5 (#rref("TEE-1"), #rref("TEE-33")).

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
+ If a case of the closed list of @sec-tee-queries applies to the evaluation of the query,
  with step 5 of `Evaluate` (@sec-tee-prove) applied to its result, it answers with a refusal of the status #emph[not provable]. An empty CONSTRUCT result,
  and every other CONSTRUCT result that `resultGraph` cannot carry, has no canonical
  result (#msec("sec-alg-create"), step 8).
+ In every other case it forms the journal $J$ of G12 with $k$ as the dataset commitment,
  with `EncodeResult` of the bytes $r$ that step 5 of `Evaluate` forms as the result
  member, and with an empty list of signed messages, which gives G6 and G9 for $J$. It calls
  `Attest`, and answers with $J$ and the document that the call returns, or with a
  refusal of the status rejected when the call fails.

#rid("TEE-15")
The enclave program #strong[MUST] keep the credential records, salt and values derived
from either inside the enclave except for the journal, user data and refusal status. Its
answer #strong[MUST] be just the journal and document or just the refusal status. On
`aws-nitro` it #strong[MUST] leave `public_key` absent.

`Prove` and `Verify` test #zreq("ZKVM-4") before they rely on an enclave program, so no
accepted method proof depends on the answer of an enclave program for another query.
#rref("TEE-14") requires the user data of every document that the measured software of a
conforming image obtains to equal the statement digest of a journal for which the
conditions held, which is what the soundness argument uses (@sec-tee-soundness).

== Platform aws-nitro <sec-tee-nitro>

This section defines the seven functions of @sec-tee-platforms for `aws-nitro`, on the
attestation document that #cite("NITRO-ENCLAVES") and #cite("NITRO-NSM") describe.
On AWS Nitro, `Attest` is the Nitro Secure Module's attestation request. The last segment
of the local channel is a socket connection between a parent instance and its enclave,
which the hypervisor carries (a vsock connection). The command `nitro-cli run-enclave` starts an enclave with settings
that it takes either from the individual options of its command line or from the JSON
file that its option `--config` names #cite("NITRO-ENCLAVES"). The enclave is in debug
mode when the effective settings turn on debug mode or the console, by the option
`--debug-mode` or `--attach-console` or by the member `debug_mode` or `attach_console` of
the file, and in production mode when both are off. In debug mode the parent instance
can read the console output of the enclave, and the documents of the enclave report
all-zero PCR values in the place of its measurements. The authenticated fields are the protected header and the payload.

#rid("TEE-16")
`Parse(bytes)` #strong[MUST] return a document exactly when all of N1 to N4 hold, and a
failure in every other case.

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
profile each header map has unique labels, which #cite("RFC9052"), section 3, requires.
N3 places `alg` with value ES384 in the protected header. N2 and N3 exclude `crit`, so the
`crit` processing rules of section 3.1 of that document do not apply.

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
  [`certificate`], [required], [A byte string of 1 to 1024 bytes that is the DER encoding
    of an X.509 certificate.],
  [`cabundle`], [required], [An array of 1 to 8 byte strings, each of 1 to 1024 bytes and
    each the DER encoding of an X.509 certificate.],
  [`user_data`, `nonce`, `public_key`], [optional], [Null, or a byte string of at most 1024
    bytes. A field that is null counts as absent. `UserData(doc)` is `user_data` and
    `Nonce(doc)` is `nonce`.],
)

Table 6: the payload of an attestation document of `aws-nitro`, with the limits of this
method.

In a document of the platform, `certificate` is the signer certificate, the first member
of `cabundle` is a copy of the vendor root certificate, and the other members are
certificates of the vendor's certification authorities. `Parse` tests the syntax of these
fields alone. `Chain` tests their roles: C1 compares the first member with the pinned
root, C3 tests every member as an authority, and C5 requires a path from the pinned root
to the signer certificate.

`Measure(doc)` is the value of the entry of `pcrs` with the index 0, and a failure for a
document without that entry. `Debug(doc)` is true when every byte of that value is zero,
the value that the platform reports for an enclave in debug mode #cite("NITRO-ENCLAVES").
Table 7 lists the PCRs to which the platform gives a meaning.

#table(
  columns: (0.6fr, 4fr),
  table.header[Index][Digest of],
  [0], [The measured section data and the header flags covered by `fold(flags)` in
    #cite("NITRO-EIF") (#rref("TEE-7")).],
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
`Chain(doc, now)` #strong[MUST] return ok exactly when all of C1 to C6 hold, and a failure
in every other case. Let $t$ be `Time(doc)` and $n$ be `now`, each divided by 1000 and rounded down:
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
  revocation list (CRL), a departure from section 6.1.3 of #cite("RFC5280"). The validation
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
A prover and a verifier component #strong[MUST] each hold the pinned root as part of their
own configuration, and #strong[MUST] test, when they load the root, that the SHA-256 digest of the DER encoding
equals the digest that @sec-tee-platforms gives for the platform.

That every document that the platform
produces meets N1 to N4, its outer size and its envelope included, is an assumption on the
format of the platform (T2, Issue 6)\; a later version of the platform that departs from
them takes a new row of Table 2.

== Platform gcp-confidential-space <sec-tee-gcp>

This section defines the seven functions and the platform conditions of
@sec-tee-platforms for `gcp-confidential-space`, on the attestation token of Google Cloud
Confidential Space #cite("GCP-CS"). What it states about the launcher, about the
attestation service and about the meaning of a token claim is what Google documents in
#cite("GCP-CS"), #cite("GCP-CS-SECURITY"), #cite("GCP-CS-EXTERNAL"), #cite("GCP-CS-LAUNCH")
and #cite("GCP-CVM-ATTEST"), and, on a point that these leave open, what the
implementation states (@sec-tee-status).

This method takes from #cite("RFC7515"), #cite("RFC7518") and
#cite("RFC7519") the compact serialization, RS256 and the names of the registered token
claims, and from #cite("OIDC-DISCOVERY") the members `issuer` and `jwks_uri` of the
discovery document. A token is checked by W1 to W4, R0 to R2, K1 to K8 and steps 6 to 9 of
`Verify`, and by no validation rule for the ID tokens of #cite("OIDC-CORE"). The bytes
that W1 to W4 accept, with the null and duplicate rules of the JSON reading rule below,
form the profile of this method, which can differ from what a generic JWT or JWKS parser
accepts. Such a parser serves these procedures only where it keeps every member
occurrence and every null that they read.

The launcher in the Confidential Space image starts the workload and
provides a socket for requesting a token. Google's service checks the
VM's evidence and the measurements recorded as the VM started, then
signs the token. The workload calls `Attest` with an HTTP `POST` to
`/v1/token` on `/run/container_launcher/teeserver.sock`
#cite("GCP-CS-EXTERNAL").

Google provides production and debug images. The #dfn[eligible production
launch] for this method has `dbgstat` equal to `disabled-since-boot` for
the Confidential Space image and `STABLE` among that image's support
attributes. Support status and debug status are separate claims.

The #dfn[report producers] are the components that measure the launch
and sign the underlying hardware evidence #cite("GCP-CVM-ATTEST")
#cite("GCP-CS-SECURITY").

- On `GCP_AMD_SEV` guest firmware and the virtual TPM record the boot measurements
  and the virtual TPM signs the report.
- On `GCP_AMD_SEV_ES` this method assumes the same reporting path pending
  direct confirmation (Issue 1).
- On `GCP_INTEL_TDX` the TDX module measures the trust domain and the
  Intel quoting enclave signs the quote.

The trust assumptions on every model include Google's hypervisor, virtual TPM,
guest firmware and attestation service. SEV and SEV-ES rely on the
hypervisor for memory integrity. K6 accepts the three listed
models alike, so a property specific to TDX applies only to evidence from
that model.

*Requesting a token.*

#rid("TEE-22") For `Attest(userData, nonce)` the enclave program
#strong[MUST] send a JSON body with exactly these three members after
#rref("TEE-28") succeeds.

- `audience` is the approved audience.
- `token_type` is the string `OIDC`.
- `nonces` is an array of two strings, first the user data and then the
  nonce, each encoded as 64 lowercase hexadecimal digits in byte order.

The launcher accepts up to six nonces of 10–74 bytes each
#cite("GCP-CS-EXTERNAL"). Each string here occupies 64 ASCII bytes, also
within the 8–88 bytes of #cite("RFC9711"), section 4.1. The source of the
required entropy of at least 64 bits is the request challenge of at least
16 random bytes (#mreq("VCQ-REQ-17")), through $h$ and the journal.
Google describes the token claim `eat_nonce` as the strings of `nonces` of
the request #cite("GCP-CS"), in a token that states the image digest of the
workload that made the request. That the service keeps their order is an
assumption of @sec-tee-trust. `UserData` and `Nonce` decode the first and
the second position, and steps 8 and 9 of `Verify` compare the results
with $D(J)$ and $h$\; a token with two different strings in the other
order passes the accessors, and `Verify` fails at step 8. Randomness is per
request. A second `Run` sends the same two strings. This method
assigns no identifier unique to an attempt\; the challenge store of the verifier service
(#msec("sec-sec-replay")) governs single acceptance.

#rid("TEE-27")
On `gcp-confidential-space`, a prover #strong[MUST] hold an audience policy of the holder
service, #strong[MUST] admit an entry only where the holder service has established,
through the protocol that carries the request or an equivalent trusted association, that
the request comes from the verifier that its `domain` names, and that policy has the pair
of that `domain` and `parameters.audience` of the entry (step 12 of `Supports`),
#strong[MUST] show the holder the approved audience before `decide`
(#msec("sec-alg-create")), and #strong[MUST], immediately before each send to the workload in step 3 of `Run`, a
repeated one included, check that the policy still has that pair and fail `Run`
without sending where it lacks it (step 2 of `Run`).

#rid("TEE-28") The workload #strong[MUST] accept the approved audience only
with the guest input from the authenticated authorized prover. It
#strong[MUST] check that the approved and entry audiences have the same
length and the same Unicode scalar value at each position, and that this string
is outside the reserved audiences. Any failure #strong[MUST] cause a
`rejected` refusal before calling `Attest`.

Any service accepting the audience can use a token as evidence. The
request's `domain` identifies the verifier for the holder's decision, while
`aud` names the token recipient. Both audience strings arrive alongside
the guest input. The workload relies on the channel for the authority of
the decision. The request digest covers the entry audience.

*Launch and disclosure.*

#rid("TEE-29")
On `gcp-confidential-space`, a prover and a verifier component #strong[MUST] treat a
workload image as approved (#rref("TEE-11")) only when its launch policy lets no party
replace its command or set a variable of its environment: the label
`tee.launch_policy.allow_cmd_override` of its configuration is absent or has a value that
the launcher reads as false, and the label `tee.launch_policy.allow_env_override` is absent
or names no variable #cite("GCP-CS-LAUNCH"), and only when every descriptor of its image
manifest names its content by a SHA-256 digest #cite("OCI-IMAGE"). The decision of
#rref("TEE-11") #strong[MUST] cover #rref("TEE-5"), #rref("TEE-14"), #rref("TEE-15"),
#rref("TEE-22") and #rref("TEE-28") for every
other setting of the launcher that the launch policy lets the party that operates the
Confidential VM choose.

The manifest digest fixes the policy. The launcher enforces it
#cite("GCP-CS-LAUNCH"). The token reports command and environment changes
in `submods.container`. K8 checks these claims independently.

#rid("TEE-30")
On `gcp-confidential-space`, a prover #strong[MUST] keep every part of a guest input, and
every value that it derives from the credential records or the salt, out of the settings
with which it creates a Confidential VM and starts a workload, the metadata of the machine
and the arguments and the environment of the workload included.

A token can carry the settings of the machine and of the workload (@sec-tee-learns), and
the verifier receives the token whole.

The #dfn[JSON decoding] of a UTF-8 JSON text reads
it under #cite("RFC8259") into objects, arrays, strings, numbers,
booleans and null, keeping every member occurrence of an object in its
order and every null as a value. Strings consist of Unicode scalar
values, and an unpaired surrogate escape fails. Two strings are equal
when they have the same sequence of scalar values. #rref("TEE-23") to
#rref("TEE-26") and #rref("TEE-32") use this decoding and this comparison.

#rid("TEE-32") Before returning a token, the prover #strong[MUST] perform
the following #dfn[release test] on the actual token under the release
approval that `Prove` takes (@sec-tee-prove). On a failure, or where it
cannot decide, it #strong[MUST] withhold the token, and `Prove` fails in
its step 4.

+ Decode the header and claims set from the parts in W2 by the JSON
  decoding. Require two objects.
+ Require exactly one `aud` member with the approved audience as its
  sole recipient in a K2 representation.
+ Require the release approval to hold for every member occurrence at
  every depth of both objects: for its root, its path of names and
  array positions, its position among the occurrences of its name in
  its object, and its value. Traverse arrays as well as objects. Apply
  this test also to repeated names, to nulls and to names that W3 and
  W4 leave unread.

*Reading a document.* The #dfn[JSON reading rule] applies only in W3, W4 and #rref("TEE-26"),
on the result of the JSON decoding. For each object and each name the
step reads, count occurrences of the name and fail for more than one,
even if an occurrence has value null. Then treat null as absence, check
types and required members, and only then select values. The treatment
of null, including `crit`, is local to this profile.

#rid("TEE-23") `Parse(bytes)` #strong[MUST] succeed exactly when W1–W4 hold,
returning the decoded header and claims, signature bytes and received
signing input.

- *W1.* The token has at most 16384 bytes.
- *W2.* The UTF-8 string contains exactly two periods separating three
  unpadded base64url parts. Decode them as header bytes, claims bytes
  and signature bytes, in order.
- *W3.* Read the header as a JSON object. Read `alg`, `kid` and `crit`
  at most once each. Require `alg` equal to `RS256`, `kid` a string
  and `crit` absent.
- *W4.* Read the claims set as a JSON object. Read the following names
  at most once each at their indicated levels and check the types of
  present values. Require `iat`, `nbf` and `exp`.

For W4 a #dfn[whole number] is a JSON number written with digits alone
and in the range 0 through $2^64 - 1$. These are the claims read by W4.

- `iss` is a string. `aud` is a string (Google's documented form) or
  an array of strings. K2 limits it to the one StringOrURI of Table 5.
- `iat`, `nbf` and `exp` are whole numbers of seconds since the epoch,
  for issuance, start of validity and expiration respectively.
- `swname` and `hwmodel` are strings. `secboot` is a boolean indicating
  secure boot. `dbgstat` is a string reporting debug status for the
  Confidential Space image (#cite("RFC9711"), section 4.2.9).
- `eat_nonce` is a string or an array of strings.
- `submods` is an object. Its `container` object has `image_digest`
  (string), `cmd_override` (array of strings) and `env_override` (object).
  Its `confidential_space` object has `support_attributes` (array of
  strings).

Only the release test examines the other names. An absent claim fails
any platform check that requires its value. A change to the token algorithm or a token format
requiring more than the W1 limit takes a new platform row.

`Time` returns `iat` multiplied by 1000. `Measure` reads
`submods.container.image_digest`. It requires the literal prefix `sha256:`
and exactly 64 lowercase hexadecimal digits after it and returns the
32 decoded bytes, failing otherwise. `Debug` returns false exactly for an
eligible production launch. If `eat_nonce` is an array of exactly two strings,
each of exactly 64 lowercase hexadecimal digits, `UserData` returns the
decoded first member and `Nonce` the decoded second member. Otherwise
both are absent.

*Checking the issuer and the claims.*

#rid("TEE-24") `Chain(doc, now)` #strong[MUST] succeed exactly when R0, R1
and R2 hold. These checks use the pinned key set independently of time.

- *R0.* The component holds a pinned key set formed by #rref("TEE-26"),
  and its decision for the run (#rref("TEE-31")) is that it trusts that set.
- *R1.* A key in the set has the header's `kid` as its identifier.
- *R2.* That key's RSA modulus has 2048–8192 bits and its RS256
  verification succeeds on the signature and received signing input
  #cite("RFC7515") #cite("RFC7518").

#rid("TEE-25") The prover and verifier component #strong[MUST] require
all of K1–K8. Use the string comparison of the JSON decoding and let
$n$ be `now` in milliseconds divided by 1000 and rounded down.

- *K1.* `iss` equals `https://confidentialcomputing.googleapis.com`.
- *K2.* `aud` equals the entry audience or is a one-element array whose
  member equals that audience.
- *K3.* `exp` is strictly greater than $n$.
- *K4.* `nbf` is at most $n + 60$.
- *K5.* `swname` equals `CONFIDENTIAL_SPACE`.
- *K6.* `hwmodel` is `GCP_AMD_SEV`, `GCP_AMD_SEV_ES` or `GCP_INTEL_TDX`.
  The platform row fixes this set.
- *K7.* `secboot` is true.
- *K8.* Where present under `submods.container` in W4, `cmd_override`
  is an empty array and `env_override` is an empty object.

*Obtaining keys.*

#rid("TEE-26") A prover or verifier component #strong[MUST] run the
following steps, which form its pinned key set, before its first check of
`Verify`. On each HTTPS
retrieval validate the server certificate chain and server identity under
#cite("OIDC-DISCOVERY"), section 7.1.

+ Retrieve the discovery document at the K1 issuer followed by
  `/.well-known/openid-configuration`. Read the JSON object using the
  JSON reading rule. Require `issuer` equal to K1 and `jwks_uri` a
  string beginning with `https://`.
+ Retrieve the JWKS at `jwks_uri`. Require a JSON object with a `keys`
  array. Each element is an object with a string `kty` and, where
  present, string `kid`, `alg`, `use`, `n` and `e`.
+ Select as #dfn[candidate keys] the keys with `kty` equal to `RSA`,
  `alg` absent or equal to `RS256`, and `use` absent or equal to `sig`.
+ Require at least one candidate and a string `kid` unique among
  candidates for each. Require the RSA modulus `n` and public exponent
  `e` of every candidate in minimal Base64urlUInt form, the unsigned
  integer in the fewest big-endian octets encoded as base64url
  (#cite("RFC7518"), sections 2 and 6.3.1).
+ Use the candidates as the new set.

Any retrieval or rule failure leaves the held set unchanged, and a
component whose runs of these steps have all failed holds no set.

#rid("TEE-31") Each component #strong[MUST] use one unchanged trust state
(@sec-tee-terms) for a run of `Verify`, and #strong[MUST] take its decision
whether it trusts a held set when the run begins. In `Prove` step 6 the
prover #strong[MUST] retain the trust state of step 5.

The decision applies to a held set alone. Without a set R0 fails: at the
prover the check of step 5 of `Prove` fails and step 8 repeats steps 3 to 7
once, and a reachable verifier component fails `Verify`, so that Verify
Answer Presentation raises `METHOD_PROOF_ERROR`. A withdrawal of trust takes
effect at the next run of `Verify`, and at the prover at the next run of
step 5.

`Verify` operates offline. Its outcome is relative to the run's trust state.
A `kid` identifies a key within a set (#cite("RFC7517"), section 4.5).
R1 fails when the identifier of the token is absent from the new set.
When that identifier selects replacement material, R2 checks the signature
with the replacement key, and the old signature fails R2, also where the
new set keeps the old key under a new identifier. `maxAge` bounds token age regardless of the age of the key set.
That a JWKS is the token issuer's rests on the two HTTPS origins, of the discovery
document and of the JWKS, which a component authenticates by their server certificates,
and on the integrity of the copy while the component holds it (@sec-tee-trust).

#issue(10)[
  Components choose when to refresh a pinned set and when to withdraw
  trust in a held key. A common policy needs rules for rotation, removal,
  failed retrieval and the end of trust in cached copies, with tests for
  each transition.
]

== Verify <sec-tee-verify>

Inputs: `request`\; `entry`\; the statement $x$\; the method proof, a byte sequence\; and
the verifier environment of Table 7 of #cite("ZKSPARQL-ANSWERS") (#msec("sec-operations")),
which for this method consists of the reading of `now()` (#msec("sec-alg-verify")) taken
when step 13 of Verify Answer Presentation calls `Verify`, in whole milliseconds since
1970-01-01T00:00:00Z, and, as the local state that this method declares, the trust state
of the product for the platform of `entry` (@sec-tee-terms), under #rref("TEE-31").
Output: ok\; or a failure, for which Verify Answer Presentation raises
`METHOD_PROOF_ERROR`.

`Verify` returns the result of steps 1 to 10 below, the #dfn[check of `Verify`], in the
verification context (#rref("TEE-33")) of `request`, `entry`, $x$, the configurations of
the product, the instant of the verifier environment, and that trust state. In the check,
`now` denotes that instant. Steps 5 and 6 of `Prove` run the check in a context of the
prover's statement, clock readings and retained trust state. Let $g$ be the time granularity
of the platform, with which step 6 computes the tested age (@sec-tee-platforms).

+ If the method proof has more than 16384 bytes, fail.
+ If the query of `request` fails #zreq("ZKVM-4"), fail.
+ If `entry` is not well formed (@sec-tee-entry) or the product lacks the configuration of
  `entry`, fail. Fail unless $x$ is consistent with `request` and `entry`: `x.request` has
  the digest $h$, `x.entry` is `entry`, the one entry of `request` whose `method` is the
  IRI of this method (#mreq("VCQ-REQ-14")), `x.policy` is the resolved policy of `request`
  (#msec("sec-alg-policy")), `x.signatureMode` is hidden, `x.resultKind` is
  `ResultKind(request, entry, x.signatureMode)`, and `x.revealedRecords` is empty.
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
which `EstablishKey` returned ok before the request was sent, with a reading of its own
clock taken when the run begins, and with its own trust state for the platform of the
entry, which it keeps unchanged for the run.

Step 6 compares two clocks: `Time(doc)` comes from the clock of the attesting module (A5),
and `now` from the clock of the verifier component. The method assumes that both follow
UTC. The 60000 milliseconds admit a verifier clock that is behind the clock of the module
by up to that amount\; a verifier clock that is ahead shortens the accepted age by its
lead. On `aws-nitro` $g$ is 1, and the tested age is `now` − `Time(doc)`. On
`gcp-confidential-space` $g$ is 1000: the tested age rounds `now` down to a whole second,
can be up to 999 milliseconds less than `now` − `Time(doc)`, and step 6 compares it in
milliseconds with `maxAge` unchanged.

A failure that depends on `now` is of two kinds. With advancing clocks an over-age
document, an expired certificate on the only path or a token at or past `exp` stays
expired. A document dated more than 60000 milliseconds ahead of `now`, a document with a
certificate of its path that was valid at `Time(doc)` and whose validity starts after
`now`, or a token with an `nbf` more than 60 seconds ahead of `now` can pass a later run of
`Verify` on the same request, statement and method proof. A failure at `Time(doc)` alone
recurs at every later `now`. Both kinds end in `METHOD_PROOF_ERROR`. The retry rule of
#msec("sec-error-types") counts clock readings and local trust material, such as a pinned
root or key set, as state, so a run of the second kind, or a run after the trust state
changes, can succeed for the same request bytes.

A document passes `Verify` again, for the same request, entry and statement, while its
tested age is within `maxAge` and, on `aws-nitro`, the pinned root and the certificates of
its path are within their validity periods or, on `gcp-confidential-space`, the time is
before `exp` and R0 to R2 hold under the pinned key set and the decision of the run, whichever ends
first. One acceptance per request is the work of the
challenge store of the verifier service (#msec("sec-sec-replay")), and the document nonce
ties the document to $h$.

= Security Considerations <sec-tee-security>

This section is non-normative.

@sec-tee-trust is the exception. It supplies row 6 of Table 1. The
assurance words follow #mreq("VCQ-MTH-6"). A conclusion that depends on
a tested or assumed step is conditional.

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
  software with the measurement of the entry meets #rref("TEE-5"), #rref("TEE-14") and
  #rref("TEE-15"),
  and on `gcp-confidential-space` also #rref("TEE-22") and #rref("TEE-28").
  No proof covers the program's code.
- SHA-256 and the signature scheme of the suite\; on `aws-nitro` also SHA-384 and ECDSA
  over P-384, and on `gcp-confidential-space` RS256.
- Each accepted issuer, for the #dfn[issuer premise] of #zsec("sec-zkvm-trust") under
  the profile of the suite of the entry: it signs a credential graph and a proof
  configuration only when they come from a secured credential for which Obtain Credential
  Graph (#mreq("VCQ-ISS-1")) succeeds under that profile, with the key of its row of the
  authorization table as `keyFor` and the context copies of row 8a of Table 1. The premise
  supplies, for each authenticated graph and configuration, a secured credential that the
  profile admits, with its issuer record. Each accepted issuer is also trusted for the
  content that the verifier uses.
- Its own verifier service, for the checks of #cite("ZKSPARQL-ANSWERS") that
  @sec-tee-soundness names, and its own clock.

== Soundness and completeness <sec-tee-soundness>

Soundness (#mreq("VCQ-STM-1")) is stated for the classical adversary\; Table 9 gives the
rows that fail against the quantum adversary. Suppose Verify Answer Presentation
(#msec("sec-alg-verify")) returns `verified` true with an entry of this method. Suppose
further that A1, A2, A3 and A5 hold for the platform, that the issuer premise of
@sec-tee-trust holds, and that the measured software with the measurement of the entry
meets #rref("TEE-5") and #rref("TEE-14"), the #emph[measurement assumption].
Then a witness exists for which S1 to S4 of #msec("sec-statement") hold, except where the
producer forged a signature of the certification path or of the document, broke the
isolation of an enclave, placed in the pinned key set of `gcp-confidential-space` a key
outside the token issuer's authorized signing keys, found a SHA-256 collision or forged an issuer
signature. The first three exceptions are those of A1.

+ `Verify` returned ok, so the method proof parses to a document for which `Chain` returns
  ok and the platform conditions hold, whose tested age at `now` lies in the inclusive
  interval of step 6, which
  has the measurement of the entry and for which `Debug` returns false (step 7), and which
  carries $D(J)$ for the expected journal $J$ and the nonce $h$ (steps 8 and 9).
  Assurance on `aws-nitro`: tested, by conformance tests against a chain made for the
  tests, for the checks that @sec-tee-vectors lists\; assumed for the others, among them
  the profile of N2 and N3, and the comparisons of steps 8 and 9 on the digest of
  #rref("TEE-10") and on the expected journal of the documents of
  #cite("ZKSPARQL-ANSWERS") (Issue 2). Assurance on `gcp-confidential-space`: assumed
  (Issue 2)\; the fixture tests of @sec-tee-vectors run against keys made for the tests.
+ `UserData` and `Nonce` returned $D(J)$ and $h$ (steps 8 and 9), so A1 applies. Outside
  its exceptions, the attesting module issued the authenticated fields of the document
  in answer to a call of `Attest` with the user data $D(J)$ and the document nonce $h$, in that order, from an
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
  $x$. The policy digest of that preimage takes the rows of the authorization table in
  ascending order of their verification method IRIs, while Table 10 of
  #cite("ZKSPARQL-ZKVM") lets a guest request hold them in any order. Equal digests thus
  give, short of a collision (#zsec("sec-zkvm-binding")), guest requests that agree in
  the query, the limits, the suite, the mode, the agreed commitment and the nonce of the
  statement, and that hold the same authorization table as a set. The verification method
  IRIs of the rows are pairwise different (#zreq("ZKVM-8")), so G4 and G6 find the row of
  a credential by its IRI alone, and G9 reads the table through the policy digest\; these
  conditions, and with them the steps below, have the same outcome for every order of the
  rows. The query passes #zreq("ZKVM-4") (step 2 of `Verify`), so G11 holds for the input
  and no case of #zreq("ZKVM-7") applied. Assurance: assumed (Issue 5).
+ From G1 to G12, steps 2 and 3 of the argument of #zsec("sec-zkvm-soundness") give S1 to
  S4 for the credentials of that input, in hidden mode under listed keys, with step 6 of
  `Supports` of this method in the place of step 5 of the zkVM `Supports`, and steps 2
  and 3 of `Verify` of this method in the place of step 3 of the zkVM `Verify`, in that
  argument. There the issuer premise (@sec-tee-trust) supplies, for each graph and proof
  configuration that G5 to G7 authenticate, a secured credential that the profile of the
  suite admits, with its issuer record, which #mreq("VCQ-AUT-1") requires. G11
  makes the result an answer, and #rref("TEE-5"), under the measurement assumption, makes
  it the answer that the method fixes (#mreq("VCQ-ANS-4")). Assurance: assumed (Issue 5).

Every step is assumed in whole or in part, so the property is conditional on each of them
(#mreq("VCQ-MTH-6")), and no bound on the probability of the exceptions is derived
(Issue 1).

Completeness (#mreq("VCQ-STM-2")). Take a request and an entry of this method for which
`Supports` and `EstablishKey` return ok at the prover and at the verifier component, and
hidden mode. By step 3 of `Supports` both implement the configuration of the entry, so
`ResultKind` returns exact answer at both (#rref("TEE-4")), and both implement the one
combination that the request can select: that configuration, listed keys, hidden mode and
a query that step 9 admits (#mreq("VCQ-REQ-15")). Take a statement $x$ and a witness $w$
with $cal(R)(x, w)$ (#msec("sec-statement")), where $C$ is in the order
of `Order` (#rref("TEE-21")) and within the capacities, `x.result` is the canonical result
that step 5 of `Evaluate` forms for the result that #rref("TEE-5") fixes, no case of the
closed list of @sec-tee-queries applies to the evaluation by the procedure of
#rref("TEE-5") and to that canonical result, and
`x.inputCommitment` equals the `inputCommitment` of the request where it has one. The
holder service and the enclave program evaluate with that one procedure, and the verifier
component evaluates no query, so the premise of #mreq("VCQ-STM-2") on recognized datatypes
holds within this method. `Prove` calls `Run` once, or twice when its step 8 repeats. The
#emph[candidate] of a call is the document of the enclave's answer to it, as `Prove`
receives it. `doc` is the first candidate where steps 5 and 6 of `Prove` return ok for it,
and the second otherwise. T1 to T5 are the premises on its evidence that this method lists
under #mreq("VCQ-STM-2"). The argument has the two conclusions of that requirement.

- `Prove`: on the premises T1 to T5, `Prove` returns `doc` and `Verify` accepts it. T2 to
  T5 concern the format, the clock readings, the age and the validity of the evidence, and
  T1 the availability of the enclave, of its call of `Attest`, of the local evaluator and
  of the connection of #rref("TEE-20") to a prover on another machine:
  kinds of premise that #mreq("VCQ-STM-2") lets a method list. The release approval under
  which T2 applies the release test is the proviso of this conclusion (Table 7 of
  #cite("ZKSPARQL-ANSWERS")), and the
  premise on `x.inputCommitment` is the premise of that requirement on an agreed
  commitment\; without it the enclave program refuses with the status rejected (G9, step 1
  of #rref("TEE-14")), and `Prove` fails. Two premises lie outside those kinds: on
  `gcp-confidential-space`, the audience pair of T1, and the evaluation of #rref("TEE-5")
  in place of any evaluation that gives the result (Issue 6).
- Create Answer Presentation: on the same premises, `Evaluate` returns a `form` whose
  canonical result is `x.result`, with $k$ equal to `x.inputCommitment`, and Create with
  these values produces a presentation that Verify Answer Presentation accepts on the
  premises of #mreq("VCQ-STM-2"), which include agreement with the commitment, the
  holder's approval, an available prover and verifier component, readings of Verify step 5
  and of Accept within the window, and a confirmed store operation with the challenge
  unused. A commitment that differs from
  the agreed one ends Create in step 9 (@sec-tee-prove).

/ T1, run: For each call of `Run`, an enclave that meets #rref("TEE-12") and
  #rref("TEE-20") is available, its measured software meets #rref("TEE-5") and
  #rref("TEE-14"), and on `gcp-confidential-space` #rref("TEE-22") and #rref("TEE-28"),
  it answers within the prover's bound on a run, and its call of `Attest` succeeds. On
  `gcp-confidential-space` the holder service has established the identity of the
  verifier under `domain`, and the audience policy of the holder service keeps the pair
  that step 12 of `Supports` found from the admission of the entry to the last send of
  `Run` (#rref("TEE-27")). The holder service has a local evaluator that runs the procedure of
  #rref("TEE-5") to completion within the declared limits. Where the prover runs `Prove` on
  another machine than the holder service, the connection of #rref("TEE-20") to it can be
  established\; this method counts that connection as part of an available prover
  (#mreq("VCQ-STM-2")).
/ T2, evidence: A2 and A5 hold for each candidate, so `UserData` and `Nonce` return the
  arguments $D(J)$ and $h$ of the call of `Attest` of #rref("TEE-14") that produced it.
  For each candidate, `Measure` returns `entry.verificationKey` and `Debug` returns false,
  on both platforms, and the candidate passes the following checks. On `aws-nitro` these
  are N1 to N4, C1, C3, C4, C6 and, in C5, every check other than the validity periods.
  On `gcp-confidential-space` they are W1 to W4, K1, K2 and K5 to K8, and the release
  test of #rref("TEE-32").
/ T3, prover's clock: Each of the two values $n$ that `Prove` reads from its clock for
  `doc`, in its steps 5 and 6, gives `doc` a tested age (@sec-tee-platforms) of at least
  −60000 and at most `maxAge`.
/ T4, verifier's clock: The value `now` of the verifier's `Verify` gives `doc` a tested age
  within the same two bounds. The tested age includes delivery and processing time,
  adjusted for the difference between the clocks, which can make it negative.
/ T5, validity: On `aws-nitro`, the pinned root and every certificate of one path of `doc`
  that meets T2 are valid at `Time(doc)` and at the first value of T3, and the pinned root
  and every certificate of the path that step 5 of `Prove` retains are valid at the second
  value of T3 and at the `now` of T4. A signer certificate can end its validity while the
  document is within `maxAge`. On `gcp-confidential-space`, K3 and K4 hold for `doc` at
  the two values of T3 and at the `now` of T4, and R0 to R2 hold for `doc` under the
  pinned key set that the prover uses in steps 5 and 6 of `Prove` (#rref("TEE-31")) and
  under the one that the verifier component uses in `Verify`\; a token can reach its
  `exp`, and its signing key can leave a JWKS, while the token is within `maxAge`.

In Create, `x.result` is the canonical result of the `form` of `Evaluate`, and step 2 of
`Prove` repeats steps 4 and 5 of `Evaluate` on the same input, so step 2 passes. `Evaluate` runs the procedure of #rref("TEE-5"), so under T1 each enclave
of `Prove` finds the conditions of #rref("TEE-14") true and answers with the expected
journal of $x$ and with a candidate. By T2 the
candidate passes step 4 of `Prove`, `Parse` and the checks
that T2 lists, step 7 of `Verify` passes, and `UserData` and `Nonce` return $D(J)$ and
$h$, so steps 8 and 9 pass. For
`doc`, T3 and T5 carry steps 5 and 6 of `Prove`, and T4 and T5 carry steps 5 and 6 of
`Verify` at the verifier. `Order` excludes a credential that
its cryptosuite accepts and #zreq("ZKVM-9"), #zreq("ZKVM-21") or #zreq("ZKVM-29") refuses,
which places it outside the premises of #mreq("VCQ-STM-2"). Assurance: assumed, for the argument and for the premises
T1 and T2 (Issue 6). The conformance tests cover a round trip on the implementation's own
request structure\; none covers the operations on the documents of
#cite("ZKSPARQL-ANSWERS") (Issue 2).

#issue(1)[
  Steps 2 and 3 of the soundness argument rest on the platform vendor and on the
  operator's approval. No published proof covers the isolation of an enclave, the vendor's
  handling of its keys or the absence of side channels. The enclave program has had no
  audit against #rref("TEE-5"), #rref("TEE-14") and #rref("TEE-15"), on
  `gcp-confidential-space` also against #rref("TEE-22") and #rref("TEE-28"). No error
  bound is derived (#mreq("VCQ-STM-1")). On `aws-nitro`, A3 rests on the vendor's description of debug
  mode, since the fixture test with a 48-byte PCR0 with every byte set to zero exercises step 7 of `Verify` and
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
  a review outside the project or a machine-checked proof. The binding argument also
  reads the entry of this method and the resolved policy as values that the canonical
  N-Quads of a request determine, by #mreq("VCQ-REQ-14"), #mreq("VCQ-DOC-12") and Resolve
  Issuer Policy, and that reading has no review either. This issue closes when that one
  closes and steps 4 and 5 of the soundness argument and the binding argument have a
  review as arguments for this method.
]

#issue(6)[
  The completeness argument above has no review, so its steps are assumed
  (#mreq("VCQ-MTH-6")). Two of its premises lie outside those that #mreq("VCQ-STM-2")
  admits. On `gcp-confidential-space`, T1 assumes that the audience policy keeps its pair
  until the last send of `Run` (#rref("TEE-27")): a pair that the holder service withdraws
  after the admission makes the first later check of the pair fail, which is step 1 of
  `Evaluate`, step 1 of `Prove` or step 2 of `Run`, and Create raises
  `PROOF_CREATION_ERROR`, although every other premise holds. And the closed list of
  #mreq("VCQ-ANS-6") applies here to the one evaluation by the procedure of #rref("TEE-5"),
  so `Evaluate` and the enclave program refuse a result whose evaluation by that procedure
  meets a case of #zreq("ZKVM-7"), such as its work budget, while another evaluation that
  gives the same result meets none.

  For a result that a direct call of `Prove` supplies, step 2 decides whether an evaluation
  of the query gives that result and whether every evaluation meets a case of the closed
  list. This document states no procedure for either decision where SPARQL permits several
  answers, and the procedure of #rref("TEE-5") gives one of them. Two calls with
  `maxResultSize` 2 and `limits.resultRows` 1 show what the decisions settle:
  `SELECT ?x WHERE { VALUES ?x { <urn:a> } }` with a statement that holds two copies of
  `<urn:a>`, which no evaluation gives\; and the `REDUCED` query of Issue 2, under a
  procedure that keeps both copies of `<urn:a>`, with a statement that holds `<urn:b>`
  alone, which no evaluation gives while one with a single copy of `<urn:a>` meets no case.
  Both calls fail under #mreq("VCQ-ANS-6") (Issue 2). zkVM Issue 13 records the same decision problem for
  steps 2 and 3 of its `Prove`. The related vectors of its Appendix A
  (#zsec("sec-zkvm-vectors")) are the impossible duplicate and the date cases of its direct
  `Prove` calls.

  The premises on the evidence are assumed as well. T1 and T2 take the platform to produce
  documents within the profile of N1 to N4 and of the conditions of `Chain` that are
  independent of time: a genuine document outside it, such as one with a critical
  extension that C5 refuses in a certificate of its path, fails at both parties, and so
  does on `gcp-confidential-space` a genuine token outside W1 to W4 or K8, with an image
  digest in another form, or of a production image that has left stable support. For T3
  to T5, a request within its validity window can outlive `maxAge` in tested age, a
  certificate of the path, the `exp` of a token or the presence of its signing key in a
  JWKS, a clock can read outside the bounds of T3 or T4, and the pinned key sets of the two
  parties can differ (Issue 10). A run past the prover's bound and a failed call of
  `Attest` end in `PROOF_CREATION_ERROR`, and under the retry rule of
  #msec("sec-error-types") a new run of Create with the same request bytes can succeed
  while the request is valid.

  The issue closes when the argument has a review, either #mreq("VCQ-STM-2") admits the
  two premises above or this method no longer needs them, and one procedure for the two
  decisions of step 2 of `Prove`, shared with the rule for a supplied result that closes
  zkVM Issue 13, has vectors for queries with several answers.
]

#issue(13)[
  Error precedence. On `gcp-confidential-space`, step 1 of `Prove` repeats the audience
  check of `Supports` (step 12) before step 2 tests the supplied result, and only case 2 of
  #zreq("ZKVM-7") comes before that check. Where the audience policy withdraws the pair of
  `domain` and `parameters.audience` before a direct call whose result #mreq("VCQ-ANS-6")
  requires `Prove` to refuse, step 1 therefore fails in place of that refusal. The vector is a direct
  call for `SELECT ?x WHERE { VALUES ?x { <urn:a> <urn:b> } }` with `maxResultSize` 2 and
  `limits.resultRows` 1 whose statement holds one `<urn:c>`, with an authenticated
  delivery that passed admission, valid ordered credentials and a valid release approval,
  and with the pair withdrawn just before the call: every evaluation exceeds `resultRows`,
  and `Prove` fails in step 1. In both outcomes no argument is sent, `Run` is not called
  and no method proof is returned. The options are to keep the failure of step 1, or to
  record the withdrawal in step 1, complete the refusal tests of steps 1 and 2, and fail on
  the withdrawal only where neither refuses. The choice of one, with this vector and the
  withdrawal vector for an otherwise provable result in Issue 2, closes this issue.
]

Issuer attribution is as #zsec("sec-zkvm-soundness") describes it for listed keys: a
solution attests that each matched triple comes from a credential of an issuer of the
authorization table, and a verifier that needs a claim from one particular issuer lists
the keys of that issuer alone (Issue 4).

== Binding, freshness and possession <sec-tee-binding>

*Binding.* Take one method proof that two calls of `Verify` accept, each
with its own `request`, `entry` and statement, as #mreq("VCQ-STM-4")
requires. The two parsers accept disjoint byte strings: a method proof
of `aws-nitro` begins with the byte of a CBOR array or of the tag number
18, and one of `gcp-confidential-space` with a base64url character. Both
entries thus name one platform, `Parse` gives one document, and
`UserData` and `Nonce` read its authenticated fields, so the bytes give
one pair of values. Step 9 of each call compares the second value with
the nonce of its guest request, which is the $h$ of its request
(@sec-tee-shared), so the two requests have one request digest and,
short of a SHA-256 collision, the same canonical N-Quads. These
determine the one entry of the request for this method
(#mreq("VCQ-REQ-14")), with its `verificationKey` and its `parameters`,
whose lexical form is their JCS serialization (#mreq("VCQ-DOC-12")), and
the resolved policy, which Resolve Issuer Policy (#msec("sec-alg-policy"))
forms under listed keys from the request alone, with the profiles of
every trust requirement that lists each key. Step 3 of `Verify` then
gives the two statements the same `request`, `entry`, `policy`,
`signatureMode`, `resultKind` and `revealedRecords`. Step 8 of each call
compares the first value with $D(J)$ for the expected journal $J$ of its
statement, so the two expected journals have one statement digest and,
short of a SHA-256 collision, are equal\; the journal fixes the remaining
fields, as Table 8 states (_assumed_, Issue 5). No origin of the
document enters this argument\; A1 gives the origin in
@sec-tee-soundness. The word
encoding and framed digest inputs have the injectivity argument of
#zsec("sec-zkvm-binding"). In particular, for fixed request and entry,
decoding a result encoding gives back its normal form byte for byte
(#zreq("ZKVM-32")). Equal encodings of two accepted results therefore
give equal canonical results (#mreq("VCQ-MTH-10")).

*Commitment binding.* The journal carries $k$ (Table 8). Two openings
with one $k$ give, short of a SHA-256 collision, equal inputs of
#zreq("ZKVM-22"): its tag, the policy digest, the salt, the number of
credentials and, in the order of $C$, the document hash and the
configuration hash of each credential. These fix, under the same
assumption, the authorization table as a set, the mode, the suite
string and the limits text through the policy digest, and the canonical
N-Quads of each credential graph and proof configuration through their
hashes (#zsec("sec-zkvm-suite-registry")). The issuer signature bytes
and the original JSON spellings of the credentials are outside $k$
(_assumed_, Issue 5).

#block(breakable: false)[
#table(
  columns: (30%, 70%),
  table.header([*Field*], [*What fixes the value*]),
  [`request`], [Step 9 of `Verify` compares the document nonce with $h$, so one method proof gives one $h$ and, short of a collision, one request as canonical N-Quads. Step 3 of `Verify` requires the digest $h$. $h$ also enters the guest request digest, and the query text enters that digest directly.],
  [`entry`], [The request that $h$ fixes has one entry for this method, with its key and its `parameters` in JCS form, and step 3 of `Verify` requires that entry (#mreq("VCQ-REQ-14"), #mreq("VCQ-DOC-12"), #mreq("VCQ-STM-5")). The measurement fixes the approved program. The suite string and limits also enter the policy digest. `platform` selects `Parse` and `Chain`, `maxAge` sets the age test and `audience` sets K2. The program and recomputation use SHA-256.],
  [`policy`], [Step 3 of `Verify` requires the resolved policy of the request, which the request that $h$ fixes determines, the profiles of each listed key included. The policy digest of the journal also includes the selected rows in sorted order.],
  [`inputCommitment`], [The journal commitment member, also checked against any agreed value.],
  [`result`], [The journal result member for the canonical result in normal form.],
  [`signatureMode`], [Step 3 of `Verify` requires hidden mode.],
  [`revealedRecords`], [Step 3 of `Verify` requires the empty sequence.],
  [`resultKind`], [Step 3 of `Verify` requires the value of `ResultKind`, exact answer.],
)

Table 8: the binding of the statement fields (#mreq("VCQ-STM-4")).
]

Credential reuse mode is fixed to `vcq:freshProof` by
#msec("sec-reuse") and #mreq("VCQ-PRE-11"). It is outside the statement.
The request digest covers the request's `reuseMode` list when present.

This argument runs from a given proof to its statement. For example, the
optional Nitro tag 18 lies outside the authenticated fields, so adding it
can give another proof of the same statement.

*Freshness.* The challenge store limits the number of acceptances. The
tested age limits the time since issuance. The request window separately
limits when the verifier can accept (#msec("sec-sec-replay")). The store
assumption is discussed in Issue 9.

*Possession.* Take a presentation that Verify Answer Presentation accepts for the stored
request. Steps 2 to 5 of the soundness argument, with their exceptions, give a guest input
whose guest request equals that of the statement up to the order of its authorization rows
and that holds a witness for it, credentials and a salt for which G1 to G12 hold. The
document nonce is $h$, so once $h$ was available, barring a guess of $h$, the measured
software of the approved image obtained evidence for a computation on that witness. The
time of the document dates its creation. The receipt of the credentials has no date in the
authenticated fields, and #rref("TEE-14") sets no time between receipt, evaluation and the
call of `Attest`, so the evidence sets no time for the receipt of the credentials or for
their last possession. The document authenticates no party in the role of presenter and
passes `Verify` for anyone who presents it, although platform metadata in it, such as a
project or account claim, can identify a party (@sec-tee-learns). The method leaves holder
identity to `holderBinding` of #cite("ZKSPARQL-ANSWERS"), which this version of the method
lacks (`Supports`, step 1).

== Resource exhaustion <sec-tee-limits>

`Verify` limits length before parsing. It forms the expected journal
before `Parse`, so even malformed evidence can incur work on the
statement. Check Result (#msec("sec-alg-result")) applies the bounds of
the verifier service and of the request to the result. The round trip
with which step 4 of `Verify` forms the expected journal is bounded by
`canonHashCalls` and `canonPermutationSteps` of #zreq("ZKVM-12"), in the
encoding of a SELECT result and in the decoding of a CONSTRUCT result.
The enclave program applies all eight evaluation limits. The test of
the result limits runs in step 5 of `Evaluate`, at the holder service
and in the enclave program, and `Verify` omits it.

- Nitro admits up to 32 PCRs of at most 64 bytes, three optional fields
  of at most 1024 bytes each, and eight bundle certificates plus one signer
  certificate of at most 1024 bytes each. The verifier parses at most nine
  certificates. It validates a path at two times with at most seven
  intermediate candidates, then checks one document signature.
- Confidential Space uses one local key lookup and one RSA verification
  with a modulus of at most 8192 bits. Components can bound discovery
  document and JWKS sizes before parsing during retrieval, outside
  `Verify`.
- The prover checks the guest-input size before `Run` and applies its
  run bound to each of at most two calls.

The scope of conformance testing for these limits is given in
@sec-tee-vectors. Common work accounting is open in Issue 1 of
#cite("ZKSPARQL-ZKVM") (#zsec("sec-zkvm-queries")), which Issue 4 carries.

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
`gcp-confidential-space` a change of the image manifest changes the image digest, and so
does a change of the configuration or of a layer, the launch policy included, short of a
SHA-256 collision at either of the two levels of hashing of #rref("TEE-7") and where every
descriptor names a SHA-256 digest (#rref("TEE-29"))\; a replaced image takes a new entry. A change outside them,
such as a new tag of the image in a registry, keeps the digest. The pinned key set has no
published digest: a component relies on the HTTPS origins of #rref("TEE-26") each time it
obtains a JWKS. A stale copy can lack a new key and retain an old one. #rref("TEE-26")
governs which copy the component can use, and `Verify` applies R0 to R2 and the time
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
of the signature algorithm or of the token claims of K1 to K8 is a change to the row.
`Verify` rejects a document once its tested age passes `maxAge`, so a verifier that relies
on a method proof later records when it verified it and with which result\; a new
acceptance after that time is a different event from that record. When an assumption of
Table 9 on which soundness rests fails, the guarantees that depend on it fail for a
document first verified afterwards. A record of an earlier verification keeps its
conclusion only where the premises of that conclusion held for the run it concerns\; the
failure of an isolation assumption that the run shared can remove that confidence as well.
When a hiding assumption fails, recorded presentations can reveal more: a secret salt that
becomes known, for example, undoes the hiding of its commitment and leaves the signature
checks of an earlier verification intact.

== Security against classical and quantum adversaries <sec-tee-pq>

Table 9 uses the classical and quantum adversaries of
#msec("sec-adversaries"). The quantum adversary can retain today's
presentations for later analysis. #dfn[Unforgeability] here means that a
party able to obtain signatures on messages of its choice still cannot
produce a valid signature on a new message. The failures marked Shor rest on the _proved_ quantum algorithms for
factoring and discrete logarithms #cite("SHOR"). They permit recovery of
the signing key for RSA and elliptic curves. BHT denotes the collision
search of #cite("BHT"), and Grover the search of #cite("GROVER"). They
reduce the margins for collision resistance and for hiding with a secret
high-entropy salt, respectively.

In Table 9 each panel fixes
the platform and SHA-256. The Ed25519 columns use `eddsa-rdfc-2022`
and the P-256 columns use `ecdsa-rdfc-2019`. An _Assumed_ cell means
the property holds under the basis in the first column, with the open
Issue indicated in parentheses. _Fails_ refers to the cited attack.
_Tested_ covers only the stated conformance test. The conclusions about
launch mode concern reporting by the platform. Authenticating that report
also needs attestation unforgeability.

#[
#set text(size: 8.5pt)
#set table(inset: 3.5pt)
#table(
  columns: (36%, 16%, 16%, 16%, 16%),
  table.header(
    [*Platform `aws-nitro`*], table.cell(colspan: 2)[*Ed25519*], table.cell(colspan: 2)[*P-256*],
    [*Property and basis*], [*Classical*], [*Quantum*], [*Classical*], [*Quantum*],
  ),
  [Attestation, ES384 and AWS key custody (A1, A2, A5)], [Assumed (1)], [Fails, Shor], [Assumed (1)], [Fails, Shor],
  [Debug reporting, AWS launch rules (A3)], [Assumed (1)], [Assumed (1)], [Assumed (1)], [Assumed (1)],
  [Public anchor (A4), root digest comparison], [Tested], [Tested comparison], [Tested], [Tested comparison],
  [Public verification beyond the digest test (A4)], [Assumed (1)], [Assumed (1)], [Assumed (1)], [Assumed (1)],
  [Run integrity and memory confidentiality, Nitro isolation including side channels], [Assumed (1)], [Assumed (1)], [Assumed (1)], [Assumed (1)],
  [Witness and guest input under #rref("TEE-20"): `Order`, `Commit` and `Evaluate` on the machine of the holder service, the protected call of `Prove` where the prover runs on another machine than the holder service, a protected network segment to the parent instance where the prover runs elsewhere, and the local socket], [Assumed (7)], [Assumed (7)], [Assumed (7)], [Assumed (7)],
  [Issuer authenticity, suite signature and G6], [Assumed (1)], [Fails, Shor], [Assumed (1)], [Fails, Shor],
  [Answer soundness, all steps of @sec-tee-soundness], [Assumed (1, 5)], [Fails, Shor], [Assumed (1, 5)], [Fails, Shor],
  [Statement binding, one document per method proof, the comparisons of `Verify` steps 8 and 9 and SHA-256 over the journal], [Assumed (5)], [Assumed (5), BHT], [Assumed (5)], [Assumed (5), BHT],
  [Commitment binding, the framed inputs of #zreq("ZKVM-22") and SHA-256], [Assumed (5)], [Assumed (5), BHT], [Assumed (5)], [Assumed (5), BHT],
  [Hiding of the credentials from the verifier: the approved enclave program (#rref("TEE-15")) and, for the dataset commitment, a secret salt drawn as #zreq("ZKVM-28") states, with SHA-256 as a random function], [Assumed (7)], [Assumed (7), Grover], [Assumed (7)], [Assumed (7), Grover],
  [Commitment unlinkability, fresh independent salt], [Assumed (8)], [Assumed (8)], [Assumed (8)], [Assumed (8)],
  [Replay resistance, one acceptance per challenge: the binding row and a challenge store that accepts each challenge once across its instances (#msec("sec-sec-replay"))], [Holds. Store: Assumed (9)], [Holds while binding holds. Store: Assumed (9)], [Holds. Store: Assumed (9)], [Holds while binding holds. Store: Assumed (9)],
)
#table(
  columns: (36%, 16%, 16%, 16%, 16%),
  table.header(
    [*Platform `gcp-confidential-space`*], table.cell(colspan: 2)[*Ed25519*], table.cell(colspan: 2)[*P-256*],
    [*Property and basis*], [*Classical*], [*Quantum*], [*Classical*], [*Quantum*],
  ),
  [Attestation, RS256 and Google key custody (A1, A2, A5)], [Assumed (1)], [Fails, Shor], [Assumed (1)], [Fails, Shor],
  [Key-set authenticity during retrieval with RSA or elliptic-curve certificates], [Assumed (1, 10)], [Fails, Shor], [Assumed (1, 10)], [Fails, Shor],
  [Debug and support reporting, trusted launcher (A3)], [Assumed (1)], [Assumed (1)], [Assumed (1)], [Assumed (1)],
  [Public verification (A4), discovery and key selection], [Assumed (1)], [Assumed (1)], [Assumed (1)], [Assumed (1)],
  [Run integrity and memory confidentiality, isolation common to K6 models at SEV level], [Assumed (1)], [Assumed (1)], [Assumed (1)], [Assumed (1)],
  [Witness with `Order`, `Commit` and `Evaluate` on the machine of the holder service and on the protected call of `Prove` where the prover runs on another machine than the holder service, and guest input at controlled endpoints, under #rref("TEE-20"), #rref("TEE-30") and #rref("TEE-32")], [Assumed (7)], [Assumed (7)], [Assumed (7)], [Assumed (7)],
  [Issuer authenticity, suite signature and G6], [Assumed (1)], [Fails, Shor], [Assumed (1)], [Fails, Shor],
  [Answer soundness, including key-set authenticity], [Assumed (1, 5)], [Fails, Shor], [Assumed (1, 5)], [Fails, Shor],
  [Statement binding, one document per method proof, the comparisons of `Verify` steps 8 and 9 and SHA-256 over the journal], [Assumed (5)], [Assumed (5), BHT], [Assumed (5)], [Assumed (5), BHT],
  [Commitment binding, the framed inputs of #zreq("ZKVM-22") and SHA-256], [Assumed (5)], [Assumed (5), BHT], [Assumed (5)], [Assumed (5), BHT],
  [Hiding of the credentials from the verifier: the approved enclave program (#rref("TEE-15")), the settings of #rref("TEE-30"), the release test of #rref("TEE-32") and, for the dataset commitment, a secret salt drawn as #zreq("ZKVM-28") states, with SHA-256 as a random function], [Assumed (7)], [Assumed (7), Grover], [Assumed (7)], [Assumed (7), Grover],
  [Commitment unlinkability, fresh independent salt], [Assumed (8)], [Assumed (8)], [Assumed (8)], [Assumed (8)],
  [Replay resistance, one acceptance per challenge: the binding row and a challenge store that accepts each challenge once across its instances (#msec("sec-sec-replay"))], [Holds. Store: Assumed (9)], [Holds while binding holds. Store: Assumed (9)], [Holds. Store: Assumed (9)], [Holds while binding holds. Store: Assumed (9)],
)
]

Table 9: security by configuration and adversary.

The issuer rows rely on strict Ed25519 verification #cite("ED25519-SEC")
#cite("VC-DI-EDDSA") or ECDSA P-256 #cite("VC-DI-ECDSA"). Soundness
combines issuer authenticity, attestation unforgeability, run integrity
and binding, plus authenticated keys on Confidential Space. All four
configurations lose soundness against the quantum adversary. A
post-quantum version needs both a vendor attestation signature and an
issuer suite secure against that adversary, with equally protected trust
anchors.

The reporting and comparison operations themselves are independent of
the adversary's computing resources. The Google key selection tests use
fixtures. The quantum retrieval failure concerns keys fetched while that
adversary acts. The local-channel rows assume the required channel
properties continue to hold. A party receiving plaintext or controlling
a decryption endpoint can read the input under either model (Issue 3).
The Nitro socket uses local access control. Security of a transport
cipher depends on the transport chosen.

The Grover margin uses the random-oracle model, which treats the hash as a random function
consistent on repeated inputs. It applies to holder salts and independently
drawn secret agreed salts of the same distribution, including for recorded
presentations. A bound for the concrete construction remains open.

#issue(9)[
  Replay resistance for a bound request relies on the service's durable,
  shared challenge store under #mreq("VCQ-ALG-13"). A conformance test of
  #msec("sec-alg-accept") with competing acceptances across instances and
  persistence across restarts would establish the tested scope for each
  service.
]

= Privacy Considerations <sec-tee-privacy>

This section is non-normative.

In hidden mode the verifier learns the answer about credentials checked
by the enclave. The attestation also tells the verifier where and under
which conditions that computation ran. The following disclosures apply
to both issuer suites on the indicated platform.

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
- the token claims that W4 reads (#rref("TEE-23")): the token issuer, the audience, the
  three times to the second, the names of the software and of the hardware model, the
  secure boot flag, the debug status, the two strings of `eat_nonce`, which carry the
  statement digest and the request digest, the support attributes, the image digest and
  the overrides of the launch\;
- every other token claim, since the verifier receives the claims set whole. Google
  documents token claims that identify the Confidential VM and the Google Cloud project to
  which it belongs, the service accounts of the machine, and the configuration of the
  workload, among it its arguments and the variables of its environment
  #cite("GCP-CS"), and, where the token reports an attested NVIDIA graphics processing unit (GPU), the token claim
  `ueid` of each member of `submods.nvidia_gpu.gpus`, a unique identifier of that device
  #cite("GCP-CS")\; a token can carry token claims beyond that documentation. These
  carry whole values, and #rref("TEE-30") keeps the guest input out of them\;
- the length of the method proof, and whether and when an answer arrives. The time can
  grow with the work of the enclave program, and a holder service can mask its errors
  (#mreq("VCQ-ALG-14")).

== What stays hidden, and on what assumption <sec-tee-hiding>

Subject to the statement and the observations above, the protected values
are the credential quads, signatures, credential count, each credential's
authorization row and the salt (#mreq("VCQ-MOD-1")). The basis is
isolation and control of outputs under #rref("TEE-15"), the protection
under #rref("TEE-20") of the call of `Prove` where the prover runs on
another machine than the holder service and of the local channel, with
`Order`, `Commit` and `Evaluate` on the machine of the holder service, plus
#rref("TEE-30") and #rref("TEE-32") on Confidential Space, and
commitment hiding in Table 9. This is an _assumed_
confidentiality property of the platform and program, and it holds only
against parties without an opening of the commitment. A full-disclosure
presentation with the same commitment gives its recipient that opening
(@sec-tee-shared). A cryptographic
#dfn[zero-knowledge proof] would provide a simulation guarantee for
the verifier's observations given the public inputs alone. The assurance
here rests on the platform's handling of the witness.

The query determines how much the result reveals. With one authorization
row the verifier already knows the only possible issuer key. An agreed salt hides as a salt of the holder does when it is secret and
drawn from the distribution of #zreq("ZKVM-28"): a verifier that can guess
the salt, such as one of a few known values, tests a guessed set of
credentials under each guess (#zsec("sec-zkvm-hiding")). The holder service learns
which kind of refusal the program returned.

#issue(7)[
  Hiding needs an audit of program outputs and release controls, analysis
  of isolation including side channels, and a reviewed commitment-hiding
  argument. For an agreed salt the claim has a further premise, a secret
  salt of the distribution of #zreq("ZKVM-28"), of which the method tests
  the length and the presence of a nonzero byte alone. A rule for generating and protecting agreed salts is needed
  to extend that argument to agreed inputs generally.
]

== Linkability <sec-tee-link>

A repeated result or agreed commitment can link presentations
(#msec("sec-priv-correlation")). The unlinkability assumption in Table 9
concerns only commitments with fresh independent secret salts. The
following links can persist across salt changes.

- Nitro evidence can recur at six levels. The module identifier and
  signer certificate link an enclave, the identifier and PCR4 a parent
  instance, PCR3 an IAM role, PCR8 an image signer, PCR6 where supplied
  an image file, and PCR0 the measured image. These fields identify
  infrastructure. An association with the holder can come from an
  account or other information.
- Confidential Space tokens can link a machine, project, service account,
  workload configuration, workload image, combination of Confidential
  Space support status and hardware model, GPU device where reported,
  audience, or token signing key. VM, project or account identifiers can
  name the holder. The operator selects the project, accounts and image.
  The image author supplies the configuration. A repeated `kid` can
  also be common to many unrelated workloads.

Google receives the audience and both nonce strings at issuance, observes
the workload context and assigns `iat`. It can match $D(J)$ and $h$ to a
presentation it later sees and recognize a repeated request on retry.
Key retrieval exposes the network address and time of the retrieval to
the serving origin. Timing can correlate that connection with an exchange.

#issue(8)[
  An analysis of combined links through results, repeated values,
  platform identifiers and issuance observations is open. Issue 2 of
  #msec("sec-priv-correlation") records that hidden mode with a new salt
  does not settle correlation where attestation evidence carries platform
  identifiers. In that configuration two tokens of this method to
  different verifiers can carry the same project, machine or service
  account, which can name the holder. A repeated image digest or root, which many holders share,
  links infrastructure instead. Closure needs an inventory for each
  document format, a rule for newly introduced fields, a separation of
  links to shared infrastructure from links to a holder, and a
  justification of the evidence that each configuration releases,
  identifiers across verifiers included, before that configuration
  enters a claim of conformance to the correlation requirement.
]

== The holder's choices <sec-tee-choices>

Before `decide`, the holder service shows the result and describes the
disclosures of the document that @sec-tee-learns lists, along with the
request details of #mreq("VCQ-ALG-8").
The holder can weigh those disclosures when choosing an eligible method
(#msec("sec-method-selection")).

A new Nitro enclave on the same parent instance changes the signer
certificate and the part of `module_id` that names the enclave\; the
instance ID in `module_id` and PCR4 still link it to the parent
instance. A new parent instance changes those as well. Role, image
signer and image can still recur. On Confidential Space the decision covers the entire token,
including identifiers, configuration, any reported GPU identifiers, the
approved audience and possible claims beyond W4. A fresh VM with a project
and service accounts unlinked to the holder reduces these associations.

#issue(11)[
  At `decide` the token has yet to be issued. The release test enforces
  the decision on the eventual token. Whether to offer a second
  interactive decision on the actual claims is open. Closure requires
  a rule for displaying them, obtaining a decision and handling a
  replacement token if the first expires.
]

== The enclave's host and third parties <sec-tee-third>

On `aws-nitro` each guest input that the prover sends passes through the parent instance
before the enclave receives it. Where the parent instance hosts the prover, holds an
endpoint at which the channel is decrypted, or carries the input unencrypted, whoever
controls the parent instance reads the credentials, the issuer signatures and the salt of
each input that `Run` sends\; a `Prove` that fails before `Run` sends none. On `gcp-confidential-space` the guest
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
  #rref("TEE-20") requires the holder service to operate or control the host and to
  control the channel. To use the host of another party, the holder needs to bind the key
  of a channel to the approved enclave. A construction that closes this issue is a separate operation before
  `Prove`, in which an enclave program creates a key pair, attests the public key in a
  document bound to a nonce of the holder, on `aws-nitro` in the field `public_key`, and
  then decrypts a guest input that the holder encrypted to that key. That document belongs
  to no guest input and no journal, so the operation changes #rref("TEE-14") and
  #rref("TEE-15"), and on `gcp-confidential-space` the fixed request of #rref("TEE-22"),
  and with them the method IRI. For `gcp-confidential-space` the place of the public key in
  a token is part of the open work.
]

#counter(heading).update(0)
#set heading(numbering: "A.", supplement: [Appendix])

= Test vectors <sec-tee-vectors>

This section is non-normative.

#issue(2)[
  #mreq("VCQ-MTH-7") requires test vectors that cover each operation. None is published on
  the documents of #cite("ZKSPARQL-ANSWERS"): no entry point takes those documents
  (@sec-tee-status), and the repository holds no attestation document from an enclave of
  a registered platform. Two sets of positive vectors are planned, P1 for
  `eddsa-rdfc-2022` and P2 for `ecdsa-rdfc-2019`. Each gives, for every operation, the
  inputs, the intermediate byte strings, among them the guest request, the journal and the
  statement digest, and the expected output or error. Each holds, for each platform, an attestation document
  that an enclave of an approved image produced under the trust anchor of Table 2, as the
  method proof that its vectors of `Verify` take, with a test clock at which the document
  verifies, because such a document passes `Verify` for a limited time, and for
  `gcp-confidential-space` the JWKS under which it verifies and the decision of the
  component to trust that set (#rref("TEE-31")). On `aws-nitro`, P1 also runs `Prove` in
  two enclaves started from one approved image on one parent instance: the two documents
  differ in `module_id` and in the signer certificate, and both pass `Verify`. One
  negative vector is planned per failing step of `Verify`, per
  condition N1 to N4, C1 to C6, W1 to W4, R0 to R2 and K1 to K8, per case of #zreq("ZKVM-7"), per limit of Table 6, and
  for a call of `Attest` that fails in `Prove` after the evaluation in the enclave program
  succeeds. One covers an evaluation that fails in `Evaluate`, with no call of `Run`, and
  one an in-budget CONSTRUCT query whose result is empty, which both `Evaluate` and the
  enclave program refuse. Each negative vector of `Prove` states the output of `Prove`, a
  refusal or a failure, and the error of Create apart. Further vectors cover: a guest input
  whose authorization table holds two rows in the other order, which the enclave program
  accepts with the same journal (@sec-tee-soundness, step 4)\; two spellings of the same
  credential graph near a size limit, which give the same credential record
  (@sec-tee-prove)\; a round trip through step 5 of `Evaluate` of an unordered SELECT result
  with tied rows that share a blank node, and of the result of
  `CONSTRUCT { <urn:s> <urn:p> <urn:o> . <urn:t> <urn:p> <urn:o> } WHERE {}`, for which a
  `form` with either order of its two node objects in `@graph` passes and one with a
  changed triple and the original $r$ fails, and of the result of
  `CONSTRUCT { <urn:s> <urn:p> "1.5E0"^^<http://www.w3.org/2001/XMLSchema#double> } WHERE {}`,
  for which a `form` that writes the object as the JSON number `1.5` fails under
  #mreq("VCQ-DOC-1"), and one that writes it as a value object with the string `1.5E0` and
  that datatype passes and goes through Create and Verify Answer Presentation\; a query with
  several permitted answers, for which `Evaluate` and the enclave program return the same
  one (#rref("TEE-5"))\; a method proof that conforms in one verification context and
  fails in another, once at a later time and once under another trust anchor
  (#rref("TEE-33"))\; a token with two different strings of `eat_nonce` in the other
  order, for which `UserData` and `Nonce` succeed and `Verify` fails at step 8, and one
  with the correct first string and another second string, for which it fails at step 9\;
  one method proof checked against statements that each change one field, `request`,
  `entry`, `policy`, `resultKind` or `revealedRecords`, each of which step 3 of `Verify`
  refuses (@sec-tee-binding)\; a request whose `maxAge` is changed to another value that
  still admits the tested age of the document, with the statement rebuilt for it, for which
  the original method proof fails at step 8 of `Verify`, because the request digest, and
  with it the expected journal, changes (@sec-tee-binding)\; a statement whose witness commitment is correct and differs
  from the agreed commitment of the request, for which the enclave program refuses at G9
  and `Prove` fails (@sec-tee-soundness)\; and an `aws-nitro` document whose `cabundle`
  begins with a well-formed certificate other than the pinned root, which `Parse` accepts
  and C1 refuses. Two cover row 8a of Table 1: a credential whose `@context` lists another
  context after `https://www.w3.org/ns/credentials/v2`, which the context loader refuses
  in the Verify Proof of the profile steps, before Convert Payload runs, and a credential
  with a node object that names another context\; Obtain Credential Graph raises
  `CREDENTIAL_NOT_ADMITTED_ERROR` for both. Two cover #mreq("VCQ-DAT-5"): a credential
  signed with an upper-case language tag, whose signature fails in the Verify Proof of the
  profile steps, which writes the tag in lower case before canonicalization
  (#msec("sec-profile-rdfc")), so that Obtain Credential Graph raises
  `CREDENTIAL_NOT_ADMITTED_ERROR`, and a guest input that carries it, which the enclave program refuses at G1. On `gcp-confidential-space`, unless a vector states another
  delivery or a change of the audience policy, each direct call of `Prove` in this issue is
  for a request with an authenticated delivery whose pair of `domain` and
  `parameters.audience` the audience policy has. On `gcp-confidential-space`, thirteen cover the
  audiences: two for one entry in hidden mode under listed keys from the same authenticated
  verifier, where the audience policy has the pair of `domain` and `parameters.audience`,
  which the holder service admits, and where it lacks that pair, which Admit refuses with
  `PROOF_METHOD_NOT_ADMITTED_ERROR`, so that Create raises
  `NO_ACCEPTABLE_PROOF_METHOD_ERROR` in step 3, while the admission at the verifier
  component returns ok in both\; one
  whose pair the policy withdraws after `decide` and before step 1 of `Prove`, which fails
  in that step with no call of `Run`, one whose pair it withdraws after step 1 of `Prove`
  and before the first send to the workload, with the prover on the machine of the holder
  service, which step 2 of `Run` fails without sending, and one with the prover on another
  machine, whose other part receives the arguments over the connection of #rref("TEE-20"),
  checks the current pair of the holder service in step 2 of `Run` and sends nothing to the
  workload, and one whose
  pair it withdraws between the two calls of `Run`\; equal approved and entry audiences, none of
  them reserved, from a sender that the workload has not authenticated as its authorized
  prover, which the enclave program refuses (#rref("TEE-28"))\; each of the two reserved
  audiences at the admission of the entry and again at the enclave program\; an approved
  audience that differs from the entry audience, which the enclave program refuses
  (#rref("TEE-28"))\; and a token whose `aud` names a further recipient, which K2 and the
  release test of #rref("TEE-32") refuse. Three cover the release test: a token with a value
  outside the release approval, one with an unapproved member whose value is null, and
  one with a name outside the token claims that this method reads that occurs twice with
  only one value approved (#rref("TEE-32")). Four give `Prove` the same request bytes, for
  a query and credentials that meet no case of #zreq("ZKVM-7"), with
  the prover on the machine of the holder service and on another machine: after an
  authenticated delivery of the request whose pair the audience policy has, step 1 passes\;
  with no authenticated delivery, `Prove` fails in step 1, sends no argument and calls no
  `Run`. Four change the pinned key set between two runs of `Verify` on the
  same token: one adds its signing key, one removes it, one replaces it by other key
  material under the same `kid`, and one does so while it keeps the old key under a new
  `kid`, which R1 passes and R2 refuses (#rref("TEE-31")). Two cover a component with an
  approved image whose first run of the steps of #rref("TEE-26") fails, so that it holds no
  set: a verifier component, whose `Verify` fails R0, so that Verify Answer Presentation
  raises `METHOD_PROOF_ERROR`\; and a prover, whose check of step 5 of `Prove` fails, with
  the repetition of step 8. A third has a first run that succeeds and a refresh that
  fails, which leaves the retained, trusted set, under which `Verify` accepts. One withdraws the component's trust
  in the key set between two runs of `Verify` with unchanged key bytes, so that the second
  run fails R0. One has a tested age at `maxAge` with a
  fraction of a second in `now`, and one a duplicate name of which one occurrence is null
  (the JSON reading rule). Two have a test clock that crosses a boundary between
  steps 5 and 6 of `Prove`, the end of `maxAge` in one and the end of validity of a
  certificate of the path in the other, each with the repetition that follows. One has a
  `cabundle` with two paths to the signer that end their validity at different times, for
  which step 5 of `Prove` retains the path that ends later. Three more
  cover the order of steps 8 and
  9 of Create (@sec-tee-prove): a commitment that differs from the agreed one with a
  result over `maxResultSize`, for which step 8 raises its error\; the same with a result
  within `maxResultSize`, for which step 9 raises its error\; and an agreed salt of 32
  zero bytes with a query that step 8 refuses. A fourth has an agreed salt of 32 zero bytes
  with a result that passes step 8, for which `Commit` fails and step 9 raises
  `INPUT_COMMITMENT_MISMATCH_ERROR`. Four cover a result that a call supplies, with
  `maxResultSize` 2, `limits.resultRows` 1 and the query
  `SELECT REDUCED ?x WHERE { VALUES (?x ?n) { (<urn:a> 1) (<urn:a> 2) } }`, where the
  procedure of #rref("TEE-5") returns one solution: a direct call of `Prove` whose statement
  holds the two equal solutions, which step 2 refuses with no call of `Run`, also where
  `Attest` would fail\; the same call with `limits.resultRows` 2, which step 2 refuses as
  well, since an evaluation gives two solutions and the procedure returns one\; the run of
  Create, in which `Evaluate` supplies the one solution: with successful attestation,
  `Prove` returns a method proof, and if `Attest` fails, the enclave program answers with
  the status rejected, `Prove` fails and Create raises `PROOF_CREATION_ERROR` in step 12\;
  and, under an approved image whose procedure keeps both copies of `<urn:a>`, a direct
  call whose statement holds `<urn:b>` alone, which step 2 fails, since no evaluation gives
  that result (Issue 6). Two are direct calls for the `IF` query over two dates under
  `LIMIT 1` of the direct `Prove` vectors of #zsec("sec-zkvm-vectors"): under an approved
  image that keeps January 2, a statement that holds `<urn:ex:a>`, which only the
  evaluation that keeps January 1 gives, under case 6 of #zreq("ZKVM-7"), and which step 2
  refuses\; under one that keeps January 1, a statement that holds `<urn:ex:c>`, which no
  evaluation gives, and which step 2 fails. Two are direct calls for `SELECT ?x WHERE { VALUES ?x { <urn:a> } }`
  whose statement holds two copies of `<urn:a>`, with `limits.resultRows` 1 and 2, which
  step 2 fails with no call of `Run`. One is a direct call for
  `SELECT ?x WHERE { VALUES ?x { <urn:a> <urn:b> } }` with `maxResultSize` 2 and
  `limits.resultRows` 1 whose
  statement holds one `<urn:c>`, which no evaluation gives while every evaluation exceeds
  `resultRows`, and which step 2 refuses with no call of `Run`. One is a direct call of `Prove` for
  `ASK {?s ?p ?o}` over one credential whose statement holds `false`, which step 2 fails,
  since no evaluation gives that result (#mreq("VCQ-ANS-6")). Two are direct calls for
  `SELECT ?x ?y WHERE { ?x <urn:p> ?y . FILTER EXISTS { ?x <urn:p> ?y } }` over a
  credential whose triples with `<urn:p>` are `_:a <urn:p> _:a` and `_:a <urn:p> _:b`,
  with the two solutions in each of their two canonical orders, which step 1 refuses on
  case 2 of #zreq("ZKVM-7") with no call of `Run`. On `aws-nitro` a third such call goes to
  a reachable prover on another machine than the holder service that offers only a
  connection that leaves the arguments readable: step 1 refuses, no argument is sent and
  `Run` is not called. On `gcp-confidential-space` two more use that query and credential
  with an authenticated delivery of the request and a pair that the audience policy
  withdraws: in a run of Create after step 7, so that step 1 of `Evaluate` raises
  `RESULT_NOT_PROVABLE_ERROR` and Create raises it in step 8 with no `decide`\; and before
  a direct call, which step 1 of `Prove` refuses, with no argument sent and no call of
  `Run`. On `aws-nitro`, one is a call of `Run`
  from a prover on another machine than the parent instance over a network segment that
  lacks the protection of #rref("TEE-20"), which fails in step 1 without sending. On each
  platform, two are runs of Create in which `Order`, `Commit` and `Evaluate` run on the
  machine of the holder service and `Prove` on another machine, with an onward channel to
  the enclave that meets every other condition of #rref("TEE-20"): over a connection that
  authenticates both and leaves the arguments readable, the part of the prover on the
  machine of the holder service sends no argument and fails `Prove`, and Create raises
  `PROOF_CREATION_ERROR` in step 12\; with that prover unreachable, Create raises
  `BACKEND_UNAVAILABLE_ERROR` in step 12. In neither does a byte of the witness leave the
  machine of the holder service. On each platform, one more is a run of Create with
  `Prove` on the machine of the holder service, a second machine of the holder service
  offered to run `Order`, and a holder who declines at step 11: `Order` runs on the machine
  of the holder service, and no credential, signed message, signature or salt reaches the
  second machine in step 2 of #msec("sec-alg-dataset"). Two cover a result whose normal form counts more bytes than the evaluation
  result: an unordered SELECT result with two tied solutions that share a blank node, whose
  result table built in the order of the procedure of #rref("TEE-5") has as many bytes as
  `limits.canonInputBytes` and whose normal form two more, for which step 5 of `Evaluate`
  refuses and Create raises `RESULT_NOT_PROVABLE_ERROR` in step 8, before `decide`\; and the
  same with `limits.canonInputBytes` two bytes larger, for which `Prove` succeeds. One is
  `CONSTRUCT { <urn:ex:s> <urn:ex:p> <urn:ex:o> } WHERE {}` with ample other limits: with
  `limits.canonInputBytes` 34, step 5 of `Evaluate` refuses and Create raises
  `RESULT_NOT_PROVABLE_ERROR` in step 8, before `decide`\; with 35 the result reaches
  `decide`. Its variant has the subject `<urn:ex:é>`, spelled `<urn:ex:\u00E9>` in the
  query, whose line in the dataset text writes the character itself and has 36 bytes with
  its line feed (#zsec("sec-zkvm-dataset")): step 5 of `Evaluate` refuses with
  `limits.canonInputBytes` 35, and with 36 the result reaches `decide`. One more is
  `CONSTRUCT { <urn:ex:s> <urn:ex:p> <https://example.org/é> } WHERE {}`, a vector of
  #zsec("sec-zkvm-vectors") with ample other limits, whose line in the dataset text, with no
  `UCHAR` escape in an IRI, has 49 bytes with its line feed: step 5 of `Evaluate` refuses with `limits.canonInputBytes` 48, and Create raises
  `RESULT_NOT_PROVABLE_ERROR` in step 8, before `decide`\; with 49 the result reaches
  `decide`.
]

The conformance tests of revision `569345c`, for `aws-nitro`, are in
`proof-methods/tee/tests/tee.rs`. They sign documents with a certificate chain that the tests create, under a root of their own
in the place of the pinned root, and run the enclave handler outside an enclave. They are
fixture tests on the implementation's own structures, and stand apart from the vectors
that Issue 2 plans.

- Accepted: five fixture queries over one and over four `eddsa-rdfc-2022` credentials,
  each with the statement that the relation code computes without an enclave.
- Rejected by `Verify`: a changed result\; another request nonce, root or measurement\; a
  document that is too old or dated ahead of the clock\; a changed byte\; another document
  nonce\; an algorithm other than ES384\; a 48-byte PCR0 with every byte set to zero\; a signer certificate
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
  limit\; a header that fails JSON parsing\; another version or platform of the proof, in
  both directions between the two platforms\; a signature mode other than hidden.
- The launcher's stand-in refuses a request, or answers with no token: the attesting step
  reports a failure.
- Key sets: keys with another `use`, `alg` or `kty` stay outside the set\; a token of a
  key that has left the JWKS is rejected\; a JWKS with a repeated `kid`, with no usable
  key, with a key that lacks `kid` or with a padded exponent gives no set\; the
  `jwks_uri` is taken from a discovery document of the token issuer, and a document of
  another token issuer or with a `jwks_uri` outside HTTPS is refused.

The tests of the `TeeAttestation` method of the crate `sparq-zk-answers` are in
`proof-methods/answers/tests/attested.rs`. They use the test chain and the test keys above
and the implementation's own request structure.

- On both platforms, rejected: evidence for one request presented for a request with
  another challenge\; a document over the journal of the presentation whose nonce is the
  digest of another request\; evidence older than the largest age within the validity
  window of the request. Refused before evidence: an entry with a largest age of 0, 600001
  or $2^64 - 1$ milliseconds, while 1 and 600000 are accepted.
- On `aws-nitro` fixtures alone, refused before evidence: a prover without an enclave\; a
  prover whose measurement differs from the one in the request.

= Implementation status <sec-tee-status>

This section is non-normative. It describes revision `569345c`, which implements both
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
  [`gcp/build-image.sh`, `gcp/run.sh`], [Build the workload image from the crate
    `sparq-zk-answers`, push it to a container
    registry and print its image digest\; run the image on one Confidential VM and collect
    its output.],
  table.cell(colspan: 2)[#strong[In the crate `sparq-zk-answers` (`proof-methods/answers`), for both platforms]],
  [`TeeAttestation`, `Enclave`], [The entry, `Prove` and `Verify` over the
    implementation's own request structure, for `eddsa-rdfc-2022`. The guest request takes
    the digest of the request as its nonce, which the attestation document carries as its
    document nonce. The prover sends the guest input to an `Enclave` and checks the answer
    as `Verify` does before it returns it. The verifier checks the audience, the validity
    window and the challenge of the request before the method proof, and accepts each
    challenge once.],
  [`sparq-vcq-tee-cs` (feature `confidential-space`)], [The program of the workload image
    for `gcp-confidential-space`. It obtains the JWKS over HTTPS and runs two entries over
    fixture queries. Entry `answers` runs `Prove` and `Verify` of `TeeAttestation`, with
    the program as its `Enclave`, under a fresh request and challenge each time, and
    reports a refused query with its refusal. Entry `building-block` evaluates a fixture
    request whose nonce is a counter, requests a token for it and verifies the token with
    `verify_attested`.],
)

Table 10: the implementation, a mapping of its parts to this document, subject to the
differences listed below it.

Eight differences from the normative text are recorded here.

- The method proof is a JSON object with the members `statement`, which holds the journal
  record, and `attestation`, an object with the members `version`, `platform` and
  `attestation`, of which the last holds the attestation document. The verifier checks
  the journal of the method proof against the request and against the result and the
  commitment of the presentation, in the place of forming the expected journal from the
  statement (#rref("TEE-9"), step 4 of `Verify`).
- The statement digest is the SHA-256 digest of the tag of #rref("TEE-10") followed by a
  JSON encoding of the journal record, in the place of the journal bytes of
  #zreq("ZKVM-17").
- The verifier forms its entry from a trust policy with a root, one PCR0 value and a
  largest age. The `parameters` of the entry hold `maxAge` as a string of decimal digits
  in the place of a number, and the age test reads the verifier's clock in whole seconds
  (#rref("TEE-7"), #rref("TEE-8"), step 6 of `Verify`).
- The verifier and the enclave handler take the implementation's own request structure, in
  the place of the documents of #cite("ZKSPARQL-ANSWERS"), and the request digest is that
  of the canonical form of its RDF (#rref("TEE-13")).
- The parser of the attestation document reads the first CBOR data item of each of three
  byte sequences, the `attestation` member, the content of the protected header and the
  content of the payload, and accepts bytes after it (#rref("TEE-16")).
- The parser accepts a protected header with further entries beside the algorithm, of
  which it reads the first entry with the key 1, and an unprotected header with entries
  (#rref("TEE-16"), N2 and N3).
- The path validator builds paths with at most six intermediate certificates, where
  #rref("TEE-16") admits a `cabundle` of up to eight certificates (#rref("TEE-17")).
- The prover sends the guest input without an evaluation on the holder service before
  it, so without `Evaluate`, `decide` and step 2 of `Prove`, and checks the answer once,
  without steps 6 and 8 of `Prove` (#rref("TEE-1"), @sec-tee-prove).

The code for `gcp-confidential-space` shares the first, the second, the fourth
and the eighth of these differences, with the attestation token in the inner member
`attestation`. Eleven more are recorded for it.

- The verifier forms its entry from a trust policy with a key set, a token issuer, an
  audience, a set of image digests, a set of hardware models and a largest age, in the
  place of a pinned key set that the component formed. The entry's `verificationKey` is
  the UTF-8 encoding of the accepted image digests, one per line, and its `parameters`
  hold `maxAge` as a string of decimal digits and name the audience `tokenAudience` in the
  place of `audience` (#rref("TEE-7"), #rref("TEE-8"), #rref("TEE-26")). The token issuer
  and the hardware models have the values of K1 and K6 unless the caller sets others
  (#rref("TEE-25")).
- The audience of a token request is a setting of the operator of the workload, and is
  the method identifier `urn:sparq:vcq:method:tee-attestation:v1` where the operator
  sets none\; the normative text takes the approved audience from `parameters.audience` of
  the entry under the audience policy of the holder service, and the workload compares it
  with the entry audience and the reserved audiences before its token request
  (#rref("TEE-8"), #rref("TEE-22"), #rref("TEE-27"), #rref("TEE-28")).
- The verifier tests that the audience is a member of `aud`, so it accepts an array that
  names further recipients beside it, where K2 requires the audience as the one recipient
  (#rref("TEE-25")).
- The prover omits verifier identification under `domain`, the audience checks of
  `Supports` and before each send to the workload (#rref("TEE-27")), and the token release test
  (#rref("TEE-32")).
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

= Requirement index <sec-tee-req-index>

Table 11 assigns each requirement to the classes of products that it binds: E (entry), MP
(method proof), P (prover), V (verifier component) and EP (enclave program).
#rref("TEE-16") to #rref("TEE-18") bind a product that implements `aws-nitro`, and
#rref("TEE-22") to #rref("TEE-32") a product that implements `gcp-confidential-space`,
each within the classes below (@sec-tee-conformance).

#table(
  columns: (1fr, 3.4fr),
  table.header[Classes][Requirements `TEE-<n>`, by $n$],
  [E], [7, 8],
  [MP], [33],
  [MP, P, V], [9],
  [P], [1, 12, 20, 21, 27, 30, 32],
  [V], [19],
  [EP], [14, 15, 22, 28],
  [P, V], [2, 3, 4, 6, 11, 13, 16, 17, 18, 23, 24, 25, 26, 29, 31],
  [P, EP], [5],
  [P, V, EP], [10],
)

Table 11: the requirements by class.

= Revision history <sec-tee-revisions>

This section is non-normative.

- *14 December 2026.* First version with the Nitro platform and the
  zkVM relation.
- *14 December 2026.* Registered Confidential Space, added TEE-22 through
  TEE-26 and `audience`, and generalized host, enclave image and trust
  anchor.
- *14 December 2026.* Distinguished hardware models, defined audience
  and launch policies, restricted workload settings and fixed the key
  set for each verification.
- *14 December 2026.* Limited the token to one recipient, added the
  release test and refined key selection and JSON processing.
- *14 December 2026.* Specified verifier identification, authentication
  of the prover and authorization before each send. Extended the release
  test to all occurrences and described GPU identifiers where present.
- *15 December 2026.* `Prove` takes the release approval and `Verify` the verifier
  environment of Table 7 of #cite("ZKSPARQL-ANSWERS"). Row 8a declares no context copy
  beyond the two protocol contexts, which retires Issue 12. #mreq("VCQ-DAT-5") holds without
  the language-tag exception, since Issue 10 of #cite("ZKSPARQL-ZKVM") closed.
- *15 December 2026.* `Evaluate` and the enclave program refuse a result whose canonical
  result in normal form fails the test of the result limits. `Evaluate` and `Prove` test
  the credential case of the closed list before they repeat the admission checks. Before
  its first run, `Prove` repeats the evaluation of `Evaluate`,
  and fails, in place of a refusal, on a supplied result that no evaluation of the query
  gives where at least one evaluation meets no case of the list\; how it decides that for
  a query with several answers is open (Issue 6). On `aws-nitro` a network segment to the
  parent instance is protected, and on both platforms the call of `Prove` to a prover on
  another machine, which fails `Prove` without sending where the protection cannot be
  established. `Order`, `Commit` and `Evaluate`, and steps 1 and 2 of `Prove`, run on the
  machine of the holder service, where on Confidential Space step 1 checks the
  authenticated sender of the delivery of the request. Row 15 of Table 1
  answers whether acceptance entails access to hidden issuer signatures. For a CONSTRUCT query, `Evaluate` returns a `form` that meets the document rules of an
  answer presentation and whose bytes step 5 tests. The audience check of #rref("TEE-27")
  precedes each send to the workload, and Issue 13
  records the order of a withdrawal and a refusal in step 1 of `Prove`. No version of this document with the
  earlier algorithms has been published, so the method IRI stays unchanged
  (@sec-tee-platforms).

#set heading(numbering: none)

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
    image manifest, the image index and the descriptor.
    https://github.com/opencontainers/image-spec/blob/main/manifest.md,
    https://github.com/opencontainers/image-spec/blob/main/image-index.md and
    https://github.com/opencontainers/image-spec/blob/main/descriptor.md.]),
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

This section is non-normative.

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
  ("CCA-TOKEN", [Frost, S.; Fossati, T.; Deshpande, Y.; Mandyam, G. #emph[Arm's Confidential
    Compute Architecture Reference Attestation Token]. Internet-Draft
    draft-ffm-rats-cca-token-05, independent submission, 26 November 2026, work in
    progress, sections 2–4.
    https://datatracker.ietf.org/doc/html/draft-ffm-rats-cca-token-05.]),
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
  ("INTEL-TDX-GUIDE", [Intel. #emph[Intel TDX Enabling Guide], the attestation key of the
    quoting enclave and its certification.
    https://cc-enabling.trustedservices.intel.com/intel-tdx-enabling-guide/print_page/.]),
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
