//! sparq-zk-compose circuit core (plan S4.E module (ii), v1).
//!
//! Generic implementations of the per-property proof circuits; the tiny bin
//! packages (`scan_k{K}_n{N}_r{R}`, `filter_int_d{D}`, `filter_f64`) are the
//! compiled circuit-family members -- each `main` is one monomorphisation of a
//! function in this library (Q5: a circuit FAMILY over a (k, n) lattice, not
//! one dynamic circuit).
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
// (research/zk-field-native-encoding.md S11 bead 3 / S14). Consumed by the
// `scan_v2dl_*` / `join_eq_v2dl_*` members; the shipped scan/join members are
// byte-unchanged. Carries the documented INV-VL downgrade; NOT externally
// audited (sq-qhy4).
pub mod dual_leaf_v2_leaf;
pub mod graph;
pub mod scan;
pub mod filter_int;
// Variable-length BLAKE3 opening of integer literals for the result profiles.
pub mod blake3_literal;
pub mod filter_float;
// Hidden `xsd:double` literals in every spelling: the text hash, and the nearest double.
// Research-grade, NOT externally audited (sq-qhy4).
pub mod double_literal;
pub mod double_powers;
pub mod double_vectors;
// [OPUS-4.8] sq-1q9h: signed xsd:integer + xsd:decimal FILTER coverage.
pub mod filter_signed;
// [OPUS-4.8] sq-xojl: DUAL-LEAF value-lane FILTER (VALUE_HOOK + lexical leaf;
// no in-circuit blake3). Carries the documented INV-VL downgrade (#769 accepted,
// CR-G8 / sq-qhy4). Opt-in, NOT externally audited.
pub mod filter_value;
// DUAL-LEAF BIT-DOMAIN value-lane FILTER over a committed xsd:boolean -- the
// dedicated boolean sibling of filter_value_dl_int, which constrains both the
// witnessed handle and the public bound to {0, 1}. A SEPARATE module (and a
// separate compiled member) on purpose: the shared integer member legitimately
// uses the whole u64 domain, and adding constraints to it would change its gate
// count and its measured evidence. Same INV-VL downgrade; NOT externally audited.
pub mod filter_value_bool;
pub mod revoke;
pub mod issuer;
// The curve arithmetic and the signature check of `issuer` with fewer gates, for the programs
// whose compiled form is not pinned. NOT externally audited (sq-qhy4).
pub mod digits;
pub mod curve;
pub mod short_literal;
pub mod signature;
// [OPUS-4.8] sq-xqfg (HolderPoP T5): in-circuit holder Proof-of-Possession (B2).
pub mod holder;
// Post-quantum issuer signature: LMS-shaped (LM-OTS w=4 + Merkle tree) over
// Poseidon2, with Rust-generated cross vectors. Research grade, unaudited.
pub mod hbs;
pub mod hbs_vectors;
// [OPUS-4.8] sq-bwwl (hidden-join sq-8mwz): in-circuit hidden cross-credential JOIN.
pub mod join;
// sq-j506 (#7103): the DualLeafV2 component-witnessed variants of the scan and
// hidden-join relations -- the shipped bodies, fed encodings recomputed from
// witnessed leaf components under the S3.3 band and S14.1 reserved-tag checks.
pub mod v2_dual_leaf_relations;
// [FABLE-5] sq-3kd2g.2 (#1591): bounded-depth path reachability -- property
// paths `p+`/`p*` under the bounded existence-only statement of
// research/zksparql-fragment-extension.md sec 4 (depth D a compile-time constant
// per member, disclosed by the VK identity; mechanism (a) on #1591).
// The comparisons of a FILTER on numbers and doubles, without a lookup table.
pub mod order;
pub mod path;
// Conclusions from hidden facts, for the RDFS rules, `owl:sameAs` and N3 rules. Each has
// compiled members, but no manifest carries their proofs and `verify_manifest` does not
// accept them. Research-grade, NOT externally audited (sq-qhy4).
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
// secret that a verifier can count. No manifest carries its proofs. NOT externally audited
// (sq-qhy4).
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
