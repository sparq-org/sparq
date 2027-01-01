# Exact holder prover

The backend switch, setup checks and `HolderCache` below apply to Groth16.
[Post-quantum requests](../SKILL.md#post-quantum-exact-answers) use WHIR with either
feature selection. Both parties compile the public shape and compare key digests.

The experimental holder is externally unaudited. Both implementations are variable-time. Build from the repository root.

The default `fast-prover` feature on `sparq-zk-answers` enables the same feature on `sparq-zk-exact`. Run the age fixture with the portable holder first and then with stock arkworks.

```sh
ROUTING_QUERIES=age cargo run --locked --release --manifest-path proof-methods/Cargo.toml -p sparq-zk-answers --example measure_routing -- 1 exact-g16
ROUTING_QUERIES=age cargo run --locked --release --manifest-path proof-methods/Cargo.toml -p sparq-zk-answers --no-default-features --example measure_routing -- 1 exact-g16
```

For the admitted `exact-g16` row check that `prover` and `draft.prover` both read `portable` on the first run and `arkworks` on the second. A refusal reports only the configured backend.
Cargo unifies features. When embedding, disable defaults on every dependency path that enables the portable holder and check `sparq_zk_exact::PROVER` before deployment. The routing driver rejects an unexpected selection.

The full routing script accepts `EXACT_PROVER=portable` (default) or `EXACT_PROVER=arkworks`. It passes that choice to the executable, which exits before setup on a mismatch. When run directly, the driver checks this variable only if set.

Give each checkout its own `CARGO_TARGET_DIR`. The wrapper uses Python 3 and `sha256sum` or `shasum`. It copies the executables reported by Cargo, including when targeting a specific triple, and checks both paths against each saved hash before use.
Leave `SPARQ_ROUTING_BUILD_ID` and `SPARQ_ROUTING_FRAMED` unset. The wrapper supplies a fresh ID through the environment to Cargo and the row checker. It requests tagged output at run time, checks every tag and method, and removes the tags. The ID helps detect stale or mixed builds. Direct runs keep the usual result format.

One checker loads the routing reference and holds the parsed rows in memory through the final summary. It rejects duplicate JSON keys, nonfinite numbers and unterminated result lines. A driver or validation failure produces only an error completion record on stdout. On success the checker serializes the validated objects and the completion record together. An interrupted write can still leave a partial stream. Discard it unless the wrapper exits successfully and ends with exactly one standalone `SPARQ-BENCH-DONE` record with `status="ok"`.

Every published row and the successful completion record include `fixture_sha256`, the SHA-256 of the complete `proof-methods/routing-fixtures.json` file. Preserve this field when collecting a run. The reference binds the method IRI and suite, the question and variant, the policy checks, and the credential and issuer counts. Ordinary licence rows omit `checks`. Linkable age and payment rows carry an empty list.

With `ROUTING_QUERIES` unset or empty the wrapper expects one ordinary `exact-g16` row for each of six licence and twelve draft queries. Set it to a comma-separated list such as `age,flag` to limit the answers driver. Every method must report a Boolean `admitted`, with a result on admission or a nonblank reason on refusal. All exact rows must identify the requested `prover`.

Each row must carry the original `query_text`, including whitespace. The checker compares its UTF-8 SHA-256 digest with the text in `proof-methods/routing-fixtures.json`. The policy variants reuse the `age` query. The `age-subject` query is different and returns false. All other admitted ASK results are true. The `age` fixture requires a matching nested draft. Additional admitted linkable rows must agree with the ordinary result.

The checker compares SELECT answers as bags of typed bindings. Row and projection order may vary. Expect one name literal, eight licence export rows and both occurrences of the repeated decimal in `payment-bag`. CONSTRUCT uses the same eight ground triples as a set, with one triple per line in the driver's N-Triples spelling. The Rust test `routing_reference_matches_the_plain_licence_queries` checks the reference against the plain engine. When changing a fixture, update the reference and refresh any standalone collector with the same data.

TEE always runs all six licence queries. Each selected licence query needs one row each for `full`, `ecdsa-sd`, `bbs` and `zkrdf`, plus `circuit` unless `SKIP_CIRCUIT=1`. A draft-only selection such as `payment-bag` leaves the disclosure and circuit streams empty. Duplicate method and query pairs fail the step. Keep results only if the final `SPARQ-BENCH-DONE` reports `ok`. Its `routing_queries` and `skip_circuit` fields record the selection for offline checks.

Admitted rows must declare `result_kind` as `contained` for `ecdsa-sd`, `bbs` and `zkrdf`, and `exact` for the other methods. Native TEE may omit it. Set `unit` to `milliseconds` for the timing quartiles. Nested drafts inherit these declarations. Refusals omit these fields and all result measurements. Exact setup times and key size remain available because setup precedes admission.

Fields ending in `_s` are seconds. The checker tests for finite nonnegative values. It cannot distinguish a slow setup from a driver that mislabeled milliseconds as seconds. Check the driver's clock conversion before comparing setup costs.

Admitted measurements need finite, ordered timing quartiles and positive byte counts. Each admitted row must match `REPS` (default 21) or, for `circuit`, `CIRCUIT_REPS` (default 5). Positional arguments override those settings. The completion record uses the observed counts, retaining the configured count for a group with no admitted measurements.

Run both without the external circuit toolchain.

```sh
SKIP_CIRCUIT=1 proof-methods/bench-routing.sh
EXACT_PROVER=arkworks SKIP_CIRCUIT=1 proof-methods/bench-routing.sh
```

## Presentation and result bytes

Use `AnswerPresentation::encode()` for the exact comparison presentation. Its compact JSON uses recursively sorted object keys with either serde_json map implementation. Verification requires the same bytes. Recreate older insertion-ordered presentations with a fresh challenge.

`Select::json()` and `Construct::json()` return result values. Direct serialization can depend on Cargo's selection of `serde_json/preserve_order`. For a compact result with stable object order, sort the value first. The same steps work with `graph.json()`.

```rust
let mut value = select.json();
value.sort_all_objects();
let result_bytes = serde_json::to_vec(&value)?;
```

This preserves the order and multiplicity of array elements. Compare the result separately from the enclosing presentation.

## Holder memory

Use `HolderCache::default()` for at most eight valid artifacts and one GiB of tables, `HolderCache::with_limits(n, bytes)` to set both limits, or `HolderCache::with_capacity(n)` for count only. Zero in either limit disables retention.
Eviction removes the least recently used approvals first. An oversized approval works for the current request without displacing retained entries. `evict(pin)` removes all matching entries. Existing handles stay valid.

Rotating a key can leave several approvals in the cache. If all public synthesis inputs match, including the exact query source, parameters, flags and bounds, these approvals share the same locally compiled matrix. Each new artifact still goes through decoding, pin checks and full validation, with its own proving key and last admitted request. Reusing the matrix does not refresh the older artifact's position in the eviction order. The remaining entries keep the matrix after one pin is evicted.

`HolderCache::retained_bytes()` charges allocated vector capacities for key queries, the prepared verifier's public inputs and pairing coefficients, sparse matrices and prover tables. Shared buffers count once. `Approved::prover_table_bytes()` counts the portable tables including the domain transform, or zero for stock arkworks.
These figures exclude metadata, cached requests and plans, external handles, transient buffers and allocator overhead. Allow additional memory for validation and proving.

For incoming artifacts, `slot.receive(incoming, fetch, wallet, inputs, select)` retains no approvals. To reuse a caller-owned cache within one trust context, call `slot.receive_with_cache(&mut cache, incoming, fetch, wallet, inputs, select)`.
Only the default shape uses the process-wide base matrix. Either path initializes it on first use. Both fetch the complete artifact inside the agreed release interval after public checks. Reusing an approval requires the same verifier pin and digest of all artifact bytes. Even on a miss, a new key can share a resident local matrix across pins when the public synthesis inputs match. A tight deadline can make prior use observable through success or refusal. Allow time for cold validation and keep a separate cache per trust context.

## Setup validation

Setup decoding recovers public query coordinates with BN254 field arithmetic and checks the curve equation, sign and subgroup membership of every point. For the G2 query, points share field inversions but each must pass its own subgroup test. The decoder compares the full artifact body with arkworks reserialization as it is written. Each chunk must match and the input must be exhausted.
Approval and registration return `Error::Key` for inconsistent vector lengths and `Error::Plan` for a mismatch with the local template. The A query length must equal the variable count and the H query length plus one must equal the evaluation domain size. For a fresh dynamic template, budget for full symbolic synthesis under the plan limits even for a small key. Both paths check dimensions before expanding rows. Instance outlining is test-only. The fixed age matrix is built once per process on first use, before this check. Matching dimensions still require full validation against local matrices. Setup and validation expand only the symbolic expressions needed by local rows. Intermediate storage is reused after the last reference. Raw rows are tested against arkworks before ordering the factors.
With or without `fast-prover`, holder cache misses and verifier key registration use the same setup decoder and variable-time validation. The checks of powers, quotient relations and query vectors use a local Libsnark reduction and random batches. They read signed windows of the coefficients and their field transforms. Large validation sums batch affine additions within each window after individual point checks. The equations of one group share their random coefficients, which are drawn after decoding has fixed every point.
During presentation the holder checks the assignment against each row and self-verifies the three-point Groth16 proof.

## Tables and proof randomness

Portable tables are bound to the validated key and matching local matrices. The portable prover shares transforms across keys only for identical public domains. MSMs reject length mismatches. Edwards hints check the key point. Setup uses the original gadgets.
Both paths check every constraint before proving and self-verify before consent. SHAKE256 binds fresh OS entropy to the private assignment hash, public input, verifier pin and complete artifact digest.
Each Groth16 blinder adds its own independent, rejection-sampled OS field mask to an offset reduced from 64 SHAKE256 bytes. Every hedge output is usable. With ideal OS draws the pair is exactly uniform even given the hedge.
OS failures and exhausted mask retries abort proving. The hedge alone offers only computational protection under entropy reuse. Restoring all inputs including the OS draws can repeat the blinders.

## Optional ARM64 library cross-build for Android and iOS

From the workspace root on Linux, use the pinned Rust toolchain with Clang and LLVM 19
(`clang`, `llvm-ar` and `llvm-readobj` on PATH). This smoke check builds Rust archives
for both device targets without linking an application.

```sh
rustup target add aarch64-linux-android aarch64-apple-ios
CRATE_CC_NO_DEFAULTS=1 TARGET_CC=clang TARGET_AR=llvm-ar \
  CFLAGS_aarch64_linux_android=--target=aarch64-linux-android21 \
  CFLAGS_aarch64_apple_ios=--target=arm64-apple-ios13.0 \
  cargo build --locked --lib -p sparq-zk -p sparq-zk-exact --features blake3/pure \
    --target aarch64-linux-android --target aarch64-apple-ios --keep-going

for target in aarch64-linux-android aarch64-apple-ios; do
  echo "$target"
  llvm-readobj --file-headers "target/$target/debug/libsparq_zk_exact.rlib" |
    grep -E '^(Format|Arch):' | sort -u
done
```

Expect AArch64 ELF for Android and arm64 Mach-O for iOS. Selecting `sparq-zk` alongside
`sparq-zk-exact` lets Cargo enable its direct dependency's existing `blake3/pure` feature for
this invocation. This avoids the NEON C build that needs target headers. Explicit Clang
targets replace the SDK-dependent defaults for the remaining SHA-2 assembly. Keep those
flags local to this archive check. They do not establish minimum OS support.

The archives are Rust inputs to a later build. App linking, platform bindings, signing
and runtime behavior need separate checks with the platform toolchains.
