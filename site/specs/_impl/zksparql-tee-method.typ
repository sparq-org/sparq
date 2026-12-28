== Trusted Execution Proof Method for SPARQL Query Answers

The passages below come from the #link("../zksparql-tee-method/")[TEE method]. In them, "this
plan" is the test-vector plan of the TEE method, "this document" and "this draft" are the
TEE method, and a table, step or condition named by its number alone is that of the TEE
method.

=== From the test-vector appendix of the TEE method (#link("../zksparql-tee-method/#sec-tee-vectors")[Test vectors]): test-vector plan

The two planned positive sets are P1 for `eddsa-rdfc-2022` and P2 for
`ecdsa-rdfc-2019`. Each records the inputs, intermediate bytes and expected
output or error of every operation. Intermediate values include the guest
request, journal and statement digest. For each platform, `Verify` takes an
attestation document from an approved image and a test clock within the
document’s validity period. Table 2 identifies the trust anchors.

For `gcp-confidential-space` the fixtures include the JSON Web Key Set (JWKS),
its #link("../zksparql-tee-method/#sec-tee-terms")[expiry] and the component’s
trust decision (#link("../zksparql-tee-method/#req-tee-31")[TEE-31]).
On `aws-nitro`, P1 covers two enclaves of one approved image on one parent
instance. Expect both documents to verify with distinct module identifiers
and signer certificates.

The plan includes one negative vector per failing step of `Verify`, per
condition N1 to N4, C1 to C6, W1 to W4, R0 to R2 and K1 to K8, per case of #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7], per limit of Table 6, and
for a call of `Attest` that fails in `Prove` after the evaluation in the enclave program
succeeds. One covers an evaluation that fails in `Evaluate`, with no call of `Run`, and
one an in-budget CONSTRUCT query whose result is empty, which both `Evaluate` and the
enclave program refuse. Each negative vector of `Prove` states the output of `Prove`, a
refusal or a failure, and the error of Create separately.

*Evaluation.* With other inputs fixed, expect the same journal for every ordering
of the authorization rows (#link("../zksparql-tee-method/#sec-tee-binding")[Table 8, `policy`] and
#link("../zksparql-zkvm-method/#req-zkvm-15")[ZKVM-15]). Equivalent graph spellings
near the size limit give the same credential record.
Round trips at #link("../zksparql-tee-method/#sec-tee-prove")[`Evaluate` step 5] cover
an unordered SELECT with tied rows sharing a blank node and two CONSTRUCT queries.

- `CONSTRUCT { <urn:s> <urn:p> <urn:o> . <urn:t> <urn:p> <urn:o> } WHERE {}`
  covers acceptance of either node order in `@graph` and rejection of a graph mismatch.
- For `CONSTRUCT { <urn:s> <urn:p> "1.5E0"^^<http://www.w3.org/2001/XMLSchema#double> } WHERE {}`,
  expect `Evaluate` to return a valid `resultGraph` containing the typed double.
  With the typed value object, expect Create to succeed and
  #link("../zksparql-answers/#sec-alg-verify")[Verify Answer Presentation] to accept
  the presentation. For the JSON number `1.5`, expect `MALFORMED_PRESENTATION_ERROR`
  at step 3 of Verify Answer Presentation (#link("../zksparql-answers/#sec-alg-digest")[Digest step 1],
  #link("../zksparql-answers/#req-vcq-doc-1")[VCQ-DOC-1]).

For queries with several permitted answers, expect `Evaluate` and the enclave program
to return the same one (#link("../zksparql-tee-method/#req-tee-5")[TEE-5]).
The #link("../zksparql-tee-method/#req-tee-33")[TEE-33] cases cover acceptance
in a valid verification context and rejection on expiry or failure of trust.

For #link("../zksparql-tee-method/#sec-tee-binding")[statement and attestation binding],
expect #link("../zksparql-tee-method/#sec-tee-verify")[`Verify`] to fail at steps 2–3
for invalid statement or journal inputs, step 7 for a journal digest mismatch
and step 8 for a nonce mismatch.

*Agreed commitments.* In a direct call of `Prove`, a mismatch between the
commitment computed for the guest input and the agreed commitment at
#link("../zksparql-zkvm-method/#sec-zkvm-relation")[G9] gives the enclave status
`rejected` under the #link("../zksparql-tee-method/#sec-tee-relation")[enclave
conditions]. Expect #link("../zksparql-tee-method/#sec-tee-prove")[`Prove`] to
fail at step 3. In the service cases, #link("../zksparql-answers/#sec-alg-create")[Create]
reports evaluation and result-size errors at step 8 first. If that step succeeds,
expect `INPUT_COMMITMENT_MISMATCH_ERROR` at step 9 for an agreed commitment
mismatch or a failed `Commit`, before `Prove`. The cases include salt validation.

*Admission.* For an untrusted Nitro root, expect parsing to succeed and C1 to refuse.
For row 8a of Table 1, expect `CREDENTIAL_NOT_ADMITTED_ERROR` for unsupported
contexts at document and node level. The language-tag cases cover
#link("../zksparql-answers/#req-vcq-dat-5")[VCQ-DAT-5] and the
#link("../zksparql-answers/#sec-profile-rdfc")[RDFC profile]. Expect the same
error on failed credential verification and G1 refusal for a noncanonical guest input.

*Audience policy.* On `gcp-confidential-space` the direct `Prove` cases assume
authenticated delivery and an approved verifier and audience pair unless stated
otherwise. The admission cases cover a hidden entry with listed keys. Expect
holder admission for an approved pair. For an unapproved pair expect Admit to
return `PROOF_METHOD_NOT_ADMITTED_ERROR` and Create to raise
`NO_ACCEPTABLE_PROOF_METHOD_ERROR` at step 3. Verifier admission returns `ok`
in both cases.

- Two direct `Prove` cases cover withdrawal of approval after consent and before
  step 1. Both pass the initial test for #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7]
  case 2. One has a case 1 result-limit error and the control is otherwise
  provable. Expect failure at step 1 in both calls, before any step 2 refusal
  and without calling `Run`.
- Later withdrawal cases cover the interval after step 1 and before the first
  workload send, with a successful step 2 and either a local prover or a remote
  prover under #link("../zksparql-tee-method/#req-tee-20")[TEE-20]. Expect the
  pre-send check at `Run` step 2 to fail without sending. Withdrawal between
  calls of `Run` has the same outcome on retry.
- For local and remote provers, authenticated delivery with an approved pair
  passes step 1 on otherwise admissible inputs. Unauthenticated delivery fails
  at step 1 without sending arguments or calling `Run`.

Expect the enclave program to reject unauthorized senders, reserved audiences
and audience mismatches (#link("../zksparql-tee-method/#req-tee-28")[TEE-28]).
Entry admission also covers every reserved audience.

*Release approval.* On `gcp-confidential-space`, K2 and the #link("../zksparql-tee-method/#req-tee-32")[TEE-32]
release test reject unapproved recipients. The release cases cover values,
nulls, repeated names and unread members. The disclosure inventory cases
(#link("../zksparql-tee-method/#req-tee-35")[TEE-35],
#link("../zksparql-tee-method/#req-tee-37")[TEE-37]) cover JOSE headers,
nested claims including the #link("../zksparql-tee-method/#sec-tee-learns")[Confidential VM project],
and Nitro platform configuration register indices. Expect release for complete
approval and withholding for incomplete approval. In the Nitro replacement case,
an unapproved module identifier causes `Prove` to fail at step 4 and Create to
raise `PROOF_CREATION_ERROR`.

*Key sets and time.* Each JWKS case records the test clock, freshness lifetime
and response age at receipt. The four key rotation cases cover
#link("../zksparql-tee-method/#sec-tee-gcp")[R1 key selection and R2 signature validation].
Expect acceptance for valid tokens, R1 failure for an unavailable key in a
trusted current set and R2 failure for an invalid signature.

- Under #link("../zksparql-tee-method/#req-tee-26")[TEE-26], failed initial retrieval
  leaves the component without a usable set. Expect `Verify` to fail R0 and
  Verify Answer Presentation to raise `METHOD_PROOF_ERROR`. On the prover side
  expect step 5 to fail and step 8 to retry. Missing freshness information also
  gives R0 failure.
- The #link("../zksparql-tee-method/#req-tee-34")[TEE-34] cases cover required
  and optional refresh. Expect acceptance when refresh supplies the required
  key. On refresh failure before expiry, expect the trusted set to remain
  usable for its keys. At or after expiry, expect the component to discard
  the set and R0 to fail if retrieval fails. Withdrawal of trust takes effect
  at the next verification (#link("../zksparql-tee-method/#req-tee-31")[TEE-31]),
  with failure at R0.
- After retrieval, expect K3 failure for an expired token and R0
  failure for an expired key set. Return-time checks cover key set expiry,
  the evidence age limit (`maxAge`) and certificate validity between `Prove` steps 5 and 6. Expect
  step 8 to retry after the first failed check. The Nitro path case expects
  step 5 to retain the path with the later expiry.
- The age cases include the inclusive `maxAge` boundary with a fractional
  second in `now`. JSON reading cases cover rejection of duplicate names,
  including null values.

*Result checks.* At direct `Prove` step 2, expect failure for a result
mismatch and refusal for an excluded evaluation. Both precede `Run`.

- `SELECT REDUCED ?x WHERE { VALUES (?x ?n) { (<urn:a> 1) (<urn:a> 2) } }`
  covers `maxResultSize` 2 and row limits of 1 and 2. With one solution from
  the approved procedure, expect step 2 failure for a result mismatch regardless
  of attestation availability. In Create, expect a proof on successful
  attestation. On `Attest` failure expect status `rejected`, `Prove` failure
  and `PROOF_CREATION_ERROR` at Create step 12. A two-solution evaluation over
  a one-row limit gives step 2 refusal under #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7] case 1.
- The `IF` query over two dates under `LIMIT 1` in @impl-zkvm-vectors covers
  step 2 failure for a result mismatch on the January 2 branch and refusal
  under case 6 on the January 1 branch.
- `SELECT ?x WHERE { VALUES ?x { <urn:a> } }` covers multiplicity errors
  at row limits of 1 and 2. Expect failure.
  `SELECT ?x WHERE { VALUES ?x { <urn:a> <urn:b> } }` with `maxResultSize` 2
  and a one-row limit covers refusal under case 1.
- `ASK {?s ?p ?o}` over one credential gives `true`
  (#link("../zksparql-answers/#req-vcq-ans-6")[VCQ-ANS-6]).
  For `ASK { FILTER("NaN"^^<http://www.w3.org/2001/XMLSchema#double> = "NaN"^^<http://www.w3.org/2001/XMLSchema#double>) }`,
  expect `false` from both `Evaluate` and the enclave program under
  #link("../zksparql-zkvm-method/#req-zkvm-36")[ZKVM-36]. Direct `Prove`
  fails at step 2 for an incorrect Boolean.
- `SELECT ?x ?y WHERE { ?x <urn:p> ?y . FILTER EXISTS { ?x <urn:p> ?y } }`
  over a credential with blank nodes covers case 2 in both canonical row
  orders. Expect direct `Prove` to refuse at step 1 without sending or calling
  `Run`, including the Nitro remote prover and Google audience withdrawal cases.
  With withdrawal after Create step 7, expect `RESULT_NOT_PROVABLE_ERROR`
  at `Evaluate` step 1 and Create step 8 before `decide`.

*Transport.* Expect Nitro `Run` to fail at step 1 without sending if the channel
fails #link("../zksparql-tee-method/#req-tee-20")[TEE-20]. On both platforms,
a failed connection to a reachable remote prover gives `PROOF_CREATION_ERROR`
at Create step 12. An unreachable prover gives `BACKEND_UNAVAILABLE_ERROR` there.
In both cases the witness stays on the holder service machine. The declined
consent cases cover local `Order` at #link("../zksparql-answers/#sec-alg-dataset")[Build step 2]
and retention of all private inputs on that machine.

*Size limits.* An unordered SELECT has two tied solutions sharing a blank node.
The result table in #link("../zksparql-tee-method/#req-tee-5")[TEE-5] procedure order
fills `limits.canonInputBytes`. Its normal form takes two more bytes. Expect refusal
at `Evaluate` step 5 and `RESULT_NOT_PROVABLE_ERROR` at Create step 8 before
`decide`. With room for the normal form, expect `Prove` to succeed.

The CONSTRUCT cases count the line feed and use the UTF-8 bytes of the
#link("../zksparql-zkvm-method/#sec-zkvm-dataset")[dataset text]. With ample
other limits, each case reaches `decide` at the stated byte count. One byte
below that count, expect refusal at `Evaluate` step 5 and
`RESULT_NOT_PROVABLE_ERROR` at Create step 8.

- `CONSTRUCT { <urn:ex:s> <urn:ex:p> <urn:ex:o> } WHERE {}` takes 35 bytes.
- The variant with subject `<urn:ex:\u00E9>` in the query takes 36 bytes.
  The dataset text uses `<urn:ex:é>`.
- `CONSTRUCT { <urn:ex:s> <urn:ex:p> <https://example.org/é> } WHERE {}`
  from @impl-zkvm-vectors takes 49 bytes.

=== From the test-vector section of the TEE method: conformance tests of the implementation

The `aws-nitro` tests of revision `569345c` in `proof-methods/tee/tests/tee.rs`
use a test root and certificate chain. They exercise the local request and
response formats and run the handler outside an enclave.

- `every_query_round_trips_for_one_and_four_credentials` expects acceptance of
  the five fixture queries with one and four `eddsa-rdfc-2022` credentials.
- `rejections` expects refusal for invalid request, journal, document, age,
  measurement and signature-mode cases. `certificate_path_constraints` covers
  chain length, key usage, critical extensions and validity at both checked times.
- The enclave handler answers a `DESCRIBE` query with a rejection, which comes from the
  admission of the query before any evaluation. Evaluation refusals lie outside this evidence
  (#link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7]).
- The embedded root certificate has the digest that #link("../zksparql-tee-method/#sec-tee-platforms")[Platforms] gives.

The `gcp-confidential-space` fixtures in
`proof-methods/tee/tests/confidential_space.rs` use two test RSA keys, a local
key set, test claims and a stand-in launcher. They exercise the relation outside
a Confidential VM. Google-signed tokens lie outside these fixtures.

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

- Both `TeeAttestation` constructors accept `maxAge` values of 1 and 600000
  milliseconds and reject out-of-range values. On both platforms the verification
  tests expect rejection for request mismatches and stale evidence.
- The Nitro cases also expect refusal for an unavailable enclave or a measurement
  mismatch.

=== From the implementation status section of the TEE method

This non-normative section covers both platforms on 16 December 2026 (`4b18f3d58`).
Table 4 of the method lists the two registered suites. The table below also covers local support.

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

TEE entry points and local operations.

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
(STORE, #link("../zksparql-answers/#prem-store")[premises of Answers]).

At `ae013b892` (pull request 7565, not merged) the evaluator builds the credential graphs and the
issuer graph of #link("../zksparql-zkvm-method/#sec-zkvm-dataset")[the zkVM dataset section] and frames the string of
#link("../zksparql-zkvm-method/#req-zkvm-15")[ZKVM-15] step 3. The code does not yet use the identifier
`urn:sparq:vcq:method:tee-attestation:v2`. It names version 1, and its adapter offers only queries
over the default graph.

At `4b18f3d58`, `site/public/ns/vcq/vectors/index.json` lists P1, P2,
the negative cases and the further cases as unpublished.
