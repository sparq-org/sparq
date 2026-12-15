# Native GPU proving

Research grade and externally unaudited. This is a hardware option for existing
proofs. It changes neither the query program nor the verification procedure.
There is no GPU dependency in the Rust workspace build.

## Build and select bb

Use Bash, Git, Clang with C++20, CMake 3.24 or later, Ninja, Python 3.11 or
later, Rust from the repository toolchain, nargo 1.0.0-beta.21 and **stock**
bb 5.0.0-nightly.20260324 on PATH. Use a fresh external build directory per
backend. Source downloads and a writable local CRS cache are required.
On macOS arm64 install Xcode with its Metal toolchain and xxd. On Linux x86_64
use CUDA Toolkit 12 or later with nvcc, its supported host compiler, a compatible
driver and a visible device at build time.

```sh
device=metal  # use cuda on Linux
zk/gpu/build.sh "$device"
gpu="$HOME/.cache/sparq-gpu/$device/bb-prover"
SPARQ_BB_PROVER="$gpu" cargo test -p sparq-zk-acir --test direct \
  both_backends_require_a_decision_on_verified_open_issuers -- --ignored
```

That integration test uses the CRS at `/tmp/sparq_noir_query_crs`.
`SPARQ_BB_PROVER` defaults to unset. Supply an absolute path to a trusted
local binary that can read the witness. Both binaries must report the pin.
With the override, stock bb writes the key, the selected binary runs
`prove -k`, and stock bb handles verification. The native compose, result,
generated query and direct ACIR drivers share this choice. With no override
the original `bb prove --write_vk` runs. The Node package has its own toolchain.

The [pinned source](https://github.com/AztecProtocol/aztec-packages/tree/7ac4a3c97c4c0b9056edac36f207b7ef839877fc/barretenberg)
is Apache-2.0. The patch enables device work only for the prove command.
For large BN254 commitments the host bins canonical scalar digits by
window and splits long buckets. The same Jacobian mixed-addition code
runs on Metal and CUDA. The host weights bucket sums and combines windows.
Small inputs stay on the CPU. Device errors abort the run.
This is variable-time arithmetic. Use trusted local hardware.
No external MSM runtime or licence server is needed.

The build runs `bb-prover --msm-test` against the upstream CPU MSM with
random and exceptional inputs. `zk/gpu/build.sh reference` executes the
same kernel arithmetic on the host for debugging. It provides no device evidence.

## Compare

```sh
python3 -B -m unittest discover -s zk/gpu
python3 zk/gpu/compare.py --backend stock --prover bb
python3 zk/gpu/compare.py --backend "$device" --prover "$gpu" --repeat 3
```

Override `--stock`, `--crs` and `--output` as needed. Defaults are bb on PATH,
`~/.bb-crs` and `~/sparq-gpu-results`. Read only JSON with `complete: true`.
The timed interval is one prove subprocess with an existing stock key.
It includes device setup. Input generation, key creation, negative controls
and verification are outside that interval. This isolates the hardware
comparison. Applications that also generate keys should measure their full
workflow. No speedup is assumed.

The inputs are filter_int_d1, scan_k2_n64_r8 and the authenticated-smoke
fixture through both the generated Noir and direct ACIR compilers.
The runner checks the catalogue key for the generated ZK program, pins the
stock key per statement for every run, compares public inputs and verifies
both proofs with stock bb. An altered witness must yield an explicit stock
verification failure. Only the separate deterministic non-ZK control requires
identical proof bytes. Discard those control proofs. GPU rows require an
observed device dispatch.

## Include the zkVM paper queries

The [pinned SDK](https://github.com/risc0/risc0/tree/1cc70cf05033a79ebc90f07c679cb4bd1cd301b9)
is Apache-2.0. The host already uses an explicit local `RISC0_SERVER_PATH`.
The runtime build selects CUDA through the upstream `cuda` feature.
The [segment](https://github.com/risc0/risc0/blob/1cc70cf05033a79ebc90f07c679cb4bd1cd301b9/risc0/circuit/rv32im/src/prove/mod.rs)
and [recursion](https://github.com/risc0/risc0/blob/1cc70cf05033a79ebc90f07c679cb4bd1cd301b9/risc0/circuit/recursion/src/prove/mod.rs)
dispatchers in 3.0.6 select CPU otherwise, even with the legacy metal feature.
On macOS arm64 the patched runtime supports a hybrid path.
`SPARQ_R0VM_METAL=1` delegates BabyBear Poseidon2 row hashing to the SDK's
Metal HAL. Unset or any other value leaves that path on CPU.
The GPU build runs the SDK’s randomized row hashing test against its CPU HAL.
The runner sets this variable per process and requires a row hashing marker
from each server. A generic rzup installation cannot provide those markers.

Install the guest Rust toolchain with `rzup install rust 1.97.0` in the
[expected RISC0_HOME](../sparql-evaluator/README.md#toolchain-and-use).
The SDK build fetches a [checksum-pinned recursion archive](https://github.com/risc0/risc0/blob/1cc70cf05033a79ebc90f07c679cb4bd1cd301b9/risc0/circuit/recursion/build.rs).
`build.sh` pulls that archive from the pinned checkout's Git LFS, which needs
`git-lfs`. Otherwise set `RECURSION_SRC_PATH` to the absolute path of the
matching zip. The SDK checks its digest either way. The CUDA runtime also
needs `protoc` (`protobuf-compiler`).
Use the same paper executable and guest for both measurements. Local loopback
must be available for the SDK. From the repository root, with `device` and
`gpu` set as above, run

```sh
zk/gpu/build.sh r0-cpu
zk/gpu/build.sh "r0-$device"
manifest=zk/sparql-evaluator/Cargo.toml
RISC0_BUILD_LOCKED=1 cargo build -j2 --release --locked --manifest-path "$manifest" \
  -p sparq-proved-evaluator --features authenticated-rdf --example paper_sweep
target=$(cargo metadata --manifest-path "$manifest" --format-version 1 --no-deps | \
  python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
python3 zk/gpu/compare.py --backend "$device" --prover "$gpu" \
  --paper "$target/release/examples/paper_sweep" \
  --r0-cpu "$HOME/.cache/sparq-gpu/r0-cpu/r0vm" \
  --r0-gpu "$HOME/.cache/sparq-gpu/r0-$device/r0vm"
```

The runner selects each main query with one credential, hidden signatures
and the EdDSA suite. It compares the base witness, artifact and execution
journal hashes. The sweep varies the nonce by the same attempt index on
both sides, verifies each succinct receipt and compares to native evaluation.
