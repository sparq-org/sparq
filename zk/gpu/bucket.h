// Shared layout. Each job sums one contiguous slice of a Pippenger bucket.
// Eight little-endian limbs, canonical Montgomery residues with R = 2^256.
struct Fq { unsigned v[8]; };
struct Affine { Fq x, y; };
struct Jacobian { Fq x, y, z; };
struct Job { unsigned begin, end; };

#ifndef __METAL_VERSION__
#include <cstddef>

void sum_buckets(const Affine* bases, size_t n, const unsigned* indices, size_t count,
                 const Job* jobs, size_t jobs_count, Jacobian* output);
#endif

#ifdef __METAL_VERSION__
#define LOCAL inline
#define READ device const
using Wide = ulong;
#elif defined(__CUDACC__)
#define LOCAL __device__ __forceinline__
#define READ const
using Wide = unsigned long long;
#else
#define LOCAL inline
#define READ const
using Wide = unsigned long long;
#endif

LOCAL Fq modulus()
{
    return {{0xd87cfd47u, 0x3c208c16u, 0x6871ca8du, 0x97816a91u,
             0x8181585du, 0xb85045b6u, 0xe131a029u, 0x30644e72u}};
}

LOCAL Fq one()
{
    return {{0xc58f0d9du, 0xd35d438du, 0xf5c70b3du, 0x0a78eb28u,
             0x7879462cu, 0x666ea36fu, 0x9a07df2fu, 0x0e0a77c1u}};
}

LOCAL bool is_zero(Fq a)
{
    unsigned bits = 0;
    for (unsigned i = 0; i < 8; ++i) bits |= a.v[i];
    return bits == 0;
}

// Either subtract modulo p, or return a unchanged on borrow for reduction.
LOCAL Fq difference(Fq a, Fq b, bool reduce)
{
    Fq r;
    Wide borrow = 0;
    for (unsigned i = 0; i < 8; ++i) {
        Wide d = Wide(a.v[i]) - b.v[i] - borrow;
        r.v[i] = unsigned(d);
        borrow = d >> 63;
    }
    if (!borrow) return r;
    if (reduce) return a;
    Fq p = modulus();
    Wide carry = 0;
    for (unsigned i = 0; i < 8; ++i) {
        carry += Wide(r.v[i]) + p.v[i];
        r.v[i] = unsigned(carry);
        carry >>= 32;
    }
    return r;
}

LOCAL Fq sub(Fq a, Fq b) { return difference(a, b, false); }

LOCAL Fq add(Fq a, Fq b)
{
    Wide carry = 0;
    for (unsigned i = 0; i < 8; ++i) {
        carry += Wide(a.v[i]) + b.v[i];
        a.v[i] = unsigned(carry);
        carry >>= 32;
    }
    return difference(a, modulus(), true);
}

// Coarsely integrated operand scanning. After each division the
// accumulator is below 2p, so the high word fits without a ninth limb.
LOCAL Fq mul(Fq a, Fq b)
{
    Fq p = modulus(), t = {};
    for (unsigned i = 0; i < 8; ++i) {
        Wide high = 0;
        for (unsigned j = 0; j < 8; ++j) {
            Wide v = Wide(a.v[j]) * b.v[i] + t.v[j] + high;
            t.v[j] = unsigned(v);
            high = v >> 32;
        }
        unsigned m = t.v[0] * 0xe4866389u;
        Wide carry = (Wide(m) * p.v[0] + t.v[0]) >> 32;
        for (unsigned j = 1; j < 8; ++j) {
            Wide v = Wide(m) * p.v[j] + t.v[j] + carry;
            t.v[j - 1] = unsigned(v);
            carry = v >> 32;
        }
        t.v[7] = unsigned(high + carry);
    }
    return difference(t, p, true);
}

LOCAL Jacobian twice(Jacobian a)
{
    Fq xx = mul(a.x, a.x), yy = mul(a.y, a.y);
    Fq m = add(add(xx, xx), xx);
    Fq s = mul(a.x, yy);
    s = add(s, s);
    s = add(s, s);
    Fq x = sub(mul(m, m), add(s, s));
    Fq e = mul(yy, yy);
    e = add(e, e);
    e = add(e, e);
    return {x, sub(mul(m, sub(s, x)), add(e, e)), mul(add(a.y, a.y), a.z)};
}

LOCAL Jacobian plus_affine(Jacobian a, Affine b)
{
    if (is_zero(a.z)) return {b.x, b.y, one()};
    Fq zz = mul(a.z, a.z);
    Fq h = sub(mul(b.x, zz), a.x);
    Fq r = sub(mul(b.y, mul(a.z, zz)), a.y);
    if (is_zero(h)) {
        if (is_zero(r)) return twice(a);
        return Jacobian{};
    }
    Fq hh = mul(h, h), hhh = mul(h, hh), v = mul(a.x, hh);
    Fq x = sub(sub(mul(r, r), hhh), add(v, v));
    return {x, sub(mul(r, sub(v, x)), mul(a.y, hhh)), mul(a.z, h)};
}

LOCAL Jacobian bucket(READ Affine* bases, READ unsigned* indices, Job job)
{
    Jacobian sum = {};
    for (unsigned i = job.begin; i < job.end; ++i)
        sum = plus_affine(sum, bases[indices[i]]);
    return sum;
}
#undef LOCAL
#undef READ
