// Research grade, externally unaudited. Isolated byte packing experiment.
#include "barretenberg/common/serialize.hpp"
#include "barretenberg/srs/global_crs.hpp"
#include "barretenberg/stdlib/special_public_inputs/special_public_inputs.hpp"
#include "barretenberg/ultra_honk/ultra_prover.hpp"
#include "barretenberg/ultra_honk/ultra_verifier.hpp"
#include <chrono>
#include <fstream>
#include <iostream>

using namespace bb;
using Clock = std::chrono::steady_clock;

static void write_file(const char* name, const std::vector<uint8_t>& bytes)
{
    std::ofstream stream(name, std::ios::binary);
    stream.exceptions(std::ios::failbit | std::ios::badbit);
    stream.write(reinterpret_cast<const char*>(bytes.data()), static_cast<std::streamsize>(bytes.size()));
}

int main(int argc, char** argv)
{
    if (argc != 5) {
        std::cerr << "usage: packing CRS triples dyadic|tagged honest|bad\n";
        return 2;
    }
    srs::init_bn254_file_crs_factory(argv[1]);
    const auto n = std::stoul(argv[2]);
    const bool tagged = std::string(argv[3]) == "tagged";
    const bool bad = std::string(argv[4]) == "bad";
    if (!n || (!tagged && std::string(argv[3]) != "dyadic") || (!bad && std::string(argv[4]) != "honest")) {
        return 2;
    }

    const auto start = Clock::now();
    UltraCircuitBuilder builder;
    std::vector<uint32_t> bytes;
    for (size_t i = 0; i < n; ++i) {
        const auto word = builder.add_public_variable(fr(0x010203));
        // Changing (1,2) to (0,258) preserves the entire packing equation.
        const auto a = builder.add_variable(fr(bad && i == 0 ? 0 : 1));
        const auto b = builder.add_variable(fr(bad && i == 0 ? 258 : 2));
        const auto c = builder.add_variable(fr(3));
        builder.create_big_add_gate({ a, b, c, word, 65536, 256, 1, -fr(1), 0 });
        bytes.insert(bytes.end(), { a, b, c });
    }
    for (auto index : bytes) {
        if (tagged) {
            // Every tagged witness already occurs on a packing wire.
            builder.create_small_range_constraint(index, 255);
        } else {
            builder.create_dyadic_range_constraint(index, 8, "byte");
        }
    }
    DefaultIO::add_default(builder);
    const auto built = Clock::now();
    auto instance = std::make_shared<ProverInstance_<UltraZKFlavor>>(builder);
    auto key = std::make_shared<UltraZKFlavor::VerificationKey>(instance->get_precomputed());
    const auto ready = Clock::now();
    UltraZKProver prover(instance, key);
    auto proof = prover.construct_proof();
    const auto proved = Clock::now();
    UltraZKVerifier verifier(std::make_shared<UltraZKFlavor::VKAndHash>(key));
    const bool valid = verifier.verify_proof(proof).result;
    const auto verified = Clock::now();
    if (valid == bad || prover.num_public_inputs() != n + DefaultIO::PUBLIC_INPUTS_SIZE) {
        return 1;
    }
    write_file("vk", to_buffer(*key));
    write_file("public_inputs", to_buffer(std::vector<fr>(proof.begin(), proof.begin() + n)));
    write_file("proof", to_buffer(std::vector<fr>(proof.begin() + n, proof.end())));
    using Seconds = std::chrono::duration<double>;
    std::cout << "{\"generate_s\":" << Seconds(built - start).count()
              << ",\"instance_vk_s\":" << Seconds(ready - built).count()
              << ",\"prove_s\":" << Seconds(proved - ready).count()
              << ",\"verify_s\":" << Seconds(verified - proved).count()
              << ",\"circuit_size\":" << builder.get_finalized_total_circuit_size()
              << ",\"dyadic\":" << instance->dyadic_size() << "}\n";
}
