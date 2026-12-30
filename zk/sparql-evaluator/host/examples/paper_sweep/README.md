# Host measurement boundaries

`paper_sweep` writes `sparq.zk-paper-sweep.v3` JSONL. Records without `schema`
are the legacy schema; readers also accept `sparq.zk-paper-sweep.v1`. The audit
loader validates v2 and v3 records and keeps reading legacy archives. V3 adds
bincode companion sizes; the existing JSON size fields and encoding identifiers
retain their previous meanings.
All `*_ns` values are local wall-clock samples in nanoseconds.

The authenticated RDF method is `urn:sparq:vcq:method:risc0-authenticated-rdf:v6`.
The records distinguish its `relation_version` of 6 from the request and journal
`wire_version` of 5. The harness uses the embedded guest and pin from this checkout.
Each credential supplies a named graph. The default graph merges the claims,
and `GRAPH vcq:verifiedIssuers` links each credential graph to its authorized
issuer. The runner checks the native `sparq-engine` result against the synthetic
fixture. Executor runs additionally compare the complete guest and native
journals. A refused entry retains the host's `query_profile` and the evaluator's
`native_rejection` when available. These may differ because of check order.

| Field | Boundary |
| --- | --- |
| `issuer_sign_ns[]` | Inclusive host issuance boundary: key construction, canonicalization, hashing, preparation, tree work where applicable, primitive signing and witness-form assembly. One entry per credential. |
| `issuer_signature_primitive_ns[]` | Only `SigningKey::sign` on the prepared message. Key construction, signature byte conversion, salt framing, canonicalization, hashing and message preparation are outside. |
| `issuer_merkle_tree_ns[]` | For S4, typed leaf encoding/hashing over parsed canonical quads, leaf sorting, leaf-row allocation and root computation. Canonicalization, parsing, proof-config hashing, signed-message hashing, document reassembly and signing are outside. Entries are null for RDF-C. |
| `credential_bytes[]` | Existing document plus proof-configuration UTF-8 bytes; unchanged. |
| `credential_encoded_bytes[]` | Minified `serde_json` number-array encoding of the complete `SignedCredential`, before revealed signatures are removed. Includes escaped document and proof configuration, raw proofValue bytes as a JSON byte array, Merkle salt where applicable, field names and framing. |
| `credential_bincode_bytes[]` | Bincode encoding of the same complete `SignedCredential`, including proof bytes and salt, before signature removal. |
| `native_evaluate_runs[].total_ns` | Observed native evaluation through journal construction or rejection. The main sweep and scoped queries use the same boundary. |
| `native_evaluate_runs[].phase_ns` | Per-phase intervals within that evaluation, using the relation's phase marks. |
| `native_evaluate_runs[].detached_signature_ns` | Strict verification of detached signatures against the native journal and request, timed after evaluation. Signature matching and ordering are outside both timers. Null when the check is skipped, including hidden mode and evaluation rejection. |
| `proofs[].presentation_bincode_bytes` | Bincode encoding of the same complete `AnswerPresentation`, including receipt, metadata, journal, optional signatures, lengths and enum tags. |
| `proofs[].presentation_bytes` | Existing receipt JSON bytes plus raw detached-signature bytes; unchanged. |
| `proofs[].presentation_encoded_bytes` | Minified `serde_json` number-array encoding of `AnswerPresentation`: the complete nested `Presentation` (receipt, journal and receipt metadata) and detached signatures in journal order, or null in hidden mode. |
| `proofs[].verify_ns` | Aggregate production verification of that decoded envelope, including timing bookkeeping. Encoding, decoding and native-oracle comparison are outside. |
| `proofs[].verifier_receipt_ns` | Succinct-kind check, receipt verification with dev mode disabled and independently approved image identity, then journal decoding. |
| `proofs[].verifier_signature_ns` | Strict revealed-signature checks, once, after journal binding. Null in hidden mode. |
| `proofs[].verifier_request_ns` | Sum of disjoint intervals for entry-point mode guard, query/profile and request validation, journal binding, then nonce consumption. Preserves the original ordering around the other stages. |
| `proofs[].verifier_stages_ns` | Sum of the three work timers from that one verification. Timers never nest; timer bookkeeping and function return overhead remain in the aggregate only. |

The JSON carrier fields use serde_json number-array encoding: byte vectors and
receipt words serialize as arrays of JSON numbers. Minifying whitespace does not
make this a size-efficient binary carrier. The JSON size fields are useful for
that specific encoding; they are not a compact proof-size convention.

`credential_compact_encoding` and `presentation_compact_encoding` identify the
companion `bincode-1.3.3-fixint-le-v1` encoding. It uses the pinned SDK client's
existing bincode codec: fixed-width little-endian integers, binary byte vectors,
length prefixes, option discriminants and enum tags. Each companion serializes
the same complete typed value rather than summing component lengths. Tests decode
both carriers and compare their full JSON values. Bincode is a local companion,
without a claim of standardized interoperability or transport compression.
The JSON carrier remains the sweep's decoded verification input; the bincode
companion gives the paper a reproducible compact carrier convention.

For S4, `issuer_sign_ns` is a host re-implementation boundary. Schema v1 delegated
to `merkle_suite::issue`; v2 and later use the instrumented host issuer, whose
allocation, parsing strategy and timer overhead differ. The field name
is retained, but schema v1 and v2 archives are not strictly comparable. `run()`
checks byte equality with `merkle_suite::issue` after the timers stop and aborts
on drift, before native admission. This equality establishes issued bytes, not
equality of execution cost.

Timed inputs and outputs pass through `std::hint::black_box`. No warm-up is run
and no sample is automatically discarded. The first issuer, native evaluation,
standalone signature check and proof/verifier sample in a process can be cold;
later configurations share process state. Campaign analysis must declare its
warm-up/drop policy and retain that first-sample distinction. The reference S4
issuance check runs after the sampled issuance and can warm subsequent work.

`credential_encoding` and `presentation_encoding` identify the JSON encodings.
The host decodes the measured answer bytes into the same envelope that it verifies.
The independent verifier request is not holder-sent answer data. This encoding is
local to the low-level API, without HTTP/TLS framing or a claim of standardized
interoperability. The optional VCQ adapter supports only hidden RDF-C and therefore
cannot supply the common encoding for this grid. The credential encoding is the
complete host credential carrier, rather than JSON-LD or an RDF serialization with
an embedded proof graph.

Native issuance and credential sizing need no receipt or executor. `--execute`
and `--phases` add executor work without proving. `--prove N` alone enables real
proof generation and the answer-size/verifier split samples. Without a receipt,
`verifier_split_status` is `not_measured_no_receipt` and `proofs` is absent; it is
`measured` when proof samples are present. A rejected configuration retains its
issuance and credential-size samples. No receipt or answer size is estimated.

The sweep uses a fresh in-memory `CountingNonces` store for each proof sample;
request timing includes its `consume` call.

The existing top-level `verifier_signature_check_ns` is a separate native-journal
sample retained for compatibility; it is not part of the new verifier split.
Earlier scoped samples included detached verification in `total_ns`. The
`detached_signature_ns` field identifies samples with the shared boundary.
The executor audit reports how many detached-signature samples were recorded
per configuration. Genuine receipt collection uses the sweep for build identity
and reports zero native detached-signature samples.
Existing paper keys in `zkexec` describe executor phases and keep their meanings;
no host timer is substituted for them. `--phases` continues to measure journal
construction, without isolating the guest's final commit.

For an already retained answer, `paper_verify REQUEST.json ANSWER.json` reads the
independent expected request and verifies the answer using the same stages, with
no proof generation or executor. `paper_verify --size-only ANSWER.json` measures
the complete carrier without checking a receipt and emits `verified: false` with
no timing fields. The sibling emits `sparq.zk-paper-verification.v2` records with the bincode
companion size; earlier sibling v1 records contain only JSON sizes.
`presentation_received_bytes` counts the actual file bytes, including whitespace;
`presentation_encoded_bytes` counts minified serde_json number-array re-encoding.
`presentation_bincode_bytes` counts the complete companion encoding. Its fresh in-memory
single-use nonce store is local to one invocation, not persistent verifier state.
The ordinary sweep still emits one record per configuration.

The legacy sets use the campaign's `/usr/bin/time -v` boundary for peak memory.

## Campaign evidence

Run the full campaign with `bench/zk-paper/run-campaign.sh`. The Azure
launcher uses its defaults on `Standard_D8s_v5` with a 24-hour cap. To
inspect the resolved schedule, use the plan-only command from the frozen checkout.

```sh
bash bench/zk-paper/run-campaign.sh --out /tmp/campaign-plan-check --plan-only
```

The command writes and prints `campaign-plan.json`. `--phases` filters this
order using a comma- or space-separated list.

```text
env noir-build e7-controls e8-circuit e9-negative zkvm-build e8-zkvm-n1
e14-roles e12-catalogue e13-scaling e8-zkvm-n2 e12-coverage e15-universal
zkvm-executor e8-zkvm-n4 e12-receipts summary
```

`e7-controls` has a 14400-second budget. `e8-circuit` runs `running-example`
with `--compile-once`. For cases that compile a circuit, the first record
measures cold setup, and later records reuse the compiled program and key
with `compile_cache` set to `reused`.

| Proof units | Repetitions per unit | Proof budget (s) | Budget option |
| --- | ---: | ---: | --- |
| `q1u-n1`, `q2-n1`, `q4-n1` | 3 (`--zkvm-reps-n1`) | 9000 | `--zkvm-unit-budget-n1` |
| `q1u-n2`, `q2-n2`, `q4-n2` | 1 (`--zkvm-reps-n24`) | 7200 | `--zkvm-unit-budget-n2` |
| `q1u-n4`, `q2-n4`, `q4-n4` | 1 (`--zkvm-reps-n24`) | 12600 | `--zkvm-unit-budget-n4` |
| Hidden roles fallback proof | 1 | 9000 | `--zkvm-unit-budget-n1` |
| Revealed roles proof | 1 | 5400 | `--zkvm-unit-budget` |
| Each genuine receipt case | 1 | 5400 | `--zkvm-unit-budget-receipt` |

`--zkvm-unit-budget` overrides every proof budget. Hidden roles normally
reuse the retained `q1u-n1` proof. The plan allows 60 extra seconds per proof
unit to write evidence. Before starting each unit, the driver checks that
its full planned timeout and 15-second shutdown grace fit before `--deadline`
minus `--reserve` (1800 seconds by default). A skipped unit is named in its
`skipped_no_time` record in `progress.jsonl`, and later units still get checked.
For standalone steps, use `SPARQ_BENCH_BUDGET_<STEP>` with the unit name
uppercased and hyphens replaced by underscores.

The additional sets emit `sparq.zk-paper-evidence.v2` JSONL with
`schema_revision`, `build_commit`, `build_dirty`, `image_id` and `dev_mode`.
Set `SPARQ_BENCH_BUILD_COMMIT` and a `true` or `false` value for
`SPARQ_BENCH_BUILD_DIRTY` when compiling. Unset build stamps appear as JSON
null. The image ID is the digest in the same
little-endian hex representation as the campaign guest pin. Use the
campaign's RISC Zero environment, keep `RISC0_DEV_MODE` unset and set
`SPARQ_BENCH_PROVIDER` and `SPARQ_BENCH_VM_SIZE` to identify the VM.

```sh
source /root/bench-env.sh
unset RISC0_DEV_MODE
export SPARQ_BENCH_BUILD_COMMIT="$(git rev-parse HEAD)"
export SPARQ_BENCH_BUILD_DIRTY=false
if [ -n "$(git status --porcelain)" ]; then export SPARQ_BENCH_BUILD_DIRTY=true; fi
export SPARQ_BENCH_PROVIDER=Azure SPARQ_BENCH_VM_SIZE=Standard_D8s_v5
campaign_target="$PWD/zk/sparql-evaluator/target"
cargo_bench() {
  nice -n 19 env CARGO_BUILD_JOBS=1 CARGO_TARGET_DIR="$campaign_target" RISC0_BUILD_LOCKED=1 \
    cargo "$@" --manifest-path zk/sparql-evaluator/Cargo.toml
}
cargo_bench build --locked --release -p sparq-proved-evaluator --features phase-cycles \
  --example paper_sweep --example export_authrdf_guest --example export_guest
sweep_bin="$campaign_target/release/examples/paper_sweep"
```

### Matched costs

```sh
"$sweep_bin" --set matched --only "$query" --n "$count" --suite eddsa --mode hidden \
  --prove "$reps" --timeout-seconds "$unit_budget"
```

Run one unit for each combination of `q1u`, `q2`, `q4` and credential count
`1`, `2`, `4`. The full `<query>-n<count>` ID also works with `--only`.
Q1u is the settled variant of the unscoped ASK, called `q1-false` in the
original circuit source. The record includes the exact query, per-credential
RDF claims, answer, and the differences in credential proof configuration
and authentication. Unordered SELECT rows are compared as bags. The same
signed inputs feed the disclosed verifier's `native_evaluate_runs`.
The disclosed baseline supports the two EdDSA suites. The record identifies
the lack of a disclosed baseline for `schnorr-poseidon2-merkle-2026`.

Each successful sample measures the holder's witness assembly, host admission
and SDK input encoding together. Fixture issuance is outside that boundary.
Proving starts with the SDK client bootstrap, includes the fresh external
prover process and ends when the SDK returns the receipt and session stats.
Verification runs in-process after the answer is decoded. Each receipt and
presentation byte field measures its complete identified JSON encoding.
`peak_rss_kib` is the Linux `wait4` peak of `r0vm`, including its threads.
Python is required for the SDK launcher, and the temporary directory must
permit execution. Timing summaries use linearly interpolated quartiles over
all completed samples. Sample order preserves the first verifier call.

`--timeout-seconds` shares a budget across the configuration's proof attempts.
Use it inside the campaign's outer time budget to allow the process to emit
its final record. A failed proof retains the baseline and any earlier verified
samples, emits `attempted_not_proved` and returns a nonzero status. A SIGKILL
without supporting OOM evidence is reported as a signal. The outer campaign
log covers hard termination of the host itself. Omit `--prove` for a native-only
fixture check. Add `--retain DIR` to a one-configuration proof command to
save its first verified answer and independent request in a new directory.

### Issuer-scoped controls

The original ASK and SELECT controls join the reserved issuer graph to a
credential graph. Their returned-payment conditions combine `GRAPH` with
`NOT EXISTS` or `EXISTS`. The current admission profile refuses every such
control, including `e2-q1-credential-issuer-shared-record`. The harness
preserves their queries, IDs and fixture expectations and reports the
refusal. With `--execute` it also records whether the guest aborted.
Use the existing `--set determinism --only credential-graph-issuers` case to
exercise an admitted issuer-graph join.

The circuit harness accepts only `https://w3id.org/sparq/vcq#verifiedIssuers`
for `SPARQ_BENCH_ISSUER_GRAPH` and uses that value when the variable is unset.
On Azure, `SPARQ_BENCH_EXPECTED_IMAGE_ID` optionally records the expected
image ID for the selected checkout.

### Genuine receipts and feature coverage

```sh
driver=$(cargo_bench test --locked --release -p sparq-proved-evaluator --features phase-cycles,vcq-authenticated \
  --test vcq_authenticated_genuine --no-run --message-format=json \
  | jq -er 'select(.reason == "compiler-artifact" and .target.name == "vcq_authenticated_genuine") | .executable')
authrdf_dir="$out/zkvm/guest-v6"
exact_dir="$out/zkvm/guest-exact"
"$campaign_target/release/examples/export_authrdf_guest" "$authrdf_dir"
"$campaign_target/release/examples/export_guest" "$exact_dir"
python3 zk/sparql-evaluator/scripts/paper_receipt_evidence.py \
  --only "$case" --sweep "$sweep_bin" --driver "$driver" \
  --authrdf-artifacts "$authrdf_dir" --exact-artifacts "$exact_dir" \
  --out "$out/zkvm/receipts/$case" --timeout-seconds "$unit_budget"
"$sweep_bin" --set coverage --execute
```

Use the `vcq_authenticated_genuine` ignored test executable and the guest
exports from the same frozen checkout as `paper_sweep`. The receipt command
runs the generator from `.github/workflows/zk-authrdf-genuine.yml` for one
case, retains its proof, request and log, and emits one record. The supported
case IDs are listed in `--help`. The row-bound case records a verified
receipt and a refused presentation with the protocol's reason. A failed
regeneration preserves its exit status and identifies the image and date
of the earlier audit.

Coverage uses the signed `sweep.json` queries with both blank-node fixture
variants. The single record lists cases and counts by fixture, for the
evaluator and for the host prove/verify profile combined with the evaluator
outcome. The entry-point data comes from the actual host profile check.
`--execute` runs the pinned image and checks its journal or refusal against
the native relation. Omit it for a separately labeled native-only record.

### Issuer and verifier roles

```sh
"$sweep_bin" --set roles --reps "$reps"
"$sweep_bin" --set roles --mode hidden --proof-dir "$retained_q1u" --reps "$reps"
"$sweep_bin" --set roles --mode revealed --prove 1 --n 1 \
  --reps "$reps" --timeout-seconds "$unit_budget"
```

Issuance emits one record per suite and size, with inclusive issuance,
primitive signing, and applicable Merkle-tree samples. The verifier emits
one record for the selected mode. Each sample checks the same genuine
presentation against its independent request with a fresh nonce store.
The revealed verifier runs strict checks for all detached signatures.
Either verifier mode accepts a retained answer or can generate its own
payment proof with `--prove 1`. The issuer sweep and retained-proof
verification run natively. Generating the presentation runs the prover.
