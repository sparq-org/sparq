#!/usr/bin/env bash
# Build against an unmodified, dedicated checkout of the pinned release on Linux.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
cd "${1:?supply the aztec-packages checkout}/barretenberg/cpp"
test "$(git rev-parse HEAD)" = 7ac4a3c97c4c0b9056edac36f207b7ef839877fc
cmake --preset default -DAVM=OFF -DBB_LITE=ON
cmake --build build --target ultra_honk circuit_checker commitment_schemes honk polynomials relations srs \
    stdlib_circuit_builders stdlib_keccak stdlib_poseidon2 stdlib_primitives stdlib_sha256 \
    sumcheck trace_to_polynomials transcript -j2
clang++ -std=gnu++20 -O3 -DNDEBUG -march=skylake -pthread -fconstexpr-steps=100000000 \
    -DMSGPACK_NO_BOOST -DMSGPACK_USE_STD_VARIANT_ADAPTOR -DNO_PAR_ALGOS \
    -Isrc -Ibuild/_deps/msgpack-c/src/msgpack-c/include -Ibuild/_deps/tracy-src/public \
    -Ibuild/_deps/httplib-src -Ibuild/_deps/nlohmann_json-src/include -Ibuild/_deps/libdeflate-src \
    "$here/packing.cpp" -Wl,--start-group build/lib/lib*.a build/_deps/libdeflate-build/libdeflate.a \
    -Wl,--end-group -o build/packing
