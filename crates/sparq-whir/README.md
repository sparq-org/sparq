# sparq-whir

Transparent, post-quantum, zero-knowledge proofs for R1CS over BN254 `Fr`: a
Spartan-style zero-knowledge sumcheck plus a hiding WHIR multilinear commitment
(`Mode::ZeroKnowledge`, Johnson-bound decoding regime, 128-bit target, no grinding).
It is a vendored, trimmed copy of the R1CS layer of ProveKit 1.2.1 (MIT, see
`LICENSE-PROVEKIT`) on top of the crates.io crate `provekit-whir = "=0.3.0"`.

## 🚀 Quickstart

```rust,ignore
let circuit = std::sync::Arc::new(Circuit::from_rows(&a, &b, &c, num_variables, num_public)?);
let params = Params::for_circuit(&circuit);
let key = Key::new(circuit, params)?;
let proof = key.prove(&z, context)?;
key.verify(&public, context, &proof)?;
```

`prove` takes the full assignment `[1, public…, private…]` and `verify` only the public
values. [Exact answers](../sparq-zk-exact/README.md#post-quantum-method) pass their
method URN as `context`. Run `examples/bench.rs` on a circuit file for timings and sizes.

## ✨ Differences from upstream ProveKit

- **Fewer committed values.** Proving cost is dominated by Reed–Solomon encoding of
  the committed vector, sized to the next power of two of its length.
  `Circuit::from_rows` compiles the caller's rows into an equivalent system over the
  row identity `a·b − c + d⁵ + q(e) = 0`, `q(e) = e(e−1)(e−2)(e−3)`, with two extra
  sparse matrices `D`, `E`:
  - *pruning*: repeated products and equivalent zero tests merge, and rows whose private
    outputs have no other use are dropped;
  - *fifth powers*: `x·x = x2`, `x2·x2 = x4`, `x4·x = x5` (`x` any linear
    combination, coefficients general) whose private `x2`, `x4` occur nowhere else
    become one row `−x5 + x⁵ = 0`;
  - *two-bit digits*: private boolean columns `b0`, `b1` (each with a row equivalent
    to `b(b−1) = 0`) that every other row uses only as a multiple of `b0 + 2b1`
    become one column `e` with `q(e) = 0`;
  - *linear rows* may substitute a private column away (at most a few uses).

  Each step deletes caller rows that determine the deleted columns uniquely from the
  rest, so `z` satisfies the caller's rows iff those rows hold and the projection of
  `z` satisfies the compiled ones; column 0 and the public columns are never touched.
  The choice of steps is deterministic and made only when it shrinks the committed
  domain or, at an equal domain and degree, saves sumcheck rounds. `Key::prove` takes the caller's full assignment, checks the deleted rows on
  it and the compiled rows on its projection (equivalent to checking the caller's
  rows) and commits the projection; `constraints`/`variables` report caller sizes.
- **Opening masks for every circuit.** The sumcheck reveals `Az(α)`, `Bz(α)`, `Cz(α)`
  and, when used, `Dz(α)`, `Ez(α)`. ProveKit's Noir compiler appends three random
  witnesses and gates that make the first three uniform, and only exposes
  arbitrary-R1CS proving behind an opt-in feature because an R1CS without them is not
  zero-knowledge. `Circuit::from_rows` always appends those gates and, with `D` or
  `E`, random `R_D`, `R_E` and `W = R_D⁵ + q(R_E)` in one more row: `Dz(α)`, `Ez(α)`
  are then shifted by independent uniform values, and given them (hence `W`) the
  shift of `(Az, Bz, Cz)(α)` is an invertible linear map of `(R_A, R_B, R_C)`, so the
  revealed tuple is uniform except for a negligible set of `α`. `Key::prove` fills the
  mask columns with fresh randomness.
- **Salted leaves.** `provekit-whir` hashes Merkle leaves without a salt. Four fresh
  random entries, read by no linear form, follow the blinding polynomial in the
  committed vector, so no leaf is predictable even from a guess of the whole assignment.
- **Sumcheck.** Degree 6 per variable when `D` or `E` is used, else 3; the blinding
  polynomial `g₀ + Σ g̃_i(x_i)` has the same degree and one shared constant (only the
  sum of constants enters the transcript). Each round omits its linear coefficient,
  which the verifier derives from the running claim, and the prover factors `eq(r, ·)`
  out of each round instead of tabulating it.
- **One batched row opening.** The claims are transcript messages and WHIR opens the
  single form `eq(α,·)ᵀ(Σ βᵏ M_k)` (with `β` drawn after the claims) instead of one
  form per matrix. The public-input evaluation is recomputed by the verifier.
- **Single commitment only**; no logup challenge path, no ACIR/Noir code.
- **Per-circuit precomputation.** The circuit hash and one merged transpose of all
  claimed matrices are computed once in `Key::new` (upstream recomputes both on every
  verify); unit coefficients skip the field multiplication. The prover's row check and
  its sumcheck share one evaluation of the matrices.
- **Own Reed–Solomon encoder.** `provekit-whir` looks its encoder up in a registry.
  `src/ntt.rs` registers one for `Fr` that returns the generic engine's codewords bit
  for bit (its tests compare the two), with twiddles that are computed once per size.
- **Delayed reduction.** Inner products and round polynomials add unreduced products
  and reduce the sum once (`src/field.rs`, safe Rust only).
- **Transcript binding.** The protocol id binds a version label, the key digest
  (circuit hash including the compiled system, params, sizes, derived WHIR config and
  proof length) and that config again; the instance binds the key digest, the caller's `context` and the public
  inputs.

## 📚 Proof format

Every proof for a key has exactly `Key::proof_bytes()` bytes:
`[u32 BE narg_len][narg][u32 BE hints_len][hints][zero padding]`. The NARG length is
fixed by the WHIR configuration. The Merkle multiproofs in the hints vary with the
public-coin query positions only, so the padding target is a per-key budget that a
fresh proof exceeds with probability at most 2⁻⁴⁰ (`src/size.rs`: an exact
moment-generating-function recursion over the Merkle tree and a Chernoff bound,
evaluated deterministically); `prove` redraws its randomness on overflow, which
reveals nothing about the witness and fails only with negligible probability. `verify`
rejects any other length, inconsistent length prefixes and non-zero padding. A drift
between `src/size.rs` and the pinned `provekit-whir` shows up as an `Error::Internal`
from `prove`, never as an unverifiable proof (the tests prove under a grid of
parameters to catch it).

## Notes

- Security basis. Soundness uses proved list-decoding bounds up to the Johnson radius;
  the mutual correlated agreement that WHIR needs there is proved in ePrint 2025/2051,
  not in the WHIR paper. The zero knowledge of the masked WHIR variant follows the
  library's own analysis; we know of no published proof, so treat it as an assumption.
- Field arithmetic dominates both sides. arkworks only uses its x86-64 assembly
  multiplication when the build enables the `bmi2` and `adx` target features (for
  example `-C target-cpu=native`); the crate cannot set this itself.
- WebAssembly. Proving and verifying work on `wasm32-unknown-unknown`, on the calling
  thread, and give the same keys as x86-64. The logarithms and powers behind the WHIR
  layout may differ in their last bit between maths libraries; only the integers
  derived from them are kept, and the key digest covers those. The tests pin the
  digests and `wasm-pack test --node` checks them there.
- Circuits smaller than the minimum size of 2^12 values are padded up to it.

## License

MIT. The vendored parts keep ProveKit's MIT notice in `LICENSE-PROVEKIT`.
