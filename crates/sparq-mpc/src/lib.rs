// Milestone-0 scaffold for MPC over federated SPARQL (RQ2).
//! # sparq-mpc — MPC over federated SPARQL (RQ2)
//!
//! Distributed half of the verifiable-data-sublanguage vision: a set of
//! mutually-distrusting **holders** jointly evaluate ONE SPARQL query over the
//! *union* of their privately-held, issuer-signed RDF named graphs and produce
//! one verifiable response carrying a zero-knowledge proof that the result is
//! (a) the correct PAG-semantics evaluation of the query AND (b) derived only
//! from issuer-attested sources — while disclosing the minimum inter-source
//! information needed to compute it.
//!
//! Blueprint: `research/mpc-zkp-research-and-architecture.md`. This crate is
//! the engine-side sibling of the single-holder ZK estate (`sparq-zk`,
//! `sparq-zk-compose`) and wraps it rather than replacing it (architecture
//! §4.4).
//!
//! ## FIPS posture (CR-G4)
//!
//! This crate's cryptography (Shamir secret sharing over the prime field of
//! `2^61 − 1`, and a CSPRNG masking seam) is **not**
//! FIPS-approved and is **not** inside any FIPS 140-3 / CMVP-validated module.
//! sparq makes **no FIPS claim and no CMVP claim**. The crate is `publish =
//! false`, native-only, and not in the default dependency graph, so a
//! FIPS-constrained operator keeps it out of FIPS scope by not opting in. (The
//! malicious-security / collaborative-proof core is in any case DEFERRED behind
//! honest `NotYetImplemented` stubs — see below.) See
//! `compliance/cryptoreview/fips-posture.md`.
//!
//! ## What Milestone 0 actually delivers (and what it deliberately does not)
//!
//! This is a CONSERVATIVE scaffold. It builds ONLY the parts that are
//! **invariant** to the two open design forks (architecture §5.2):
//!
//! - **Q1 (research risk):** verifying a holder's BBS+/EdDSA signature over a
//!   *secret-shared* witness inside a collaborative proof. We know of no published
//!   construction. Each holder can compute its own part of the witness locally, which
//!   may make this easier than it sounds; no cryptographer has confirmed that. See
//!   [`proof`].
//! - **Q2 (trust model):** honest-majority vs dishonest-majority reshapes the
//!   whole MPC primitive choice. See [`backend`].
//!
//! Everything fork-dependent is an explicit, compiling stub that returns
//! [`MpcError::NotYetImplemented`] with the gating milestone/issue named — NO
//! fake crypto. The scaffold's value is the invariant structure + a REAL
//! working per-holder local sub-evaluation ([`holder`]) + the build plan
//! (`PLAN.md`).
//!
//! ## Module map (each cites its architecture section)
//!
//! - [`holder`] — **(§4.1 Parties; §4.3 step 1; §4.2 "minimise data
//!   sharing")** Per-holder local SPARQL sub-evaluation. The one piece that is
//!   real and tested at M0: each holder evaluates a query fragment over its
//!   OWN named graphs locally via `sparq-engine`, returning local partial
//!   results. Holders never ship raw graphs — this IS the invariant
//!   minimise-data-sharing core.
//! - [`backend`] — **(§3.1; §4.2 trust model; §5.2 Q2)** The [`MpcBackend`]
//!   trait abstracts the secret-sharing / MPC primitive so honest- vs
//!   dishonest-majority become swappable impls. Q2 is RESOLVED FOR v1:
//!   honest-majority. The configurability seam is documented here.
//! - [`field`] / [`shamir`] — **(§3.1; §4.2; §4.3 step 4) — M3, REAL crypto.**
//!   [`shamir::ShamirBackend`] is the first concrete [`MpcBackend`]: honest-
//!   majority Shamir `t`-of-`n` secret sharing over the prime field [`field`].
//!   It secret-shares a holder's private input, runs the secure cumulative-sum
//!   aggregate (zero-round local addition), reconstructs only the disclosed
//!   output, and supplies the secret-shared equality primitive the hidden-value
//!   join uses. Semi-honest. **Masking randomness is a CSPRNG** ([`rng`],
//!   sq-1vt): the dealer's coefficients and the equality mask come from
//!   OS-seeded ChaCha20; a deterministic PRNG is available only behind a
//!   test-only feature gate.
//! - [`join`] — **(§2 convention #6; §4.3 step 4; §5.2 Q3)** The [`GlobalJoin`]
//!   trait + [`DisclosedKeyJoin`] (M2, crypto-free disclosed-key equi-join over
//!   GLOBAL IRIs) AND [`HiddenValueJoin`] (M3): joining on a PRIVATE key via the
//!   bounded [`HiddenValueJoin::batched_join`] or
//!   [`HiddenValueJoin::fully_oblivious_batched_join`] entry points with an
//!   explicit candidate binding and public output bound. (The crypto-free path
//!   remains the default where the key is a public global IRI, convention #4.)
//! - [`oblivious`] — **(§3 the substrate gap; §4.1 L2; §8 step 1) — sq-18lk, the
//!   keystone hidden-regime primitive.** Oblivious **shuffle** (Waksman/Beneš
//!   permutation network over secret-shared columns — sound today; the in-process
//!   simulation routes via cleartext control bits held by the dealer, so each
//!   switch is a local swap costing **0 multiplications**, while the *deployed*
//!   protocol uses **secret** control bits and pays **1 multiplication per
//!   switch** for the arithmetic conditional swap — surfaced via
//!   [`oblivious::ShuffleCost`]) + oblivious **sort** (Batcher odd-even mergesort
//!   network
//!   whose compare-exchange access pattern is data-independent — the obliviousness
//!   substrate). DISTINCT / ORDER BY / GROUP BY-over-hidden / MIN-MAX /
//!   OPTIONAL-MINUS / the set-returning oblivious-join output path / ~linear joins
//!   all reduce to it. See the module docs for the per-primitive security/leakage
//!   statement.
//! - [`shared_table`] / [`sort_merge_join`] — oblivious sort by a shared key, oblivious
//!   compaction, and unique-key (inner and outer), semi, anti and COUNT/SUM joins of
//!   secret-shared tables. Honest-majority, semi-honest.
//! - [`proof`] — **(§4.3 step 5; §4.4; §5.1 hard dependency; §5.2 Q1)** The
//!   [`CollaborativeProof`] / [`Attestation`] boundary that will emit the ZKP
//!   that the result is correct AND issuer-attested. Interface + doc; impl
//!   gated on the ZK-foundation remediation (#3 issuer-sig / #4 replay / #5/#6
//!   FILTER-binding / #8/#9 attribution / #12 revocation) and on Q1.
//! - [`signed_outcome`] — each holder signs a commitment to its private inputs before
//!   the run, and all holders sign the outcome. Evidence for an audit, not a proof.
//! - [`wan`] — picks a comparison protocol by network. [`low_round`] has the ones with few
//!   rounds, and [`text_match`] and [`text_regex`] use them to search a secret text for fixed
//!   strings and regular expressions.
//! - [`partial`] — shared value types crossing module boundaries
//!   ([`PartialResult`], [`HolderId`], [`MpcError`]). No crypto.
//!
//! ## Why native-only / not in the wasm build
//!
//! MPC is inter-process / inter-host and the eventual crypto (secret sharing,
//! collaborative proving) has no browser story at this milestone. Keeping
//! `sparq-mpc` out of `sparq-wasm`'s dependency graph guarantees the browser
//! bundle carries zero MPC surface (mirrors how `sparq-zk` is isolated).
#![forbid(unsafe_code)] // sq-emay: crate has zero `unsafe`

// sq-km34.1: IT-MAC authenticated secret sharing — the FOUNDATION design
// §3 builds honest-majority malicious-with-abort security on. `AuthenticatedShare = ([x],[α·x])`
// layered over the degree-t Shamir sharing, plus the session-global secret-shared
// MAC key `[α]` (no party knows α; never reconstructed) and the FREE linear ops
// (add/scale/sub/add-constant applied to both [x] and [α·x]). Foundation only —
// MAC-carrying multiplication and the batched MAC-check are in `shamir::MacSession`;
// the registry/per-operator wiring (sq-km34.7) is a SEPARATE bead. See the module
// docs and research/mpc-malicious-security-design.md §2.1–2.2.
pub mod authenticated;
pub mod backend;
// sq-dwb5: batched / vector secret sharing — generalise the
// single-scalar `share_private_input` to a holder sharing a `Vec<Fp>` (per-row
// hidden values / a salary vector / per-graph commitments) under a DOCUMENTED
// row-binding (`RowBinding::Positional` / `Keyed`), so the secure aggregate +
// hidden-value join can range over more than one value per source. Carries the
// `BatchedShares` / `BatchedAuthShares` types, element-wise reconstruct, and the
// multi-row `per_row_sum` secure aggregate (the demonstrated end-to-end path).
// See the module docs for the row-binding contract.
pub mod batched;
// sq-rrz4: secure secret-shared greater-than / threshold over Fp that
// opens ONLY the boolean verdict bit, never the operands. Bit-decomposition
// MSB-first comparison chaining multiplications via mul_shares_raw + the landed
// BGW degree-reduction (sq-dvuc). Realises the §4.3 four-flatmates "cumulative
// salary > £100k" disclosing only the verdict. Honest-majority, semi-honest (NOT
// malicious) — reported as OperatorClass::Comparison. See the module docs.
pub mod compare;
// sq-ka8m (sq-mnv5 residual; design Hole 4): the TAMPER-EVIDENT
// (honest-majority, with-abort) IT-MAC twin of `compare`. Carries an IT-MAC through
// the WHOLE decompose+compare chain (`MacSession::auth_mul`, §2.4 route (a)) and
// MAC-checks the verdict and both operands of every gate BEFORE opening it
// (`MacSession::mac_check_and_open`, §2.5), so a deviation by up to `t` compute parties
// aborts fail-closed — at the minimal n=2t+1 where RS redundancy is zero (soundness from
// the secret α). In the trusted-dealer model only, and not externally reviewed, so it is
// not offered as AXIS-1 `Malicious`; `OperatorClass::Comparison` describes the
// semi-honest `compare` path and stays semi-honest-only. See the module docs and
// `research/mpc-malicious-security-design.md`.
pub mod auth_compare;
// sq-6fv7 (sq-ka8m residual): the IT-MAC-HARDENED twin of
// `compare::disclose_threshold_verdict` — the federation £100k path that operates
// on an EXISTING secret-shared sum. sq-ka8m's `auth_compare` made the cleartext
// fresh-operand comparison tamper-evident, but the disclose path's THREE
// decomposition opens (the square-protocol `a²`, the masked open `c = sum + r`, and
// the boolean `verdict`) were still semi-honest (no integrity check). This module
// routes all three through the §2.5 batched IT-MAC check: the existing sum is
// authenticated (`MacSession::authenticate_existing`), the mask bits come from an
// AUTHENTICATED square protocol, and the masked open and the verdict are MAC-checked
// BEFORE they are acted on, together with both operands of every multiplication so far.
// sq-km34.6: the production path is now the AUTHENTICATED RABBIT chain —
// every product/reduce in the solved-bits / LTBits / ripple-add / ripple-sub wrap
// recovery is a `MacSession::auth_mul`, lifting the authenticated (tamper-evident)
// path's magnitude from the masked-open 2^20 to the full 2^60 (parity with the
// semi-honest `compare` path).
// Trusted-dealer model, not externally reviewed, and `[sum]` is taken as given: see the
// module docs' "Security tier". The entry point keeps the name
// `experimental_tamper_evident_disclose_threshold_verdict` for that reason.
pub mod auth_disclose;
// The IT-MAC twins of the equality test and the hidden-value joins (sq-km34.5): every key,
// mask, payload limb and product carries a MAC, and nothing is opened before a check has
// covered it and both operands of every multiplication so far. Trusted-dealer model, not
// externally reviewed: see the module docs' "Security tier".
pub mod auth_join;
// The MAC session without a trusted dealer: joint key, masks and shuffle, and inputs shared by
// their owners (sq-km34, #3534). Not externally reviewed: see the module docs.
pub mod joint_mac;
// sq-sxm: the (security model × N × query class) benchmark MATRIX
// harness + its deterministic communication/round/multiplication counter — the
// IN-PROCESS counting tier (Tier 1). New modules, isolated from the protocol
// primitives so they do not conflict with sibling beads editing backend.rs
// (sq-a6p1) / oblivious.rs (sq-jnkm): `metrics` is the counter, `bench` drives the
// matrix and reads the per-cell ACTUAL security off `operator_descriptor`. The
// real network transport + tc/netem (Tier 2/3) is bead sq-tg6b; EC2 scale-out is
// sq-hoaj. See the module docs for the critical-honesty constraint (no
// single-process wall-clock masquerading as an MPC latency).
pub mod bench;
// Lazy enumeration of a bounded property-path unroll's fixed predicate sequences,
// shared by the disclosed (`bounded_path`) and hidden (`hidden_path`) unrolls.
// Crate-internal: it is a memory shape, not a public surface.
mod chain_odometer;
// sq-py8h.1: bounded property-path over DISCLOSED global-IRI keys —
// the crypto-free "headline federation" regime. Unrolls a bounded path
// `?a (p){m,k} ?b` (sequence / exact {k} / range {m,k} / reflexive {0,k} /
// alternation) into a finite set of fixed BGP chains, evaluates each as a fold
// of DisclosedKeyJoin OUTSIDE the cryptographic core, then UNION + DEDUP of the
// endpoint pairs. NO MPC round runs. The HIDDEN-intermediate regime (secret
// ?z_i) is the separate sq-py8h.2 and is NOT here. See the module docs for the
// regime + semantic boundary statement.
pub mod bounded_path;
// sq-py8h.2: the HIDDEN-intermediate fixed exactly-`k` property-path
// chain — the cryptographic core of the bounded property-path operator. Each hop's
// match is a secret-shared `secure_equal_to_bit` (never opened); the `k` hops are
// chained by AND (`mul_shares_raw` + `degree_reduce`, the sq-dvuc keystone) and
// OR-folded per distinct endpoint pair; the final connected-bit drives
// `oblivious_set_output` (padded+shuffled to B). Intermediate node-sets are never
// reconstructed. Honest-majority / semi-honest only. See the module docs.
pub mod field;
// sq-py8h.4: hidden-key endpoint DISTINCT — collapse duplicate SECRET
// endpoint pairs (both endpoints private keys) on shared keys and shared terms: oblivious
// sort + adjacent-equality scan (secret keep-bit) + oblivious output. The gated sub-piece of the bounded
// property-path operator; needs the now-landed secure comparator (sq-rrz4) + degree
// reduction (sq-dvuc). Honest-majority / semi-honest only. See the module docs.
pub mod hidden_distinct;
pub mod hidden_path;
pub mod holder;
pub mod join;
pub mod metrics;
pub mod partial;
// sq-dl81: the domain-separated, collision-resistant Term->Fp join-key
// encoder + the injectivity (no-false-match) contract the hidden-value join rests
// on. Turns "the holder's untested encoding responsibility" into a documented hash
// with a stated birthday bound plus a fail-closed collision-detection path.
pub mod term_encode;
// sq-6y92: the end-to-end federated MPC pipeline DRIVER — the glue
// that composes holder → share → join → secure-threshold → reconstruct →
// ProofStatement into one worked four-flatmates federated response (architecture
// §4.3 steps 1–6), with the per-operator disclosed-vs-hidden routing (RQ2a) made
// explicit. Composes EXISTING primitives only; proof.prove stays the honest stub.
pub mod pipeline;
pub mod proof;
// sq-34ml: the two NON-RESEARCH M4-v1 prerequisites split out of the
// sq-bjl Q1 SPIKE (feasibility record §2/§4) — the out-of-circuit
// freshness/replay binding (ZK audit #4 is NOT automatic when the issuer
// signature is checked beside the proof rather than inside it) and the
// federated/multi-source `reconstruct_public_inputs` layout spanning every
// holder's commitments/rows/attribution, byte-compared unchanged (#1 generalised).
// SCOPING + LAYOUT ONLY: still hard-gated on the ZK foundation (§5.1), and
// `proof.rs` stays an honest `NotYetImplemented`.
pub mod federated_binding;
// #7380: input commitments that every holder signs, and an outcome signed over them.
pub mod signed_outcome;
// #3275 / #6186: the per-protocol security-properties annotation graph. Each
// protocol's trust model as `secx:property`/`secx:level` claims on the ordered
// `secx:AdversaryModel` / `secx:CorruptionThreshold` dimensions, so a preference
// requiring malicious / dishonest-majority security is discharged by the SHARED N3
// admissibility reasoner (`sparq_trust::admissible`) rather than resting on the
// inert `secx:assumption` provenance. Behind the default-OFF `secprop-annotations`
// feature; pure `const &str` + Turtle data over the zero-dependency
// `sparq-secprop-vocab` leaf. NO protocol is annotated `secx:Malicious` — the
// module docs give the honesty rules.
#[cfg(feature = "secprop-annotations")]
pub mod secprop;
// #4129: the commit-then-reveal public coin behind the batched MAC check.
mod coin;
// sq-1vt: the CSPRNG masking seam (production SecureRng + test-only
// InsecureTestRng). The real protocol's secret-sharing randomness lives here.
pub mod rng;
// sq-yyro: the DEALER-LESS correlated-randomness seam. `rng` fixes the
// randomness QUALITY (CSPRNG); this fixes WHO draws it — the contract a PRSS /
// honest-majority coin-toss / dealer-less VSS source must satisfy to replace the
// single-trusted-dealer simulation. `ShamirDealer` reports
// `RandomnessModel::TrustedDealerSim`; `crate::prss` and `crate::coin_toss` are the
// dealer-less sources behind it. NO variant is `deployable()` — acceptance stays fail-closed.
// See research/mpc-distributed-randomness-design.md.
pub mod randomness;
// sq-yyro follow-on (#3531): PRSS — replicated-PRF pseudo-random secret
// sharing behind the `randomness` seam. Non-interactive (0 online rounds) degree-t
// masks from a one-time replicated-seed setup; SMALL-n honest-majority only (the
// C(n,t) seed count fails closed past `prss::MAX_PRSS_SEEDS`). The generator is
// real; the SETUP is a simulated one-time trusted setup, dealer-less VSS is still
// refused, and the source is still NOT `deployable()`. See the module docs.
pub mod prss;
// #3533 / #3532: checked sharing of a holder's own input without a trusted dealer, and the
// randomness source built on it, for any party count. See the module docs for what each
// step rests on.
pub mod coin_toss;
mod vss;
// sq-m34i (MPC WI-1): Reed-Solomon consistency-checked + robust
// (Berlekamp-Welch) reconstruction over Fp — detect-and-abort / correct tampered
// shares when redundancy is present. Addresses malicious-security gap (D) for share
// opens at the Shamir layer (parent bead sq-uu0u). See the module docs for the threat model.
pub mod robust;
pub mod shamir;
// sq-18lk: oblivious shuffle (Waksman/Benes net) + sort (Batcher
// odd-even mergesort) substrate over Shamir Fp — the keystone hidden-regime primitive
// (ORQ SOSP'25). DISTINCT / ORDER BY / GROUP BY-over-hidden / MIN-MAX /
// OPTIONAL-MINUS / the set-returning oblivious-join output path / ~linear joins
// all reduce to it. The shuffle is sound today; the sort NETWORK + its
// data-independent access pattern (the substrate) are sound; `shared_table` sorts by a
// shared key on top of them. See the module docs.
pub mod oblivious;
// sq-jnkm: oblivious result-size protection + match-bit aggregation
// output path for SET-returning hidden joins, built on the sq-18lk shuffle
// substrate. Closes leaks L1 (true result cardinality, padded to a public bound)
// and L2 (the per-pair match graph / key fan-out, destroyed by the oblivious
// shuffle) that HiddenValueJoin's per-pair open exposes. The output TRANSFORM +
// the disclosed-key path are sound today; deriving the secret match bit from
// secret keys WITHOUT opening it is honestly gated on secure-compare
// (sq-rrz4/sq-dvuc). See the module docs for the residual-leakage statement.
pub mod oblivious_join;
// #2990: a noised output size with a privacy budget per relying party, on top of
// `oblivious_join`.
pub mod dp;
// #2991 / #2988: oblivious sort and compaction of secret-shared rows by a shared
// key, and the sort-merge joins built on them.
pub mod shared_table;
pub mod sort_merge_join;
// sq-tg6b: the NETWORK tier of the MPC benchmark matrix. `transport`
// is the REAL multi-process loopback transport (Tier 2) — each party is its own
// PROCESS exchanging the actual protocol messages over a socket, so wall-clock
// latency becomes a meaningful MPC cost (vs the in-process counting tier's
// MODELLED communication in `bench`/`metrics`). `netprofiles` is the tc/netem
// LAN/WAN shaping (Tier 3), gated to a privileged host or the EC2 bench bead
// (sq-hoaj) because `tc qdisc` needs CAP_NET_ADMIN — NOT available unprivileged.
// Native-only (sockets + child processes have no browser story); the
// wasm-exclusion invariant is preserved (only std::net / std::io / std::process).
pub mod netprofiles;
pub mod transport;
// The dealer-free three-party engine for sums over joins; see its module documentation.
pub mod three_party;
// Comparisons in few rounds, the choice between them by network, and text tests on top.
pub mod low_round;
pub mod text_match;
pub mod text_regex;
pub mod wan;

// sq-nuok: adversarial-share negative suite + 'no fake crypto' stub
// gate. Test-only; compiled only under `cfg(test)` so it can drive the seedable
// simulation RNG (`ShamirBackend::new_seeded`) and the deferred-stub trait
// surface. Asserts the honest-but-robust properties that ARE claimed and PINS
// that the deferred parts fail closed. See the module docs.
#[cfg(test)]
mod adversarial_tests;

// sq-2fms: federation-level OWA / omission negative suite. Test-only.
// The adversarial-share suite (`adversarial_tests`) pins SHARE-level tampering;
// this is its FEDERATION-level complement: a dropped holder / truncated partial /
// omitted row/contributor must not FORGE a valid result (a guarantee that holds
// today — omission only loses completeness), while honestly PINNING that such an
// omission is NOT yet cryptographically detectable pre-M4 (no §4.3-step-1
// signed-count binding). See the module docs.
#[cfg(test)]
mod owa_omission_tests;

// sq-7leq: encode the witness-validation-before-proving TEST
// OBLIGATION for the collaborative-proof (coZK) path (re-audit §3, bead sq-9hrn).
// Test-only. A PASSING meta-test pins the current honest fail-closed posture (the
// deferred `prove` never proves over any witness), and an `#[ignore]`d R-WV /
// T1–T4 suite encodes the OPEN soundness obligation against the future prover
// (sq-f7bu/sq-bjl) so the gap is measurable, not silent. Does NOT claim the
// collaborative path is sound (sq-qhy4 single-prover audit; multi-prover audit
// still required). See the module docs.
#[cfg(test)]
mod witness_validation_tests;

// sq-yyro / issue #6117: how many dealers one protocol run mints. Test-only.
// Pins the "ONE fresh dealer per run" contract the public hidden-regime entry
// points document — and its mirror, that a `*_through` entry mints none and so
// runs entirely on the caller's source. See the module docs.
#[cfg(test)]
mod dealer_mint_tests;

// sq-km34.1: the IT-MAC authenticated-sharing foundation surface.
pub use authenticated::{
    auth_add, auth_add_constant, auth_scale, auth_sub, auth_sum, AuthenticatedShare, MacKey,
};
pub use backend::{
    AbortKind, AdversaryModel, BackendInfo, BackendRegistry, CorruptionThreshold,
    MaliciousSecurity, MpcBackend, OperatorClass, OutputGuarantee, PreprocessingBudget,
    PublicVerifiability, SecurityDescriptor, SecurityRequirement, TrustModel,
};
// sq-dwb5: the batched / vector secret-sharing surface + row-binding.
pub use batched::{per_row_sum, BatchedAuthShares, BatchedShares, RowBinding};
// sq-sxm: the benchmark-matrix harness surface (in-process counting tier).
pub use bench::{
    cell, run_matrix, tamper_evident_cell, CellSecurity, Integrity, MatrixCell, MatrixResults,
    ModelledNetworkTime, QueryClass, DEFAULT_NETWORKS, DEFAULT_PARTIES,
};
// sq-py8h.1: the disclosed-key bounded property-path surface.
pub use bounded_path::{
    eval_bounded_path_disclosed, BoundedRepetition, DisclosedEdges, PathForm, PathStep,
    MAX_PATH_FORM_DEPTH, MAX_PATH_FORM_ROWS, MAX_PATH_FORM_WORK,
};
// sq-py8h.2: the HIDDEN-intermediate exactly-`k` chain surface (the
// cryptographic regime — intermediate node-sets never opened).
pub use hidden_path::fixed_schedule::eval_bounded_path_fixed_schedule;
pub use hidden_path::{
    eval_bounded_path_hidden, eval_bounded_path_hidden_slots, eval_bounded_path_hidden_with_widths,
    eval_exact_k_chain_hidden, eval_exact_k_chain_hidden_slots,
    eval_exact_k_chain_hidden_with_widths, HiddenBoundedPath, HiddenEdge, HiddenEdges, HiddenNode,
    PredicatedEdge, PredicatedEdges, MAX_CHAIN_TUPLES, MAX_HOP_COUNT,
};
// sq-py8h.4: the hidden-key endpoint DISTINCT surface — collapse
// duplicate SECRET endpoint pairs (oblivious sort by a never-opened secure
// comparator + adjacent-equality keep-bit + oblivious compaction).
pub use hidden_distinct::{
    distinct_hidden_pairs, distinct_hidden_pairs_oblivious,
    distinct_hidden_pairs_oblivious_with_widths, distinct_hidden_pairs_slots, DistinctCost,
    SecretEndpointPair, MAX_DISTINCT_ROWS,
};
// sq-py8h.5: the planner guard + cost-model surface for the hidden
// bounded property-path operator (reject statically-large unrolls, refuse a hidden
// UNBOUNDED path fail-closed, emit modelled CommCounter cost).
pub use hidden_path::planner::{
    plan_hidden_bounded_path, BoundedPathPlan, HiddenPathRequest, PathUpperBound,
};
// sq-rrz4 + sq-g7t5 + sq-bgsn: the secure-comparison surface (verdict-only
// disclosure). The in-MPC bit-decomposition magnitude-bound constants for
// `disclose_threshold_verdict` (the sum is bit-decomposed in-MPC, never
// reconstructed). sq-bgsn lifts the production path to the Rabbit-style full-field
// decomposition, so the supported magnitude is now `< 2^RABBIT_VALUE_BITS = 2^60`
// (the `RABBIT_*` constants), up from the masked-open path's `< 2^DECOMP_VALUE_BITS
// = 2^20` (the `DECOMP_*` constants, retained for the authenticated (tamper-evident)
// twin / tests).
pub use compare::{
    disclose_threshold_verdict, disclose_threshold_verdict_through, open_verdict,
    secure_equal_to_bit, secure_greater_than, secure_threshold, COMPARE_BITS,
    COMPARE_MAX_EXCLUSIVE, DECOMP_MASK_BITS, DECOMP_STAT_SECURITY_BITS, DECOMP_VALUE_BITS,
    DECOMP_VALUE_MAX_EXCLUSIVE, RABBIT_MASK_BITS, RABBIT_VALUE_BITS, RABBIT_VALUE_MAX_EXCLUSIVE,
};
// sq-ka8m: the tamper-evident (honest-majority, with-abort) comparison
// surface — IT-MAC-carried decompose+compare chain, verdict MAC-checked before open.
// The names do not claim the malicious tier: the guarantee is stated in the
// trusted-dealer model and is not externally reviewed (see the module docs).
pub use auth_compare::{
    experimental_tamper_evident_greater_than, experimental_tamper_evident_greater_than_through,
    experimental_tamper_evident_threshold, experimental_tamper_evident_threshold_through,
    open_auth_verdict,
};
// sq-6fv7: the IT-MAC-hardened disclose path over an EXISTING sum — the
// three decomposition opens (a², c=sum+r, verdict) routed through the MAC-check.
// Named like the `auth_compare` pair, for the same reason.
pub use auth_disclose::{
    experimental_tamper_evident_disclose_threshold_verdict,
    experimental_tamper_evident_disclose_threshold_verdict_through,
};
// The checked equality test and hidden-value joins, named for the same reason.
pub use auth_join::{
    experimental_tamper_evident_batched_join, experimental_tamper_evident_batched_join_through,
    experimental_tamper_evident_equal, experimental_tamper_evident_equal_through,
    experimental_tamper_evident_fully_oblivious_batched_join,
    experimental_tamper_evident_fully_oblivious_batched_join_through,
};
pub use field::Fp;
pub use holder::{Holder, HolderResult};
pub use join::{
    BatchedHiddenInput, BatchedJoinOutput, DisclosedKeyJoin, GlobalJoin, HiddenValueJoin, JoinPlan,
};
pub use metrics::{CommCounter, COIN_BYTES_PER_PARTY, FIELD_BYTES};
pub use oblivious::{
    rerandomise_sharings, sample_random_permutation, shuffle, sort_by, sort_with_keys,
    AccessPattern, Comparator, SecretColumn, ShuffleCost, SortByResult, SortCost,
    SortWithKeysResult, SortingNetwork, Switch, WaksmanNetwork, MAX_NETWORK_WIDTH,
};
pub use partial::{HolderId, MpcError, PartialResult};
pub use shared_table::{
    CircuitStep, Compacted, KeyedRow, KeyedTable, SharedTable, TableCircuit, MAX_TABLE_CELLS,
    MAX_TABLE_ROWS,
};
pub use sort_merge_join::Aggregate;
// sq-dl81: the collision-resistant Term->Fp join-key encoder surface.
pub use term_encode::{encode_term, Collision, EncodeError, KeyEncoder, DOMAIN_TAG};
// sq-6y92: the federated-pipeline driver surface (architecture §4.3).
pub use pipeline::{
    audit_signed_response, federated_routing, federation_holder_id, run_federated,
    run_federated_signed, run_federated_through, run_federated_with, signed_run_terms,
    verify_signed_response, FederatedQuery, FederatedResponse, Flatmate, OperatorRouting, Routing,
    SignedFederatedResponse, FEDERATED_PRIVATE_INPUT,
};
// #7380: signed input commitments. Evidence for an audit, not a proof (module docs).
pub use signed_outcome::{
    accept_commitments, commit_inputs, query_digest, result_digest, statement_digest,
    AcceptedCommitments, HolderPublicKey, HolderSigningKey, InputOpening, OutcomeSignature,
    RunTerms, SignedCommitment, SignedOutcome,
};
pub use proof::{Attestation, CollaborativeProof, ProofStatement};
// sq-34ml: the M4-v1 out-of-circuit freshness/replay binding + the
// federated public-input layout surface. A statement shape + a byte layout, NOT
// a proof — see the module docs for the hard gate it does not close.
pub use federated_binding::{
    check_freshness, key_set_digest, BindingError, FederatedStatement, FieldWord, FreshnessBinding,
    HolderSegment, InMemorySeenChallenges, SeenChallenges, ValidityWindow, VerifierChallenge,
    COMMITMENT_DOMAIN_TAG, FRESHNESS_DOMAIN_TAG, HOLDER_DOMAIN_TAG, KEY_SET_DOMAIN_TAG, WORD_BYTES,
};
// sq-jnkm: the oblivious set-returning output path surface.
pub use oblivious_join::{
    oblivious_join_output, oblivious_set_output, oblivious_set_output_hidden_keys,
    oblivious_set_output_to_recipient, Candidate, MatchBit, ObliviousOutput, ObliviousOutputCost,
    OutputSlot, PayloadWidths, RecipientOutputShares,
    MAX_OUTPUT_BOUND, MAX_PAYLOAD_ARITY, MAX_PAYLOAD_TERM_BYTES,
    MAX_SLOT_LIMBS, MAX_SLOT_WORK,
};
pub use dp::{
    dp_join_output, dp_join_output_through, dp_set_output_to_recipient,
    dp_set_output_to_recipient_through, BitProofCost, BudgetAccount, BudgetLedger, DpOutputCost,
    DpParams, DpRelease, FixedReleases, Ratio, MAX_FIXED_RELEASES, MAX_NOISE_SHIFT,
};
pub use rng::{MpcRng, SecureRng};
// sq-yyro: the dealer-less correlated-randomness seam surface.
pub use coin_toss::CoinTossRandomness;
pub use randomness::{DistributedRandomness, RandomnessModel};
pub use robust::{
    reconstruct_robust, reconstruct_robust_attributed, reconstruct_strict, RobustReconstruction,
};
// sq-km34.1: `MacSession` mints the session-global `[α]` and produces
// authenticated sharings; `ShamirDealer::new_mac_session` is the entry point.
pub use shamir::{MacSession, ShamirBackend, Share};
// sq-tg6b: the network-tier surface — the real loopback transport
// (Tier 2) and the tc/netem LAN/WAN profiles (Tier 3, privilege-gated).
pub use netprofiles::NetemProfile;
pub use wan::{ComparisonFamily, ThresholdProtocol};
pub use transport::{
    run_cell_networked, Channel, Coordinator, Message, NetworkCell, PublicPermutation, StepCode,
};
