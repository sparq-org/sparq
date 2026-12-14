// Included in the pinned scalar_multiplication.cpp only.
#include "bucket.h"
#include <bit>
#include <cstdio>

namespace sparq_gpu {
using Curve = bb::curve::BN254;
using Point = Curve::AffineElement;
using Sum = Curve::Element;
using Scalar = Curve::ScalarField;
static_assert(sizeof(Affine) == 64 && sizeof(Job) == 8 && sizeof(Jacobian) == 96);
static_assert(std::endian::native == std::endian::little);

// Only the prove subcommand enables device dispatch.
bool proving = false;
constexpr size_t threshold = 4096;
constexpr size_t chunk_size = 1U << 19;

inline Sum unpack(const Jacobian& p)
{
    auto z = std::bit_cast<bb::fq>(p.z);
    if (z.is_zero()) return Sum::zero();
    return {std::bit_cast<bb::fq>(p.x), std::bit_cast<bb::fq>(p.y), z};
}

// Host counting sort by unsigned window digit. Split unusually full buckets
// (e.g. many equal wires) so no device thread traverses a whole polynomial.
Sum partial(std::span<const Point> points, std::span<const Scalar> scalars)
{
    const unsigned n = static_cast<unsigned>(scalars.size());
    const unsigned width = n < 32768 ? 8 : n < 131072 ? 10 : 12;
    const unsigned radix = 1U << width;
    const unsigned windows = (254 + width - 1) / width;
    std::vector<Affine> bases(n);
    std::vector<uint256_t> digits(n);
    bb::parallel_for_range(n, [&](size_t begin, size_t end) {
        for (size_t i = begin; i < end; ++i) {
            if (points[i].is_point_at_infinity()) {
                digits[i] = 0;
                continue;
            }
            digits[i] = static_cast<uint256_t>(scalars[i]);
            bases[i] = {std::bit_cast<Fq>(points[i].x.reduce_once()), std::bit_cast<Fq>(points[i].y.reduce_once())};
        }
    });

    std::vector<unsigned> indices(windows * n);
    std::vector<unsigned> offsets(windows * radix);
    bb::parallel_for_range(windows, [&](size_t begin, size_t end) {
        for (size_t w = begin; w < end; ++w) {
            const size_t bit = w * width;
            auto digit = [&](size_t i) {
                auto& limbs = digits[i].data;
                uint64_t x = limbs[bit / 64] >> (bit % 64);
                if (bit % 64 + width > 64 && bit / 64 < 3) {
                    x |= limbs[bit / 64 + 1] << (64 - bit % 64);
                }
                return static_cast<unsigned>(x) & (radix - 1);
            };
            auto* pos = offsets.data() + w * radix;
            for (unsigned i = 0; i < n; ++i) ++pos[digit(i)];
            unsigned head = static_cast<unsigned>(w) * n;
            for (unsigned d = 0; d < radix; ++d) {
                head += pos[d];
                pos[d] = head;
            }
            for (unsigned i = 0; i < n; ++i) indices[--pos[digit(i)]] = i;
        }
    });

    std::vector<Job> jobs;
    std::vector<size_t> first(offsets.size() + 1);
    for (unsigned b = 0; b < offsets.size(); ++b) {
        first[b] = jobs.size();
        if (b % radix == 0) continue;
        unsigned stop = b + 1 == offsets.size() ? windows * n : offsets[b + 1];
        for (unsigned start = offsets[b]; start < stop; start += 96)
            jobs.push_back({start, std::min(start + 96, stop)});
    }
    if (jobs.empty()) return Sum::zero();
    first.back() = jobs.size();
    std::vector<Jacobian> output(jobs.size());
    sum_buckets(bases.data(), n, indices.data(), indices.size(), jobs.data(), jobs.size(), output.data());

    // Descending running sums give each digit its multiplicity.
    std::vector<Sum> sums(windows, Sum::zero());
    bb::parallel_for_range(windows, [&](size_t begin, size_t end) {
        for (size_t w = begin; w < end; ++w) {
            Sum running = Sum::zero();
            for (size_t b = (w + 1) * radix - 1; b > w * radix; --b) {
                for (size_t j = first[b]; j < first[b + 1]; ++j) running += unpack(output[j]);
                sums[w] += running;
            }
        }
    });
    Sum total = Sum::zero();
    for (size_t w = windows; w-- > 0;) {
        for (unsigned j = 0; j < width; ++j) total.self_dbl();
        total += sums[w];
    }
    return total;
}

Point msm(std::span<const Point> points, std::span<const Scalar> scalars)
{
    Sum result = Sum::zero();
    for (size_t i = 0; i < scalars.size(); i += chunk_size) {
        auto len = std::min(chunk_size, scalars.size() - i);
        result += partial(points.subspan(i, len), scalars.subspan(i, len));
    }
    return result;
}

int test()
{
    using Ref = bb::scalar_multiplication::MSM<Curve>;
    for (size_t n : {1U, 97U, 4097U, 32769U, 131073U}) {
        std::vector<Point> bases(n + 1);
        std::vector<Scalar> coeffs(n);
        for (auto& p : bases) p = Point::random_element();
        for (auto& x : coeffs) x = Scalar::random_element();
        if (n > 1) {
            bases[1] = bases[2];
            bases[3] = -bases[4];
            for (size_t i = 0; i < 4; ++i) coeffs[i] = Scalar::one();
            coeffs[4] = -Scalar::one();
            coeffs[5] = Scalar::zero();
        }
        std::span<const Point> points = std::span(bases).subspan(1);
        std::span<Scalar> scalars(coeffs);
        Point expected = Ref::batch_multi_scalar_mul({&points, 1}, {&scalars, 1}, true)[0];
        if (msm(points, scalars) != expected) return 1;
        if (n == 97) {
            std::fill(coeffs.begin(), coeffs.end(), Scalar::one());
            if (msm(points, scalars) != Ref::batch_multi_scalar_mul({&points, 1}, {&scalars, 1}, true)[0]) return 1;
            std::fill(coeffs.begin(), coeffs.end(), Scalar::zero());
            if (!msm(points, scalars).is_point_at_infinity()) return 1;
        }
    }
    std::fprintf(stderr, "MSM differential passed\n");
    return 0;
}
} // namespace sparq_gpu
