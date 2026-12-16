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
(#link("../zksparql-tee-method/#req-tee-33")[TEE-33])\; a token with two different strings of `eat_nonce` in the other
order, for which `UserData` and `Nonce` succeed and `Verify` fails at step 8, and one
with the correct first string and another second string, for which it fails at step 9\;
one method proof checked against statements that each change one field, `request`,
`entry`, `policy`, `resultKind` or `revealedRecords`, each of which step 3 of `Verify`
refuses (#link("../zksparql-tee-method/#sec-tee-binding")[Binding, freshness and possession])\; a request whose `maxAge` is changed to another value that
still admits the tested age of the document, with the statement rebuilt for it, for which
the original method proof fails at step 8 of `Verify`, because the request digest, and
with it the expected journal, changes (#link("../zksparql-tee-method/#sec-tee-binding")[Binding, freshness and possession])\; a statement whose witness commitment is correct and differs
from the agreed commitment of the request, for which the enclave program refuses at G9
and `Prove` fails (#link("../zksparql-tee-method/#sec-tee-soundness")[Soundness and completeness])\; and an `aws-nitro` document whose `cabundle`
begins with a well-formed certificate other than the pinned root, which `Parse` accepts
and C1 refuses. Two cover row 8a of Table 1: a credential whose `@context` lists another
context after `https://www.w3.org/ns/credentials/v2`, which the context loader refuses
in the Verify Proof of the profile steps, before Convert Payload runs, and a credential
with a node object that names another context\; Obtain Credential Graph raises
`CREDENTIAL_NOT_ADMITTED_ERROR` for both. Two cover #link("../zksparql-answers/#req-vcq-dat-5")[VCQ-DAT-5]: a credential
signed with an upper-case language tag, whose signature fails in the Verify Proof of the
profile steps, which writes the tag in lower case before canonicalization
(#link("../zksparql-answers/#sec-profile-rdfc")[`sec-profile-rdfc`]), so that Obtain Credential Graph raises
`CREDENTIAL_NOT_ADMITTED_ERROR`, and a guest input that carries it, which the enclave program refuses at G1. On `gcp-confidential-space`, unless a vector states another
delivery or a change of the audience policy, each direct call of `Prove` in this plan is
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
machine, whose other part receives the arguments over the connection of #link("../zksparql-tee-method/#req-tee-20")[TEE-20],
checks the current pair of the holder service in step 2 of `Run` and sends nothing to the
workload, and one whose
pair it withdraws between the two calls of `Run`\; equal approved and entry audiences, none of
them reserved, from a sender that the workload has not authenticated as its authorized
prover, which the enclave program refuses (#link("../zksparql-tee-method/#req-tee-28")[TEE-28])\; each of the two reserved
audiences at the admission of the entry and again at the enclave program\; an approved
audience that differs from the entry audience, which the enclave program refuses
(#link("../zksparql-tee-method/#req-tee-28")[TEE-28])\; and a token whose `aud` names a further recipient, which K2 and the
release test of #link("../zksparql-tee-method/#req-tee-32")[TEE-32] refuse. Three cover the release test: a token with a value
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
  evaluation, the cases of #link("../zksparql-zkvm-method/#req-zkvm-7")[ZKVM-7].
- The embedded root certificate has the digest that #link("../zksparql-tee-method/#sec-tee-platforms")[Platforms] gives.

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
  #link("../zksparql-tee-method/#req-tee-22")[TEE-22], and its two strings are the digits of the user data and of the document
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

=== From the implementation status section of the TEE method

This section is non-normative. It describes revision `569345c`, which implements both
platforms. The normative text states the
intended method.

#table(
  columns: (2fr, 2.8fr),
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
  [`confidential_space::verify_token`], [`Parse`, `Chain`, K1 to K7, the
    freshness test of `Verify`, `Debug` and the comparison of the image digest, with the
    key set as an argument, subject to the differences below for K2, K8, W3, W4 and the
    image digest. It counts `exp`, `nbf` and `iat` in whole seconds, as K3, K4 and step 6
    of `Verify` do.],
  [`confidential_space::verify`, `verify_attested`], [The remaining steps of `Verify`, in
    hidden mode.],
  [`protocol::evaluate`, `protocol::attest` with `confidential_space::TokenAttester`],
    [The relation code that `protocol::handle` calls, and the serialization of the token
    request of #link("../zksparql-tee-method/#req-tee-22")[TEE-22], with the audience of the differences below.],
  [`confidential_space::jwks_uri`, `Jwks::from_json`], [The tests on the discovery document
    and the candidate filtering of #link("../zksparql-tee-method/#req-tee-26")[TEE-26], subject to the difference below for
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
  statement (#link("../zksparql-tee-method/#req-tee-9")[TEE-9], step 4 of `Verify`).
- The statement digest is the SHA-256 digest of the tag of #link("../zksparql-tee-method/#req-tee-10")[TEE-10] followed by a
  JSON encoding of the journal record, in the place of the journal bytes of
  #link("../zksparql-zkvm-method/#req-zkvm-17")[ZKVM-17].
- The verifier forms its entry from a trust policy with a root, one PCR0 value and a
  largest age. The `parameters` of the entry hold `maxAge` as a string of decimal digits
  in the place of a number, and the age test reads the verifier's clock in whole seconds
  (#link("../zksparql-tee-method/#req-tee-7")[TEE-7], #link("../zksparql-tee-method/#req-tee-8")[TEE-8], step 6 of `Verify`).
- The verifier and the enclave handler take the implementation's own request structure, in
  the place of the documents of #link("../zksparql-answers/")[\[ZKSPARQL-ANSWERS\]], and the request digest is that
  of the canonical form of its RDF (#link("../zksparql-tee-method/#req-tee-13")[TEE-13]).
- The parser of the attestation document reads the first CBOR data item of each of three
  byte sequences, the `attestation` member, the content of the protected header and the
  content of the payload, and accepts bytes after it (#link("../zksparql-tee-method/#req-tee-16")[TEE-16]).
- The parser accepts a protected header with further entries beside the algorithm, of
  which it reads the first entry with the key 1, and an unprotected header with entries
  (#link("../zksparql-tee-method/#req-tee-16")[TEE-16], N2 and N3).
- The path validator builds paths with at most six intermediate certificates, where
  #link("../zksparql-tee-method/#req-tee-16")[TEE-16] admits a `cabundle` of up to eight certificates (#link("../zksparql-tee-method/#req-tee-17")[TEE-17]).
- The prover sends the guest input without an evaluation on the holder service before
  it, so without `Evaluate`, `decide` and step 2 of `Prove`, and checks the answer once,
  without steps 6 and 8 of `Prove` (#link("../zksparql-tee-method/#req-tee-1")[TEE-1], #link("../zksparql-tee-method/#sec-tee-prove")[Evaluate and Prove]).

The code for `gcp-confidential-space` shares the first, the second, the fourth
and the eighth of these differences, with the attestation token in the inner member
`attestation`. Eleven more are recorded for it.

- The verifier forms its entry from a trust policy with a key set, a token issuer, an
  audience, a set of image digests, a set of hardware models and a largest age, in the
  place of a pinned key set that the component formed. The entry's `verificationKey` is
  the UTF-8 encoding of the accepted image digests, one per line, and its `parameters`
  hold `maxAge` as a string of decimal digits and name the audience `tokenAudience` in the
  place of `audience` (#link("../zksparql-tee-method/#req-tee-7")[TEE-7], #link("../zksparql-tee-method/#req-tee-8")[TEE-8], #link("../zksparql-tee-method/#req-tee-26")[TEE-26]). The token issuer
  and the hardware models have the values of K1 and K6 unless the caller sets others
  (#link("../zksparql-tee-method/#req-tee-25")[TEE-25]).
- The audience of a token request is a setting of the operator of the workload, and is
  the method identifier `urn:sparq:vcq:method:tee-attestation:v1` where the operator
  sets none\; the normative text takes the approved audience from `parameters.audience` of
  the entry under the audience policy of the holder service, and the workload compares it
  with the entry audience and the reserved audiences before its token request
  (#link("../zksparql-tee-method/#req-tee-8")[TEE-8], #link("../zksparql-tee-method/#req-tee-22")[TEE-22], #link("../zksparql-tee-method/#req-tee-27")[TEE-27], #link("../zksparql-tee-method/#req-tee-28")[TEE-28]).
- The verifier tests that the audience is a member of `aud`, so it accepts an array that
  names further recipients beside it, where K2 requires the audience as the one recipient
  (#link("../zksparql-tee-method/#req-tee-25")[TEE-25]).
- The prover omits verifier identification under `domain`, the audience checks of
  `Supports` and before each send to the workload (#link("../zksparql-tee-method/#req-tee-27")[TEE-27]), and the token release test
  (#link("../zksparql-tee-method/#req-tee-32")[TEE-32]).
- The verifier reads neither `cmd_override` nor `env_override` of `submods.container`,
  which W4 types and K8 tests (#link("../zksparql-tee-method/#req-tee-23")[TEE-23], #link("../zksparql-tee-method/#req-tee-25")[TEE-25]).
- The configuration that `gcp/build-image.sh` writes sets the label
  `tee.launch_policy.allow_env_override` to three variables, `REPS`, `IMAGE_DIGEST` and
  `AUDIENCE`, from which the program of the workload image takes its settings
  (#link("../zksparql-tee-method/#req-tee-29")[TEE-29]).
- The key-set parser decodes `n` and `e` without a test of their shortest form
  (#link("../zksparql-tee-method/#req-tee-26")[TEE-26]).
- The verifier compares the image digest of a token with the accepted digests as strings,
  so it accepts a digest in any form that equals an accepted string in every character,
  where `Measure` requires 64 lowercase hexadecimal digits and `Verify` compares 32 bytes
  (#link("../zksparql-tee-method/#req-tee-7")[TEE-7]).
- The trust policy has a switch for tests that skips both tests of `Debug`, the debug
  status and the support attribute `STABLE`, so that it accepts a token for which `Debug`
  returns true (step 7 of `Verify`).
- The parser also reads a JSON array in the place of the JOSE header, of the claims set
  and of each object of `submods`, where the members of the array are the values of the
  names that the code reads, in the order of its declarations (#link("../zksparql-tee-method/#req-tee-23")[TEE-23], W3 and
  W4).
- The program of the workload image forms its fixture requests itself and takes its
  audience from its settings: it has no local channel on which a prover sends a guest
  input, and it authenticates no prover (#link("../zksparql-tee-method/#req-tee-14")[TEE-14], #link("../zksparql-tee-method/#req-tee-20")[TEE-20],
  #link("../zksparql-tee-method/#req-tee-28")[TEE-28], `Run`).

The code does not yet meet every requirement of this draft. The sparq project records each
place where the code differs from this draft as an implementation task, named by the
requirement identifiers of this document.

At sparq revision `941bc2de2`:

- #link("../zksparql-tee-method/#req-tee-34")[TEE-34] is not implemented: the verifier library takes a key set from its
  caller and has no rule for refreshing it. Vectors for the transitions of a key set
  (rotation, removal, failed retrieval, end of the freshness lifetime) are not published.
- The prover returns the token of the launcher after a size check alone: no code performs
  the release test of #link("../zksparql-tee-method/#req-tee-32")[TEE-32], and #link("../zksparql-tee-method/#req-tee-35")[TEE-35] and
  #link("../zksparql-tee-method/#req-tee-36")[TEE-36] are not implemented. No code tests a method proof of either
  platform against the release approval and the disclosure inventory
  (#link("../zksparql-tee-method/#req-tee-37")[TEE-37]).
- No audit has examined the measured software of an approved enclave image against
  #link("../zksparql-tee-method/#req-tee-5")[TEE-5], #link("../zksparql-tee-method/#req-tee-14")[TEE-14], #link("../zksparql-tee-method/#req-tee-15")[TEE-15],
  #link("../zksparql-tee-method/#req-tee-22")[TEE-22] and #link("../zksparql-tee-method/#req-tee-28")[TEE-28], nor the outputs and release
  controls of the enclave program.
- No conformance test covers Accept with competing acceptances across instances or the
  persistence of the challenge store across restarts (STORE,
  #link("../zksparql-answers/#prem-store")[premises of the main specification]).
- No entry point takes the documents of the main specification, and the repository holds no
  attestation document of a registered platform\; vectors P1 and P2 and the negative sets
  are not published.
- The error-precedence vectors are planned and not published: the direct call for
  `SELECT ?x WHERE { VALUES ?x { <urn:a> <urn:b> } }` with `maxResultSize` 2,
  `limits.resultRows` 1, a statement with one `<urn:c>` and the pair of `domain` and
  `parameters.audience` withdrawn just before the call, which fails in step 1 with no call
  of `Run`\; and the same withdrawal for an otherwise provable result.
