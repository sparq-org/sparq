#!/usr/bin/env bash
# Build only in a dedicated external directory. Leave PATH's stock tools intact.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
backend=${1:?usage: build.sh metal|cuda|reference|r0-cpu|r0-cuda|r0-metal [external-dir]}
root=${2:-"$HOME/.cache/sparq-gpu/$backend"}
mkdir -p "$root"
cd "$root"
root=$PWD
repo=$(cd "$here/../.." && pwd)
case "$root/" in "$repo/"*) echo "Build outside the repository" >&2; exit 1;; esac
case "$backend:$(uname -s)-$(uname -m)" in
    metal:Darwin-arm64|r0-metal:Darwin-arm64)
        xcrun --find metal >/dev/null
        xcrun --find metallib >/dev/null ;;
    cuda:Linux-x86_64|r0-cuda:Linux-x86_64)
        nvcc --version ;;
    reference:*|r0-cpu:*) ;;
    *) echo "Unsupported backend or platform: $backend on $(uname -sm)" >&2; exit 1 ;;
esac

fetch() {
    if [[ ! -d pin ]]; then
        git clone --depth 1 --single-branch --branch "$2" "https://github.com/$1.git" pin
    fi
    [[ "$(git -C pin rev-parse HEAD)" == "$3" ]] || {
        echo "Wrong source revision in $root/pin. Use a fresh directory." >&2; exit 1;
    }
    if ! git -C pin apply --reverse --check "$here/$4.patch" 2>/dev/null; then
        git -C pin apply "$here/$4.patch" || {
            echo "$4.patch does not apply to $root/pin. Use a fresh directory." >&2; exit 1;
        }
    fi
}

case "$backend" in
    r0-*)
        fetch risc0/risc0 v3.0.6 1cc70cf05033a79ebc90f07c679cb4bd1cd301b9 r0vm
        # The SDK's archive URL can refuse access; the same digest-pinned archive is in Git LFS.
        zkr=risc0/circuit/recursion/src/recursion_zkr.zip
        if [[ -z ${RECURSION_SRC_PATH:-} ]] && head -c 40 "pin/$zkr" | grep -q git-lfs; then
            git -C pin lfs pull --include "$zkr" || echo "Could not fetch $zkr from Git LFS" >&2
        fi
        features=disable-dev-mode
        if [[ $backend == r0-cuda ]]; then features+=,cuda; fi
        if [[ $backend != r0-cpu ]]; then
            # The upstream randomized oracle runs DualHal with an independent CPU side.
            device=${backend#r0-}
            test_name="hal::${device}::tests::hash_rows_poseidon2"
            SPARQ_R0VM_METAL=0 cargo test --locked --manifest-path pin/Cargo.toml -j2 --release \
                -p risc0-zkp --features "$device" --lib "$test_name" -- --exact \
                | tee "$root/hash-test.log"
            grep -Fq "test $test_name ... ok" "$root/hash-test.log" || {
                echo "Missing device test $test_name" >&2; exit 1;
            }
        fi
        cargo build --locked --manifest-path pin/Cargo.toml -j2 --release -p risc0-r0vm --bin r0vm --features "$features"
        dir=$(cargo metadata --no-deps --manifest-path pin/Cargo.toml --format-version 1 |
              python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
        cp "$dir/release/r0vm" "$root/r0vm"
        "$root/r0vm" --version
        echo "Built $root/r0vm"
        exit ;;
esac

fetch AztecProtocol/aztec-packages v5.0.0-nightly.20260324 7ac4a3c97c4c0b9056edac36f207b7ef839877fc bb
src="$root/pin/barretenberg/cpp"
cp "$here"/{msm.hpp,bucket.h} "$src/src/barretenberg/ecc/scalar_multiplication/"
export CC="${CC:-clang}" CXX="${CXX:-clang++}"
case "$backend" in
    metal)
        xcrun -sdk macosx metal -std=metal3.0 -c "$here/bucket.metal" -o bucket.air
        xcrun -sdk macosx metallib bucket.air -o bucket.metallib
        xxd -i bucket.metallib > library.h
        "$CXX" -std=c++20 -O3 -fobjc-arc -I. -c "$here/metal.mm" -o bucket.o ;;
    cuda)
        nvcc -std=c++17 -O3 -arch=native -c "$here/cuda.cu" -o bucket.o ;;
    reference)
        "$CXX" -std=c++20 -O3 -c "$here/reference.cpp" -o bucket.o ;;
esac
cmake -S "$src" -B run -G Ninja -DCMAKE_BUILD_TYPE=Release -DAVM=OFF -DBB_LITE=ON \
    -DSPARQ_DEVICE="$backend" -DSPARQ_OBJECT="$root/bucket.o"
cmake --build run --target bb -j2
cp run/bin/bb "$root/bb-prover"
[[ "$("$root/bb-prover" --version)" == 5.0.0-nightly.20260324 ]] || {
    echo "Unexpected patched bb version" >&2; exit 1;
}
"$root/bb-prover" --msm-test || { echo "MSM differential failed" >&2; exit 1; }
echo "Built and tested $root/bb-prover"
