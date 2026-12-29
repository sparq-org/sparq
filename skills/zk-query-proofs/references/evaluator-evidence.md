# Exact-evaluator campaign evidence

The `real exact-dataset guest and proof` job (in the advisory
`zk-exact-evaluator` workflow: triggers in
`.github/workflows/zk-exact-evaluator.yml`, path sets in
`scripts/ci_exact_evaluator_paths.py`) executes
`scripts/ci_exact_evaluator_evidence.py --output NEW_DIRECTORY`. This GitHub
Actions helper requires the actual event context and installed pinned toolchain;
it has no mock or missing-tool success path. It runs native semantic tests,
every host integration test (including actual guest rejection and genuine proof
tests), and detached-workspace Clippy. Relevant changes include the vendored SDK.

The parallel `guest execution reproducibility` job (`guest-reproducibility`)
runs the executor checks in `guest_determinism.py` and uploads their records
separately. It compares repeated guest counts and journals while varying the
SDK initialization entropy reply, and rejects other randomness requests. This
is sampled execution evidence and produces no proofs or receipts.

On pull requests limited to engine, core or substrate inputs, classification
requires reproducibility alone. Other evaluator inputs also require the proof
campaign. Both jobs require explicit valid `required` and `proof_required`
outputs before setup; uncertain classification requires both checks. Push,
merge-group and manual-dispatch proof selection retain their full input scope.
Both jobs use the local `zk-exact-setup` composite with separate cache keys;
the proof job also requests its host Clippy component.

Each proof-campaign run exports the following as one SHA-pinned Actions upload:

- `source.json`: checked-out commit/tree and SHA-256 inventory of tracked files.
- Host and guest Cargo metadata: locked dependency resolution and enabled features.
- `artifact/guest.bin` and `artifact/pin.json`: the exact executable and its full
  byte digest plus RISC Zero image ID.
- `receipts/`: synthetic integration-test receipts, independently verified with
  the exported image after their request-binding/tamper assertions pass.
- Command logs and `evidence.json`: actual toolchain versions/binary hashes,
  command statuses and durations, fixture inventory and observed HAL targets.

The helper rebuilds every local path package in both host and guest target
namespaces, including the patched SDK. Locked registry dependencies retain their
cache. It compares source identity before/after execution, re-exports the
embedded guest after lint, and rejects artifact drift or missing receipt exports.
Receipt export also checks that the tested binary's embedded pin equals the
exported pin. An existing output directory cannot be overwritten or reused.

For a pull request, `checkout_sha` identifies the tested merge checkout while
`pr_head_sha` identifies the branch tip from the event. Merge-group head/base and
run attempt are recorded separately. These values must not be relabeled as a
different source commit. The JSON is build evidence, not an independently signed
attestation of GitHub identity or source review.

`evidence.json` with `completed: true` exists only after every command and final
integrity check succeeds. Failed runs may upload logs and `failure.json`; such
partial artifacts do not establish successful execution. Hermetic Python tests
exercise collector rejection paths with explicitly synthetic byte/envelope
fixtures; those tests do not establish any guest execution or proof validity.

Narrow RISC Zero debug targets expose kernel dimensions and executing HAL module
names during synthetic tests. The record lists actual observed module targets;
it does not infer Metal from Apple Silicon, CUDA from a GPU, or the recursion
backend from an unlogged phase. The complete filter is recorded. Broad witness
or preflight TRACE logging is not enabled. These logs describe the local prover,
not information promised private by the receipt contract.

Download the accepted executable and pin together for deployment. An independent
release/verifier decision must still approve that program. A holder-provided pin
or a newly rebuilt artifact is not interchangeable with this accepted artifact;
cross-path and cross-platform reproducibility are not established here.

V1 and V2 campaigns are separate program executions. A V2 campaign must export
all V1 fixture receipts plus its own named-graph receipts from the same V2 image.
Success of that program cannot establish execution under a separately published
V1 image. Historical committed proof records retain their original source and
artifact identities; they are not updated by inference from a later native test.

The [experimental privacy assumptions](exact-evaluator.md) and dataset authority
boundaries apply unchanged. Synthetic correctness fixtures and actual receipt
verification are neither a cryptographic audit nor full SPARQL conformance.

A local operator can use the same runner with `--local --output NEW_DIRECTORY`.
It records a local checkout identity and no hosted or PR-head attestation; this
mode is refused inside GitHub Actions. Both modes require a clean tracked checkout
and reject non-ignored untracked files before rebuilding local source packages.

Guest package invalidation explicitly selects `--release --target
riscv32im-risc0-zkvm-elf`; Cargo's default host/debug clean scope does not clear
those artifacts. A real read-only dry run checked this distinction before the
first exported campaign. The host package rebuild uses its actual default scope.

zkp-14.5: the campaign also covers the separately pinned V5 guest
(`methods/guest-authrdf`), which has its own Cargo metadata, locked fetch and
guest/release rebuild scope in the `sparq-authrdf-guest` target subdirectory.
It exports `authrdf-artifact/guest.bin` and `authrdf-artifact/pin.json`
separately from the exact `artifact/`. After the exact steps it runs the V5
native model and host gates and a Clippy pass with the host `authenticated-rdf`
feature, then re-exports both guests to reject drift. `evidence.json` keeps
`artifact_pin` for the exact guest and adds `guest_artifact_pins`, keyed by
`sparq-exact-guest` and `sparq-authrdf-guest`. The two pins must differ in both
digest and image ID. These zkp-14.5 steps execute no V5 guest, and the campaign
creates no V5 receipt, as `authrdf_scope` records. `methods/guest-authrdf/Cargo.lock`
is committed, so these locked steps no longer fail for lack of it. A separate,
independently audited scoped gate at source `42d13fed` ran the V5 host tests,
direct V5 guest execution and a feature Clippy pass outside this campaign; it is
not a campaign record. See the
[V5 guest reference](authenticated-rdf-guest.md#recorded-evidence).

zkp-14.6: after `lint-authrdf`, the campaign runs the commands named in
`VCQ_COMMANDS`, each through the same fail-closed `run_logged` path, before both
guests are re-exported. These commands were authored at `e4fb7dff`. No completed
run of the full named campaign, with these commands or the zkp-14.5 V5 steps, is
recorded at that revision.

| Command | Scope | Cargo selection (`--locked`, evaluator manifest) |
|---|---|---|
| `native-vcq` | native | `test -p sparq-proved-evaluator --features vcq --lib --test vcq_adapter` |
| `native-vcq-authenticated` | native | `test -p sparq-proved-evaluator --features vcq-authenticated --lib --test vcq_authenticated --test vcq_authenticated_genuine --test vcq_adapter` |
| `lint-vcq-authenticated` | lint | `clippy --workspace --all-targets --features sparq-proved-evaluator/vcq-authenticated -- -D warnings` |
| `actual-authrdf-direct-execution` | direct SDK execution | `test -p sparq-proved-evaluator --features authenticated-rdf --test actual_authenticated_rdf -- --ignored --nocapture --test-threads=1` |

- `native-vcq` checks the V3 adapter, whose helpers the V5 adapter now shares,
  under its own feature. `native-vcq-authenticated` runs the library unit tests
  (including the `vcq_authenticated` module's), the V5 adapter's native gates,
  the non-ignored job-parser and policy tests in `vcq_authenticated_genuine.rs`,
  and the V3 adapter tests again with both features enabled.
- `actual-authrdf-direct-execution` is the only command with `--ignored`, and it
  selects one target. Its seven tests run the embedded V5 guest (and one exact-guest
  control rejecting V5 input) in the real `r0vm` executor. They cover P-256
  and ML-DSA-44 signature checks inside the image. They create no proof,
  receipt or presentation, and a direct execution never counts as a receipt.
  `RISC0_DEV_MODE` must be unset for these tests, not merely `0`.
- The ignored genuine drivers (`authenticated_rdf_genuine`,
  `vcq_authenticated_genuine`'s prove test, `vcq_genuine`) are never selected: each
  needs independently approved pins and an explicit bounded job.
- `evidence.json` adds `authrdf_command_scopes` (every V5 and vcq command as
  `artifact`, `native`, `lint` or `direct-sdk-execution`) and `authrdf_receipts: 0`.
  The receipt collector still requires exactly the V1–V3 fixture set, so any V5
  receipt export fails the campaign. `authrdf_scope` states the same split.

Hermetic Python tests pin each command's feature, `--lib` and `--test` targets,
each target's feature gate, the single `--ignored` use and the scope table. At
`e4fb7dff` those 17 Python tests and the scoped documentation gates passed. They
do not show that any campaign command ran. Separately, an independently verified,
manually scoped native gate at adapter source `7fe88955` ran the adapter's native
tests and two Clippy feature scopes, with no proof and no direct guest execution.
That gate is not this campaign; see
[its record](vcq-authenticated-rdf-adapter.md#recorded-native-validation).
Also outside this campaign, one independently audited genuine job at frozen
source `7fe88955` proved one V5 adapter case, `select-bag-verifier-agreed`; see
[its record](vcq-authenticated-rdf-adapter.md#recorded-genuine-validation). The
campaign still selects no genuine V5 driver and its receipt collector is
unchanged. Registry `adapter_available` stays false for the V5 adapter.
