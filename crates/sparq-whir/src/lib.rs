// Derived from ProveKit 1.2.1 (MIT), https://github.com/worldfnd/provekit, in part:
// the WHIR scheme sizing (`provekit-r1cs-compiler/src/whir_r1cs.rs`) and
// `register_ntt` (`provekit-common/src/lib.rs`). See LICENSE-PROVEKIT.

//! Transparent, post-quantum, zero-knowledge proofs for R1CS over BN254 `Fr`.
//!
//! A Spartan-style zero-knowledge sumcheck reduces the row identities to linear
//! openings of the committed assignment, which a hiding WHIR multilinear commitment
//! (Johnson-bound decoding regime, 128-bit target, `Mode::ZeroKnowledge`) proves
//! together with a binding of the public inputs and the sumcheck blinding
//! polynomial. No trusted setup; security rests on hashing only.
//!
//! This is a vendored, trimmed copy of the R1CS layer of ProveKit 1.2.1 (MIT,
//! <https://github.com/worldfnd/provekit>) on top of the crates.io `provekit-whir`
//! crate, without any Noir/ACIR machinery and with a single witness commitment.
//!
//! **Fewer committed values.** The prover's cost is dominated by Reed–Solomon
//! encoding of the committed vector, whose length is the next power of two of the
//! number of columns. [`Circuit::from_rows`] therefore rewrites the caller's rows
//! into an equivalent smaller system over the row identity
//! `a·b − c + d⁵ + q(e) = 0`, `q(e) = e(e−1)(e−2)(e−3)`, with two extra sparse
//! matrices `D` and `E`: chains `x·x = x2, x2·x2 = x4, x4·x = x5` whose `x2`, `x4`
//! are used nowhere else become one fifth-power row; pairs of boolean columns used
//! only as `c·(b0 + 2b1)` become one two-bit digit; and columns defined by linear
//! rows may be substituted away. Each step removes caller rows that pin the removed
//! columns down uniquely, so an assignment satisfies the caller's rows iff it
//! satisfies those removed rows and its projection satisfies the rewritten ones, and
//! column 0 and the public columns are never touched: the proved statement is the
//! caller's. The rewrite is deterministic and only applied when it shrinks the
//! committed domain or, at an equal domain and degree, saves sumcheck rounds. [`Key::prove`] still takes the caller's full assignment, checks
//! every removed row on it and commits only the projection. The sumcheck has degree
//! 6 when `D` or `E` is used (3 otherwise).
//!
//! **Zero knowledge for arbitrary R1CS.** The sumcheck reveals `Az(α)`, `Bz(α)`,
//! `Cz(α)` and, when used, `Dz(α)`, `Ez(α)`. ProveKit's Noir compiler appends three
//! random "opening mask" witnesses and gates so the first three are uniformly random;
//! [`Circuit::from_rows`] appends the same gates to every circuit, plus, when `D` or
//! `E` is used, random columns `R_D`, `R_E` and `W = R_D⁵ + q(R_E)` in one more row
//! `−W + R_D⁵ + q(R_E) = 0` (with `R_D` in `D`, `R_E` in `E`, `W` in `C`). With
//! `e_i = eq(x_i, α)` for the mask rows `x_i`, `Dz(α)` and `Ez(α)` are shifted by
//! `e_4·R_D` and `e_4·R_E`, so they are uniform; given those (and hence `W`), the
//! shift of `(Az, Bz, Cz)(α)` by `(R_A, R_B, R_C)` is linear with determinant
//! `e_1·e_2·e_3`, so the whole tuple is uniform whenever every `e_i ≠ 0` (all but a
//! negligible fraction of `α`). [`Key::prove`] fills the mask columns with fresh
//! randomness. The blinding polynomial `G = g₀ + Σ g̃_i(x_i)` has degree 6 per
//! variable, matching the sumcheck. Merkle leaves carry no salt, so four random
//! entries that no linear form reads are committed as well and make every leaf
//! unpredictable. Callers see only their own rows and columns.
//!
//! ```no_run
//! use std::sync::Arc;
//! use sparq_whir::{Circuit, Fr, Key, Params};
//!
//! // x · x = y, with y public: columns [1, y, x].
//! let one = Fr::from(1u64);
//! let a = vec![vec![(one, 2)]];
//! let b = vec![vec![(one, 2)]];
//! let c = vec![vec![(one, 1)]];
//! let circuit = Arc::new(Circuit::from_rows(&a, &b, &c, 3, 1)?);
//! let key = Key::new(circuit, Params::default())?;
//! let z = [one, Fr::from(9u64), Fr::from(3u64)];
//! let proof = key.prove(&z, b"context")?;
//! key.verify(&[Fr::from(9u64)], b"context", &proof)?;
//! # Ok::<(), sparq_whir::Error>(())
//! ```
#![forbid(unsafe_code)]

mod covector;
mod field;
mod ntt;
mod prover;
mod r1cs;
mod reduce;
mod size;
mod sumcheck;
mod verifier;

use std::{
    fmt,
    sync::{Arc, Once},
    time::{Duration, Instant},
};

pub use ark_bn254::Fr;
use ark_ff::One;
use sha2::{Digest, Sha256};
use whir::{
    algebra::embedding::Identity,
    transcript::{DomainSeparator, Proof},
    DecodingRegime, KneeWeight, Mode, RateSchedule,
};

pub use crate::r1cs::Circuit;
use crate::r1cs::{fr_bytes, layout, MergedTranspose};
#[doc(hidden)]
pub use crate::r1cs::{Rewrite, Rewritten};

type WhirConfig = whir::ProtocolConfig<Identity<Fr>>;

/// SHA-256 duplex sponge for Fiat–Shamir (the instantiation ProveKit uses).
type TranscriptSponge = spongefish::instantiations::Hash<sha2::Sha256>;

/// Proof-system label bound into every key digest and transcript. It names the
/// protocol, not the crate release: change it only with the proof format.
const VERSION_LABEL: &str = "sparq-whir/v1/gates-d5-e4/provekit-r1cs-1.2.1/provekit-whir-0.3.0";

/// Smallest WHIR witness size (log2). The derivation checks every soundness and
/// masking bound for the size it is given and moves to a larger one when a mask
/// does not fit, so this only keeps trivial circuits away from its edge cases.
pub(crate) const MIN_WHIR_NUM_VARIABLES: usize = 12;

/// Fresh proofs drawn when the Merkle hints exceed the per-key budget, which each
/// attempt does with probability at most 2⁻⁴⁰.
const PROVE_ATTEMPTS: usize = 4;
/// Largest WHIR witness size (log2) attempted.
const MAX_WHIR_NUM_VARIABLES: usize = 28;

/// Merkle-tree hash used inside WHIR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hash {
    Sha2,
    Blake3,
}

impl Hash {
    fn engine(self) -> whir::engines::EngineId {
        match self {
            Self::Sha2 => whir::hash::SHA2,
            Self::Blake3 => whir::hash::BLAKE3,
        }
    }

    fn tag(self) -> u8 {
        match self {
            Self::Sha2 => 1,
            Self::Blake3 => 2,
        }
    }
}

/// WHIR layout parameters. Zero knowledge, the Johnson decoding regime and the
/// 128-bit security target are fixed; these only trade prover time, verifier
/// time and proof size against each other.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    /// Starting log2 inverse code rate.
    pub rate: u32,
    /// Log2 folding factors for the first round and for all later rounds.
    pub folds: [usize; 2],
    /// Adaptive rate-schedule knee: 0 favours proof size, 1 favours encoding work.
    pub knee: f64,
    /// Merkle hash.
    pub hash: Hash,
}

// The default weighs proving time, verification time and proof size together on the
// rewritten circuits. Rate 3 proves faster with larger proofs that also take longer
// to verify; rate 5 shrinks proofs a little more at a steep proving cost.
impl Default for Params {
    fn default() -> Self {
        Self {
            rate: 4,
            folds: [3, 3],
            knee: 0.05,
            hash: Hash::Blake3,
        }
    }
}

impl Params {
    /// The recommended parameters for `circuit`: the default, except that a
    /// circuit of the smallest witness size folds less in the later rounds, which
    /// is better there in proving time, verification time and proof size.
    pub fn for_circuit(circuit: &Circuit) -> Self {
        let rows = circuit.rewritten();
        let (_, m) = layout(circuit.gates, rows.variables, rows.constraints);
        let mut params = Self::default();
        if m == MIN_WHIR_NUM_VARIABLES {
            params.folds = [3, 2];
        }
        params
    }

    fn whir_params(&self, size: usize) -> whir::Params {
        whir::Params {
            mode: Mode::ZeroKnowledge,
            regime: DecodingRegime::Johnson,
            bits: 128,
            pow: 0,
            hash: self.hash.engine(),
            size,
            rate: self.rate,
            folds: self.folds,
            schedule: RateSchedule::Adaptive(KneeWeight::from(self.knee)),
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32);
        out.extend_from_slice(&self.rate.to_le_bytes());
        for f in self.folds {
            out.extend_from_slice(&(f as u64).to_le_bytes());
        }
        out.extend_from_slice(&self.knee.to_bits().to_le_bytes());
        out.push(self.hash.tag());
        out
    }
}

/// Errors. Verification failures never panic, whatever the proof bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The rows or sizes passed to [`Circuit::from_rows`] are inconsistent.
    MalformedCircuit(&'static str),
    /// A term references a column `>= num_variables`.
    ColumnOutOfRange { column: usize, num_variables: usize },
    /// The circuit exceeds what the encoding or WHIR supports.
    TooLarge,
    /// The parameters do not derive a WHIR configuration.
    InvalidParams(String),
    /// `z` has the wrong length.
    WitnessLength { expected: usize, got: usize },
    /// `z[0]` is not `1`.
    ConstantNotOne,
    /// `z` does not satisfy the circuit.
    Unsatisfied,
    /// The number of public inputs does not match the circuit.
    PublicInputCount { expected: usize, got: usize },
    /// The proof is not exactly [`Key::proof_bytes`] long.
    ProofLength { len: usize, expected: usize },
    /// The proof framing is malformed (bad length prefixes or non-zero padding).
    MalformedProof,
    /// The proof does not verify.
    Rejected,
    /// An internal invariant failed; never expected.
    Internal(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedCircuit(why) => write!(f, "malformed circuit: {why}"),
            Self::ColumnOutOfRange {
                column,
                num_variables,
            } => write!(
                f,
                "column {column} out of range for {num_variables} variables"
            ),
            Self::TooLarge => f.write_str("circuit too large"),
            Self::InvalidParams(why) => write!(f, "invalid parameters: {why}"),
            Self::WitnessLength { expected, got } => {
                write!(f, "assignment has {got} entries, expected {expected}")
            }
            Self::ConstantNotOne => f.write_str("z[0] must be 1"),
            Self::Unsatisfied => f.write_str("assignment does not satisfy the circuit"),
            Self::PublicInputCount { expected, got } => {
                write!(f, "{got} public inputs, expected {expected}")
            }
            Self::ProofLength { len, expected } => {
                write!(f, "proof of {len} bytes, expected exactly {expected}")
            }
            Self::MalformedProof => f.write_str("malformed proof encoding"),
            Self::Rejected => f.write_str("proof rejected"),
            Self::Internal(why) => write!(f, "internal error: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// Register the BN254 `Fr` NTT in WHIR's global registry (idempotent).
fn register_ntt() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let ntt: Arc<dyn whir::algebra::ntt::ReedSolomon<Fr>> = Arc::new(ntt::Encoder::new());
        whir::algebra::ntt::NTT.insert(ntt);
    });
}

/// Free the encoding tables that proofs of earlier circuits left behind. They depend
/// only on circuit sizes, and the next proof computes what it needs again.
pub fn forget_tables() {
    ntt::forget_tables();
}

/// Everything prover and verifier need for one circuit, precomputed once.
pub struct Key {
    circuit: Arc<Circuit>,
    params: Params,
    /// log2 of the WHIR witness size.
    m: usize,
    /// Number of sumcheck rounds (log2 of the padded constraint count).
    m_0: usize,
    whir: WhirConfig,
    /// Transposes of the claimed internal (masked) matrices, merged.
    transposed: MergedTranspose,
    digest: [u8; 32],
    /// Protocol identifier (binds the label, key digest and WHIR config).
    domain_separator: DomainSeparator<'static, ()>,
    /// Exact NARG length of every proof.
    narg_len: usize,
    /// Hint budget: every proof's hints fit (the prover redraws otherwise).
    hints_max: usize,
    /// Worst-case hint length, for comparison.
    hints_worst: usize,
}

#[allow(dead_code)]
fn assert_send_sync() {
    fn check<T: Send + Sync>() {}
    check::<Key>();
}

/// Per-phase verifier timings (see [`Key::verify_profiled`]).
#[doc(hidden)]
pub struct Timer {
    /// `None` when not profiling. The clock is then never read:
    /// `wasm32-unknown-unknown` has none, and `Instant::now` panics there.
    last: Option<Instant>,
    laps: Vec<(&'static str, Duration)>,
}

impl Timer {
    fn off() -> Self {
        Self {
            last: None,
            laps: Vec::new(),
        }
    }

    fn started() -> Self {
        Self {
            last: Some(Instant::now()),
            laps: Vec::new(),
        }
    }

    fn lap(&mut self, name: &'static str) {
        if let Some(last) = &mut self.last {
            let now = Instant::now();
            self.laps.push((name, now - *last));
            *last = now;
        }
    }
}

impl Key {
    /// Derive the WHIR configuration and precompute the transposed matrices and
    /// the key digest.
    pub fn new(circuit: Arc<Circuit>, params: Params) -> Result<Self, Error> {
        register_ntt();
        let gates = circuit.gates;
        let reduced = circuit.rewritten();
        // Room for the blinding polynomial's coefficients after the witness.
        let (m_0, m) = layout(gates, reduced.variables, reduced.constraints);
        debug_assert_eq!(
            1usize << m_0,
            circuit.internal_constraints().next_power_of_two().max(2)
        );
        if m > MAX_WHIR_NUM_VARIABLES {
            return Err(Error::TooLarge);
        }
        let mut derived = Err(Error::TooLarge);
        for size_log in m..=MAX_WHIR_NUM_VARIABLES.min(m + 3) {
            match WhirConfig::derive(params.whir_params(1 << size_log)) {
                Ok(config) => {
                    derived = Ok((size_log, config));
                    break;
                }
                Err(e) => derived = Err(Error::InvalidParams(e.to_string())),
            }
        }
        let (m, whir) = derived?;
        let sizes = size::proof_size(&whir)?;

        let transposed = MergedTranspose::new(&circuit);

        // Sumcheck part of the NARG: Σg, `degree` coefficients per round (the linear
        // one is implied) and the claims; of the hints: G(α).
        let narg_len = 32 * (1 + gates.degree() * m_0 + gates.num_claims()) + sizes.whir_narg;
        let hints_max = 32 + sizes.whir_hints_max;
        let hints_worst = 32 + sizes.whir_hints_worst;

        // The derived layout goes through floating-point logarithms, so it is part of
        // the digest: a platform that derives another one gets another key instead of
        // proofs that fail to verify. Same encoding as in the protocol id below.
        let mut layout = Vec::new();
        ciborium::into_writer(&whir, &mut layout)
            .map_err(|_| Error::Internal("the WHIR layout does not serialize"))?;
        let mut h = Sha256::new();
        h.update(b"sparq-whir/key\0");
        h.update(VERSION_LABEL.as_bytes());
        h.update(circuit.hash);
        h.update(params.encode());
        h.update((m as u64).to_le_bytes());
        h.update((m_0 as u64).to_le_bytes());
        h.update((layout.len() as u64).to_le_bytes());
        h.update(&layout);
        h.update((narg_len as u64).to_le_bytes());
        h.update((hints_max as u64).to_le_bytes());
        let digest: [u8; 32] = h.finalize().into();
        let domain_separator = DomainSeparator::protocol(&(VERSION_LABEL, digest, &whir));

        Ok(Self {
            circuit,
            params,
            m,
            m_0,
            whir,
            transposed,
            digest,
            domain_separator,
            narg_len,
            hints_max,
            hints_worst,
        })
    }

    /// SHA-256 binding the circuit matrices, the params, the derived WHIR layout and
    /// proof length, and the protocol label.
    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }

    /// The 64 bytes that start every transcript of this key. They bind the protocol
    /// label, [`Key::digest`] and the WHIR layout.
    pub fn protocol_id(&self) -> [u8; 64] {
        self.domain_separator.protocol_id
    }

    /// The fixed encoded length of every proof for this key.
    ///
    /// Proofs are `[u32 BE narg_len][narg][u32 BE hints_len][hints]` followed by zero
    /// padding up to this length. The NARG length is exact for the WHIR configuration;
    /// the hint part is padded to a budget derived from the configuration that the
    /// Merkle sibling hints exceed with probability at most 2⁻⁴⁰ (they depend only on
    /// the public-coin query positions), and [`Key::prove`] redraws the proof in that
    /// case, so the length never depends on the witness or the sampled queries.
    pub fn proof_bytes(&self) -> usize {
        8 + self.narg_len + self.hints_max
    }

    /// Alias of [`Key::proof_bytes`]: every proof has exactly this length.
    pub fn max_proof_bytes(&self) -> usize {
        self.proof_bytes()
    }

    /// The circuit this key proves.
    pub fn circuit(&self) -> &Arc<Circuit> {
        &self.circuit
    }

    /// The parameters this key was derived with.
    pub fn params(&self) -> Params {
        self.params
    }

    /// The worst-case proof length without the probabilistic hint budget (for
    /// comparison only; proofs are always [`Key::proof_bytes`] long).
    #[doc(hidden)]
    pub fn worst_case_proof_bytes(&self) -> usize {
        8 + self.narg_len + self.hints_worst
    }

    /// Prove that `z` (the full caller assignment, `z[0] = 1`, public inputs at
    /// `1..=num_public`) satisfies the circuit, binding `context` into the transcript.
    ///
    /// Every caller row is checked, including those the rewrite removed, so a wrong
    /// value in a column that is not committed is refused as well.
    pub fn prove(&self, z: &[Fr], context: &[u8]) -> Result<Vec<u8>, Error> {
        self.check_shape(z)?;
        let (zr, tables) = self
            .circuit
            .reduced_assignment(z)
            .ok_or(Error::Unsatisfied)?;
        self.prove_reduced(&z[1..=self.circuit.num_public], &zr, tables, context)
    }

    /// [`Key::prove`] without the satisfaction check, for benchmarking circuits
    /// without a witness: the output verifies only if `z` satisfies the circuit.
    #[doc(hidden)]
    pub fn prove_unchecked(&self, z: &[Fr], context: &[u8]) -> Result<Vec<u8>, Error> {
        self.check_shape(z)?;
        let zr = self.circuit.project(z);
        let tables = self.circuit.tables(&zr);
        self.prove_reduced(&z[1..=self.circuit.num_public], &zr, tables, context)
    }

    fn check_shape(&self, z: &[Fr]) -> Result<(), Error> {
        let circuit = &*self.circuit;
        if z.len() != circuit.num_variables {
            return Err(Error::WitnessLength {
                expected: circuit.num_variables,
                got: z.len(),
            });
        }
        if z[0] != Fr::one() {
            return Err(Error::ConstantNotOne);
        }
        Ok(())
    }

    /// `tables` are [`Circuit::tables`] of `zr`.
    fn prove_reduced(
        &self,
        public: &[Fr],
        zr: &[Fr],
        tables: Vec<Vec<Fr>>,
        context: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let instance = self.instance(public, context);
        let mut tables = Some(tables);
        for _ in 0..PROVE_ATTEMPTS {
            // Each attempt draws fresh masks, so fresh query positions.
            let tables = tables.take().unwrap_or_else(|| self.circuit.tables(zr));
            let (narg, hints) = prover::prove(self, zr, tables, &instance)?;
            if narg.len() != self.narg_len {
                return Err(Error::Internal("proof length outside the derived layout"));
            }
            if hints.len() > self.hints_max {
                continue;
            }
            let mut out = Vec::with_capacity(self.proof_bytes());
            out.extend_from_slice(&(narg.len() as u32).to_be_bytes());
            out.extend_from_slice(&narg);
            out.extend_from_slice(&(hints.len() as u32).to_be_bytes());
            out.extend_from_slice(&hints);
            out.resize(self.proof_bytes(), 0);
            return Ok(out);
        }
        Err(Error::Internal("proof hints exceed the derived budget"))
    }

    /// Verify `proof` for the public inputs `public` (`z[1..=num_public]`) under `context`.
    pub fn verify(&self, public: &[Fr], context: &[u8], proof: &[u8]) -> Result<(), Error> {
        self.verify_inner(public, context, proof, &mut Timer::off())
    }

    /// [`Key::verify`] with per-phase timings (for benchmarking). Reads the clock, so
    /// it panics on `wasm32-unknown-unknown`.
    #[doc(hidden)]
    pub fn verify_profiled(
        &self,
        public: &[Fr],
        context: &[u8],
        proof: &[u8],
    ) -> Result<Vec<(&'static str, Duration)>, Error> {
        let mut timer = Timer::started();
        self.verify_inner(public, context, proof, &mut timer)?;
        Ok(timer.laps)
    }

    fn verify_inner(
        &self,
        public: &[Fr],
        context: &[u8],
        proof: &[u8],
        timer: &mut Timer,
    ) -> Result<(), Error> {
        let expected = self.proof_bytes();
        if proof.len() != expected {
            return Err(Error::ProofLength {
                len: proof.len(),
                expected,
            });
        }
        if public.len() != self.circuit.num_public {
            return Err(Error::PublicInputCount {
                expected: self.circuit.num_public,
                got: public.len(),
            });
        }
        let proof = self.decode(proof)?;
        let instance = self.instance(public, context);
        timer.lap("decode");
        verifier::verify(self, public, &instance, &proof, timer)
    }

    /// Split the canonical `[u32 BE len][narg][u32 BE len][hints][zero padding]` framing.
    fn decode(&self, bytes: &[u8]) -> Result<Proof, Error> {
        fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Result<&'a [u8], Error> {
            if bytes.len() < n {
                return Err(Error::MalformedProof);
            }
            let (head, tail) = bytes.split_at(n);
            *bytes = tail;
            Ok(head)
        }
        fn take_len(bytes: &mut &[u8]) -> Result<usize, Error> {
            let raw: [u8; 4] = take(bytes, 4)?
                .try_into()
                .map_err(|_| Error::MalformedProof)?;
            usize::try_from(u32::from_be_bytes(raw)).map_err(|_| Error::MalformedProof)
        }
        let mut rest = bytes;
        let narg_len = take_len(&mut rest)?;
        if narg_len != self.narg_len {
            return Err(Error::MalformedProof);
        }
        let narg = take(&mut rest, narg_len)?;
        let hints_len = take_len(&mut rest)?;
        if hints_len > self.hints_max {
            return Err(Error::MalformedProof);
        }
        let hints = take(&mut rest, hints_len)?;
        if rest.iter().any(|&b| b != 0) {
            return Err(Error::MalformedProof);
        }
        Ok(Proof {
            narg_string: narg.to_vec(),
            hints: hints.to_vec(),
        })
    }

    /// Transcript instance: key digest, context and public inputs.
    fn instance(&self, public: &[Fr], context: &[u8]) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"sparq-whir/instance\0");
        h.update(self.digest);
        h.update((context.len() as u64).to_le_bytes());
        h.update(context);
        h.update((public.len() as u64).to_le_bytes());
        for p in public {
            h.update(fr_bytes(p));
        }
        h.finalize().into()
    }

    /// `eq(α, ·)ᵀ Σ βᵏ M_k`: the batched row at the sumcheck point.
    fn batched_row(&self, alpha: &[Fr], beta: Fr) -> Vec<Fr> {
        let circuit = &*self.circuit;
        let eq = sumcheck::eq_evaluations(alpha, circuit.internal_constraints());
        self.transposed.batched_row(&circuit.coeffs, &eq, beta)
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Key")
            .field("params", &self.params)
            .field("constraints", &self.circuit.constraints())
            .field("variables", &self.circuit.variables())
            .field("whir_size_log2", &self.m)
            .field("sumcheck_rounds", &self.m_0)
            .field("proof_bytes", &self.proof_bytes())
            .finish_non_exhaustive()
    }
}
