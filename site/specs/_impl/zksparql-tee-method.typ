== Trusted Execution Proof Method for SPARQL Query Answers

The passages below come from the #link("../zksparql-tee-method/")[TEE method]. In them, "this
plan" is the test-vector plan of the TEE method, "this document" and "this draft" are the
TEE method, and a table, step or condition named by its number alone is that of the TEE
method.

=== From the test-vector appendix of the TEE method (#link("../zksparql-tee-method/#sec-tee-vectors")[Test vectors]): test-vector plan

Two sets of positive vectors are planned, P1 for
`eddsa-rdfc-2022` and P2 for `ecdsa-rdfc-2019`. Each gives, for every operation, the
inputs, the intermediate byte strings, among them the guest request, the journal and the
statement digest, and the expected output or error. Each holds, for each platform, an attestation document
that an enclave of an approved image produced under the trust anchor of Table 2, as the
method proof that its vectors of `Verify` take, with a test clock at which the document
verifies, because such a document passes `Verify` for a limited time, and for
`gcp-confidential-space` the JWKS under which it verifies, with the freshness lifetime
and the current age at receipt of its response and so the expiry of the set
(#link("../zksparql-tee-method/#sec-tee-terms")[Terminology]), and the decision of the component to trust that set
(#link("../zksparql-tee-method/#req-tee-31")[TEE-31]). On `aws-nitro`, P1 also runs `Prove` in
two enclaves started from one approved image on one parent instance: the two documents
differ in `module_id` and in the signer certificate, and both pass `Verify`. One
negative vector is planned per failing step of `Verify`, per
condition N1 to N4, C1 to C6, W1 to W4, R0 to R2 and K1 to K8, per case of #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7], per limit of Table 6, and
for a call of `Attest` that fails in `Prove` after the evaluation in the enclave program
succeeds. One covers an evaluation that fails in `Evaluate`, with no call of `Run`, and
one an in-budget CONSTRUCT query whose result is empty, which both `Evaluate` and the
enclave program refuse. Each negative vector of `Prove` states the output of `Prove`, a
refusal or a failure, and the error of Create apart. Further vectors cover: a guest input
whose authorization table holds two rows in the other order, which the enclave program
accepts with the same journal (#link("../zksparql-tee-method/#sec-tee-soundness")[Soundness and completeness], step 4)\; two spellings of the same
credential graph near a size limit, which give the same credential record
(#link("../zksparql-tee-method/#sec-tee-prove")[Evaluate and Prove])\; a round trip through step 5 of `Evaluate` of an unordered SELECT result
with tied rows that share a blank node, and of the result of
`CONSTRUCT { <urn:s> <urn:p> <urn:o> . <urn:t> <urn:p> <urn:o> } WHERE {}`, for which a
`form` with either order of its two node objects in `@graph` passes and one with a
changed triple and the original $r$ fails, and of the result of
`CONSTRUCT { <urn:s> <urn:p> "1.5E0"^^<http://www.w3.org/2001/XMLSchema#double> } WHERE {}`,
for which a `form` that writes the object as the JSON number `1.5` fails under
#link("../zksparql-answers/#req-vcq-doc-1")[VCQ-DOC-1], and one that writes it as a value object with the string `1.5E0` and
that datatype passes and goes through Create and Verify Answer Presentation\; a query with
several permitted answers, for which `Evaluate` and the enclave program return the same
one (#link("../zksparql-tee-method/#req-tee-5")[TEE-5])\; a method proof that conforms in one verification context and
fails in another, once at a later time and once under another trust anchor
(#link("../zksparql-tee-method/#req-tee-33")[TEE-33]).

For #link("../zksparql-tee-method/#sec-tee-binding")[statement and attestation binding],
expect #link("../zksparql-tee-method/#sec-tee-verify")[`Verify`] to fail at steps 2–3
for invalid statement or journal inputs, step 7 for a journal digest mismatch
and step 8 for a nonce mismatch. A commitment inconsistent with the request
leads to G9 refusal and `Prove` failure
(#link("../zksparql-tee-method/#sec-tee-soundness")[Soundness and completeness]).
For an untrusted Nitro root, expect parsing to succeed and C1 to refuse.
For row 8a of Table 1, expect `CREDENTIAL_NOT_ADMITTED_ERROR` for unsupported
contexts at document and node level. The language-tag cases cover
#link("../zksparql-answers/#req-vcq-dat-5")[VCQ-DAT-5] and the
#link("../zksparql-answers/#sec-profile-rdfc")[RDFC profile]. Expect the same
error on failed credential verification and G1 refusal for a noncanonical guest input.

On `gcp-confidential-space`, direct calls of `Prove` assume authenticated delivery
and an approved verifier and audience pair unless the case specifies otherwise.
For admission, test one hidden entry with listed keys from the same authenticated
verifier under two policies. With the pair of `domain` and `parameters.audience`
approved, expect holder admission. Without approval expect Admit to return
`PROOF_METHOD_NOT_ADMITTED_ERROR` and Create to raise
`NO_ACCEPTABLE_PROOF_METHOD_ERROR` at step 3. Verifier admission returns ok in both cases.

For two direct calls of `Prove` on `gcp-confidential-space`, withdraw the verifier
and audience pair after consent and before step 1. Both calls pass the initial
test because #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7] case 2 is
inapplicable. One has a case 1 result-limit error and the control is otherwise provable. Expect failure
at step 1 in both calls, before any step 2 refusal and without calling `Run`.

Separate cases cover later withdrawal. After `Prove` step 1 and before the first
workload send, test an otherwise successful step 2 with a local prover and
with a remote prover connected under #link("../zksparql-tee-method/#req-tee-20")[TEE-20].
Expect the pre-send check at `Run` step 2 to fail without sending. Also test
withdrawal between calls of `Run` and expect the same outcome on retry.

Further cases expect the enclave program to refuse an unauthorized sender, a
reserved audience or a mismatch between approved and entry audiences
(#link("../zksparql-tee-method/#req-tee-28")[TEE-28]). Test each reserved audience
at entry admission as well. K2 and the release test of
#link("../zksparql-tee-method/#req-tee-32")[TEE-32] reject a token naming a further recipient.
Three more cases cover the release test. They include a token with a value
outside the release approval, one with an unapproved member whose value is null, and
one with a name outside the token claims that this method reads that occurs twice with
only one value approved (#link("../zksparql-tee-method/#req-tee-32")[TEE-32]). Seven cover the disclosure inventory
(#link("../zksparql-tee-method/#req-tee-35")[TEE-35], #link("../zksparql-tee-method/#req-tee-37")[TEE-37]): a token with a JOSE header member outside the inventory under an
approval given as a rule that covers every value but names no path, which the release
test withholds, and the same token under an approval that names that path, which `Prove`
returns\; a token, otherwise valid, whose only paths outside the inventory are `submods.gce`
and `submods.gce.project_id`, the project of the Confidential VM that #link("../zksparql-tee-method/#sec-tee-learns")[What the verifier learns]
describes, which the release test withholds under an approval that covers every value and
names only the header path of the previous pair, only `submods.gce.project_id` or only
`submods.gce`, and
which `Prove` returns under one that names both paths in the claims set and covers every
value\; and on `aws-nitro` a document whose `pcrs` holds an index outside Table 7, which `Prove`
withholds under an approval that names no path for it. One more, on `aws-nitro`, repeats
the run of Create that replaces an expired presentation with an enclave whose `module_id`
differs from that of the first document, under an approval given as a rule that admits
the first `module_id` value alone: `Prove` fails in step 4, and Create raises
`PROOF_CREATION_ERROR`. Four give `Prove` the same request bytes, for
a query and credentials that meet no case of #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7], with
the prover on the machine of the holder service and on another machine: after an
authenticated delivery of the request whose pair the audience policy has, step 1 passes\;
with no authenticated delivery, `Prove` fails in step 1, sends no argument and calls no
`Run`. Four change the pinned key set between two runs of `Verify` on the
same token: one adds its signing key, one removes it, one replaces it by other key
material under the same `kid`, and one does so while it keeps the old key under a new
`kid`, which R1 passes and R2 refuses (#link("../zksparql-tee-method/#req-tee-31")[TEE-31]). Two cover a component with an
approved image whose first run of the steps of #link("../zksparql-tee-method/#req-tee-26")[TEE-26] fails, so that it holds no
set: a verifier component, whose `Verify` fails R0, so that Verify Answer Presentation
raises `METHOD_PROOF_ERROR`\; and a prover, whose check of step 5 of `Prove` fails, with
the repetition of step 8. Each of the following states the freshness lifetime and the
current age at receipt of every JWKS response, and the test clock. A third has a first run
that succeeds and, before the expiry of that set, a token whose `kid` the set lacks, whose run of the steps of #link("../zksparql-tee-method/#req-tee-26")[TEE-26]
fails, so that R1 fails for that token and the retained, trusted set stays, under which `Verify` then accepts a second token whose key the set holds\; a fourth
has the same failed run with a preparation time at the expiry of the set and a fifth after it, so that
#link("../zksparql-tee-method/#req-tee-34")[TEE-34] discards the set, the component is in the empty state and `Verify` fails R0.
One has a JWKS response that states no freshness lifetime, which forms no set, so that
`Verify` fails R0. One has a token whose `kid` the usable held set lacks: the one optional
run of the steps of #link("../zksparql-tee-method/#req-tee-26")[TEE-26] before the run forms a set with that key, and `Verify`
accepts\; in its variant that run fails, the held set stays and R1 fails. One has the
expiry of the set of the prover fall between steps 5 and 6 of `Prove`: step 6 fails R0,
and step 8 repeats steps 3 to 7, whose step 5 forms a new set. Two have a token valid at
the preparation time of #link("../zksparql-tee-method/#req-tee-34")[TEE-34] and a required retrieval: in one the
retrieval ends after the `exp` of the token, for which `Verify` fails K3\; in the other its
response is fresh at its receipt and the later `now` is at or after the expiry of the set
that it forms, for which `Verify` fails R0. One withdraws the component's trust
in the key set between two runs of `Verify` with unchanged key bytes, so that the second
run fails R0. One has a tested age at `maxAge` with a
fraction of a second in `now`, and one a duplicate name of which one occurrence is null
(the JSON reading rule). Two have a test clock that crosses a boundary between
steps 5 and 6 of `Prove`, the end of `maxAge` in one and the end of validity of a
certificate of the path in the other, each with the repetition that follows. One has a
`cabundle` with two paths to the signer that end their validity at different times, for
which step 5 of `Prove` retains the path that ends later. Three more
cover the order of steps 8 and
9 of Create (#link("../zksparql-tee-method/#sec-tee-prove")[Evaluate and Prove]): a commitment that differs from the agreed one with a
result over `maxResultSize`, for which step 8 raises its error\; the same with a result
within `maxResultSize`, for which step 9 raises its error\; and an agreed salt of 32
zero bytes with a query that step 8 refuses. A fourth has an agreed salt of 32 zero bytes
with a result that passes step 8, for which `Commit` fails and step 9 raises
`INPUT_COMMITMENT_MISMATCH_ERROR`. Four cover a result that a call supplies, with
`maxResultSize` 2, `limits.resultRows` 1 and the query
`SELECT REDUCED ?x WHERE { VALUES (?x ?n) { (<urn:a> 1) (<urn:a> 2) } }`, where the
procedure of #link("../zksparql-tee-method/#req-tee-5")[TEE-5] returns one solution: a direct call of `Prove` whose statement
holds the two equal solutions, which step 2 fails with no call of `Run`, also where
`Attest` would fail, since the procedure gives another result\; the same call with
`limits.resultRows` 2, which step 2 fails as well, since the procedure returns one
solution\; the run of
Create, in which `Evaluate` supplies the one solution: with successful attestation,
`Prove` returns a method proof, and if `Attest` fails, the enclave program answers with
the status rejected, `Prove` fails and Create raises `PROOF_CREATION_ERROR` in step 12\;
and, under an approved image whose procedure keeps both copies of `<urn:a>`, a direct
call whose statement holds `<urn:b>` alone, which step 2 refuses, since the procedure
meets case 1 of #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7] with two solutions
over `limits.resultRows` (#link("../zksparql-tee-method/#sec-tee-prove")[Evaluate and Prove], step 2). Two are
direct calls for the `IF` query over two dates under `LIMIT 1` of the direct `Prove`
vectors of @impl-zkvm-vectors: under an approved image that keeps January 2, a statement
that holds `<urn:ex:a>`, which step 2 fails, since the procedure compares two dates with
time zones, meets no case and gives `<urn:ex:b>`\; under one that keeps January 1, a
statement that holds `<urn:ex:c>`, which step 2 refuses, since the procedure meets case 6
of #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7]. Two are direct calls for `SELECT ?x WHERE { VALUES ?x { <urn:a> } }`
whose statement holds two copies of `<urn:a>`, with `limits.resultRows` 1 and 2, which
step 2 fails with no call of `Run`. One is a direct call for
`SELECT ?x WHERE { VALUES ?x { <urn:a> <urn:b> } }` with `maxResultSize` 2 and
`limits.resultRows` 1 whose
statement holds one `<urn:c>`, which step 2 refuses with no call of `Run`, since the
procedure of #link("../zksparql-tee-method/#req-tee-5")[TEE-5] meets case 1 of #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7] with two solutions
over `limits.resultRows`. One is a direct call of `Prove` for
`ASK {?s ?p ?o}` over one credential whose statement holds `false`, which step 2 fails,
since the procedure completes with `true` (#link("../zksparql-answers/#req-vcq-ans-6")[VCQ-ANS-6]). One is
`ASK { FILTER("NaN"^^<http://www.w3.org/2001/XMLSchema#double> = "NaN"^^<http://www.w3.org/2001/XMLSchema#double>) }`,
whose answer is `false` under numeric equality (#link("../zksparql-zkvm-method/#req-zkvm-36")[ZKVM-36]): `Evaluate` and
the enclave program return `false`, and a direct call of `Prove` whose statement holds
`true` fails in step 2. Two are direct calls for
`SELECT ?x ?y WHERE { ?x <urn:p> ?y . FILTER EXISTS { ?x <urn:p> ?y } }` over a
credential whose triples with `<urn:p>` are `_:a <urn:p> _:a` and `_:a <urn:p> _:b`,
with the two solutions in each of their two canonical orders, which step 1 refuses on
case 2 of #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7] with no call of `Run`. On `aws-nitro` a third such call goes to
a reachable prover on another machine than the holder service that offers only a
connection that leaves the arguments readable: step 1 refuses, no argument is sent and
`Run` is not called. On `gcp-confidential-space` two more use that query and credential
with an authenticated delivery of the request and a pair that the audience policy
withdraws: in a run of Create after step 7, so that step 1 of `Evaluate` raises
`RESULT_NOT_PROVABLE_ERROR` and Create raises it in step 8 with no `decide`\; and before
a direct call, which step 1 of `Prove` refuses, with no argument sent and no call of
`Run`. On `aws-nitro`, one is a call of `Run`
from a prover on another machine than the parent instance over a network segment that
lacks the protection of #link("../zksparql-tee-method/#req-tee-20")[TEE-20], which fails in step 1 without sending. On each
platform, two are runs of Create in which `Order`, `Commit` and `Evaluate` run on the
machine of the holder service and `Prove` on another machine, with an onward channel to
the enclave that meets every other condition of #link("../zksparql-tee-method/#req-tee-20")[TEE-20]: over a connection that
authenticates both and leaves the arguments readable, the part of the prover on the
machine of the holder service sends no argument and fails `Prove`, and Create raises
`PROOF_CREATION_ERROR` in step 12\; with that prover unreachable, Create raises
`BACKEND_UNAVAILABLE_ERROR` in step 12. In neither does a byte of the witness leave the
machine of the holder service. On each platform, one more is a run of Create with
`Prove` on the machine of the holder service, a second machine of the holder service
offered to run `Order`, and a holder who declines at step 11: `Order` runs on the machine
of the holder service, and no credential, signed message, signature or salt reaches the
second machine in step 2 of #link("../zksparql-answers/#sec-alg-dataset")[`sec-alg-dataset`]. Two cover a result whose normal form counts more bytes than the evaluation
result: an unordered SELECT result with two tied solutions that share a blank node, whose
result table built in the order of the procedure of #link("../zksparql-tee-method/#req-tee-5")[TEE-5] has as many bytes as
`limits.canonInputBytes` and whose normal form two more, for which step 5 of `Evaluate`
refuses and Create raises `RESULT_NOT_PROVABLE_ERROR` in step 8, before `decide`\; and the
same with `limits.canonInputBytes` two bytes larger, for which `Prove` succeeds. One is
`CONSTRUCT { <urn:ex:s> <urn:ex:p> <urn:ex:o> } WHERE {}` with ample other limits: with
`limits.canonInputBytes` 34, step 5 of `Evaluate` refuses and Create raises
`RESULT_NOT_PROVABLE_ERROR` in step 8, before `decide`\; with 35 the result reaches
`decide`. Its variant has the subject `<urn:ex:é>`, spelled `<urn:ex:\u00E9>` in the
query, whose line in the dataset text writes the character itself and has 36 bytes with
its line feed (#link("../zksparql-zkvm-method/#sec-zkvm-dataset")[GraphName, the dataset text and the issuance link]): step 5 of `Evaluate` refuses with
`limits.canonInputBytes` 35, and with 36 the result reaches `decide`. One more is
`CONSTRUCT { <urn:ex:s> <urn:ex:p> <https://example.org/é> } WHERE {}`, a vector of
@impl-zkvm-vectors with ample other limits, whose line in the dataset text, with no
`UCHAR` escape in an IRI, has 49 bytes with its line feed: step 5 of `Evaluate` refuses with `limits.canonInputBytes` 48, and Create raises
`RESULT_NOT_PROVABLE_ERROR` in step 8, before `decide`\; with 49 the result reaches
`decide`.

=== From the test-vector section of the TEE method: conformance tests of the implementation

The conformance tests of revision `569345c`, for `aws-nitro`, are in
`proof-methods/tee/tests/tee.rs`. They sign documents with a certificate chain that the tests create, under a root of their own
in the place of the pinned root, and run the enclave handler outside an enclave. They are
fixture tests on the implementation's own structures, and stand apart from the vectors
that the test-vector appendix lists.

- `every_query_round_trips_for_one_and_four_credentials` expects acceptance of
  the five fixture queries with one and four `eddsa-rdfc-2022` credentials.
- `rejections` expects refusal for invalid request, journal, document, age,
  measurement and signature-mode cases. `certificate_path_constraints` covers
  chain length, key usage, critical extensions and validity at both checked times.
- The enclave handler answers a `DESCRIBE` query with a rejection, which comes from the
  admission of the query before any evaluation. Evaluation refusals lie outside this evidence
  (#link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7]).
- The embedded root certificate has the digest that #link("../zksparql-tee-method/#sec-tee-platforms")[Platforms] gives.

The tests of `gcp-confidential-space` are in
`proof-methods/tee/tests/confidential_space.rs`. They sign tokens with two RSA keys that
were made for the tests, under a JWKS of their own in the place of the pinned key set,
with a claims set that the tests compose and a stand-in for the launcher, and run the
relation code outside a Confidential VM. They are fixture tests on the implementation's
own structures as well. Google-signed tokens lie outside these fixtures.

- `every_query_round_trips_for_one_and_four_credentials` expects acceptance of
  five queries over one and four `eddsa-rdfc-2022` credentials. The fixtures
  cover the three values of K6.
- `token_request_binds_what_the_nitro_path_binds` checks serialization under
  #link("../zksparql-tee-method/#req-tee-22")[TEE-22] and agreement with Nitro
  on the journal digest and request nonce.
- `rejections` expects refusal for invalid token format, header, signature,
  claims, age, nonce and platform cases. `launcher_failures_are_rejections`
  expects attestation to fail on launcher errors.
- `key_sets_and_discovery` covers key selection and discovery. It expects
  rejection for untrusted keys and invalid discovery documents.

In `proof-methods/answers/tests`, `issuance.rs` exercises all seven suites, including
P-256, with a local Confidential Space stand-in signer. The test compares commitments from the TEE and `DisclosedReevaluation`
and checks request binding and replay. Live vendor attestation lies outside its scope.
The `attested.rs` tests use the test chain, test keys and local request structure.

- On both platforms the tests expect rejection for request mismatches, stale
  evidence and out-of-range entry ages. They expect admission at the two age
  limits of 1 and 600000 milliseconds.
- The Nitro cases also expect refusal for an unavailable enclave or a measurement
  mismatch.

=== From the implementation status section of the TEE method

This non-normative section covers both platforms on 16 December 2026 (`4b18f3d58`).
Table 4 of the method distinguishes the two registered suites from local support.

#table(
  columns: (2fr, 2.8fr),
  table.header[Part of the crate `sparq-vcq-tee` (`proof-methods/tee`)][What it does],
  [`nitro::verify`], [Validates the Nitro document, signature and certificate chain against the supplied root and checks its age in milliseconds.],
  [`verify`], [Calls `nitro::verify` under the configured policy. Checks hidden mode, the journal against the guest request, PCR0 and debug state, the attested journal digest and the request nonce.],
  [`protocol::handle`], [Decodes one local request, evaluates private credentials through `proof-methods/disclosed` and requests Nitro attestation.],
  [`sparq-vcq-tee-enclave`, `sparq-vcq-tee-holder`], [The program of the enclave image,
    which serves one guest input per connection of the local channel, and a holder-side
    driver that sends fixture requests and verifies the answers.],
  [`nitro/run.sh`], [Builds the enclave image, starts it and runs the driver. It needs an
    EC2 instance with Nitro Enclaves enabled.],
  table.cell(colspan: 2)[#strong[For `gcp-confidential-space`]],
  [`confidential_space::verify_token`], [Validates the signature and claims under the configured trust policy and returns the attestation and nonce strings. It reads `exp`, `nbf` and `iat` in whole seconds. See #link("../zksparql-tee-method/#req-tee-25")[K3 and K4] for expiration and start times. The age comparison uses milliseconds (#link("../zksparql-tee-method/#sec-tee-verify")[`Verify` step 5]). Step 6 covers measurement and debug state.],
  [`confidential_space::verify`, `verify_attested`], [Use `verify_token`, check hidden mode, compare the journal with the guest request and check the attested journal digest and request nonce.],
  [`protocol::evaluate`, `protocol::attest` with `confidential_space::TokenAttester`],
    [Evaluate private credentials and request a token for the configured audience. The fixtures cover request serialization under #link("../zksparql-tee-method/#req-tee-22")[TEE-22].],
  [`confidential_space::jwks_uri`, `Jwks::from_json`], [The tests on the discovery document
    and candidate filtering for #link("../zksparql-tee-method/#req-tee-26")[TEE-26].],
  [`gcp/build-image.sh`, `gcp/run.sh`], [Build the workload image from the crate
    `sparq-zk-answers`, push it to a container
    registry and print its image digest\; run the image on one Confidential VM and collect
    its output.],
  table.cell(colspan: 2)[#strong[In the crate `sparq-zk-answers` (`proof-methods/answers`), for both platforms]],
  [`TeeAttestation`, `Enclave`], [Both `TeeAttestation` constructors default to `eddsa-rdfc-2022`.
    `TeeAttestation::with_suite` also accepts P-256 `ecdsa-rdfc-2019`, `mldsa44-rdfc-2024`,
    `vc+jwt` ES256, `eddsa-sha256-merkle-2026`, `ecdsa-sd-2023` and baseline `bbs-2023`.
    The adapter uses listed keys and hidden mode. It accepts SELECT and ASK on the default graph
    within each suite’s query limits. The adapter sends private credentials to the enclave.
    For the last two suites, the evaluator checks the issuer’s original proof, the base proof
    (#link("../zksparql-answers/#req-vcq-iss-1")[VCQ-ISS-1]).
    For `ecdsa-sd-2023`, evidence covers contained positive ASK answered `true`. The other six suites give exact results.
    The prover checks the answer before return. The verifier checks audience, validity
    window and challenge before the proof and accepts each challenge once.],
  [`sparq-vcq-tee-cs` (feature `confidential-space`)], [The program of the workload image
    for `gcp-confidential-space`. It obtains the JWKS over HTTPS and runs two entries over
    fixture queries. Entry `answers` uses `TeeAttestation` to prove and verify, with
    the program as its `Enclave`, under a fresh request and challenge each time, and
    reports a refused query with its refusal. Entry `building-block` evaluates a fixture
    request whose nonce is a counter, requests a token for it and verifies the token with
    `verify_attested`.],
)

Table 10. TEE entry points and local operations.

*Answers adapter.* On both platforms `TeeAttestation` uses the SHA-256 digest of
its canonical request RDF as the guest nonce. Its JSON proof wraps the journal
and platform evidence. See #link("../zksparql-tee-method/#req-tee-9")[TEE-9] for
the draft proof format. The adapter checks the journal against the request,
result and commitment. For the draft journal and its checks see
#link("../zksparql-tee-method/#req-tee-13")[TEE-13] and
#link("../zksparql-tee-method/#sec-tee-verify")[`Verify` steps 2–3 and 7–8].
The local statement digest hashes the #link("../zksparql-tee-method/#req-tee-10")[TEE-10] tag
and JSON journal with SHA-256. Conformance to the journal encoding of
#link("../zksparql-zkvm-method/#req-zkvm-17")[ZKVM-17] and the full
#link("../zksparql-tee-method/#sec-tee-prove")[Evaluate and Prove] procedure
(#link("../zksparql-tee-method/#req-tee-1")[TEE-1]) remains unestablished.

*Entry formats.* For both platforms the adapter stores `maxAge` as decimal text. The Nitro policy
provides a root and one PCR0 value. The Confidential Space policy provides
a key set, token issuer, audience, image digests and hardware models. Its entry
encodes image digests as lines of UTF-8 and uses `tokenAudience`.
The draft entry formats are defined by #link("../zksparql-tee-method/#req-tee-7")[TEE-7]
and #link("../zksparql-tee-method/#req-tee-8")[TEE-8].

*Evidence by platform.* The Nitro tests exercise a local certificate chain.
Full conformance to #link("../zksparql-tee-method/#req-tee-16")[TEE-16] and
#link("../zksparql-tee-method/#req-tee-17")[TEE-17] remains unestablished.
The Confidential Space fixtures use a stand-in launcher and test keys.
They provide component evidence for token requests, validation and discovery
(#link("../zksparql-tee-method/#req-tee-22")[TEE-22],
#link("../zksparql-tee-method/#req-tee-23")[TEE-23],
#link("../zksparql-tee-method/#req-tee-25")[TEE-25] and
#link("../zksparql-tee-method/#req-tee-26")[TEE-26]).
Conformance to #link("../zksparql-tee-method/#req-tee-27")[TEE-27],
#link("../zksparql-tee-method/#req-tee-28")[TEE-28],
#link("../zksparql-tee-method/#req-tee-29")[TEE-29] and
#link("../zksparql-tee-method/#req-tee-34")[TEE-34] remains open.

*Scope of assurance.* Live vendor attestation, independent assessment of an approved
image (#link("../zksparql-tee-method/#req-tee-5")[TEE-5],
#link("../zksparql-tee-method/#req-tee-14")[TEE-14],
#link("../zksparql-tee-method/#req-tee-15")[TEE-15] and
#link("../zksparql-tee-method/#req-tee-20")[TEE-20]) and conformance to
#link("../zksparql-tee-method/#req-tee-32")[TEE-32],
#link("../zksparql-tee-method/#req-tee-35")[TEE-35],
#link("../zksparql-tee-method/#req-tee-36")[TEE-36] and
#link("../zksparql-tee-method/#req-tee-37")[TEE-37] lie outside the fixture evidence.
The same applies to concurrent acceptance across instances and restart persistence
(STORE, #link("../zksparql-answers/#prem-store")[premises of the main specification]).

At `4b18f3d58`, `site/public/ns/vcq/vectors/index.json` lists P1, P2,
the negative cases and the further cases as unpublished.
