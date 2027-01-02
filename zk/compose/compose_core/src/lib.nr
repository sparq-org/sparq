//! The relations that the circuits of `zk/compose` share.
//!
//! Each small package beside this library is one compiled member: its `main` is one
//! monomorphisation of a function here. Research grade, not externally audited (sq-qhy4).
//!
//! Bit-compatibility contract: every hash here is
//! `poseidon::poseidon2::Poseidon2::hash` (noir-lang/poseidon v0.3.0), the
//! exact function `crates/sparq-zk/src/poseidon2.rs` ports and cross-tests
//! against `nargo` (`tests/poseidon2_noir_cross.rs`). `tests.nr` re-asserts
//! the same fixture vectors from the Noir side.

pub mod hashes;
// The IN-CIRCUIT recompute of a DualLeafV2 term encoding from its components,
// with the S3.3 reserved-sentinel band check and the S14.1 reserved
// language-tag check at the witnessed component sites
// (research/zk-field-native-encoding.md S11 bead 3 / S14). A building block: no
// compiled member uses it. Carries the documented INV-VL downgrade; NOT externally
// audited (sq-qhy4).
pub mod dual_leaf_v2_leaf;
pub mod graph;
pub mod filter_int;
// Variable-length BLAKE3 opening of integer literals for the result profiles.
pub mod blake3_literal;
// The order of numbers with a sign.
pub mod filter_signed;
pub mod revoke;
pub mod issuer;
// The curve arithmetic and the signature check of `issuer` with fewer gates, for the programs
// whose compiled form is not pinned. NOT externally audited (sq-qhy4).
pub mod digits;
pub mod curve;
pub mod signature;
// [OPUS-4.8] sq-xqfg (HolderPoP T5): in-circuit holder Proof-of-Possession (B2).
pub mod holder;
// Post-quantum issuer signature: LMS-shaped (LM-OTS w=4 + Merkle tree) over
// Poseidon2, with Rust-generated cross vectors. Research grade, unaudited.
pub mod hbs;
pub mod hbs_vectors;
// Comparisons of numbers, without a lookup table.
pub mod order;
// Conclusions from hidden facts, for the RDFS rules, `owl:sameAs` and N3 rules. Each has
// compiled members. Research-grade, NOT externally audited (sq-qhy4).
//
// RDFS (sq-rsd3v.2): a tree of rule applications over facts of the committed graphs.
pub mod derivation;
// `owl:sameAs` (sq-rsd3v.6): in-circuit union-find canonicalisation. Apart from
// `derivation` on purpose: comparing term encodings is UNSOUND under equality
// reasoning, so `owl:sameAs` must NOT ride the fixed-shape rules.
pub mod sameas;
// N3 (sq-rsd3v.3): `derivation` with a DATASET-SUPPLIED rule graph instead of a fixed
// table. The rules are committed into `rules_root` (the rule author as issuer), and
// `math:` builtins are whitelisted gadgets. The circuit itself enforces SAFETY (every
// conclusion variable is bound in the premise), without which the private substitution
// would let a prover derive anything.
pub mod n3;
// One use per period (sq-rsd3v.1): the relation of `holder`, and a hash of the holder's
// secret that a verifier can count. NOT externally audited (sq-qhy4).
pub mod nullifier;

// A hidden holder shows claims from a hidden credential of a hidden issuer, once per period
// (#2944). Opt-in, research-stage, not externally audited (sq-qhy4).
pub mod unlinkable;
mod unlinkable_example;

// The same, shown by somebody whom the holder has asked to (#2945). Opt-in, research-stage, not
// externally audited (sq-qhy4).
pub mod delegated;
mod delegated_example;

mod tests;
mod result_tests;

// [GPT-6] Additive selected-result relation; not externally audited.
pub mod result;
// sq-j506 (#7103): the METHOD-BOUND (ZKSIG_M5) successful-result relation. A NEW
// relation beside `result`, which 30 shipped members compile and which must stay
// byte-identical -- see result_m5.nr for why.
pub mod result_m5;

// [GPT-6] Additive private full-u64 result literal relation.
pub mod result_integer;

// [GPT-6] Separate signed-i64 lexical binding; unsigned result members are unchanged.
pub mod result_signed_integer;

// [OPUS-5.5] beadzkp-15.1: opt-in version-four relation that checks one
// query-public pattern against a verifier-derived triple table. Research-grade,
// NOT externally audited; gate/runtime effect unmeasured (EC2 snapshot pending).
pub mod result_public;

// Canonical date predicates over string-canonical terms.
pub mod result_date;
