# VC-API interoperability endpoint

The default-off `sparq-vc/vc-api` feature provides a native test service and
in-process axum router. It signs credentials with Data Integrity
`eddsa-rdfc-2022`, using Ed25519, SHA-256 and RDFC-1.0 Appendix A for
blank-node hashing and canonical output. `sparq-jsonld` expands the document
and converts the expanded text to RDF with remote loading disabled.
Language direction uses the JSON-LD 1.1
`i18n-datatype` mapping.

The issuer key is **test-only**. Generate a dedicated seed for this service,
never reuse it, and keep it in the environment. `GET /did.json` publishes only
the public verification method and explicitly marks the document `testOnly`,
using `https://sparq.jeswr.org/ns/vc-api#testOnly` for that context term.

## Configuration and native startup

Prepare the official context cache **before** starting the service, on a host
with network access. This script downloads VC v1/v2, examples v2, Data Integrity
v1/v2, Multikey v1, and DID v1, preserving the original bytes and writing a
SHA-256 provenance manifest. Review and retain that manifest with suite results.
The service reads the cache once at startup; request handling uses memory only.
Uncached context URLs and imports return an error; related resource IDs are never retrieved.

```sh
python3 crates/sparq-vc/vercel/prepare-contexts.py
export SPARQ_VC_TEST_SEED="$(python3 -c 'import secrets; print(secrets.token_hex(32))')"
cargo run -p sparq-vc --features vc-api --bin sparq-vc-api
```

| Environment variable | Default | Effect |
| --- | --- | --- |
| `SPARQ_VC_TEST_SEED` | Required | Ed25519 test seed, exactly 64 hexadecimal digits; never printed or stored by the service |
| `SPARQ_VC_CONTEXT_DIR` | `crates/sparq-vc/vercel/contexts` | Trusted context directory loaded by the native runner at startup |
| `SPARQ_VC_BIND` | `127.0.0.1:3000` | Native HTTP listener address |

## HTTP contract

| Route | Request | Success |
| --- | --- | --- |
| `POST /credentials/issue` | `{"credential": {...}, "options": {...}}` | 201, `{"verifiableCredential": {...}}` |
| `POST /credentials/verify` | `{"verifiableCredential": {...}, "options": {...}}` | 200, `{"verified":true,"checks":["proof"],"warnings":[],"errors":[]}` |
| `POST /presentations/verify` | `{"verifiablePresentation": {...}, "options": {...}}` | 200, the same verified proof-check result |
| `GET /did.json` | None | 200, public test issuer DID document |

Malformed JSON, invalid credentials, unsupported options, and invalid proofs
return 400 with `verified: false`, empty `checks`/`warnings`, and
`errors:[ProblemDetails]`, following the VC-API successor's
[Error Handling](https://w3c.github.io/vcalm/#error-handling) and
[Verification Errors vs. Warnings](https://w3c.github.io/vcalm/#verification-errors-vs-warnings)
sections. Each problem has `type: "https://sparq.jeswr.org/ns/vc-api#ValidationError"`,
`title: "ValidationError"`, HTTP `status`, a readable `detail`, and a `message`
string extension; the top-level body mirrors these problem fields.
JSON and JSON-LD media types are
accepted. Unknown routes return 404 and unsupported methods return 405 with
the same problem shape. Request bodies are limited to 256 KiB and JSON nesting depth 64.
Presentations contain at most 32 credentials; each document has at most 64
proofs, each proof at most 64 references, and chains at most 16 proofs deep.
RDF canonicalization has fixed input/output, HNDQ-call and permutation limits.

Issue accepts `type: "DataIntegrityProof"`, `cryptosuite: "eddsa-rdfc-2022"`,
`proofPurpose: "assertionMethod"`, `verificationMethod` naming this service's
key, `created`, `domain`, and `challenge` in `options`. Defaults select those
identifiers and the current UTC creation time. The service fills an absent
issuer and replaces a well-formed supplied issuer identifier with its own
`did:key`, preserving issuer metadata. Explicit malformed issuers are rejected.
Already secured credentials are rejected. VC v1 credentials receive the Data
Integrity v2 context if needed.

Verify accepts `checks: ["proof"]`, `domain`, `challenge`, and the supported
`type`, `cryptosuite`, and `proofPurpose` identifiers. It requires each terminal
proof's method to belong to the credential's `did:key` issuer and checks every
proof in a nonempty proof set. `previousProof` accepts a string or nonempty
list of IDs in the set; referenced proofs verify first and may have different
`did:key` controllers. Unknown, missing, duplicate, self and cyclic references
are errors. Other cryptosuites are unsupported.
Dates may be any `xsd:dateTimeStamp` and are checked for interval ordering;
a credential with the v1 context needs an `issuanceDate`;
verification with `checks: ["proof"]` does not apply a current-time validity policy.
Status and schema properties are checked for data-model shape. Related-resource
objects are signed as supplied without retrieving their IDs. If an ID names any
document already held in the offline cache, issuance and verification compare
all supplied digests against its exact held bytes. Every cached context and any
additional trusted cached document is covered. Unknown IDs are accepted unchanged
when their shape and digest encodings are valid; integrity of resources the
service does not hold is **not checked**. IDs must be unique absolute IRIs;
a digest is required. `digestSRI` and `digestMultibase` each accept a string or
a nonempty array of strings. `digestSRI` accepts SHA-256/384/512 hash expressions
with ASCII case-insensitive algorithm names and standard or URL-safe base64
with or without padding. `digestMultibase` accepts SHA-256/384/512,
SHA3-256 and SHA3-384 multihashes in unpadded base64url (`u`) or base58btc (`z`),
and the pinned suite's bare SHA-256 digest with `u`. The optional `mediaType` is a
nonempty string.
Held-byte mismatches return `relatedResource digestSRI mismatch
for held resource` or `relatedResource digestMultibase mismatch for held resource`
in the problem's `detail` and `message`; these errors do not imply a remote fetch.
The staged credentials-v2 fixture and cache use the GitHub document's exact bytes,
which match the suite digests. The npm document has the same JSON-LD content
with different formatting and therefore different resource digests.

Presentation verification checks its context order, type, optional ID/holder,
every embedded credential through the credential verifier, and every presentation
proof with purpose `authentication`. Request challenge/domain options bind the
presentation proofs. Domain accepts a string or a nonempty array of strings.
Verification compares the full domain sets regardless of order, and matches the
challenge string exactly. Credential assertion proofs use the credential verifier's
default proof check. An omitted holder is supported; when present, it must match
the terminal proof's `did:key` controller. A missing proof, unsupported kind, or
failed proof returns an error. Binding applies to every terminal proof, so this
profile rejects an issuer proof followed by a different notary's countersignature
and unordered credential proof sets containing another co-signer.

Issuance and verification share a compatibility leniency beyond the JSON-LD 1.1
context processing algorithm, matching jsonld.js 9.0.0. An inline context-array
entry containing `@context` is replaced once by that key's object value;
sibling keys are ignored. A wrapped string, array, null or other non-object entry
is an error. A direct local context wrapper is resolved first, so its value can
instead be an object, a context URL or an array. The same processing covers nested
and scoped contexts and documents loaded from the offline cache. Hashing uses the
processed contexts; the issued document retains the submitted context spelling.
Enveloping operations are outside this service's scope.

## Run the W3C suites

The `VC-API interoperability` workflow runs on review-ready PRs that change
`sparq-vc`. Once the workflow file is on the default branch, it can also be
dispatched for a specific branch or tag.
[GitHub's manual dispatch requirements](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/manually-run-a-workflow#configuring-a-workflow-to-run-manually)

Download `vc-api-w3c-reports` from the run. The workflow uploads available
reports and logs even when a suite fails.

For a direct run, use a clean sparq checkout and a host with Node.js 24 or
newer, npm, Rust, Python 3, curl, git, tar, internet access, and permission to
bind `127.0.0.1:3000`. Git access is still needed for other dependencies in
the upstream lockfiles.

```sh
VC_SUITE_ROOT="$HOME/tmp/sparq-vc-suites" \
VC_REPORT_DIR="$HOME/tmp/sparq-vc-reports" \
  bash crates/sparq-vc/vercel/run-w3c-suites.sh
```

The script records the sparq commit after checking for tracked and untracked
changes. It exports each pinned suite and registry commit into a temporary run
directory. Before building, it verifies the SHA-256 digests of the context
snapshots against the manifest in `crates/sparq-vc/tests/api-fixtures/contexts`
and stages those exact bytes for the service.
It generates an environment-only test seed, builds and starts the native service,
and writes `localConfig.cjs` in each temporary suite using the registry README's
[Testing locally](https://github.com/w3c/vc-test-suite-implementations#testing-locally)
format. Issuer, credential verifier, and `vpVerifiers` entries carry `vc2.0`
and `eddsa-rdfc-2022` tags. The runner removes the Git registry dependency from
each temporary suite's manifest and lockfile before running `npm ci` for the
remaining dependencies. It links the pinned registry export into each suite's
`node_modules`, runs both suites with sparq selected, and writes per-suite JSON
reports, logs, source revisions, the snapshot manifest, the public DID, and
`counts.json` with tests/passes/failures/pending counts. It exits nonzero on
suite failures, still attempting both suites. Cached checkouts and existing
suite JSON reports are left intact.
The runner also refuses an existing HTTP listener on its port.

`VC_SUITE_ROOT` holds the Git clones, which must have the exact revisions
printed by the script checked out. Local edits, extra files, and existing Node
dependencies in those clones are excluded from the exports. `VC_SUITE_ROOT`
defaults to `${TMPDIR:-/tmp}/sparq-vc-suites`; `VC_REPORT_DIR` defaults to
`${TMPDIR:-/tmp}/sparq-vc-reports`. The script invokes Mocha directly to avoid
`pretest` fetching a moving registry branch.

Rust fixtures and handler tests exercise the pinned request shapes in-process.
Use the reports from the hosted or direct run for live suite results.

## Vercel packaging

This directory is a standalone, `publish = false` deployment workspace under
`sparq-vc` so the CI selector attributes its changes to that crate. It is
excluded from the parent crate package and is not a root workspace member. Its
`vercel_runtime` handlers share the same axum router through `tower::oneshot`.
Each route has its own `[[bin]]`; `vercel.json` maps the public paths. The build
script embeds the prepared contexts, so the deployed handlers require no context
filesystem or network access. Only `SPARQ_VC_TEST_SEED` is read at runtime.

On a network-enabled host, prepare the cache as above, then compile the adapter:

```sh
cargo check --manifest-path crates/sparq-vc/vercel/Cargo.toml --bins
```

Use `crates/sparq-vc/vercel` as the Vercel project root and keep the repository
checkout, so the Rust path dependencies resolve. Vercel builds the Rust functions
directly and skips the project install step, so `vercel.json` runs
`prepare-contexts.py` as the build command. Its output directory is the prepared
`contexts/` folder, which serves the public W3C context copies as static files.
Set `SPARQ_VC_TEST_SEED` (64 hex digits, a test-only key) in the project's
environment settings; never commit or print it.

## Local checks

The Python deployment tests use Node.js 24 or newer and npm for a local install
fixture with Git network access disabled.

```sh
python3 -B -m unittest discover -s crates/sparq-vc/vercel/tests -v
cargo test -p sparq-vc --features vc-api
cargo clippy -p sparq-vc --features vc-api --all-targets -- -D warnings
```

Tests drive handlers through `tower::oneshot` without binding TCP. The pinned
runner and W3C-shaped handler tests use the same official context snapshots.
Fixture provenance and license copies are in `crates/sparq-vc/tests/api-fixtures/`.
