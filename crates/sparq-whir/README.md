# sparq-whir

Transparent, post-quantum, zero-knowledge proofs for R1CS over BN254 `Fr`: a
Spartan-style zero-knowledge sumcheck plus a hiding WHIR multilinear commitment
(`Mode::ZeroKnowledge`, Johnson-bound decoding regime, 128-bit target, no grinding).
It is a vendored, trimmed copy of the R1CS layer of ProveKit 1.2.1 (MIT, see
`LICENSE-PROVEKIT`) on top of the crates.io crate `provekit-whir = "=0.3.0"`.

## 🚀 Quickstart

```rust,ignore
let circuit = std::sync::Arc::new(Circuit::from_rows(&a, &b, &c, num_variables, num_public)?);
let key = Key::new(circuit, Params::default())?;
let proof = key.prove(&z, context)?;
key.verify(&public, context, &proof)?;
```

Run `examples/bench.rs` on a circuit file for timings and sizes.

## ✨ Differences from upstream ProveKit

- **Opening masks for every circuit.** The sumcheck reveals `Az(α)`, `Bz(α)`, `Cz(α)`.
  ProveKit's Noir compiler appends three random witnesses and gates that make these
  uniform, and only exposes arbitrary-R1CS proving behind an opt-in feature because
  an R1CS without them is not zero-knowledge. `Circuit::from_rows` always appends the
  same three gates and columns; `Key::prove` fills them with fresh randomness.
  `Circuit::constraints`/`variables` report the caller's sizes only.
- **One batched row opening.** The three claims are transcript messages and WHIR opens
  the single form `eq(α,·)ᵀ(A + βB + β²C)` (with `β` drawn after the claims) instead
  of three forms, which removes two witness-length forms from both prover and verifier.
  The public-input evaluation is recomputed by the verifier rather than sent.
- **Single commitment only**; no logup challenge path, no ACIR/Noir code.
- **Per-circuit precomputation.** The circuit hash and the merged transposes of
  `A`, `B`, `C` are computed once in `Key::new` (upstream recomputes both on every
  verify); unit coefficients skip the field multiplication.
- **Transcript binding.** The protocol id binds a version label, the key digest
  (circuit hash, params, sizes) and the derived WHIR config; the instance binds the
  key digest, the caller's `context` and the public inputs.

## 📚 Proof format

Every proof for a key has exactly `Key::proof_bytes()` bytes:
`[u32 BE narg_len][narg][u32 BE hints_len][hints][zero padding]`. The NARG length is
fixed by the WHIR configuration; the padding target is a worst-case hint bound derived
from the configuration (`src/size.rs`: every Merkle opening assumed to share siblings
only on saturated layers), so the length reveals nothing about the witness or the
sampled queries. `verify` rejects any other length, inconsistent length prefixes and
non-zero padding. `prove` refuses to return a proof that would fall outside the
derived layout, so a drift between `src/size.rs` and the pinned `provekit-whir` shows
up as an `Error::Internal`, never as an unverifiable proof (the tests prove under a
grid of parameters to catch it).

## Notes

- Field arithmetic dominates both sides. arkworks only uses its x86-64 assembly
  multiplication when the build enables the `bmi2` and `adx` target features (for
  example `-C target-cpu=native`); the crate cannot set this itself.
- Circuits smaller than the WHIR minimum size (as in ProveKit) are padded up, so
  proving a tiny circuit costs about as much as a mid-sized one.

## License

MIT. The vendored parts keep ProveKit's MIT notice in `LICENSE-PROVEKIT`.
