// Trusted execution proof method for SPARQL query answers over verifiable credentials.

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

// A requirement and a section of the term-encodings specification (zk-term-encodings) and of
// the signature-algorithms specification (zk-signature-algorithms). Same form as `mreq` and
// `msec`.
#let enc(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-term-encodings/#req-" + lower(id)))[#id]
  } else { text(id) }
}
#let esec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-term-encodings/#" + name))[#raw(name)]
  } else [#cite("ZK-TERM-ENCODINGS") #raw("<" + name + ">")]
}
#let sig(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-signature-algorithms/#req-" + lower(id)))[#id]
  } else { text(id) }
}
#let ssec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-signature-algorithms/#" + name))[#raw(name)]
  } else { raw(name) }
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

#spec-head()

#intro-section("abstract", "Abstract")[
  This section is non-normative.

  `urn:sparq:vcq:method:tee-attestation:v1` proves exact SELECT, ASK and CONSTRUCT answers
  in the presentations of #cite("ZKSPARQL-ANSWERS"). Hardware isolates a program that enforces the zero-knowledge
  virtual machine (zkVM) conditions #cite("ZKSPARQL-ZKVM") natively. The verifier receives
  the result, a credential commitment and an attestation document. The vendor’s signature binds
  the program measurement to a digest of the presentation statement. AWS Nitro Enclaves #cite("NITRO-ENCLAVES") and
  Google Cloud Confidential Space #cite("GCP-CS") each support `eddsa-rdfc-2022`
  #cite("VC-DI-EDDSA") and P-256 `ecdsa-rdfc-2019` #cite("VC-DI-ECDSA"). All four configurations
  use SHA-256, listed issuer keys and hidden issuer signatures.
]

#sotd()

This section is non-normative.

This Unofficial Proposal Draft covers a research prototype without an external security audit.
Revision `569345c` of sparq implements both platforms. See #cite("ZKSPARQL-IMPL") for
implementation differences and vector plans, `https://w3id.org/sparq/vcq/vectors/index.json`
for the status of each vector set, and #link(<sec-tee-vectors>)[Appendix A] and
#link(<sec-tee-status>)[Appendix B] for coverage.

= Introduction <sec-tee-intro>

This section is non-normative.

The verifier selects a trusted image. Issuers sign the credentials as RDF.
Queries can use aggregates, property paths, subqueries and `ORDER BY`. After the holder
previews the answer locally and consents, the prover repeats evaluation. The isolated program
independently authenticates credentials and evaluates the query. The prover checks
the returned journal (@sec-tee-terms) against expected bytes and checks disclosures.
The verifier reconstructs the journal and checks the evidence against the vendor’s root or signing keys.

== Terminology <sec-tee-terms>

The #dfn[main specification] is #cite("ZKSPARQL-ANSWERS"). The #dfn[zkVM method] is
the zero-knowledge virtual machine method in #cite("ZKSPARQL-ZKVM").
Before a table, rule or section name, “main” and “zkVM” refer to those documents respectively.
Terms and prefixes follow #msec("sec-terminology") of the main specification.
Let h denote the request digest, x the statement, C the ordered credentials and k the
dataset commitment. A #dfn[salt] is random input to k. Create denotes Create Answer
Presentation (#msec("sec-alg-create")). A number after an operation names its step,
as in `Verify` 6.

#zsec("sec-zkvm-terms") defines guest program, tag, guest input, guest request, nonce,
guest request digest, credential record, journal J (bytes stating request, dataset commitment
and result), result member, credential suite, proof configuration, configuration hash,
authorization table, document hash, identity value, capacity, evaluation limits, policy digest,
round trip, normal form, limit failure, dataset text and result table. See #zsec("sec-zkvm-words")
and #zreq("ZKVM-14") for word encoding and #zsec("sec-zkvm-statement") for the result-limits
test. #cite("RFC8949") defines Concise Binary Object Representation (CBOR) data items, maps,
arrays, byte strings, text strings and tag numbers.

A #dfn[trusted execution environment] (TEE) reserves memory and processor state
for a program and issues signed statements about it. A #dfn[platform] pairs a vendor’s
TEE product with its signed format. An #dfn[enclave] is one running instance of a TEE program. Its #dfn[host]
is the physical or virtual machine (VM) that starts it. A #dfn[hypervisor] runs VMs
and assigns memory and processors to each.
The #dfn[enclave image] is the software stored in platform format for launch. #dfn[Production mode] isolates
the enclave from everyone else, including the host operator. #dfn[Debug mode] permits operator
inspection during development. A #dfn[measurement] is the platform digest reported at
production launch over specified image contents, the #dfn[measured software].

The platform’s #dfn[attesting module] answers an enclave’s `Attest(u, v)` call
with signed bytes, the
#dfn[attestation document]. The #dfn[authenticated fields] are the fields the signature
covers. In production they include the measurement, the creation time and two inputs
chosen by the caller, the byte strings #dfn[user data] u and #dfn[document nonce] v.
The #dfn[enclave program] is all the measured software acting as one program.
It processes guest input under the zkVM conditions and returns J and the document or a refusal status
alone (`rejected` or `not provable`). The #dfn[local channel] is the connection over
which the prover and the enclave exchange requests and replies. Its #dfn[endpoints] are
the sending prover and the receiving program.
A #dfn[trust anchor] is the local copy of the vendor’s public keys for `Chain`
(@sec-tee-platforms). An #dfn[approved enclave image] has operator approval covering its
contents and measurement under #rref("TEE-11") and, for Google, #rref("TEE-29").

On Nitro #cite("NITRO-ENCLAVES") the host is the #dfn[parent instance], an AWS VM lending
memory and processors and holding the socket endpoint. The image is one #dfn[enclave image file]
containing the kernel, bootstrap, application, file description and optional signature.
A #dfn[platform configuration register]
(PCR) holds an indexed measurement or environmental digest #cite("TPM-2.0").
The #dfn[signer certificate] carries the document verification key (X.509, #cite("RFC5280")).
The #dfn[vendor root certificate] is the self-signed X.509 AWS Nitro Enclaves G1 root for commercial partitions.
Each component’s copy, the #dfn[pinned root], is its sole anchor. The attesting module is the Nitro
Hypervisor’s attestation service, reached through the Nitro Secure Module (NSM) device.

#cite("OCI-IMAGE") defines the #dfn[container image], its #dfn[image manifest],
#dfn[image configuration], #dfn[layers] and #dfn[content descriptors]. A #dfn[container]
is a group of processes started from an image.
A #dfn[container registry] stores images and serves their parts by digest
#cite("OCI-DIST"). #cite("RFC7515") defines #dfn[JSON Web Signature] (JWS),
#dfn[compact serialization], the #dfn[JOSE header] (JSON Object Signing and Encryption),
#dfn[signing input] and base64url.
#dfn[RS256] uses `RSASSA-PKCS1-v1_5` with SHA-256 (#cite("RFC7518") §3.3).
Here a #dfn[JSON Web Token] (JWT, #cite("RFC7519")) is a JWS carrying a #dfn[claims set]. Its members
are #dfn[token claims]. An #dfn[audience] is a string in `aud`. #cite("RFC7517") defines the #dfn[JSON Web Key Set]
(JWKS), `kid` and `kty`. The #dfn[token issuer] is the server named by an HTTPS URL
that signs attestation tokens and publishes its JWKS and #dfn[OpenID Connect]
(OIDC, #cite("OIDC-CORE")) #dfn[discovery document] with the JWKS URL `jwks_uri`
#cite("OIDC-DISCOVERY").

The Confidential Space host is a Google Cloud #dfn[Confidential VM] with processor protection
from the hypervisor under one of three #dfn[hardware models] (K6 in @sec-tee-gcp,
#cite("GCP-CVM-ATTEST")).
AMD Secure Encrypted Virtualization (SEV) encrypts memory per VM. Encrypted State (SEV-ES) adds register
encryption on hypervisor takeover #cite("AMD-SNP-WP"). Intel Trust Domain Extensions
(TDX) isolate a trust domain (TD) VM #cite("INTEL-TDX"). Google’s hypervisor provides
a Trusted Platform Module (#dfn[virtual TPM], #cite("TPM-2.0")) and starts
#dfn[guest firmware] first. The #dfn[Confidential Space image] is Google’s boot operating system. Its #dfn[launcher] starts
one container and requests its tokens.

That container, the #dfn[workload], is the enclave. Its container image, the
#dfn[workload image], is the enclave image. Its #dfn[image digest] is the SHA-256
digest of its manifest. Image configuration labels form the #dfn[launch policy]
limiting operator changes to launcher settings including command and environment.
The attesting module is Google’s attestation service, reached through the launcher.
Its #dfn[attestation token] is the custom OIDC JWT of Table 2, requested for the
workload #cite("GCP-CS-EXTERNAL"). Its authenticated fields are the JOSE header and
the claims set.

Google’s #dfn[pinned key set] holds issuer JWKS keys locally under #rref("TEE-26").
A response is #dfn[fresh] when its #dfn[current age] is below its #dfn[freshness lifetime]
(#cite("RFC9111") §§4.2.1, 4.2.3). An unstated lifetime is zero. The first nonfresh instant marks
#dfn[expiry]. At any instant the set is #dfn[usable] if and only if that instant precedes expiry.
On Nitro, each product’s #dfn[trust state] holds the pinned root. On Google,
it holds the pinned key set, its expiry and the trust decision for the current run.
The #dfn[empty state] applies until the product first forms a set and whenever
it discards a set and fails to replace it.

The holder service’s #dfn[audience policy] pairs permitted verifiers (`domain`,
#mreq("VCQ-REQ-18")) with token recipients. The #dfn[entry audience] is
`parameters.audience`, which h covers. The #dfn[approved audience] is that string
when the policy pairs it with the verifier. A prover is an #dfn[authorized prover]
if the workload authenticates it on the local channel and it belongs to the holder service that
operates or controls the workload’s host.
The #dfn[reserved audiences] are `https://sts.googleapis.com` (Google default #cite("GCP-CS")) and
`https://sts.google.com` (excluded for custom tokens #cite("GCP-CS-EXTERNAL")).

A #dfn[disclosure] is one occurrence of an authenticated member. Identify it by
its root, its path through names, map keys and array positions, its position among
members with the same name in its object, and its value. The root is the protected
header or payload on Nitro and the JOSE header or claims set on Google.
#dfn[Release approval] records the paths and value conditions the holder approves
at `decide` for one presentation or by rule (#mreq("VCQ-ALG-8"), main Table 7).
Its predicate holds for each disclosure the approval covers.

A #dfn[verification context] comprises the request, the entry, x, the implemented configurations,
the instant `now` and the checking product’s trust state for the entry platform. An
#dfn[accepted issuer] is the issuer of a resolved policy row (#msec("sec-alg-policy")).

In each cited zkVM requirement, table or section, substitute the enclave program for the guest program. Apply the rules
with this entry, the suite named by `parameters.cryptosuite`, the evaluation limits
in `parameters.limits`, listed keys and hidden mode. If the entry omits `parameters.limits`,
use the maxima under Table 5.

#table(
  columns: (auto, 1fr),
  table.header([*zkVM rule*], [*Only parts that apply*]),
  [#zreq("ZKVM-6")], [The paragraphs on ordered SELECT and the starting instant of an `xsd:date`],
  [#zreq("ZKVM-7")], [The numbered cases],
  [#zreq("ZKVM-24")], [The predicates G1–G12 on the input and journal],
)

In place of the zkVM rules for termination, publication and errors, #rref("TEE-5"),
`Evaluate` (@sec-tee-prove) and #rref("TEE-14") govern result choice, errors, the order
of refusals and `Attest`.

== Conformance <sec-tee-conformance>

All text is normative except the abstract, status, examples, notes and sections marked
non-normative. The introduction marker ends before @sec-tee-terms.
@sec-tee-trust and Appendix C are normative.
Only uppercase MUST, MUST NOT and MAY carry BCP 14 meanings #cite("RFC2119")
#cite("RFC8174"). Each requirement contains such a keyword and begins with a
bracketed `TEE-<n>` identifier (HTML `req-tee-<n>`).
Conformance requires a product to satisfy every applicable requirement in Table 11
for the method IRI (Internationalized Resource Identifier), entry, statement and
proof representation (#mreq("VCQ-MTH-9")). For a method proof, conformance also
depends on the verification context.

#table(
  columns: (auto, 1fr),
  table.header([*Class*], [*Product and operations*]),
  [E], [E is a proof method entry in the request.],
  [MP], [MP consists of the method proof bytes satisfying #rref("TEE-9") and #rref("TEE-33").],
  [EP], [EP is the measured software in the enclave image.],
  [P], [P is the prover component. It implements `Supports`, `EstablishKey`, `ResultKind`, `EncodeResult`, `DecodeResult`, `Order`, `GraphName`, `Commit`, `Evaluate` and `Prove`.],
  [V], [V is the verifier component. It implements the first five operations listed for P, plus `DecodeTrustList` and `Verify`.],
)

#rid("TEE-2") For every input to each operation of their class, P and V MUST
return an output permitted by its algorithm (@sec-tee-queries and @sec-tee-algorithms),
including applicable vector comparisons.

#rid("TEE-3") P and V MUST each implement at least one configuration
(@sec-tee-configurations). `Supports` MUST fail for every missing configuration.

#rid("TEE-1") For every `Prove` input P MUST return a conforming MP, refuse
(`RESULT_NOT_PROVABLE_ERROR` in Create) or fail (`PROOF_CREATION_ERROR` in Create)
as specified in @sec-tee-prove. The context uses the supplied request, entry and x,
P’s configurations, the return time at `Prove` 6 and the state retained at `Prove` 5.

#rid("TEE-33") MP bytes MUST pass the `Verify` check in the given context.
The same bytes can conform in one context and fail in another that differs in
time, key set or trust decision.

Each vector names the operation, configuration and assumed approved images.
Under #rref("TEE-2"), match its output at its clock for configurations implemented
with those approved images. For unsupported configurations, check that `Supports` fails and
`ResultKind` returns an error. A vector for an algorithm in the main specification
tests this method only through the operations that algorithm calls.
Other outcomes and vectors that end before any call test the calling service.
The same algorithms govern unlisted inputs.

A `Run` vector (@sec-tee-prove) tests P. If the supplied or recorded local answer
arrives within P’s bound, compare the output with that answer. Otherwise expect
failure after the specified number of sends. For an EP vector, compare the status
or exact journal bytes with the vector. Check the specified `Attest` count and
each call’s arguments against #rref("TEE-14"), including failed calls. For a journal,
require the accompanying document to equal the call’s output.

For a CONSTRUCT vector for `Evaluate`, accept any `resultGraph` that satisfies
#mreq("VCQ-PRE-3"), #mreq("VCQ-DOC-1"), #mreq("VCQ-DOC-2") and #mreq("VCQ-DOC-4")
and represents the expected graph R up to blank-node renaming. Require its
`CanonicalResult` to equal the expected canonical N-Quads r. Compare the returned r byte for byte,
then check whether k is present as expected and, if present, whether its bytes match.
For a successful `Prove`, compare the intermediate bytes with the specified bytes.
Check that a V implementing the configuration accepts the resulting MP under
`Verify` with the vector’s context, clocks and state. Compare MP byte for byte
only when the vector supplies the EP answer.

= Data Model <sec-tee-data>

== Declaration <sec-tee-declaration>

*Table 1. Method declaration.* Each pointer incorporates its target’s rule.

#[
#set text(size: 9pt)
#table(
  columns: (auto, 23%, 1fr),
  table.header([*Row*], [*Item*], [*Value*]),
  [#decl("1")], [IRI], [`urn:sparq:vcq:method:tee-attestation:v1`],
  [#decl("2")], [Kind], [The method uses attestation. The proof is the attestation document of the platform named in the entry.],
  [#decl("3")], [Verification], [Anyone with the request, x, MP and the platform anchor can verify while `Verify` 6 (@sec-tee-verify) and the platform’s time conditions hold. These are C2 and C5 on Nitro (@sec-tee-nitro) and K3, K4 and R0 on Google (@sec-tee-gcp). The holder produces MP with an enclave independently of the verifier.],
  [#decl("4")], [Queries], [The method supports SPARQL 1.2 #cite("SPARQL12-QUERY") SELECT, ASK and CONSTRUCT over the default graph with simple entailment (@sec-tee-queries).],
  [#decl("5")], [Result kind], [Exact answer (#rref("TEE-4"))],
  [#decl("6")], [Trust], [@sec-tee-trust and @sec-tee-pq],
  [#decl("7")], [Beyond x], [The verifier observes the whole document, the proof length and whether and when a response arrives (@sec-tee-learns, @sec-tee-link).],
  [#decl("8a")], [Compatibility], [EP reads RDF quads (Table 4). The holder service runs all of Obtain Credential Graph (#mreq("VCQ-ISS-1")) on each JSON document. This includes RDF conversion in Verify Proof and Convert Payload (#msec("sec-conversion")). Both conversions use the loader in #msec("sec-issuance-model") with only the two protocol contexts pinned by #mreq("VCQ-DOC-3"). These include `https://www.w3.org/ns/credentials/v2` (digest in #msec("sec-vocab-defs")). On the first other context load (credential or node `@context`, scoped context or `@import`), Obtain Credential Graph raises `CREDENTIAL_NOT_ADMITTED_ERROR`.],
  [#decl("8b")], [Dataset], [Assign `g0`, `g1`, … to whole credentials by ascending document hash. Refuse repeated identity values.],
  [#decl("8c")], [Issuers and modes], [Both suites support only listed keys with hidden signatures.],
  [#decl("8d")], [Credential checks, trust lists, status], [`Supports` rejects every request that asks for any of these.],
  [#decl("8e")], [Limits], [Apply `maxAge`, the evaluation limits, the fixed capacities in zkVM Table 9 and the limits in Table 6, #rref("TEE-23") and #rref("TEE-24").],
  [#decl("9")], [Entry], [The entry carries the measurement in `verificationKey` (48 bytes on Nitro, 32 bytes on Google) and the parameters in Table 5.],
  [#decl("10")], [Result choice], [The approved image’s procedure selects the answer (#rref("TEE-5")).],
  [#decl("11")], [Signed inputs compared], [Compare the measurement, the time, the statement digest (@sec-tee-digest) as user data and h as the document nonce. On Google also compare the audience (K2 in @sec-tee-gcp). Nitro carries the digest in `user_data` and h in `nonce`. Google carries them in that order in the first two elements of `eat_nonce`.],
  [#decl("12")], [Commitment], [#zreq("ZKVM-22"), @sec-tee-shared],
  [#decl("13")], [`proofValue`], [Encode at most 16384 document bytes in at most 21847 characters (@sec-tee-proof).],
  [#decl("14")], [Issuance], [EP recomputes each signed message from the proof configuration and credential graph quads. It tests those quads against #zreq("ZKVM-21") for Convert Payload 4–6. Row 8a governs the JSON. V relies on the issuer premise (@sec-tee-trust).],
  [#decl("15")], [Possession], [Acceptance establishes possession in part. Under A1–A6 (@sec-tee-platforms, @sec-tee-trust), EP received and checked each hidden issuer signature in the guest input under G6 (#zreq("ZKVM-24")). See @sec-tee-binding for limits on timing, forwarding and presenter identification.],
  [#decl("16")], [Entry points], [`Evaluate`, `Prove`, `Verify`, #link(<sec-tee-status>)[Appendix B]],
  [#decl("17")], [Soundness and completeness], [@sec-tee-soundness],
  [#decl("18")], [Early limits], [Row 13, Table 6, #rref("TEE-23"), @sec-tee-limits],
  [—], [Test vectors], [#link(<sec-tee-vectors>)[Appendix A]],
)
]

== Supported queries and results <sec-tee-queries>

#zreq("ZKVM-4") and zkVM Table 2 fix syntax and sizes. #zsec("sec-zkvm-queries")
defines operators and number representations. #zreq("ZKVM-36") handles the datatypes
recognized by #mreq("VCQ-ANS-7"). Comparisons follow its operator rules and
Definition 2 of the main specification.
The image declaration sets the work budgets for #zreq("ZKVM-7") case 7 (#zreq("ZKVM-35")).

#rid("TEE-4") For `ResultKind(request, entry, mode)`, P and V MUST return *exact answer*
for hidden mode with an implemented entry configuration and MUST return *error* otherwise.
Without `inputCommitment`, `Supports` can admit a request offering both hidden and
revealed modes, but `ResultKind` returns an error for revealed mode.

#rid("TEE-5") The result MUST be a SPARQL answer for the query over the input dataset.
The procedure of the entry’s approved image fixes the choice for that dataset and the
evaluation limits, even for absent or rejected guest inputs (#mreq("VCQ-ANS-4")).
Local `Evaluate` uses that procedure. EP MUST use it at #rref("TEE-14") step 2.
#zreq("ZKVM-6") governs SELECT ordering and the meaning of an unordered sequence.
`Evaluate` 5 fixes the canonical result in normal-form bytes.

The closed list of procedure cases under #mreq("VCQ-ANS-6") applies to #rref("TEE-5").
It comprises #zreq("ZKVM-7") cases 1–9, absence of a canonical result and failure
to form one in normal form at `Evaluate` 5. Only case 2 depends on credentials.
All eleven belong to Create 8 (#mreq("VCQ-STM-2")). `Order` failures belong to Create 6.

== Configurations <sec-tee-configurations>

A #dfn[configuration] combines the entry’s platform, credential suite and effective
in-proof hash (#msec("sec-in-proof-hash")). The four configurations (two platforms,
two suites) use only the default
`urn:sparq:vcq:hash:sha-256` (#mreq("VCQ-HASH-2"), #zreq("ZKVM-34")) for policy,
guest request and statement digests and the dataset commitment (#mreq("VCQ-HASH-1"), #zreq("ZKVM-33")).
Independently, h uses SHA-256 (#mreq("VCQ-DOC-9")). Issuer proofs and measurements
follow their own rules. Poseidon2 changes program conditions and verification,
requiring a new method IRI.

=== Platforms <sec-tee-platforms>

#rid("TEE-6") P and V MUST use the entry platform’s seven functions and conditions
with its Table 2 anchor in their own trust state. They MUST treat every identifier
outside Table 2 as unimplemented. Each registration specifies the identifier,
how to obtain and check the anchor, measurement length, time granularity g (milliseconds per document unit),
production launch, local channel, `Attest(userData, nonce)`, the seven functions,
the platform conditions and assurances A1–A5 (@sec-tee-trust). In the functions below, doc
denotes an attestation document.

#table(
  columns: (auto, 1fr),
  table.header([*Function*], [*Result*]),
  [`Parse(bytes)`], [Return the document or report failure.],
  [`Chain(doc, now)`], [Return ok if the signature over the authenticated fields passes the platform’s signature, trust and time checks under the anchor. Otherwise fail.],
  [`Measure(doc)`], [Return the reported measurement or fail if it is missing. In production this is the image measurement.],
  [`UserData(doc)`, `Nonce(doc)`], [Return the byte string passed as `userData` or `nonce`, respectively, in the `Attest` call, or report that it is absent.],
  [`Time(doc)`], [Return the creation time according to the module’s clock.],
  [`Debug(doc)`], [Return false exactly when the document shows an acceptable production launch.],
)

The last five functions read only authenticated fields. Google adds conditions K1–K8
(@sec-tee-gcp) on the document, the entry and `now`. Nitro adds none.
`Time(doc)` and `now` count whole milliseconds since `1970-01-01T00:00:00Z`.
#dfn[Tested age] is `floor(now / g) × g − Time(doc)` in milliseconds.

- *A1.* If `Chain` succeeds, the platform conditions hold and `Measure`, `UserData`
  and `Nonce` return m and byte strings u and v respectively, the attesting module wrote the authenticated
  fields in response to `Attest(u, v)` from an enclave for which the platform reports m.
  The exceptions arise if the producer forges a path or document signature, breaks
  isolation or inserts a key outside the issuer’s authorized signing keys into Google’s
  pinned set. Every way the measured software obtains such evidence counts as a call
  under #rref("TEE-14").
- *A2.* The user data and nonce together hold at least 64 bytes. Within that capacity,
  `UserData` and `Nonce` recover the call arguments unchanged and in order.
- *A3.* `Debug` returns true for every debug launch.
- *A4.* The vendor publishes the trust anchor’s keys. Verification with a copy of those keys
  requires no interaction and no secret.
- *A5.* `Time` returns the signed creation time.

*Table 2. Registered platforms.* See #cite("ZKSPARQL-IMPL") for implementation
differences. `COSE_Sign1` is the single-signature format of CBOR Object Signing
and Encryption (COSE, #cite("RFC9052") §4.2). ES384 uses the Elliptic Curve Digital Signature
Algorithm (ECDSA) with P-384 and SHA-384.

#[
#set text(size: 9pt)
#table(
  columns: (auto, 1fr, 1fr, 1fr, 1fr, auto), inset: 3pt,
  table.header([*Identifier*], [*Document*], [*Measurement*], [*Anchor*], [*Status*], [*g*]),
  [`aws-nitro`], [Nitro `COSE_Sign1`, ES384], [PCR0, 48 bytes], [Pinned G1 root], [Specified and implemented], [1],
  [`gcp-confidential-space`], [Confidential Space JWT, compact JWS, RS256], [Workload image digest, 32 bytes], [The pinned key set of the K1 issuer (@sec-tee-gcp) rotates and has no fixed digest.], [Specified and implemented], [1000],
)
]

The G1 root encoded under the Distinguished Encoding Rules (DER) has SHA-256 digest #cite("FIPS180-4")
#text(size: 9pt)[`641a0321a3e244efe456463195d606317ed7cdcc3c1756e09893f3c68f79bb5b`].

To add a platform, supply a complete row and a section defining its functions.
Keep the existing rows and the method IRI. A changed row requires a new platform
identifier. This includes departures from N1–N4 on Nitro (@sec-tee-nitro).
On Google it includes changes to the token format beyond W1, the algorithm,
the issuer, conditions K1–K8 or the set of models (@sec-tee-gcp). Changing an
algorithm in @sec-tee-algorithms, #rref("TEE-14") or #rref("TEE-15") requires a new
method IRI (#mreq("VCQ-MTH-1")).

*Table 3. Unregistered platforms.* All lack the seven function definitions and A5.
Each proposed field holds D(J) (@sec-tee-digest) followed by the guest request nonce.
On Intel and AMD this fills all 64 bytes, and neither report carries a signed creation time.

#[
#set text(size: 9pt)
#table(
  columns: (22%, 39%, 39%),
  table.header([*Platform and field*], [*Document and measurement*], [*Mapping and outstanding work*]),
  [Intel TDX\ `REPORTDATA`],
  [Intel’s quoting enclave signs the TD quote with its attestation key. The Provisioning Certification Enclave uses the platform’s Provisioning Certification Key to sign a report containing the public attestation key’s hash #cite("INTEL-TDX-GUIDE"). `MRTD` records the initial measurement and `RTMR[0]`–`RTMR[3]` record runtime measurements #cite("INTEL-TDVF").],
  [`Chain` validates the quote with Intel provisioning certification service collateral covering platform status, quoting enclave identity and revocations.],
  [AMD SEV-SNP\ `REPORT_DATA`],
  [Secure Nested Paging adds memory integrity against the hypervisor. A guest `SNP_MSG_REPORT_REQ` yields a report with `MEASUREMENT` #cite("AMD-SNP").],
  [For `SIGNING_KEY` 0 alone, `Chain` validates the report with the legacy Versioned Chip Endorsement Key (VCEK) certificate and its chain to the AMD root. Other `SIGNING_KEY` values and host-initiated requests remain unresolved.],
  [Arm Confidential Compute Architecture (CCA)\ Realm challenge],
  [The CCA token bundles the state token requested by the #dfn[Realm] (an isolated VM environment) with a platform token binding both sets of evidence. The measurement is the Realm’s initial measurement (draft #cite("CCA-TOKEN") §§2–3).],
  [The relying party’s challenge supplies no signed creation time. Choose an attestation model and a path from the platform token to the vendor root.],
)
]

#note[Table 3 makes no security claim. Google’s attestation service signs the creation
time (A5). K6 admits SEV and SEV-ES separately from the SEV-SNP proposal.]

=== Credential suites, issuer policy and signature modes <sec-tee-suites>

Use the suite named in the entry throughout. The #dfn[RDFC suites] from zkVM Table 4 are `eddsa-rdfc-2022` (Ed25519) and `ecdsa-rdfc-2019` (P-256).
#zsec("sec-zkvm-suite-registry") supplies the row key, signed message, document hash,
identity, signature rule (#zreq("ZKVM-29") for Ed25519), policy string
(#zreq("ZKVM-15")) and guest request number. Use the listed-key authorization table
(zkVM Table 5, #zreq("ZKVM-8")) and hidden mode.
Register further suites from zkVM Table 4 here under @sec-tee-platforms.
Open issuers and revealed mode are unsupported. They would require the #zreq("ZKVM-23")
revealed journal of signed messages and the #msec("sec-alg-records") verifier checks.

== Compatibility table <sec-tee-compat>

*Table 4. Credential profiles on both platforms* (#mreq("VCQ-MTH-8"),
#msec("sec-profile-registry"), #cite("ZK-MERKLE-CRYPTOSUITE")). Y means listed keys
and hidden mode. The Code column refers to the components in Table 10. The Fixtures
column covers tests on local structures (Appendix A). The Vector column reports
published vectors for the main specification. For a missing zkVM suite, add its row there before
registering the suite here.

#[
#set text(size: 8.5pt)
#let unsupported = ([No], [No], [None], [None])
#table(
  columns: (34%, 7%, 12%, 15.5%, 7.5%, 24%), inset: 2.5pt,
  table.header([*Profile / identifier*], [*Spec.*], [*Code*], [*Fixtures*], [*Vector*], [*Reason and construction*]),
  [`vcq:DataIntegrityRdfc`\ `eddsa-rdfc-2022`], [Y], [Yes, all Table 10 parts], [Nitro conformance uses a test chain and Google conformance uses test keys. Both also test `TeeAttestation`.], [None], [—],
  [`vcq:DataIntegrityRdfc`\ `ecdsa-rdfc-2019` P-256], [Y], [Partial, shared relation in Nitro handler and Google], [None], [None], [—],
  [`vcq:DataIntegrityRdfc`\ `ecdsa-rdfc-2019` P-384], ..unsupported, [The curve needs a separate zkVM row and EP support for ECDSA P-384/SHA-384.],
  [`vcq:DataIntegrityJcs`\ `eddsa-jcs-2022`], ..unsupported, [The suite uses two JSON Canonicalization Scheme (JCS) hashes (#mreq("VCQ-DOC-12")). EP would parse JSON with fixed contexts to obtain quads.],
  [`vcq:DataIntegritySd`\ `ecdsa-sd-2023`], ..unsupported, [A derived view replaces whole credentials. EP would verify the derived proof under a contained-result relation.],
  [`vcq:DataIntegritySd`\ `bbs-2023`], ..unsupported, [The same view and relation require BBS proof verification.],
  [`vcq:JoseCose`\ `EdDSA`], ..unsupported, [EP would verify Ed25519 over the JWS signing input or COSE signature structure, parse the JSON payload and convert it to RDF with fixed contexts.],
  [`vcq:JoseCose`\ `ES256`], ..unsupported, [Use the EdDSA construction with ECDSA P-256/SHA-256.],
  [`vcq:JoseCose`\ `ES384`], ..unsupported, [Use the EdDSA construction with ECDSA P-384/SHA-384.],
  [`vcq:MerkleRoot`\ `eddsa-sha256-merkle-2026`], ..unsupported, [Register the existing zkVM row here with zkVM Table 11 proof bytes. The tree salt accompanies the signature.],
  [`vcq:MerkleRoot`\ `eddsa-sha256-merkle-salted-2026`], ..unsupported, [Add a zkVM row with the member’s leaf rule and its salts in the guest input.],
  [`vcq:MerkleRoot`\ `schnorr-poseidon2-merkle-2026`], ..unsupported, [Add a zkVM row, Poseidon2 and EP verification of Schnorr signatures under #sig("SIG-1") #cite("ZK-SIGNATURE-ALGORITHMS").],
  [`vcq:MerkleRoot`\ `lms-poseidon2-merkle-2026`], ..unsupported, [Add a zkVM row, Poseidon2 and EP verification of stateful hash signatures (#ssec("sec-sig-hbs")).],
  [`vcq:MerkleRoot`\ `mldsa44-sha256-merkle-2026`], ..unsupported, [Add a zkVM row that recomputes leaves and root under the original SHA-256 profile with the base key profile and XML Schema timezones. EP would verify ML-DSA-44. Legacy #enc("ENC-4") literal keys can yield different leaves from `eddsa-sha256-merkle-2026` (#cite("ZK-TERM-ENCODINGS") vector A.2).],
  [`vcq:MerkleRoot`\ `schnorr-poseidon2-merkle-pos-2026`], ..unsupported, [Add a zkVM row and recompute every root, including the index, from all quads.],
  [`vcq:Columns`\ `schnorr-poseidon2-columns-v1`], ..unsupported, [Add a zkVM row. EP would recompute the #cite("ZK-COLUMNAR-CREDENTIALS") message from all quads and verify #sig("SIG-1").],
  [Reserved / `vcq:VcSdJwt`], ..unsupported, [This reserved IRI lacks a conversion. Define the main profile first.],
  [Reserved / `vcq:SdJwtVc`], ..unsupported, [This reserved IRI lacks a conversion. Define the main profile first.],
)
]

== Proof method entry <sec-tee-entry>

#rid("TEE-7") On Nitro, `verificationKey` MUST be the 48 bytes of PCR0
(#cite("NITRO-EIF"), Table 7). `nitro-cli build-enclave` reports PCR0, which
excludes metadata and the file signature. On Google, the key MUST be the 32-byte
SHA-256 digest of the launched image’s single-platform manifest #cite("OCI-IMAGE").
Use the manifest even for an indexed image. Encode the measurement directly under
#mreq("VCQ-DOC-8"). Each request allows one entry per method IRI (#mreq("VCQ-REQ-14")),
so different measurements require separate requests.

#rid("TEE-8") E MUST supply a JSON `parameters` object with exactly the members
Table 5 requires or permits. Each value MUST meet its row. This excludes `inProofHash`.

An entry is #dfn[well formed] exactly when its parameters satisfy #rref("TEE-8") and its
key has the length required by the platform (Table 1, row 9). `EstablishKey` tests
image approval separately.

*Table 5. Parameters*

#table(
  columns: (auto, auto, 1fr),
  table.header([*Member*], [*Type*], [*Presence and value*]),
  [`platform`], [String], [Supply a platform identifier from Table 2.],
  [`cryptosuite`], [String], [Supply either `eddsa-rdfc-2022` or `ecdsa-rdfc-2019`.],
  [`maxAge`], [Number], [The required integer (1–600000) sets the inclusive ceiling on tested age in milliseconds.],
  [`audience`], [String], [Google requires this member. Other platforms forbid it. The verifier names itself in 1–512 UTF-8 bytes, excluding both reserved audiences. A colon requires a #cite("RFC3986") URI (StringOrURI, #cite("RFC7519") §2).],
  [`limits`], [Object], [This optional member sets the evaluation limits under #zreq("ZKVM-12"). If omitted, every limit takes its maximum value.],
)

== Proof representation <sec-tee-proof>

#rid("TEE-9") MP MUST be a sequence of at most 16384 bytes that the entry platform’s
`Parse` accepts in full. P and V enforce these constraints. Nitro uses CBOR `COSE_Sign1`
(optional tag 18) and Google uses compact JWS (one byte per character).
For n bytes, `proofValue` is `u` followed by `ceil(4n/3)`
characters (#mreq("VCQ-DOC-8")). Encodings need not be unique.

== Statement digest <sec-tee-digest>

#rid("TEE-10") P, V and EP MUST compute the 32-byte #dfn[statement digest] D(J) as

#text(size: 9pt)[`SHA-256(ASCII("sparq:vcq:tee-attestation:journal:v1") || 0x00 || J)`].

The ASCII string and zero byte form a tag distinct from every zkVM digest tag.
The entire #zreq("ZKVM-17") journal follows.
#zreq("ZKVM-23") fixes the expected journal (#mreq("VCQ-STM-6")).

= Algorithms <sec-tee-algorithms>

Under #rref("TEE-2"), apply main Table 7, #msec("sec-operations") and #mreq("VCQ-MTH-2").
Common inputs are the request from Validate Query Request (#msec("sec-alg-validate")),
stored at V, and the selected entry. Unless handled locally, the first failing step ends the
operation. The caller assigns errors (#msec("sec-alg-conventions")). Outer verification denotes Verify Answer Presentation.

== Supports <sec-tee-supports>

`Supports(request, entry)` returns ok, credential-check failure or ordinary failure
(#msec("sec-alg-admit")). Google P also takes the authenticated sender and current
audience policy outside x. Return ordinary failure on the first match in steps 2–12.

+ If any of `holderBinding`, `statusPolicy`, `validityTime` or `earliestCreated` occurs,
  return credential-check failure.
+ The entry is malformed (@sec-tee-entry). Check the key for length only.
+ The product lacks the configuration (#rref("TEE-3")).
+ The issuer policy differs from listed keys.
+ `signatureMode` lacks hidden.
+ No trust requirement names the suite profile, or the request’s `cryptosuite` omits the suite name.
+ The authorization table fails #zreq("ZKVM-8").
+ `inputCommitment` occurs with multiple signature modes.
+ The query fails #zreq("ZKVM-4").
+ `maxPresentationBytes` is zero, or `maxResultSize` is zero for ASK or CONSTRUCT.
+ h is all zero.
+ For Google P alone, the #rref("TEE-27") identity or pair test fails.
+ Return ok.

V reads no holder service state during admission. Holder admission precedes credential selection and `decide`. Step 12 failure sets the
entry aside with `PROOF_METHOD_NOT_ADMITTED_ERROR`.

== DecodeTrustList <sec-tee-decode>

`DecodeTrustList(request, entry, bytes)` always returns an error because trust-list
references are unsupported.

== EstablishKey <sec-tee-key>

After `Supports` succeeds, run `EstablishKey(request, entry)`.

+ Fail if `entry.verificationKey` is all zero.
+ Fail unless an approved image for this platform matches that measurement.
+ Return ok.

Failure gives `VERIFICATION_KEY_MISMATCH_ERROR` in Admit. Create sets the entry aside.

#rid("TEE-11") P and V MUST approve an image only if their operator decides every
measured part conforms to #rref("TEE-5"), #rref("TEE-14"), #rref("TEE-15") and,
on Google, #rref("TEE-22") and #rref("TEE-28"). The operator relies on the source
and a trusted build. P and V MUST take the #zreq("ZKVM-35") declaration from the
publication supplying the image or its source. They MUST take the measurement
from that publication or the operator’s build of the source. P also needs the image.

#rid("TEE-12") P MUST send guest input only to an enclave started in production from
an approved image.

#rid("TEE-20") P MUST send guest input only while the holder service operates or
controls the host and controls the local channel by choosing each endpoint’s software
and the protections. P MUST establish this before sending. P chooses the transport
and trusts networks only for availability.

#table(
  columns: (26%, 1fr),
  table.header([*Boundary*], [*Protection*]),
  [Google], [The channel MUST provide confidentiality, integrity and mutual authentication between P and the workload at the VM’s network port.],
  [Nitro, when P runs off the parent instance], [The channel MUST provide confidentiality and integrity at least to the parent. It MUST authenticate P and the software terminating protection on the parent or in the enclave to each other.],
  [Holder service machine], [P MUST run the service’s `Order`, `Commit` and `Evaluate` here and keep their inputs and outputs on this machine before `decide`.],
  [Remote `Prove`], [P’s local part MUST run steps 1–2 on the holder service machine. On refusal or failure, send nothing. Otherwise it MUST establish a confidential, integrity-protected connection with mutual authentication between the holder service and remote P or fail `Prove` without sending. It MUST send all arguments (including the witness and approval), guest input and expected journal over that connection. Remote P runs steps 3–8.],
)

At Create 12, a failed connection to a reachable prover gives `PROOF_CREATION_ERROR`.
An unreachable prover gives `BACKEND_UNAVAILABLE_ERROR`.

== Order, GraphName, Commit, EncodeResult and DecodeResult <sec-tee-shared>

#rid("TEE-13") P and V MUST use #zsec("sec-zkvm-statement") for `EncodeResult` and
`DecodeResult` with #zreq("ZKVM-32") normal form, the three-step guest request (nonce h),
#zreq("ZKVM-16") digest and #zreq("ZKVM-23") expected journal. V derives the guest request
and journal from x, which represents credentials and salt only through k. P MUST also compute
`GraphName` (#zreq("ZKVM-20")), blank-node labels (#zreq("ZKVM-30")), guest input
(#zreq("ZKVM-18")), the result-limits test, `Order` and `Commit` as specified below.

#rid("TEE-21") P MUST apply #zreq("ZKVM-19") and Table 1 row 8b in
`Order(request, entry, mode, credentials)`. Mode comes from #msec("sec-alg-dataset")
step 2. Supply each admitted credential with its graph and issuer record from
Obtain Credential Graph and its private proof configuration, which the holder
service derives from the secured credential
(#zsec("sec-zkvm-order")). Apply #zreq("ZKVM-9"),
#zreq("ZKVM-21") and suite rules including #zreq("ZKVM-29"). Reject fractional seconds
in `created`, repeated identities (#mreq("VCQ-DAT-5")) and signed messages that differ
from recomputation on the converted graph with lowercase language tags.
Return C or fail (`CREDENTIAL_NOT_ADMITTED_ERROR`). EP independently checks G1’s
lowercase condition, G4 and G7.

`Commit(request, entry, policy, mode, C, salt)` takes the resolved policy and C with
issuer records. It returns k (32 bytes) or failure.

+ Fail unless the mode is hidden.
+ Require exactly 32 bytes of salt, at least one of which is nonzero.
+ Read the policy’s listed-key table under zkVM Table 5. Fail if it violates #zreq("ZKVM-8").
+ Return the result of #zreq("ZKVM-22") on that table, hidden mode, the entry’s suite
  and limits, the salt and C.

Sample the presentation salt under #zreq("ZKVM-28"). An agreed salt can fail step 2.

Use the dataset text and issuance link of #zsec("sec-zkvm-dataset").
Under #mreq("VCQ-STM-3") and #zsec("sec-zkvm-commit"),
k commits to ordered canonical N-Quads of each document and proof configuration through
their SHA-256 hashes. It excludes issuer signatures and original JSON. With identical credentials,
salt, suite, authorization table, limits and effective hash, k equals the zkVM method’s
hidden-mode commitment. One agreed request that allows only hidden mode can carry
entries for both methods. The commitment of the full-disclosure method
#cite("ZKSPARQL-DISCLOSURE") equals k under the zkVM commitment conditions.
Disclosed mode requires a separate agreed request.

Under #mreq("VCQ-MTH-10"), `EncodeResult` errors cause `RESULT_NOT_PROVABLE_ERROR`
at `Evaluate` 5 and failure at `Verify` 4. At `Prove` 2 they cause refusal during
reevaluation and failure when forming the expected journal. Outer errors follow
#rref("TEE-1") and @sec-tee-verify.

== Evaluate and Prove <sec-tee-prove>

Obtain the salt for Create 9 before Create 8 and reuse it through `Prove`.
At Create 8, `Evaluate` runs locally without an enclave or a call to `Attest`.
An error ends Create at step 8. Otherwise Create tests the answer R before step 9.
For an agreed commitment, Create 9 raises `INPUT_COMMITMENT_MISMATCH_ERROR` when k is absent or differs from
that commitment. `decide` uses R. The statement and presentation use the
returned form. Only `Prove` at Create 12 sends guest input to EP.

*Evaluate.* Take the request, the entry, the resolved policy from Create 5, the mode
and the witness. The witness consists of C with the graphs, proof configurations,
issuer records and issuer signatures, together with the salt. On Google, also take
the additional inputs to `Supports`. Before consent, return R, its canonical `form`,
the bytes r of that form and the optional commitment k, or report a refusal
(`RESULT_NOT_PROVABLE_ERROR`) or a failure (`PROOF_CREATION_ERROR`).

+ First refuse if the query passes #zreq("ZKVM-4") and #zreq("ZKVM-7") case 2 holds.
  Fail unless the mode is hidden and both `Supports` (including Google’s extra inputs)
  and `EstablishKey` succeed.
+ Form records in C order with hidden proof bytes under zkVM Tables 10 and 11.
  Derive the canonical N-Quads of the document and configuration from the graph
  and proof configuration alone (#zsec("sec-zkvm-prove"), `Evaluate` 3). Fail on any error.
+ Let T be the authorization table from `Commit` 3, sorted in ascending order
  of verification method IRI.
  Count UTF-8 bytes and lines in the canonical strings from step 2. Fail unless the records and T pass G3–G5, G7, G8,
  G10 and the suite signature check G6. For G7, parse the verification method URL
  from the proof configuration without a base. A parse failure or validation error fails G7.
+ Run the procedure in #rref("TEE-5") locally on the graph of C’s dataset text
  with the entry’s limits to obtain R.
  Refuse for #zreq("ZKVM-7") cases 2–9 or if no canonical result exists (Create 8).
  Fail on other evaluation errors.
+ Choose a canonical form f₀ for R (#msec("sec-canonical-result")). Preserve the
  procedure’s order for ties in canonical row order. Let r₀ be the bytes of f₀.
  In #zreq("ZKVM-7") case 1, f is r₀. Encode r₀ with `EncodeResult` and
  decode the output with `DecodeResult` to obtain r. Pass the request and entry to
  both operations. Apply the result-limits test to both r₀ and r.
  Refuse under case 1 for a limit failure in the result-limits test, `EncodeResult`
  or `DecodeResult`. This includes exceeding `canonHashCalls` or `canonPermutationSteps`.
  Refuse under the separate normal-form case for any other failure of the test
  or either operation, or if r falls outside #zreq("ZKVM-32") normal form.
  For SELECT and ASK, choose `form` with canonical bytes r.
  For CONSTRUCT, set `form` to f₀, a valid `resultGraph` for presenting R under
  @sec-tee-conformance, with r₀ equal to r.
+ Let k be `Commit(request, entry, policy, mode, C, salt)`. If `Commit` fails,
  leave k absent.
+ Return R, `form`, r and, if present, k.

*Run.* Take the entry and the guest input. On Google, also take the request
`domain` and the approved audience. Private framing carries the #zreq("ZKVM-18")
word encoding unchanged. EP applies its tests, including G3, to the encoded strings
as received.

+ Select an enclave satisfying #rref("TEE-12") and #rref("TEE-20") for the approved
  entry measurement. Start it if needed. Fail if unavailable.
+ On Google perform the pre-send check of #rref("TEE-27").
+ Send the guest input over the local channel. On Google, include the approved
  audience and the entry audience. Fail unless the answer arrives within P’s run bound.
+ Return the EP answer unchanged.

*Prove.* Take the request, the entry, x, the same witness as `Evaluate` and the release
approval from Create 11. Create sets `x.result` to the canonical result of the `form`
returned by `Evaluate`. Use one unchanged approval solely for this call, including
retries. On Google, keep the authenticated sender’s identity and the current audience
policy on the holder service machine. Bind the identity to this delivery on receipt.
If the policy drops the verifier and audience pair between step 2 and the transfer
to a remote P, still transfer under #rref("TEE-20"). While the pair is absent,
`Run` 2 blocks every send to the workload, including retries.

+ Refuse if the first test of `Evaluate` 1 holds. Fail unless
  `x.signatureMode` is hidden and, on Google, this delivery has an authenticated sender.
  Repeat the rest of `Evaluate` 1 and steps 2–3 using `x.policy` and, on Google,
  the sender and the current policy. Any error in these repeated checks, including a
  withdrawn audience pair, causes failure before any step 2 refusal.
+ Build the guest request from the request, the entry, hidden mode and T. Combine
  it with the records from step 1 in C order and the salt to form the guest input.
  Fail if formation fails or the input violates #zreq("ZKVM-18").
  Repeat `Evaluate` 4–5 on these inputs. Propagate any failure or refusal. Fail if
  `x.result` differs from the canonical result of the `form` chosen in `Evaluate` 5.
  Form the expected journal from the request, the entry and x or fail.
  Send nothing to the enclave or to a remote P before this step succeeds.
+ Call `Run` on the entry and guest input. On Google also pass the request `domain`
  and supply `parameters.audience` as the approved audience. Refuse on `not provable`.
  Fail on `rejected` or run failure.
+ Fail if the returned journal J differs from the expected bytes, including the
  result member. Also fail if release approval is missing or if #rref("TEE-37")
  or Google’s #rref("TEE-32") fails.
+ Form and retain the platform’s trust state (on Google, #rref("TEE-34")), then read
  P’s clock. Let a be the check of `Verify` on the returned document with the request,
  the entry, x, P’s configurations, the clock reading as `now` and the retained state.
  If a succeeds on Nitro, retain the C5 path for which the earliest expiry among
  the root and path certificates is latest. Break ties by the first sequence of
  certificate positions in `cabundle`.
+ Only if a succeeds, read P’s clock again for the return time `now₂` in milliseconds.
  Let b succeed exactly when `Verify` 6 and the platform’s time checks pass at `now₂`.
  On Nitro, check the validity of the root and the retained path under C2 and C5,
  converting `now₂` to seconds under #rref("TEE-17"). On Google, apply K3, K4 and R0
  with the retained set, expiry and trust decision. Use #rref("TEE-25") to convert
  `now₂` to seconds for K3 and K4.
+ If a and b succeed, return the document bytes.
+ If a or b fails after the first answer, repeat steps 3–7 once. If either check
  fails after the second answer, fail.

== The conditions on an enclave program <sec-tee-relation>

#rid("TEE-14") EP MUST enforce the following call and response rules throughout
measured software. Each `Attest` call MUST correspond to one guest input received
over the local channel and one J satisfying #zreq("ZKVM-24") G1–G10 and G12 with a registered guest suite
and hidden mode. For queries passing #zreq("ZKVM-4"), also require G11 and exclude
every #zreq("ZKVM-7") case. EP MUST pass exactly D(J) and the guest request nonce and MUST call
`Attest` at most once per receipt.

For queries passing #zreq("ZKVM-4"), EP MUST decide in order.

+ Check G1–G5, G7, G8, G10, the suite, the mode, each signature under G6 and,
  on Google, #rref("TEE-28"). Compute k under #zreq("ZKVM-22") using C, the salt
  and the guest request values. Compare k with any agreed commitment. Return
  `rejected` on any failure or mismatch.
+ Evaluate under #rref("TEE-5") including `Evaluate` 5. Return `not provable` on
  any closed case (@sec-tee-queries). A CONSTRUCT result lacks a canonical result
  if empty or otherwise unrepresentable by `resultGraph`.
+ Form the G12 journal J with k, an empty signed-message list (G6, G9) and the
  result member produced by applying `EncodeResult` to r from `Evaluate` 5.
  Call `Attest`. Return J and the resulting document on success or `rejected`
  if the call fails.

#rid("TEE-15") EP MUST keep the records, the salt and everything derived from them
inside the enclave. The only exceptions are the journal, the user data and the
refusal status. EP MUST return only J and the document or the refusal status alone.
On Nitro, EP MUST leave `public_key` absent.

== Platform aws-nitro <sec-tee-nitro>

For #rref("TEE-6"), `Attest` is an NSM attestation request #cite("NITRO-NSM").
The hypervisor carries the last hop over the socket between the parent and enclave
(vsock). Enabling debug mode or the console in `nitro-cli run-enclave` launches the
enclave in debug mode with all PCRs set to zero. Otherwise the enclave starts in
production mode #cite("NITRO-ENCLAVES"). The authenticated fields are the protected header and payload.

#rid("TEE-16") P and V MUST return a document from `Parse(bytes)` exactly when N1–N4
hold. Otherwise return failure (#cite("RFC9052") §§3, 3.1 as profiled by #cite("NITRO-VALIDATION")).
Consume exactly one CBOR item without trailing bytes in each of the input,
protected header contents and payload contents.

- *N1.* The input has at most 16384 bytes.
- *N2.* The `COSE_Sign1` array is bare or tagged 18. Its four elements, in order,
  are a protected header byte string, an empty unprotected map, a payload byte
  string and a signature byte string.
- *N3.* The protected header contains a map with a single entry that maps the
  integer 1 to the integer −35 (ES384, #cite("RFC9053")).
- *N4.* The payload contains a map with only the text keys in Table 6. Each key occurs
  at most once. Require each listed mandatory key and enforce every Table 6 value rule.

*Table 6. Nitro payload.* `Chain` tests certificate roles.

#table(
  columns: (auto, auto, 1fr),
  table.header([*Key*], [*Presence*], [*Value*]),
  [`module_id`], [Required], [A text string identifies the enclave.],
  [`timestamp`], [Required], [An unsigned integer below $2^64$ gives `Time(doc)`.],
  [`digest`], [Required], [The value is the text string `SHA384`.],
  [`pcrs`], [Required], [The map has at most 32 entries. Each key is a unique unsigned integer below 32. Each value is a byte string of 32, 48 or 64 bytes.],
  [`certificate`], [Required], [The byte string is the DER encoding of an X.509 certificate in 1–1024 bytes.],
  [`cabundle`], [Required], [The array contains 1–8 byte strings of 1–1024 bytes each. Each is the DER encoding of an X.509 certificate.],
  [`user_data`,\ `nonce`,\ `public_key`], [Optional], [Each value is null or a byte string of at most 1024 bytes. A null value counts as absent.],
)

For #rref("TEE-6"), `UserData` and `Nonce` read `user_data` and `nonce` respectively. `Measure` reads
only `pcrs` index 0 and fails if missing. `Debug` is true for an all-zero PCR0.

*Table 7. Nitro PCRs* #cite("NITRO-ENCLAVES") #cite("NITRO-EIF")

#table(
  columns: (auto, 1fr),
  table.header([*Index*], [*Digest of*]),
  [0], [Measured section data and header flags in `fold(flags)`],
  [1, 2], [Kernel and bootstrap (1), application (2)],
  [3], [The Identity and Access Management (IAM) role of the parent instance (its identity for AWS service calls)],
  [4], [AWS parent instance ID],
  [6], [File through the defined extent including metadata if `PCIE` is set],
  [8], [Image signing certificate if signed],
)

#rid("TEE-17") P and V MUST return ok from `Chain(doc, now)` exactly when C1–C6 hold,
and return failure otherwise. Convert the creation time and the current time to
whole seconds using `t = floor(Time(doc)/1000)` and `n = floor(now/1000)`.
The endpoints of each validity interval are inclusive.

- *C1.* The first `cabundle` member matches the pinned root’s DER encoding byte for byte.
- *C2.* The pinned root is valid at t and n.
- *C3.* Every bundle member, even unused, has basic constraints asserting certification
  authority (CA) and a key usage extension including `keyCertSign`.
- *C4.* The signer `certificate` is an end entity. Any basic constraints leave CA unset.
  Any key usage includes `digitalSignature`.
- *C5.* One path from the pinned root to the signer validates at both t and n. Intermediate
  certificates come from later bundle members in any order, each at most once.
- *C6.* The signer’s subject public key is a P-384 point. The 96-byte signature
  contains the signature values r and s in that order, each encoded in 48 bytes
  in big-endian order. Verify ECDSA with SHA-384 #cite("FIPS186-5") over the shortest
  definite-length CBOR encoding of a four-element array (#cite("RFC9052") §4.4).
  Its elements, in order, are the text `Signature1`, the received protected header
  byte string, an empty byte string and the received payload byte string.

For C5, use #cite("RFC5280") §6. Check each path certificate’s ECDSA P-384/SHA-384
signature, validity and issuer match to the parent’s subject. Check superior basic
constraints, path length and name constraints. Omit revocation status and revocation lists (§6.1.3) and
certificate policy processing (§6.1). Ignore noncritical policies and reject critical ones.
The only permitted critical extensions are key usage, subject alternative name, basic constraints,
name constraints, revocation list distribution points and extended key usage.
Accept any well-formed extended key usage regardless of purpose (departure from §4.2.1.12).
Unused members undergo only C3, without validity testing.

#rid("TEE-18") P and V MUST each hold the pinned root in their own configuration.
On loading it they MUST verify that its DER SHA-256 digest equals the value in @sec-tee-platforms.

== Platform gcp-confidential-space <sec-tee-gcp>

An #dfn[eligible production launch] reports `dbgstat` equal to `disabled-since-boot` and
`STABLE` among Confidential Space image support attributes #cite("GCP-CS").
The #dfn[report producers] measure boot and sign hardware evidence.
They are the guest firmware and virtual TPM on SEV (assumed also on SEV-ES)
and the TDX module and Intel quoting enclave on TDX
#cite("GCP-CS-SECURITY") #cite("GCP-CVM-ATTEST").

#rid("TEE-22") After #rref("TEE-28") succeeds, EP MUST implement `Attest(userData, nonce)`
by HTTP `POST` to `/v1/token` on `/run/container_launcher/teeserver.sock`
#cite("GCP-CS-EXTERNAL"). The JSON body is an object with exactly three members.

#table(
  columns: (auto, 1fr),
  table.header([*Member*], [*Value*]),
  [`audience`], [Use the approved audience string.],
  [`token_type`], [Use the string `OIDC`.],
  [`nonces`], [Supply an array containing the user data followed by the nonce. Encode each as a string of 64 lowercase hexadecimal digits in byte order.],
)

#rid("TEE-27") P MUST hold the holder service’s audience policy. P MUST admit an entry
only if the service authenticates the verifier named by `domain` through the delivery
protocol or an equivalent trusted association and the policy lists (`domain`,
`parameters.audience`). P MUST show the holder the approved audience before `decide`.
Immediately before each workload send, including retries, P MUST recheck that pair
and fail `Run` without sending if it is absent.

#rid("TEE-28") EP MUST accept the approved audience only with guest input from an
authenticated authorized P. EP MUST check that the approved and entry audiences
are nonreserved and identical as Unicode scalar sequences. On any failure EP MUST
return `rejected` before `Attest`.

#rid("TEE-29") P and V MUST restrict workload approval to images with SHA-256 for every
manifest descriptor and a launch policy #cite("GCP-CS-LAUNCH") forbidding command
replacement and the setting of environment variables. If
`tee.launch_policy.allow_cmd_override` is present, require the launcher to read it
as false. If `tee.launch_policy.allow_env_override` is present, require it to name
no variable. For every other launcher setting the policy lets the VM operator choose, the
#rref("TEE-11") decision MUST cover all five requirements named there.

#rid("TEE-30") P MUST exclude every part of the guest input and every value derived
from credential records or salt from VM creation and workload launch settings including machine
metadata, arguments and environment.

*#dfn[JSON decoding].* For #rref("TEE-23")–#rref("TEE-26") and #rref("TEE-32"), decode UTF-8
objects, arrays, strings, numbers, booleans and null under #cite("RFC8259").
Preserve all member occurrences in order and all nulls, including with generic JWT
or JWKS parsers. Compare strings by identical Unicode scalar sequences. Reject
unpaired surrogate escapes.

#rid("TEE-32") P MUST perform the #dfn[release test] below on the actual token under this call’s
approval. On failure or uncertainty, P MUST withhold the token and fail `Prove` 4.

+ Decode the W2 header and claims (#rref("TEE-23")) as JSON. Require both to be JSON objects.
+ Require exactly one `aud` member naming only the approved audience in the form
  specified by K2 (#rref("TEE-25")).
+ Traverse objects and arrays in both roots. Require approval for every disclosure
  at every depth, including repeated names, nulls and unread members.

#rid("TEE-36") P MUST apply this test before returning any token, including replacement
of an expired presentation, and MUST NOT return any withheld token.

*#dfn[JSON reading rule].* Apply this rule only in W3, W4 and #rref("TEE-26").
In each object, count occurrences of each name the step reads. Fail if any such
count exceeds one, even with nulls. Then treat null as absent, including for
`crit`. Check types and required presence before selecting values.

#rid("TEE-23") At P and V, `Parse` MUST succeed exactly when W1–W4 hold. Return decoded
header and claims, signature bytes and received signing input.

- *W1.* The input has at most 16384 bytes.
- *W2.* Require UTF-8 with exactly two periods. Decode the three unpadded base64url
  parts as header, claims and signature in order.
- *W3.* Require a header object with `alg` equal to `RS256`, a string `kid` and no `crit`.
- *W4.* Read the claims object at the levels below. Require `iat`, `nbf` and `exp`.
  Check types when present. A later check fails if a value it requires is absent.
  Only release testing reads other names.

#table(
  columns: (36%, 1fr),
  table.header([*W4 names*], [*Type and meaning*]),
  [`iat`, `nbf`, `exp`], [Each value is a #dfn[whole number], a digits-only JSON number from 0 through $2^64 - 1$. The values give the issue time, start of validity and expiration, respectively, in whole seconds since the epoch.],
  [`iss`, `swname`, `hwmodel`, `dbgstat`], [These strings identify the issuer, software, hardware and debug status, respectively (#cite("RFC9711") §4.2.9).],
  [`secboot`], [A boolean indicates whether secure boot is enabled.],
  [`aud`, `eat_nonce`], [Each is a string or an array of strings. Google documents `aud` as a string.],
  [`submods`], [This object can contain the two objects in the following rows.],
  [`container`], [Within this object, `image_digest` is a string, `cmd_override` is an array of strings and `env_override` is an object.],
  [`confidential_space`], [Within this object, `support_attributes` is an array of strings.],
)

For #rref("TEE-6"), `Time` returns `iat × 1000`. For `Measure`, require
`submods.container.image_digest` to contain the literal prefix `sha256:` followed
by exactly 64 lowercase hexadecimal digits and nothing else. Return the decoded
32 bytes or fail. `Debug` returns false exactly for an
eligible production launch. If `eat_nonce` is an array of exactly two strings of 64 lowercase
hexadecimal digits each, decode the first as `UserData` and the second as `Nonce`. Otherwise both
are absent. Token validation uses only W1–W4, R0–R2, K1–K8 and `Verify` 6–9.
The ID token rules of #cite("OIDC-CORE") do not apply.

#rid("TEE-24") At P and V, `Chain(doc, now)` MUST succeed exactly when R0–R2 hold.
Only R0 depends on time.

- *R0.* The run’s trust state holds the key set formed under #rref("TEE-26"),
  the run trusts that set and `now` precedes its expiry.
- *R1.* The set contains the key identified by header `kid`.
- *R2.* That key’s RSA modulus has 2048–8192 bits inclusive. The token’s RS256
  signature verifies under that key over the received signing input #cite("RFC7515") #cite("RFC7518").

#rid("TEE-25") P and V MUST require K1–K8 of the token, with `n = floor(now/1000)`.

- *K1.* `iss` equals `https://confidentialcomputing.googleapis.com`.
- *K2.* `aud` equals the entry audience or a one-element array containing it.
- *K3.* `exp` exceeds n.
- *K4.* `nbf` is at most n + 60.
- *K5.* `swname` equals `CONFIDENTIAL_SPACE`.
- *K6.* `hwmodel` is `GCP_AMD_SEV`, `GCP_AMD_SEV_ES` or `GCP_INTEL_TDX`.
- *K7.* `secboot` is true.
- *K8.* Under `submods.container`, any `cmd_override` is an empty array and any
  `env_override` is an empty object.

#rid("TEE-26") P and V MUST each run these steps before their first `Verify` check.
Validate the server’s certificate chain and identity on each HTTPS retrieval
(#cite("OIDC-DISCOVERY") §7.1).

+ Append `/.well-known/openid-configuration` to the issuer URL in K1 and retrieve
  the discovery document at that address. Require a JSON object with `issuer`
  equal to the K1 URL and a string `jwks_uri` beginning with `https://`.
+ Retrieve the JWKS at `jwks_uri`. Require a JSON object whose `keys` member is
  an array of objects. Each key object has a string `kty`. If present, `kid`,
  `alg`, `use`, `n` and `e` are strings.
+ Select as #dfn[candidate keys] exactly those with `kty` equal to `RSA`,
  `alg` absent or equal to `RS256`, and `use` absent or equal to `sig`.
+ Require at least one candidate. For each, require a string `kid` unique among
  candidates and minimal Base64urlUInt encodings of the modulus `n` and public
  exponent `e` (#cite("RFC7518") §§2, 6.3.1).
+ Require the JWKS response to be fresh at receipt.
+ Install the candidates as the pinned set with the expiry of the response.

If retrieval or a check fails, keep any set still held after #rref("TEE-34")
has applied its discard rule. Until the first successful retrieval, the component
holds no set.

#rid("TEE-34") P and V MUST prepare state before each `Verify` and each `Prove` 5,
including repetitions, in this order. The #dfn[preparation time] is the component’s clock reading before step 1.

+ If the set is absent or unusable at preparation time, the component MUST
  discard it and run #rref("TEE-26").
  If #rref("TEE-26") fails, the trust state is empty.
+ Otherwise the component MAY read the proof’s `kid` under W1–W3 alone.
  Only if that reading yields a string absent from the held set’s identifiers
  MAY it run #rref("TEE-26").
  If #rref("TEE-26") fails, keep that set with its original expiry.

Under #rref("TEE-34"), P and V MUST NOT invoke #rref("TEE-26") more than once
per run and MUST NOT use any key absent from a newly installed set.
Record the surviving set’s expiry, if any, then decide trust under
#rref("TEE-31"). R0 compares that expiry with the run’s `now`, which the component
reads after preparation.

#rid("TEE-31") After preparation, P and V MUST decide trust once for the held set
alone before the first check. They MUST keep that state unchanged throughout offline
verification. P MUST retain it through `Prove` 6. Withdrawal applies at the next `Verify` or `Prove` 5.
An empty state fails R0. P applies `Prove` 8 and a reachable V fails `Verify`.

== Disclosures of a method proof <sec-tee-disclosures>

Before `decide`, the holder service shows the holder the request details, R,
disclosure kinds and known values, including the measurement, h and any approved
audience (#mreq("VCQ-ALG-8"), #msec("sec-method-selection")). It records approval
at Create 11. `Prove` 4 checks the actual disclosures after `Run`. Create 14
checks the assembled presentation.

#rid("TEE-37") Before returning any MP on either platform, including replacement of an
expired presentation, P MUST check that the approval covers every disclosure and explicitly names every path used outside the inventory.
The #dfn[disclosure inventory] includes all array positions beneath each listed path.

#table(
  columns: (28%, 1fr),
  table.header([*Root*], [*Inventory*]),
  [Nitro protected header], [Integer key `1`],
  [Nitro payload], [`module_id`, `timestamp`, `digest`, `certificate`, `cabundle`, `user_data`, `nonce`, `pcrs` and only indices 0, 1, 2, 3, 4, 6 and 8],
  [Google JOSE header], [`alg`, `kid`],
  [Google claims], [All W4 paths are covered, including `submods`, `submods.container`, `submods.container.image_digest`, `submods.container.cmd_override`, `submods.container.env_override` and each of its members, `submods.confidential_space` and `submods.confidential_space.support_attributes`.],
)

The holder can approve inventory paths by kind. On failure or uncertainty, P MUST withhold
the proof and fail `Prove` 4. The holder service MAY show the holder the withheld
disclosures and seek a new decision at step 11 of a new Create.

#rid("TEE-35") P MUST integrate #rref("TEE-37") into #rref("TEE-32") throughout
the JOSE header and claims at all depths. All other release checks apply regardless
of inventory membership.

== Verify <sec-tee-verify>

#rid("TEE-19") V MUST run `Verify` with the stored request’s entry that passed
`EstablishKey` before transmission, its own clock reading at run start and its own
platform state held fixed throughout the run.

Under #rref("TEE-2"), `Verify` takes the request, entry, x, MP bytes and the verifier
environment from main Table 7. The environment supplies `now()` at
#msec("sec-alg-verify") step 13 and the prepared trust state as local state. The #dfn[check of `Verify`]
consists of steps 1–10 in the given context. Return failure at the first violation.
Outer verification then raises `METHOD_PROOF_ERROR`. P uses the same check under #rref("TEE-1").

+ Require at most 16384 MP bytes.
+ Require the request query to pass #zreq("ZKVM-4").
+ Require a well-formed entry and an implemented configuration. Require `x.request`
  to have digest h and `x.entry` to equal the supplied entry, the request’s sole entry
  whose `method` is the Table 1 IRI. Require `x.policy` to equal the resolved request
  policy, `x.signatureMode` to be hidden, `x.resultKind` to equal
  `ResultKind(request, entry, x.signatureMode)` and `x.revealedRecords` to be empty.
+ Compute the expected journal J from the request, the entry and x or fail.
+ Apply `Parse` to MP to obtain doc. Require `Chain(doc, now)` to succeed and
  all platform conditions to hold.
+ Require the tested age to be between −60000 and `parameters.maxAge` milliseconds,
  inclusive.
+ Require `Measure` to return `entry.verificationKey` and `Debug` to return false.
+ Require `UserData` to return a value equal to D(J).
+ Require `Nonce` to return a value equal to the guest request nonce from step 4.
+ Return ok.

= Security Considerations <sec-tee-security>

This section is non-normative.

@sec-tee-trust is normative under @sec-tee-conformance.
Under #mreq("VCQ-MTH-6"), conclusions relying on tested or assumed premises are conditional.

== What the verifier has to trust <sec-tee-trust>

Assume A1–A5 on every admitted model, except for the tested A4 comparison in Table 9.
Trust each vendor for these properties, isolation
from the host operator and cotenants including side channels, and the module’s UTC clock.
On Nitro, trust AWS to protect all root and subordinate private keys. Trust the hypervisor
to isolate enclaves and, with the NSM, report PCR0 and call arguments accurately.
Trust AWS’s debug specifications and root publication.

Trust Google to protect the JWKS private keys. Trust its attestation service to check
evidence for the stated model and measured starts of the operating system and workload before signing
only true claims, including UTC `iat`, unchanged `eat_nonce` values in order and the
requesting workload’s digest. Trust the report producers (@sec-tee-gcp) for launch
accuracy and the AMD or Intel processor for isolation under each model. Trust Google’s
hypervisor, virtual TPM and guest firmware on all models, including the hypervisor
for memory integrity on SEV and SEV-ES. Trust the Confidential Space image and launcher
to start the workload from the configuration and layers matching the manifest digests,
enforce policy, preserve request strings and
prevent inspection of production workloads.

Trust both HTTPS origins to serve Google’s keys. Trust the validation of server
certificate chains and identities, the accepted certification authorities, the
integrity of the held copy, preparation under #rref("TEE-34") and Google’s continued
authorization of each key for signing throughout its use.

Trust the operator’s approval under #rref("TEE-11") and, on Google, #rref("TEE-29").
Assume the measured software matching the entry meets every program requirement
covered by that approval. Its correctness is unproved. The #dfn[measurement assumption]
covers #rref("TEE-5") and #rref("TEE-14") alone.
Under the #dfn[issuer premise] (#zsec("sec-zkvm-trust")), each accepted issuer
signs the graph and proof configuration only from a secured credential that passes
#mreq("VCQ-ISS-1"). This check yields the issuer record. It uses the entry suite’s profile,
the key in the authorization row as `keyFor` and the contexts in Table 1, row 8a.
Trust the issuer for the content used and the verifier’s own service for the
checks in the main specification and the UTC clock.

Under #msec("sec-premises"), assume SHA-256 is collision resistant (CR-SHA256)
and each suite’s signatures are unforgeable under chosen-message attacks (EUF-CMA).
For Nitro, assume SHA-384 is collision resistant for PCR0 (CR-SHA384) and the
discrete logarithm problem on P-384 is hard for ECDSA (DL-P384). For Google,
this method also assumes that RS256 signatures are unforgeable.

- *A6 (assumed).* The SA1 arguments (#zsec("sec-zkvm-assumptions")) deriving S1–S4
  (#msec("sec-statement")) from G1–G12 and establishing injective encodings hold
  as applied here. The canonical N-Quads of the request determine the entry
  and the resolved policy (#mreq("VCQ-REQ-14"), #mreq("VCQ-DOC-12"), #msec("sec-alg-policy")).
- *A7 (assumed).* EP releases data only as #rref("TEE-15") permits. Isolation covers
  side channels. Connections provide the confidentiality, integrity and authentication
  required by #rref("TEE-20") while carrying guest input or `Prove` arguments.
  Under RF-SHA256 (SHA-256 modeled as a random function), assume k hides the data
  when the holder service independently samples the salt under the first rule of
  #zreq("ZKVM-28"), keeps it secret and uses it for one commitment only.
- *A8 (assumed).* The verifier service’s challenge store satisfies STORE
  (#msec("prem-store")). It enforces single use atomically across all instances.
- *A9 (tested in part, otherwise assumed).* The seven functions, the platform
  conditions, the expected journal derived from the main specification’s documents
  and the comparisons in outer verification steps 3 and 5 are correct. Testing covers
  only the checks listed in Appendix A for the Nitro `eddsa-rdfc-2022` test chain.
  Assume the remainder, including N2, N3, the N4 check on `digest`, untested C5 paths,
  the digest and journal comparisons for the main specification’s documents, all
  P-256 checks and all genuine Google tokens.
- *A10 (assumed).* The completeness argument #cite("ZKSPARQL-SECURITY") and T1–T5 in
  @sec-tee-soundness hold for each covered run.
- *A11 (assumed).* For #mreq("VCQ-STM-1"), take any Table 9 configuration, adversary
  under #msec("sec-adversaries") and stored request with m authorization rows.
  The adversary freely chooses the presentation. E is the event that
  outer verification returns `verified` true for this method without any witness w
  satisfying the statement relation ℛ(x,w) (#msec("sec-statement")). Given A2, A3,
  A5, A6, A9 and the issuer and measurement premises, assume the following bound.
  The first four terms are probabilities of the adversary’s actions in this experiment.

  $ Pr[E] <= epsilon_"att" + epsilon_"iso" + epsilon_"key" + epsilon_"CR" + m dot epsilon_"EUF". $

  #table(
    columns: (auto, 1fr),
    table.header([*Term*], [*What it covers in the same experiment*]),
    [ε#sub[att]], [Forgery of a path or document signature],
    [ε#sub[iso]], [Breaking enclave isolation],
    [ε#sub[key]], [Inserting an unauthorized key as in A1 (zero on Nitro)],
    [ε#sub[CR]], [Finding a SHA-256 collision or a SHA-384 collision for Nitro PCR0],
    [ε#sub[EUF]], [The adversary’s advantage in forging a suite signature under one issuer key (EUF-CMA)],
  )

  No term has a numerical estimate.

== Soundness and completeness <sec-tee-soundness>

This section is non-normative.

Under A1–A6, A9, A11 and the stated trust and cryptographic premises, classical acceptance
implies a witness satisfying S1–S4 within the assumed bound, with each matched triple
attributable to some listed issuer and a specific issuer assured by listing only its keys
#cite("ZKSPARQL-SECURITY").

Assume P and V pass `Supports` and `EstablishKey` in hidden mode for one implemented
configuration (#mreq("VCQ-REQ-15")), ℛ(x,w) holds and C is eligible, ordered and within
capacities. Assume `x.result` is canonical under `Evaluate` 5 for #rref("TEE-5") outside
the closed cases and `x.inputCommitment` equals any agreed value.
Each document from `Run` is a #dfn[candidate]. Let doc be the first candidate
if it passes `Prove` 5–6, otherwise the second.

#table(
  columns: (auto, 1fr),
  table.header([*Premise*], [*Evidence conditions*]),
  [T1], [Each run has access to an enclave under #rref("TEE-12") and #rref("TEE-20"). The enclave satisfies #rref("TEE-5"), #rref("TEE-14") and, on Google, #rref("TEE-22") and #rref("TEE-28"). `Attest` succeeds and the answer arrives in time. Local evaluation under #rref("TEE-5") completes within the limits. Any required protected connection to a remote prover is available. On Google, the holder service has authenticated the verifier and retains the audience pair from admission through the last send.],
  [T2], [Each candidate satisfies A2 and A5 and passes #rref("TEE-37") under the release approval. `UserData`, `Nonce` and `Measure` return D(J), h and `entry.verificationKey` respectively. `Debug` returns false. On Nitro it satisfies N1–N4, C1, C3, C4, C6 and the parts of C5 independent of time. On Google it satisfies W1–W4, K1, K2, K5–K8 and #rref("TEE-32").],
  [T3], [At both of P’s clock readings, doc passes `Verify` 6.],
  [T4], [At V’s clock reading, doc passes `Verify` 6.],
  [T5], [On Nitro, the root and one qualifying path are valid at doc’s creation and at P’s first reading. The root and the retained path are valid at P’s second reading and at V’s reading. On Google, K3–K4 and R0–R2 hold at all three readings. P uses the state it prepares and retains. V prepares its own state independently.],
)

Under A10 and these conditions, `Prove` returns doc accepted by `Verify`, and `Evaluate`
yields `form` with canonical result `x.result` and k = `x.inputCommitment` for an accepted
presentation given #mreq("VCQ-STM-2") approval, available services, in-window outer
verification step 5 and Accept, and confirmed storage with unused challenge
#cite("ZKSPARQL-SECURITY").

== Binding, freshness and possession <sec-tee-binding>

This section is non-normative.

Under A6 and CR-SHA256 one accepted proof fixes one statement, including an injectively
encoded normal-form canonical result for fixed request and entry, while several proofs
can serve that statement #cite("ZKSPARQL-SECURITY").

*Table 8. Statement fields* (#mreq("VCQ-STM-4")). Step numbers refer to `Verify`.

#table(
  columns: (auto, 1fr),
  table.header([*Field*], [*Fixing input or comparison*]),
  [`request`], [Step 3 checks h, the digest of canonical N-Quads. Step 9 checks h as the nonce. The guest request digest covers h and the query text.],
  [`entry`], [Step 3 checks the sole method entry, including its key and JCS parameters (#mreq("VCQ-STM-5")). The measurement selects the program and the platform selects the parser and chain. The policy digest covers the suite and limits. `maxAge` bounds age and K2 checks `audience`. SHA-256 is fixed.],
  [`policy`], [Step 3 checks the resolved policy, including each key’s profiles. The policy digest covers the selected rows in sorted order.],
  [`inputCommitment`], [The journal carries k, checked against any agreed value.],
  [`result`], [The journal’s result member fixes the result in normal form.],
  [`signatureMode`], [Step 3 requires hidden mode.],
  [`revealedRecords`], [Step 3 requires the empty sequence.],
  [`resultKind`], [Step 3 requires an exact answer.],
)

The method supports only `vcq:freshProof`, which lies outside x (#msec("sec-reuse"), #mreq("VCQ-PRE-11")).
h covers any request `reuseMode` list.

Under A6 and CR-SHA256, k binds the policy inputs, salt and ordered committed data
of @sec-tee-shared #cite("ZKSPARQL-SECURITY").

Evidence can verify repeatedly within age and validity limits, while the separate request
window and A8 store restrict acceptance to once for the bound challenge
#cite("ZKSPARQL-SECURITY").

Except for guessing h and soundness exceptions, approved software obtained evidence
after h became available on a witness including the checked hidden signatures, with no
credential receipt or last-possession date and no authenticated presenter, so forwarding
remains possible #cite("ZKSPARQL-SECURITY").

The age check permits a timestamp up to 60000 ms ahead of rounded verifier time and Google
rounding reduces measured age by up to 999 ms, so some time failures can clear on a later
verification #cite("ZKSPARQL-SECURITY").

== Resource exhaustion <sec-tee-limits>

This section is non-normative.

Proof length is checked first, but an invalid proof can still incur journal work, and only
the holder and enclave apply the full result-limits test #cite("ZKSPARQL-SECURITY").

== Key and image handling <sec-tee-keys>

This section is non-normative.

A change in measurement calls for a new approved entry, while changes outside measurement
coverage can leave evidence acceptable #cite("ZKSPARQL-SECURITY").

Google key rotation reaches verification through the prepared set, whose expiry or loss
of trust can prevent acceptance even within `maxAge` #cite("ZKSPARQL-SECURITY").

== Cryptographic agility and lifetime <sec-tee-agility>

This section is non-normative.

Nitro root succession needs a new platform ID, Google key rotation preserves its row,
and a recorded time and outcome support only the original verification under premises
valid for that run #cite("ZKSPARQL-SECURITY").

== Security against classical and quantum adversaries <sec-tee-pq>

This section is non-normative.

*Table 9. Assurance with SHA-256.* The quantum adversary can analyze recordings later
(#msec("sec-adversaries")). A means assumed, F means
fails and T means tested only as indicated. In each cell, the rating precedes
its basis when one is given. For example, “A A1” means assumed under A1. Shared premises follow
#msec("sec-premises"). Report authentication also requires unforgeable attestation.
Shor denotes the attack in #cite("SHOR"). BHT and Grover mark the main glossary’s
quantum collision and search margins respectively. “While bound” means while
statement binding holds.

#[
#set text(size: 8.5pt)
#let panel(nitro) = {
  let platform(aws, google) = if nitro { aws } else { google }
  let ratings(classical, quantum) = (classical, quantum, classical, quantum)
  let both(value) = ratings(value, value)
  table(
    columns: (40%, 15%, 15%, 15%, 15%), inset: 3pt,
    table.header([*Property and basis*], [*Ed25519, classical*], [*Ed25519, quantum*], [*P-256, classical*], [*P-256, quantum*]),
    [Attestation under A1, A2 and A5 with #platform([ES384, DL-P384 and AWS key custody], [RS256 and Google key custody])], ..ratings([A A1], [F Shor]),
    ..platform(
      ([A4 comparison of the public root digest], ..ratings([T], [T comparison])),
      ([Retrieval authenticity with RSA or elliptic curve certificates], ..ratings([A A1], [F Shor])),
    ),
    [Debug reporting under #platform([AWS launch rules], [launcher and support checks])], ..both([A A3]),
    [Public verification under A4, #platform([apart from the root digest comparison], [through discovery and key selection])], ..both([A A4]),
    [Run integrity and memory confidentiality #platform([including side channels], [at the level common to the SEV models])], ..both([A A1, A7]),
    [The witness and input stay private under #rref("TEE-20") through local processing, a protected remote call and #platform([a protected segment and socket], [protected endpoints with #rref("TEE-30") and #rref("TEE-32")])], ..both([A A7]),
    [Issuer authentication under G6 with strict Ed25519 #cite("ED25519-SEC") (DL-Ed25519) or ECDSA P-256 (DL-P256)], ..ratings([A EUF-CMA], [F Shor]),
    [Answer soundness#if not nitro [ including key set authenticity]], ..ratings([A A1–A6, A9, A11], [F Shor]),
    [Completeness under T1–T5], ..both([A A10]),
    [Statement binding with one document per proof under CR-SHA256 (`Verify` 8–9)], ..ratings([A A6], [A A6 BHT]),
    [Commitment binding under CR-SHA256 with #zreq("ZKVM-22") framing], ..ratings([A A6], [A A6 BHT]),
    [Credential hiding under RF-SHA256 with #zreq("ZKVM-28") and #rref("TEE-15")#if not nitro [ plus #rref("TEE-30") and #rref("TEE-32")]], ..ratings([A A7], [A A7 Grover]),
    [Commitment unlinkability with fresh independent salt], ..both([A A7]),
    [Presentation unlinkability with recurring values (#mreq("VCQ-MTH-11"))], ..both([F linkable]),
    [Replay protection per challenge under binding and STORE], ..ratings([Holds, A A8], [Holds while bound, A A8]),
  )
}

#block(sticky: true)[*Panel 1. `aws-nitro`*]

#panel(true)

#block(sticky: true)[*Panel 2. `gcp-confidential-space`*]

#panel(false)
]

All four configurations fail #mreq("VCQ-STM-1") against a quantum adversary and would
need quantum-resistant issuer and attestation signatures and trust anchors for a soundness
claim #cite("ZKSPARQL-SECURITY").

= Privacy Considerations <sec-tee-privacy>

This section is non-normative.

For both suites, platform evidence adds observations beyond the result and commitment.

== What the verifier learns <sec-tee-learns>

This section is non-normative.

The verifier sees the full attestation in cleartext. Nitro reveals the `module_id`,
which includes the parent instance identifier #cite("AWS-KMS-NITRO"), and a
timestamp in milliseconds. It also reveals all reported PCRs, including the
conditional values in Table 7, the short-lived signer certificate, the root and
the intermediate certificates. On either platform, the proof length and whether
and when a response arrives can reflect the work performed. The holder service
can mask errors (#mreq("VCQ-ALG-14")).

Google exposes the JOSE header, including the signing key’s `kid`, and every claim.
The W4 values include times in whole seconds, hardware, software, launch state,
overrides and digests. Additional claims can identify the VM, project, service
accounts, workload configuration, arguments and environment values. For each
attested NVIDIA graphics processing unit (GPU) reported, the token reveals the
`ueid` in the corresponding member of `submods.nvidia_gpu.gpus` and the serial
number of the device certificate #cite("GCP-CS"). Additional paths, including
undocumented claims, require explicit approval under #rref("TEE-37").

== What stays hidden, and on what assumption <sec-tee-hiding>

This section is non-normative.

A #dfn[zero-knowledge proof] guarantees simulation of verifier observations given public
inputs and declared disclosures. This method relies on platform and program
confidentiality. The query determines result disclosure. A single authorization row
identifies the issuer key. The holder service learns the refusal kind.

Subject to result and other observations, A7 protects credential quads, signatures,
count, per-credential authorization row and salt from verifiers without an opening,
with the same secret-salt condition for agreed commitments under either adversary
#cite("ZKSPARQL-SECURITY").

A full-disclosure release sharing k gives its recipient the opening and a link, so
independent salts and commitments are needed for separate releases intended to stay
unlinkable #cite("ZKSPARQL-SECURITY").

== Linkability <sec-tee-link>

This section is non-normative.

For both suites with listed keys and hidden mode (#msec("sec-priv-correlation")),
the request and configuration alone fix #dfn[request-determined] observations for all answering holders.
Each presentation samples #dfn[fresh] observations from a stated distribution.
All others are #dfn[recurring] and can identify a credential or holder. Unlinkability
requires every observation except the result to be request-determined or fresh.

#[
#set text(size: 9pt)
#table(
  columns: (22%, 39%, 39%),
  table.header([*Source*], [*Request-determined*], [*Fresh or recurring*]),
  [Presentation (main Table 3)], [Assume A9 for `requestDigest`, `proof.challenge`, `proof.domain` (outer verification steps 3 and 5) and any `reuseMode`. The values of `proof.proofMethod` and `signatureMode` are request-determined when the request forces them.],
  [The result can recur. Assume `inputCommitment` is fresh only with new A7 salt and no agreed commitment. Otherwise classify it as recurring alongside holder-selected methods or modes, proof length and answer time.],
  [Nitro], [The Ed25519 fixture chain tests PCR0 (`Verify` 7) and the root copy (C1). Otherwise assume A9 for both. Assume A9 for `digest` (N4), `nonce` (`Verify` 9) and the decoded protected header 1 → −35 (N3).],
  [Recurring values include the header encoding, PCR1–4, any PCR6 and PCR8, `module_id`, `timestamp`, signer and intermediate certificates and all remaining document values.],
  [Google], [Assume A9 for the image digest (`Verify` 7), audience (K2), second `eat_nonce` string (`Verify` 9), `alg` (W3), `iss` (K1), `swname` (K5) and `secboot` (K7).],
  [Recurring values include `kid`, `iat`, `nbf`, `exp`, hardware model, debug and support attributes, VM, project, account and workload values, GPU `ueid` and serial number, and every other token value.],
)
]

All four configurations are linkable because recurring platform values can identify
a holder even with freshly salted commitments #cite("ZKSPARQL-SECURITY").

Google can recognize retries and match issuance to a later presentation, and key-serving
origins can correlate retrieval timing and network addresses with an exchange
#cite("ZKSPARQL-SECURITY").

== The holder’s choices <sec-tee-choices>

This section is non-normative.

When choosing a method and reviewing releases, a holder can reduce some links with a
new Nitro parent or a fresh Confidential VM with unrelated project and service accounts
#cite("ZKSPARQL-SECURITY").

== The enclave’s host and third parties <sec-tee-third>

This section is non-normative.

Only holder-operated or controlled hosts fit this method, which leaves plaintext and
decryption endpoints able to read the input and can expose third parties through the
result #cite("ZKSPARQL-SECURITY").

A token may serve as evidence at any service accepting its audience, so the workload
relies on the channel for the holder’s authorization #cite("ZKSPARQL-SECURITY").

Attesting a channel encryption key would change #rref("TEE-14"), #rref("TEE-15") and
Google #rref("TEE-22"), requiring another method IRI.

#set heading(numbering: none)

= Appendix A. Test vectors <sec-tee-vectors>

This section is non-normative.

For #mreq("VCQ-MTH-7") coverage, see the status index and #cite("ZKSPARQL-IMPL") plan. Revision fixtures use implementation structures separately from main-document vectors.

#table(
  columns: (auto, auto, auto, 1fr),
  table.header([*Set*], [*Suite*], [*Platforms*], [*Operations*]),
  [P1], [`eddsa-rdfc-2022`], [Both], [P1 tests every operation and its intermediate bytes, including Nitro `Prove` in two enclaves of one approved image.],
  [P2], [`ecdsa-rdfc-2019`], [Both], [P2 tests every operation and its intermediate bytes.],
  [Negative], [Per vector], [Both], [Tests cover failure at each `Verify` step, N1–N4, C1–C6, W1–W4, R0–R2, K1–K8, each Table 6 limit and each #zreq("ZKVM-7") case. They include `Attest` failure in `Prove` after successful evaluation, `Evaluate` failure before `Run` and in-budget empty CONSTRUCT in `Evaluate` and EP.],
  [Further], [Per vector], [Per vector], [Plans cover `Evaluate`, `Prove`, `Verify`, EP, Create and Verify Answer Presentation.],
)

`proof-methods/tee/tests/tee.rs` exercises a test root chain and handler outside
the enclave. Five queries pass. `Verify` rejects changes to result, request nonce, root,
measurement, a document byte or document nonce. It also rejects evidence too old or
too far in the future, non-ES384 signatures, an all-zero 48-byte PCR0, a signer outside
the chain, oversized documents and nonhidden mode. `Chain` rejects excessive path
length, a CA without `keyCertSign`, an unprocessed critical extension and a certificate
valid at only one of the two checked times. Tests check the embedded root digest.

`proof-methods/tee/tests/confidential_space.rs` uses test RSA keys and a stand-in
launcher. The relation runs outside a Confidential VM. Tests cover acceptance, #rref("TEE-22") serialization,
rejections for header, signature, K1–K7 claims, debug, support, image digest, `eat_nonce`
and form, and #rref("TEE-26") discovery and key set rules.

`proof-methods/answers/tests/attested.rs` exercises `TeeAttestation` on both platforms,
rejects a different challenge, request digest or age and tests entry age bounds.

= Appendix B. Implementation status <sec-tee-status>

This section is non-normative.

*Table 10. Parts at `569345c`.* #cite("ZKSPARQL-IMPL") records differences.

#table(
  columns: (auto, 1fr),
  table.header([*Part*], [*Role*]),
  [#modpath("protocol", "handle")], [On Nitro, EP handles one input.],
  [`verify`], [On Nitro, verification follows `Parse`, `Chain` and the freshness check.],
  [#modpath("protocol", "evaluate"), #modpath("protocol", "attest")], [On Google, these functions evaluate the relation and request a token, respectively.],
  [#modpath("confidential_space", "verify")], [On Google, verification follows `Parse`, `Chain`, K1–K7, the freshness check and `Debug`.],
  [`TeeAttestation` of `sparq-zk-answers`], [On both platforms, this component handles the entry, `Prove` and `Verify` using the implementation’s request structure.],
)

= Appendix C. Requirement index <sec-tee-req-index>

Within the classes in Table 11,
#rref("TEE-16")–#rref("TEE-18") bind only Nitro implementations and
#rref("TEE-22")–#rref("TEE-32") and #rref("TEE-34")–#rref("TEE-36") only Google
implementations. #rref("TEE-37") binds both.

*Table 11. Requirements by product class*

#table(
  columns: (auto, 1fr),
  table.header([*Classes*], [*Requirements*]),
  [E], [#rref("TEE-7"), #rref("TEE-8")],
  [MP], [#rref("TEE-33")],
  [MP, P, V], [#rref("TEE-9")],
  [P], [#rref("TEE-1"), #rref("TEE-12"), #rref("TEE-20"), #rref("TEE-21"), #rref("TEE-27"), #rref("TEE-30"), #rref("TEE-32"), #rref("TEE-35"), #rref("TEE-36"), #rref("TEE-37")],
  [V], [#rref("TEE-19")],
  [EP], [#rref("TEE-14"), #rref("TEE-15"), #rref("TEE-22"), #rref("TEE-28")],
  [P, V], [#rref("TEE-2"), #rref("TEE-3"), #rref("TEE-4"), #rref("TEE-6"), #rref("TEE-11"), #rref("TEE-13"), #rref("TEE-16"), #rref("TEE-17"), #rref("TEE-18"), #rref("TEE-23"), #rref("TEE-24"), #rref("TEE-25"), #rref("TEE-26"), #rref("TEE-29"), #rref("TEE-31"), #rref("TEE-34")],
  [P, EP], [#rref("TEE-5")],
  [P, V, EP], [#rref("TEE-10")],
)

= Appendix D. Revision history <sec-tee-revisions>

This section is non-normative.

- *14 December 2026.* The draft registered Nitro and Google and specified audience, launch, token and release rules.
- *15 December.* Revisions covered contexts, local evaluation, remote protection, result form, precedence and signature access.
- *16 December.* Revisions covered module references, #zreq("ZKVM-35") and #zreq("ZKVM-36"), the G7 URL check, key lifetime, A1–A11, disclosure inventory, replacement, #mreq("VCQ-MTH-11") and vectors.

Earlier algorithm drafts remained unpublished. The identifier retains v1. The inherited #zreq("ZKVM-21")
Merkle literal exclusion cites MRK-62 for suites outside this method.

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
  ("OCI-DIST", [Open Container Initiative. #emph[OCI Distribution Specification], section
    "Definitions". https://github.com/opencontainers/distribution-spec/blob/main/spec.md.]),
  ("OCI-IMAGE", [Open Container Initiative. #emph[OCI Image Format Specification], the
    image manifest, the image index, the descriptor and the image configuration.
    https://github.com/opencontainers/image-spec/blob/main/manifest.md,
    https://github.com/opencontainers/image-spec/blob/main/image-index.md,
    https://github.com/opencontainers/image-spec/blob/main/descriptor.md and
    https://github.com/opencontainers/image-spec/blob/main/config.md.]),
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
  ("RFC9111", [Fielding, R. (ed); Nottingham, M. (ed); Reschke, J. (ed). #emph[HTTP
    Caching]. RFC 9111, IETF, June 2022. https://www.rfc-editor.org/rfc/rfc9111.]),
  ("SPARQL12-QUERY", [Hartig, O.; Seaborne, A.; Taelman, R.; Williams, G.; Pellissier Tanon, T.
    (eds). #emph[SPARQL 1.2 Query Language]. W3C Working Draft, 8 October 2026.
    https://www.w3.org/TR/2026/WD-sparql12-query-20261008/.]),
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
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL
    Specifications]. Informative. Published on this site as `zksparql-security`,
    #link("../zksparql-security/").]),
  ("AMD-SNP", [AMD. #emph[SEV Secure Nested Paging Firmware ABI Specification],
    publication 56860, revision 1.60, Table 27, the attestation report.
    https://docs.amd.com/api/khub/documents/NJQrpYY7KZGtlxDEdBGtzA/content.]),
  ("AMD-SNP-WP", [AMD. #emph[AMD SEV-SNP: Strengthening VM Isolation with Integrity
    Protection and More]. White paper, document 70366, January 2020.
    https://docs.amd.com/v/u/en-US/SEV-SNP-strengthening-vm-isolation-with-integrity-protection-and-more.]),
  ("AWS-KMS-NITRO", [Amazon Web Services. #emph[AWS Key Management Service Developer Guide],
    section "Monitoring requests for Nitro enclaves".
    https://docs.aws.amazon.com/kms/latest/developerguide/ct-nitro-enclave.html.]),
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
  ("TPM-2.0", [Trusted Computing Group. #emph[Trusted Platform Module Library], Family
    "2.0". https://trustedcomputinggroup.org/resource/tpm-library-specification/.]),
  ("ZK-COLUMNAR-CREDENTIALS", [The sparq project. #link("../zk-columnar-credentials/")[#emph[Columnar
    Credentials for Zero-Knowledge Proofs over RDF]]. Unofficial Proposal Draft, 16 December 2026.
    Published on this site as `zk-columnar-credentials`.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 2026. Published on this site as
    `zk-merkle-cryptosuite`.]),
  ("ZK-SIGNATURE-ALGORITHMS", [The sparq project.
    #link("../zk-signature-algorithms/")[#emph[Poseidon2 Signature Algorithms for Verifiable
    Credentials]]. Unofficial Proposal Draft, 16 December 2026. Published on this site as
    `zk-signature-algorithms`.]),
  ("ZK-TERM-ENCODINGS", [The sparq project. #link("../zk-term-encodings/")[#emph[RDF Term
    Encodings and Primitive Profiles for Zero-Knowledge Proofs]]. Unofficial Proposal Draft,
    16 December 2026. Published on this site as `zk-term-encodings`.]),
  ("ZKSPARQL-DISCLOSURE", [The sparq project. #emph[Disclosure Proof Methods for SPARQL
    Query Answers]. Proof method specification of this set. Published on this site as
    `zksparql-disclosure-methods`.]),
  ("ZKSPARQL-IMPL", [The sparq project.
    #link("../zksparql-implementation-report/")[#emph[Implementation Report for SPARQL Query
    Answers over Verifiable Credentials]]. Non-normative report of this set, 16 December
    2026. Published on this site as `zksparql-implementation-report`.]),
))
