// [OPUS-4.8] sq-sxm — the (security model × N × query class) benchmark MATRIX,
// in-process counting tier (Tier 1). New module: the harness that drives the
// representative MPC operations across N and the security models and emits, per
// cell, the modelled communication (bytes/party, rounds, multiplications) PLUS
// the per-cell security guarantee read off the real backend's per-operator
// descriptor — never a requested model, the ACTUAL one (design record §5.1).
//
// This is the in-process COUNTING tier. The real network transport + tc/netem
// LAN/WAN emulation is a SEPARATE bead (sq-tg6b, Tier 2/3); the EC2 scale-out is
// sq-hoaj. Per the critical-honesty constraint (design record §5): a single-
// process wall-clock is NOT an MPC latency — the load-bearing metric here is the
// DETERMINISTIC modelled communication ([`crate::metrics::CommCounter`]), and the
// emitted schema is labelled accordingly.
//! The (security model × N × query class) MPC benchmark matrix — in-process
//! counting tier.
//!
//! ## What this measures (and what it deliberately does not)
//!
//! The crate is a single-process multi-party SIMULATION, so wall-clock is not a
//! meaningful cross-`N` MPC cost (design record §5). The harness instead emits the
//! **deterministic modelled communication** per matrix cell:
//! `bytes_per_party`, logical rounds (sequential and batched), and
//! `multiplications` — counted analytically from the protocol
//! structure via [`crate::metrics::CommCounter`], reproducible run-to-run.
//!
//! [`run_matrix`] computes estimates only. With `insecure-test-rng` and without `--json`,
//! the example also runs correctness checks for the sum, join, shuffle and sort.
//!
//! ## The matrix axes (design record §5.1)
//!
//! - **AXIS 1 — security model:** the ACTUAL guarantee reachable at this `(n, t)`
//!   for this operator class, read from
//!   [`crate::shamir::ShamirBackend::operator_descriptor`] — never a requested
//!   one. The degree-`t` aggregate carries RS redundancy (robust for most `n`);
//!   the degree-`2t` equality/join open is **semi-honest-only at `n = 2t+1`** (odd
//!   `n`, zero redundancy). So the security axis is a *function of `(n, primitive,
//!   t)`*, recorded per cell — see [`CellSecurity`]. The other half of this axis is
//!   [`Integrity`]: the aggregate and the join also have a cell for their form with IT-MACs,
//!   at the same `N` and scale, so what the checks cost can be read off the matrix.
//! - **AXIS 2 — number of parties `N`:** `{2, 3, 5, 7}` (the bead's set), with
//!   `t = ⌊(n−1)/2⌋`. Even `N` (here 2) exercises the abort-vs-robust boundary at
//!   degree `2t`; odd `N` the semi-honest-only equality boundary.
//! - **AXIS 3 — query class.** The unchecked sum adds shares locally and opens the
//!   result in one round. The hidden join tests every pair of keys. Both operations
//!   also have checked variants. The other classes are shuffle, sort and bounded path.
//! - **Network condition.** [`MatrixResults::networks`] defaults to [`DEFAULT_NETWORKS`].
//!   For each profile, [`MatrixCell::modelled_network_time`] estimates times for the sum
//!   and join from their counters. The matrix contains no network measurements.
//!
//! ## Output schema
//!
//! [`MatrixResults`] is the structured result the harness emits (one
//! [`MatrixCell`] per axis combination). It serialises to a stable JSON shape
//! (hand-written, no `serde` dependency — the crate stays dependency-minimal) via
//! [`MatrixResults::to_json`], so downstream tooling consumes the generated data
//! rather than any hard-coded figure. The example binary
//! (`examples/mpc_bench_matrix.rs`) prints a table and JSON by default and only JSON with `--json`.

use crate::auth_join::{checks_to_open_equalities, open_equalities};
use crate::authenticated::{auth_sub, auth_sum};
use crate::backend::{MaliciousSecurity, MpcBackend, OperatorClass, PreprocessingCost, TrustModel};
use crate::field::Fp;
use crate::join::{HiddenKeyedRows, HiddenValueJoin};
use crate::metrics::CommCounter;
use crate::netprofiles::NetemProfile;
use crate::oblivious::{shuffle, sort_with_keys, SecretColumn};
use crate::partial::{HolderId, MpcError};
use crate::shamir::{MacSession, ShamirBackend, ShamirDealer};
use crate::wan::network_time_for_rounds;
use std::time::Duration;

/// The representative SPARQL/MPC operation a matrix row benchmarks (AXIS 3).
/// Each maps to a real primitive in the crate so correctness co-gates the cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryClass {
    /// **Cumulative-SUM aggregate** (the £100k case): each holder secret-shares
    /// one private integer; the secure sum is a FREE local share-addition
    /// (zero-round linear), then ONE open. The zero-multiplication baseline.
    /// Operator class [`OperatorClass::LinearAggregate`] (degree-`t` open).
    CumulativeSumAggregate,
    /// **Hidden-value equi-join** on a PRIVATE key: the all-pairs `|L|·|R|`
    /// secret-shared equality tests — the cost center (`|L|·|R|` opens + mults).
    /// Operator class [`OperatorClass::EqualityJoin`] (degree-`2t` open).
    HiddenValueEquiJoin,
    /// **Oblivious shuffle** (AS-Waksman network): the keystone hidden-regime
    /// primitive; 1 multiplication per switch (secret control bits) in
    /// `O(log n)` depth. No degree-`2t` open ⇒ reported under the shuffle's own
    /// soundness, not the equality class.
    ObliviousShuffle,
    /// **Oblivious sort** (Batcher odd-even mergesort): the obliviousness
    /// substrate; `O(n log² n)` compare-exchanges in `O(log² n)` depth.
    ObliviousSort,
    /// **Hidden bounded property path** (`sq-py8h`): the secret-graph `(p){m,k}`
    /// operator. Its cost is the `k×`-join secure equalities + the `O(k)` AND/OR
    /// degree-reduction rounds that chain the per-tuple hop bits + the `B`-slot
    /// oblivious output — modelled by
    /// [`crate::hidden_path::planner::BoundedPathPlan::comm_counter`] (sq-py8h.5).
    /// Operator class [`OperatorClass::EqualityJoin`] (the secret-shared hop equality
    /// opens at degree `2t`). `[OPUS-4.8]`
    HiddenBoundedPath,
}

impl QueryClass {
    /// Stable identifier for the JSON schema / table.
    pub fn id(self) -> &'static str {
        match self {
            QueryClass::CumulativeSumAggregate => "cumulative_sum_aggregate",
            QueryClass::HiddenValueEquiJoin => "hidden_value_equi_join",
            QueryClass::ObliviousShuffle => "oblivious_shuffle",
            QueryClass::ObliviousSort => "oblivious_sort",
            QueryClass::HiddenBoundedPath => "hidden_bounded_path",
        }
    }

    /// The [`OperatorClass`] whose per-operator security descriptor governs this
    /// query class's reconstruction guarantee. Shuffle/sort do not perform a
    /// degree-`2t` equality open, but their conditional-swap / comparator products
    /// are degree-raising like the equality join, so they share its operator class
    /// for the security-axis read-off (the honest reduction the design record
    /// makes: the secret-control swap and the secure comparator are the same
    /// degree-`2t` regime as the equality test).
    pub fn operator_class(self) -> OperatorClass {
        match self {
            QueryClass::CumulativeSumAggregate => OperatorClass::LinearAggregate,
            QueryClass::HiddenValueEquiJoin
            | QueryClass::ObliviousShuffle
            | QueryClass::ObliviousSort
            | QueryClass::HiddenBoundedPath => OperatorClass::EqualityJoin,
        }
    }
}

/// The per-cell security guarantee, read from the REAL backend's per-operator
/// descriptor at this `(n, t)` — the ACTUAL guarantee, never a requested one
/// (design record §5.1). This is what makes the "security model" axis honest:
/// e.g. the degree-`2t` equality open is [`MaliciousSecurity::SemiHonestOnly`] at
/// `n = 2t+1` even though the degree-`t` aggregate is robust at the same `n`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellSecurity {
    /// The trust regime (honest- vs dishonest-majority) at this `(n, t)`.
    pub trust_model: TrustModel,
    /// The malicious-security guarantee for THIS operator at this `(n, t)`. The
    /// load-bearing per-cell honesty field.
    pub malicious_security: MaliciousSecurity,
}

impl CellSecurity {
    /// Read the actual guarantee for `operator` off `backend` at its `(n, t)`.
    pub fn read(backend: &ShamirBackend, operator: OperatorClass) -> Self {
        let desc = backend.operator_descriptor(operator);
        // The RS correction budget at this operator's reconstruction degree is what
        // distinguishes robust-{e} from abort from semi-honest-only; recover it the
        // same way `BackendInfo::new` does so the projection is faithful.
        let e = match operator {
            OperatorClass::LinearAggregate => rs_budget(backend.parties(), backend.threshold()),
            OperatorClass::EqualityJoin => rs_budget(backend.parties(), 2 * backend.threshold()),
            OperatorClass::Comparison => 0,
        };
        CellSecurity {
            trust_model: desc.trust_model(),
            malicious_security: desc.malicious_security(e),
        }
    }

    /// Stable string for the JSON schema / table.
    pub fn label(self) -> String {
        let trust = match self.trust_model {
            TrustModel::HonestMajority => "honest-majority",
            TrustModel::DishonestMajority => "dishonest-majority",
        };
        let mal = match self.malicious_security {
            MaliciousSecurity::SemiHonestOnly => "semi-honest-only".to_string(),
            MaliciousSecurity::HonestMajorityAbort => "abort".to_string(),
            MaliciousSecurity::HonestMajorityRobust { max_cheaters } => {
                format!("robust(e={max_cheaters})")
            }
        };
        format!("{trust}/{mal}")
    }
}

/// Whether a cell's protocol checks what it opens (the other half of AXIS 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integrity {
    /// The semi-honest protocol. What it opens is protected by share redundancy alone,
    /// where there is any: see [`CellSecurity`].
    Unchecked,
    /// Every sharing carries an IT-MAC, and a batched check runs before each open
    /// ([`crate::shamir::MacSession::mac_check_and_open`]). A deviation by up to `t` compute
    /// parties leads to an abort, in the trusted-dealer model and without an external review
    /// (sq-qhy4). The registry does not report this as malicious security, so the cell's
    /// [`CellSecurity`] stays that of the backend's own operator.
    TamperEvident,
}

impl Integrity {
    /// Stable identifier for the JSON schema / table.
    pub fn id(self) -> &'static str {
        match self {
            Integrity::Unchecked => "unchecked",
            Integrity::TamperEvident => "experimental-tamper-evident",
        }
    }
}

/// RS/Berlekamp–Welch correction budget `e = ⌊(n − degree − 1)/2⌋` at a given
/// reconstruction `degree`, or `0` when there is no redundancy (`n <= degree+1`).
/// Mirrors `ShamirBackend::rs_correction_budget` (which is private), kept local so
/// the harness does not reach into the backend's internals. `[OPUS-4.8]`
fn rs_budget(n: usize, degree: usize) -> usize {
    if n <= degree + 1 {
        0
    } else {
        (n - degree - 1) / 2
    }
}

/// One matrix cell: (query class × N × actual security) with its modelled cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatrixCell {
    /// AXIS 3.
    pub query_class: QueryClass,
    /// AXIS 2: number of compute parties.
    pub parties: usize,
    /// `t = ⌊(n−1)/2⌋`.
    pub threshold: usize,
    /// The data scale this cell ran (rows/holder for joins; party count for the
    /// aggregate, where `N` itself is the scale). `1` for the aggregate.
    pub scale: usize,
    /// AXIS 1: the ACTUAL per-operator security at this `(n, t)`.
    pub security: CellSecurity,
    /// AXIS 1: whether this is the protocol with IT-MACs.
    pub integrity: Integrity,
    /// The deterministic modelled communication for this cell.
    pub comm: CommCounter,
    /// Backend-declared offline cost, evaluated against this cell's modeled operation counts.
    pub declared_preprocessing: PreprocessingCost,
}

/// Network time estimates for two schedules under the model in [`crate::wan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelledNetworkTime {
    /// Independent operations share their message rounds.
    pub batched: Duration,
    /// Operations send messages one after the other.
    pub sequential: Duration,
}

impl MatrixCell {
    /// Add the one-way delay for each round to the time to send one party's bytes at the
    /// profile rate. A zero rate adds no sending time. Input sharing counts towards
    /// bytes only.
    ///
    /// [`Self::rounds_sequential`] and [`Self::rounds_batched`] count multiplication
    /// and opening separately. An unchecked join multiplies locally and adds a sharing
    /// of zero before opening. Only the opening sends messages. This costs one round
    /// per equality, or one for the whole nonempty batch. In the checked join each
    /// chunk needs a reduction round, five check rounds and a round to open its products.
    ///
    /// Returns `None` if both delay and rate are zero. Shuffle, sort and bounded path
    /// also return `None` because their counters omit re-sharings.
    pub fn modelled_network_time(
        self,
        network: &NetemProfile,
    ) -> Result<Option<ModelledNetworkTime>, MpcError> {
        let has_estimate = match self.query_class {
            QueryClass::CumulativeSumAggregate | QueryClass::HiddenValueEquiJoin => true,
            QueryClass::ObliviousShuffle
            | QueryClass::ObliviousSort
            | QueryClass::HiddenBoundedPath => false,
        };
        if !has_estimate || (network.delay_ms == 0 && network.rate_kbit == 0) {
            return Ok(None);
        }
        let (batched, sequential) = match (self.query_class, self.integrity) {
            (QueryClass::HiddenValueEquiJoin, Integrity::Unchecked) => {
                let openings = self.comm.open_rounds;
                (u64::from(openings != 0), openings)
            }
            _ => (self.rounds_batched()?, self.rounds_sequential()?),
        };
        let time = |rounds| network_time_for_rounds(&self.comm, rounds, network);
        Ok(Some(ModelledNetworkTime {
            batched: time(batched)?,
            sequential: time(sequential)?,
        }))
    }

    /// Modelled bytes per party (the cross-`N`-comparable on-wire cost).
    ///
    /// Fallible for the same reason the counter's own totals are: the figure is a
    /// product of counts, and a cost model that wrapped would report a SMALLER
    /// cost than the real one.
    pub fn bytes_per_party(self) -> Result<u64, MpcError> {
        self.comm.bytes_per_party()
    }
    /// Sequential round count (upper bound).
    pub fn rounds_sequential(self) -> Result<u64, MpcError> {
        self.comm.total_rounds()
    }
    /// Batched logical rounds. See [`Self::modelled_network_time`] for message rounds.
    pub fn rounds_batched(self) -> Result<u64, MpcError> {
        self.comm.batched_rounds()
    }
    /// Secure multiplications.
    pub fn multiplications(self) -> u64 {
        self.comm.multiplications
    }

    /// Modeled ordering comparisons; equality tests already count as multiplications.
    pub fn comparisons(self) -> u64 {
        match self.query_class {
            // The sort counter records one multiplication per compare-exchange.
            QueryClass::ObliviousSort => self.comm.multiplications,
            _ => 0,
        }
    }
}

/// The full matrix result: every cell, plus the axis definitions. Serialises to a
/// stable JSON shape (no `serde`; hand-written) so downstream tooling reads the
/// GENERATED numbers — never a hard-coded figure (AGENTS.md: no baked-in perf).
#[derive(Debug, Clone)]
pub struct MatrixResults {
    /// The party counts (AXIS 2) the matrix swept.
    pub party_counts: Vec<usize>,
    /// The networks to model a time for, in [`Self::to_json`] and [`Self::to_table`].
    pub networks: Vec<NetemProfile>,
    /// One cell per (query class × N × scale) combination.
    pub cells: Vec<MatrixCell>,
}

impl MatrixResults {
    /// Serialise the matrix to a stable, dependency-free JSON string. The schema:
    /// ```json
    /// {
    ///   "tier": "in-process-counting",
    ///   "note": "single-process simulation; network cost MODELLED not measured",
    ///   "field_bytes": 8,
    ///   "party_counts": [2,3,5,7],
    ///   "networks": [{"id": "lan", "one_way_delay_ms": D, "rate_kbit": K}],
    ///   "cells": [
    ///     {"query_class": "...", "parties": N, "threshold": t, "scale": s,
    ///      "security": "honest-majority/semi-honest-only",
    ///      "integrity": "unchecked",
    ///      "trust_model": "...", "malicious_security": "...",
    ///      "bytes_per_party": B, "total_bytes": TB,
    ///      "rounds_sequential": R, "rounds_batched": Rb,
    ///      "multiplications": M, "field_elements_opened": O,
    ///      "field_elements_shared": S, "field_elements_reshared": RS,
    ///      "coin_tosses": C, "offline_bytes": OB,
    ///      "declared_preprocessing": {"basis": "declared-model",
    ///        "items": I, "bytes_per_party": PB},
    ///      "modelled_network_time": [{"basis": "modelled", "network": "lan",
    ///        "batched_us": TB, "sequential_us": TS}]}
    ///   ]
    /// }
    /// ```
    /// `integrity` is [`Integrity::id`]. In a row with IT-MACs the three security fields are
    /// still what the registry reports for the operator, not a claim about that row's
    /// protocol. Only those rows count re-sharings and coin tosses.
    ///
    /// `declared_preprocessing` estimates the backend's declared offline budget
    /// using the cell's modeled multiplications and ordering comparisons. It is
    /// not a measurement. No preprocessing gives explicit zeros; unknown byte
    /// costs or overflowing estimates give JSON `null`. `offline_bytes` is the
    /// legacy total-byte projection (declared bytes per party times parties),
    /// also `null` when unknown or overflowing.
    ///
    /// `modelled_network_time` has one entry per network, in microseconds rounded down, from
    /// [`MatrixCell::modelled_network_time`]. It is not a measurement. Where that gives `None`,
    /// both times are `null`.
    pub fn to_json(&self) -> Result<String, MpcError> {
        let mut s = String::new();
        s.push_str("{\n");
        s.push_str("  \"tier\": \"in-process-counting\",\n");
        s.push_str(
            "  \"note\": \"single-process simulation; network cost MODELLED not measured\",\n",
        );
        s.push_str(&format!(
            "  \"field_bytes\": {},\n",
            crate::metrics::FIELD_BYTES
        ));
        s.push_str("  \"party_counts\": [");
        for (i, n) in self.party_counts.iter().enumerate() {
            if i > 0 {
                s.push_str(", ");
            }
            s.push_str(&n.to_string());
        }
        s.push_str("],\n");
        let networks: Vec<String> = self
            .networks
            .iter()
            .map(|network| {
                format!(
                    "{{\"id\": \"{}\", \"one_way_delay_ms\": {}, \"rate_kbit\": {}}}",
                    json_network_id(network.id), network.delay_ms, network.rate_kbit
                )
            })
            .collect();
        s.push_str(&format!("  \"networks\": [{}],\n", networks.join(", ")));
        s.push_str("  \"cells\": [\n");
        for (i, c) in self.cells.iter().enumerate() {
            let comma = if i + 1 < self.cells.len() { "," } else { "" };
            let items = c
                .declared_preprocessing
                .estimate_items(c.multiplications(), c.comparisons());
            let bytes_per_party = c
                .declared_preprocessing
                .estimate_bytes_per_party(c.multiplications(), c.comparisons());
            let offline_bytes = bytes_per_party.and_then(|b| b.checked_mul(c.parties as u64));
            let times = self
                .networks
                .iter()
                .map(|network| {
                    let time = c.modelled_network_time(network)?;
                    let micros = |time: Option<Duration>| {
                        time.map_or_else(|| "null".to_string(), |time| time.as_micros().to_string())
                    };
                    Ok(format!(
                        "{{\"basis\": \"modelled\", \"network\": \"{}\", \"batched_us\": {}, \
                         \"sequential_us\": {}}}",
                        json_network_id(network.id),
                        micros(time.map(|time| time.batched)),
                        micros(time.map(|time| time.sequential)),
                    ))
                })
                .collect::<Result<Vec<_>, MpcError>>()?;
            s.push_str(&format!(
                "    {{\"query_class\": \"{}\", \"parties\": {}, \"threshold\": {}, \
                 \"scale\": {}, \"security\": \"{}\", \"integrity\": \"{}\", \
                 \"trust_model\": \"{}\", \
                 \"malicious_security\": \"{}\", \"bytes_per_party\": {}, \
                 \"total_bytes\": {}, \"rounds_sequential\": {}, \"rounds_batched\": {}, \
                 \"multiplications\": {}, \"field_elements_opened\": {}, \
                 \"field_elements_shared\": {}, \"field_elements_reshared\": {}, \
                 \"coin_tosses\": {}, \"offline_bytes\": {}, \
                 \"declared_preprocessing\": {{\"basis\": \"declared-model\", \
                 \"items\": {}, \"bytes_per_party\": {}}}, \
                 \"modelled_network_time\": [{}]}}{}\n",
                c.query_class.id(),
                c.parties,
                c.threshold,
                c.scale,
                c.security.label(),
                c.integrity.id(),
                trust_id(c.security.trust_model),
                mal_id(c.security.malicious_security),
                c.bytes_per_party()?,
                c.comm.total_bytes()?,
                c.rounds_sequential()?,
                c.rounds_batched()?,
                c.multiplications(),
                c.comm.field_elements_opened,
                c.comm.field_elements_shared,
                c.comm.field_elements_reshared,
                c.comm.coin_tosses,
                json_estimate(offline_bytes),
                json_estimate(items),
                json_estimate(bytes_per_party),
                times.join(", "),
                comma,
            ));
        }
        s.push_str("  ]\n}\n");
        Ok(s)
    }

    /// A compact human-readable table for the example binary's stdout.
    pub fn to_table(&self) -> Result<String, MpcError> {
        let mut s = String::new();
        s.push_str(
            "TIER 1 (in-process counting) — single-process simulation; \
             network cost MODELLED not measured.\n\n",
        );
        s.push_str(&format!(
            "{:<26} {:>3} {:>3} {:>7} {:>10} {:>9} {:>9} {:>7}  {:<27}  {}\n",
            "query_class",
            "N",
            "t",
            "scale",
            "B/party",
            "rounds",
            "rnd(bat)",
            "mults",
            "integrity",
            "security (actual, per-operator)"
        ));
        s.push_str(&"-".repeat(139));
        s.push('\n');
        for c in &self.cells {
            s.push_str(&format!(
                "{:<26} {:>3} {:>3} {:>7} {:>10} {:>9} {:>9} {:>7}  {:<27}  {}\n",
                c.query_class.id(),
                c.parties,
                c.threshold,
                c.scale,
                c.bytes_per_party()?,
                c.rounds_sequential()?,
                c.rounds_batched()?,
                c.multiplications(),
                c.integrity.id(),
                c.security.label(),
            ));
        }
        for network in &self.networks {
            s.push_str(&self.modelled_time_table(network)?);
        }
        Ok(s)
    }

    /// The cells with a modelled time on `network`, in a table of their own.
    fn modelled_time_table(&self, network: &NetemProfile) -> Result<String, MpcError> {
        let mut s = format!(
            "\nMODELLED network time (from the counters above, nothing was timed): {}.\n\n\
             {:<26} {:>3} {:>7}  {:<27} {:>16} {:>19}\n{}\n",
            network.label,
            "query_class",
            "N",
            "scale",
            "integrity",
            "batched time",
            "sequential time",
            "-".repeat(103),
        );
        for c in &self.cells {
            if let Some(time) = c.modelled_network_time(network)? {
                s.push_str(&format!(
                    "{:<26} {:>3} {:>7}  {:<27} {:>13.3} ms {:>16.3} ms\n",
                    c.query_class.id(),
                    c.parties,
                    c.scale,
                    c.integrity.id(),
                    time.batched.as_secs_f64() * 1e3,
                    time.sequential.as_secs_f64() * 1e3,
                ));
            }
        }
        Ok(s)
    }
}

// Unlike the other identifiers, a network id can be supplied by the caller.
fn json_network_id(id: &str) -> String {
    use std::fmt::Write;
    let mut escaped = String::with_capacity(id.len());
    for c in id.chars() {
        match c {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\0'..='\u{1f}' => write!(escaped, "\\u{:04x}", c as u32).unwrap(),
            _ => escaped.push(c),
        }
    }
    escaped
}

fn json_estimate(value: Option<u64>) -> String {
    value.map_or_else(|| "null".to_string(), |v| v.to_string())
}

fn trust_id(t: TrustModel) -> &'static str {
    match t {
        TrustModel::HonestMajority => "honest-majority",
        TrustModel::DishonestMajority => "dishonest-majority",
    }
}

fn mal_id(m: MaliciousSecurity) -> &'static str {
    match m {
        MaliciousSecurity::SemiHonestOnly => "semi-honest-only",
        MaliciousSecurity::HonestMajorityAbort => "honest-majority-abort",
        MaliciousSecurity::HonestMajorityRobust { .. } => "honest-majority-robust",
    }
}

// =============================================================================
// The cost MODEL per query class (analytic, derived from the protocol structure)
// =============================================================================

/// Model the cumulative-SUM aggregate over `n` holders: each holder deals one
/// private integer (`n` deals); the secure sum is a free LOCAL share-addition
/// (zero multiplications, zero rounds); then ONE open of the result. This is the
/// zero-round linear baseline — `O(n)` shared field elements, `0` mults, `1` open.
fn model_aggregate(n: usize) -> Result<CommCounter, MpcError> {
    let mut c = CommCounter::new(n);
    // Closed form: `n` deals in one call, not a loop over the instrument.
    c.record_deals(n as u64)?;
    c.record_open()?;
    Ok(c)
}

/// Model the hidden-value all-pairs equi-join over `|L| = |R| = scale` rows/holder:
/// `scale²` mutually-independent secret-shared equality tests, each = 4 deals
/// (key_L, key_R, mask, random zero) + 1 multiplication + 1 open. This is the cost center: the
/// opens / mults grow as the PRODUCT of the row counts (the round-count explosion
/// the literature flags).
/// `scale²` is a product of a caller-chosen number with itself, so it is counted
/// with checked arithmetic and capped: an over-cap or overflowing scale is a
/// controlled refusal, not a debug-build overflow panic on a public entry.
fn model_hidden_join(n: usize, scale: usize) -> Result<CommCounter, MpcError> {
    let pairs = crate::oblivious_join::checked_candidate_pairs(scale, scale)?;
    let mut c = CommCounter::new(n);
    c.record_independent_equalities(pairs as u64)?;
    Ok(c)
}

/// Model [`check_aggregate_tamper_evident`]: the MAC key, one deal with a MAC per holder, a
/// free sum, one batched check and one open.
fn model_aggregate_tamper_evident(n: usize, t: usize) -> Result<CommCounter, MpcError> {
    let mut c = CommCounter::new(n);
    c.record_deal()?;
    c.record_authenticated_deals(n as u64)?;
    c.record_mac_check(t)?;
    c.record_open()?;
    Ok(c)
}

/// Model [`check_hidden_join_tamper_evident`]: the MAC key, then for each of the `scale²`
/// pairs three deals with MACs (key_L, key_R, mask), one authenticated multiplication and one
/// open. Each nonempty chunk has its own MAC check.
fn model_hidden_join_tamper_evident(
    n: usize,
    t: usize,
    scale: usize,
) -> Result<CommCounter, MpcError> {
    let pairs = crate::oblivious_join::checked_candidate_pairs(scale, scale)? as u64;
    let mut c = CommCounter::new(n);
    c.record_deal()?;
    // `checked_candidate_pairs` caps `pairs` far below `u64::MAX / 3`.
    c.record_authenticated_deals(3 * pairs)?;
    c.record_authenticated_mults(pairs, t)?;
    let checks = checks_to_open_equalities(pairs);
    for _ in 0..checks {
        c.record_mac_check(t)?;
    }
    c.record_opens(pairs)?;
    // The counter collapses batchable operations to one multiply/open pair of rounds.
    // Keep one such pair separate for every chunk after the first.
    c.batchable_ops -= checks.saturating_sub(1);
    Ok(c)
}

/// Model an oblivious shuffle of `scale` rows: fold in the crate's own
/// [`crate::oblivious::ShuffleCost`] (1 mult/switch, `O(log n)` depth) — no
/// degree-`2t` open. We also deal the `scale` column values once (they enter
/// secret-shared).
fn model_shuffle(n: usize, scale: usize) -> Result<CommCounter, MpcError> {
    let mut c = CommCounter::new(n);
    // The deals are CLOSED FORM, so nothing proportional to `scale` happens ahead
    // of the width cap `try_new` applies — the old loop recorded `scale` deals one
    // at a time before the cap had a chance to refuse.
    c.record_deals(scale as u64)?;
    let net = crate::oblivious::WaksmanNetwork::try_new(scale)?;
    c.record_shuffle(crate::oblivious::ShuffleCost::model(
        scale,
        net.switch_count(),
    ))?;
    Ok(c)
}

/// Model an oblivious sort of `scale` rows: fold in the crate's own
/// [`crate::oblivious::SortCost`] (one secure comparison + conditional swap per
/// compare-exchange, `O(log² n)` depth).
fn model_sort(n: usize, scale: usize) -> Result<CommCounter, MpcError> {
    let mut c = CommCounter::new(n);
    // Closed form ahead of the width cap, as in `model_shuffle`.
    c.record_deals(scale as u64)?;
    let net = crate::oblivious::SortingNetwork::try_new(scale)?;
    c.record_sort(crate::oblivious::SortCost {
        items: scale,
        compare_exchanges: net.gate_count(),
        depth_rounds: net.depth(),
    })?;
    Ok(c)
}

/// Model the hidden bounded property path `(p){1,k}` over `scale` secret edges with
/// a public padded output bound `B = scale`. Routes through the operator's OWN
/// statically-projected cost descriptor
/// ([`crate::hidden_path::planner::BoundedPathPlan::comm_counter`], sq-py8h.5) so the
/// matrix cell reports the SAME modelled communication the operator pays — the
/// `k×`-join secure equalities + the `O(k)` reduction rounds + the `B`-slot oblivious
/// output — never a fabricated wall-clock. `k` is the fixed public bound
/// [`BOUNDED_PATH_K`]; `B = scale` covers up to `scale` distinct endpoint pairs.
/// `[OPUS-4.8]`
fn model_bounded_path(n: usize, scale: usize) -> Result<CommCounter, MpcError> {
    use crate::hidden_path::planner::{plan_hidden_bounded_path, HiddenPathRequest};
    // `(p){1,k}` over a single predicate, projected against |E| = scale public edges.
    let req = HiddenPathRequest::range("p", 1, BOUNDED_PATH_K);
    let plan = plan_hidden_bounded_path(&req, scale)?;
    // B = scale (cover up to `scale` distinct endpoint pairs); at least 1 slot.
    plan.comm_counter(n, scale.max(1))
}

// =============================================================================
// The CORRECTNESS check per query class (runs the REAL primitive so a fast-but-
// wrong cost cell is caught). Needs a seeded backend (caller supplies it).
// =============================================================================

/// Run the REAL cumulative-sum aggregate over `n` holders' private values and return
/// the reconstructed sum, for the caller to compare with the plaintext sum — the
/// correctness gate for the aggregate cost cell (design record §5.4: differential
/// correctness alongside every cost cell). The sum is taken in the field: the caller
/// keeps the true sum of `values` below `p`.
pub fn check_aggregate(backend: &ShamirBackend, values: &[u64]) -> Result<u64, MpcError> {
    use crate::backend::MpcBackend;
    let mut dealer = backend.dealer();
    // Share each value, sum the sharings (free local add), open.
    let shares: Vec<Vec<crate::shamir::Share>> =
        values.iter().map(|&v| dealer.share(Fp::new(v))).collect();
    let summed = backend.run_secure(&shares)?;
    let result = backend.reconstruct_disclosed(&summed)?;
    // The disclosed partial carries the sum as an integer literal in row 0, col 0.
    let term = result.rows[0][0]
        .as_ref()
        .ok_or_else(|| MpcError::Protocol("aggregate result missing".into()))?;
    match term {
        oxrdf::Term::Literal(l) => l
            .value()
            .parse::<u64>()
            .map_err(|e| MpcError::Protocol(format!("aggregate not an integer: {e}"))),
        _ => Err(MpcError::Protocol("aggregate not a literal".into())),
    }
}

/// Count per-pair equality matches over two holders' `scale`-row tables (keys
/// `0..scale` on both sides, so exactly `scale` matches) — the correctness gate
/// for the hidden-join cost cell.
///
/// This is a capped match-count reference for the networked cell, not a join
/// operator: it returns a count and discloses no joined rows.
///
/// Like [`crate::transport::Coordinator::hidden_join`], this reference counts
/// equality matches over the capped full candidate product without an oblivious
/// output stage. One dealer per call supplies all scalar equality tests.
pub fn check_hidden_join(backend: &ShamirBackend, scale: usize) -> Result<usize, MpcError> {
    // `scale` is an operator-chosen size and the harness runs the REAL protocol over
    // `scale x scale` pairs, so cap the cardinality before either table is built.
    crate::oblivious_join::checked_candidate_pairs(scale, scale)?;
    let join = HiddenValueJoin::new(backend.clone());
    let left = synthetic_table(HolderId::new("left"), scale);
    let right = synthetic_table(HolderId::new("right"), scale);
    let mut dealer = backend.dealer();
    let mut matches = 0;
    for (lkey, _) in &left.rows {
        for (rkey, _) in &right.rows {
            if join.secure_equal(&mut dealer, *lkey, *rkey)? {
                matches += 1;
            }
        }
    }
    Ok(matches)
}

/// Run the REAL aggregate with IT-MACs over `values` and return the reconstructed sum: the
/// correctness gate for the aggregate's [`Integrity::TamperEvident`] cell. The caller keeps the
/// true sum below `p`, as for [`check_aggregate`].
pub fn check_aggregate_tamper_evident(
    backend: &ShamirBackend,
    values: &[u64],
) -> Result<u64, MpcError> {
    let mut dealer = backend.dealer();
    let mut session = dealer.new_mac_session();
    tamper_evident_sum(&mut session, values)
}

fn tamper_evident_sum(session: &mut MacSession, values: &[u64]) -> Result<u64, MpcError> {
    let shares: Vec<_> = values
        .iter()
        .map(|&v| session.authenticated_share(Fp::new(v)))
        .collect();
    let opened = session.mac_check_and_open(&[auth_sum(&shares)?])?;
    Ok(opened[0].value())
}

/// Count matches over the tables of [`check_hidden_join`] with IT-MACs: the correctness gate
/// for the join's [`Integrity::TamperEvident`] cell. Like that function it is a match count and
/// not a join operator, and it shares both keys again for every pair, so that the two cells
/// differ in the checks alone.
pub fn check_hidden_join_tamper_evident(
    backend: &ShamirBackend,
    scale: usize,
) -> Result<usize, MpcError> {
    crate::oblivious_join::checked_candidate_pairs(scale, scale)?;
    let mut dealer = backend.dealer();
    let mut session = dealer.new_mac_session();
    tamper_evident_matches(&mut session, scale)
}

fn tamper_evident_matches(session: &mut MacSession, scale: usize) -> Result<usize, MpcError> {
    let left = synthetic_table(HolderId::new("left"), scale);
    let right = synthetic_table(HolderId::new("right"), scale);
    let verdicts = open_equalities(session, scale * scale, |session, k| {
        let l = session.authenticated_share(left.rows[k / scale].0);
        let r = session.authenticated_share(right.rows[k % scale].0);
        auth_sub(&l, &r)
    })?;
    Ok(verdicts.into_iter().filter(|&equal| equal).count())
}

/// Build a `scale`-row hidden-keyed table with keys `0..scale` and no payload
/// columns for the equality match-count reference.
fn synthetic_table(holder: HolderId, scale: usize) -> HiddenKeyedRows {
    let rows = (0..scale)
        .map(|i| (Fp::new(i as u64), Vec::new()))
        .collect();
    HiddenKeyedRows {
        holder,
        payload_vars: Vec::new(),
        rows,
    }
}

/// Run the REAL oblivious shuffle over `scale` secret-shared rows and assert it
/// preserves the multiset — the correctness gate for the shuffle cost cell.
pub fn check_shuffle(dealer: &mut ShamirDealer, t: usize, scale: usize) -> Result<bool, MpcError> {
    // Cap the operator-chosen size before the column is dealt; `shuffle` would
    // refuse the same width, but only after `scale` sharings had been drawn.
    crate::oblivious::check_network_width("bench::check_shuffle", scale)?;
    let values: Vec<Fp> = (0..scale).map(|i| Fp::new((i * 7 + 1) as u64)).collect();
    let col = secret_column(dealer, &values);
    let (shuffled, _cost) = shuffle(dealer, col)?;
    let opened = open_column(t, &shuffled);
    Ok(multiset_eq(&values, &opened))
}

/// Run the REAL oblivious sort over `scale` secret-shared rows and assert the
/// opened result is ascending and a permutation of the input — the correctness
/// gate for the sort cost cell.
pub fn check_sort(dealer: &mut ShamirDealer, t: usize, scale: usize) -> Result<bool, MpcError> {
    // Same reason as `check_shuffle`: refuse the size before the column is dealt.
    crate::oblivious::check_network_width("bench::check_sort", scale)?;
    // Reverse-sorted input so the sort has work to do.
    let values: Vec<Fp> = (0..scale).map(|i| Fp::new((scale - i) as u64)).collect();
    let col = secret_column(dealer, &values);
    let keys: Vec<Fp> = values.clone();
    let (sorted, _keys_out, _ap, _cost) = sort_with_keys(col, keys)?;
    let opened = open_column(t, &sorted);
    let ascending = opened.windows(2).all(|w| w[0].value() <= w[1].value());
    Ok(ascending && multiset_eq(&values, &opened))
}

/// The fixed PUBLIC bound `k` the hidden-bounded-path cost cell models: `(p){1,k}`.
/// A small finite bound keeps the `Σ_ℓ |E|^ℓ` enumeration within the in-process
/// counting tier while still exercising the multi-length union + reduction chain.
/// `[OPUS-4.8]`
pub const BOUNDED_PATH_K: usize = 3;

/// Run the REAL hidden bounded property path `(p){1,k}` over a `scale`-edge linear
/// chain `n_0 →p n_1 →p … →p n_scale` and assert the disclosed endpoint pairs match
/// the plaintext bounded-path oracle over that chain — the correctness gate for the
/// hidden-bounded-path cost cell (design record §5.4: differential correctness
/// alongside every cost cell). Returns the number of disclosed endpoint pairs.
///
/// On a length-`scale` chain, `(p){1,k}` connects every `(n_i, n_j)` with
/// `1 <= j − i <= k`, so the oracle count is closed-form — no separate engine
/// needed. `[OPUS-4.8]`
pub fn check_bounded_path(backend: &ShamirBackend, scale: usize) -> Result<usize, MpcError> {
    use crate::hidden_path::{
        eval_bounded_path_hidden, HiddenBoundedPath, HiddenNode, PredicatedEdge, PredicatedEdges,
    };
    use oxrdf::{NamedNode, Term};
    if scale == 0 {
        return Ok(0);
    }
    // The bound this harness derives is `Σ_ℓ scale^ℓ` over `ℓ = 1..=BOUNDED_PATH_K`,
    // which grows fast in the operator-chosen `scale`. Refuse it up front, against
    // the same cap the operator itself applies, rather than after building the chain
    // and dealing its edges.
    crate::oblivious_join::check_output_bound_cap(
        (1..=BOUNDED_PATH_K)
            .map(|len| scale.saturating_pow(len as u32))
            .fold(0usize, |a, b| a.saturating_add(b)),
    )?;
    // Build the chain n_0 →p n_1 →p … →p n_scale (scale edges, scale+1 nodes).
    let node = |i: usize| -> HiddenNode {
        HiddenNode {
            key: Fp::new((i + 1) as u64),
            term: Term::NamedNode(NamedNode::new_unchecked(format!("urn:n:{i}"))),
        }
    };
    let edges: Vec<PredicatedEdge> = (0..scale)
        .map(|i| PredicatedEdge {
            predicate: "p".to_string(),
            subject: node(i),
            object: node(i + 1),
        })
        .collect();
    let edges = PredicatedEdges::new(edges);
    let form = HiddenBoundedPath::range("p", 1, BOUNDED_PATH_K);
    // Plaintext oracle: pairs (i, j) on the chain with 1 <= j−i <= k.
    let k = BOUNDED_PATH_K;
    let expected: usize = (0..=scale)
        .map(|i| {
            let hi = (i + k).min(scale);
            hi.saturating_sub(i)
        })
        .sum();
    // B must cover the (pre-dedup) candidate enumeration, never just the deduped
    // result — `oblivious_set_output` fails closed on `B < candidates`. The safe
    // public upper bound is the projected tuple enumeration Σ_ℓ |E|^ℓ.
    let bound: usize = (1..=k)
        .map(|len| scale.saturating_pow(len as u32))
        .sum::<usize>()
        .max(1);
    let result = eval_bounded_path_hidden(backend, &edges, &form, bound)?;
    if result.rows.len() != expected {
        return Err(MpcError::Protocol(format!(
            "hidden bounded path correctness gate: got {} endpoint pairs, oracle expected {expected}",
            result.rows.len()
        )));
    }
    Ok(result.rows.len())
}

/// Build a secret-shared column from cleartext field values (the dealer shares
/// each; the harness plays all parties, exactly as the oblivious tests do). A
/// [`SecretColumn`] is a `Vec` of full Shamir sharings (one per row).
fn secret_column(dealer: &mut ShamirDealer, values: &[Fp]) -> SecretColumn {
    values.iter().map(|&v| dealer.share(v)).collect()
}

/// Open a secret-shared column to its cleartext field values (reconstruct each
/// row at degree `t`). Used only by the correctness gates.
fn open_column(t: usize, col: &SecretColumn) -> Vec<Fp> {
    col.iter()
        .map(|row| crate::shamir::reconstruct_degree(row, t).expect("reconstruct"))
        .collect()
}

fn multiset_eq(a: &[Fp], b: &[Fp]) -> bool {
    let mut a: Vec<u64> = a.iter().map(|x| x.value()).collect();
    let mut b: Vec<u64> = b.iter().map(|x| x.value()).collect();
    a.sort_unstable();
    b.sort_unstable();
    a == b
}

// =============================================================================
// The MATRIX RUNNER — assemble the cells (cost analytic; correctness gated)
// =============================================================================

/// The party counts the bead asks for (AXIS 2): `{2, 3, 5, 7}`.
pub const DEFAULT_PARTIES: &[usize] = &[2, 3, 5, 7];

/// The default network profiles for [`run_matrix`].
pub const DEFAULT_NETWORKS: [NetemProfile; 2] = [NetemProfile::lan(), NetemProfile::wan()];

/// Build ONE matrix cell of the semi-honest protocols: read the actual security off the backend, model the
/// cost analytically, and (for the aggregate / join) record nothing that needs
/// RNG — the cost is pure structure. The seeded backend is used by the SEPARATE
/// correctness gates ([`check_aggregate`] etc.), not here.
pub fn cell(query_class: QueryClass, n: usize, scale: usize) -> Result<MatrixCell, MpcError> {
    let comm = match query_class {
        QueryClass::CumulativeSumAggregate => model_aggregate(n)?,
        QueryClass::HiddenValueEquiJoin => model_hidden_join(n, scale)?,
        QueryClass::ObliviousShuffle => model_shuffle(n, scale)?,
        QueryClass::ObliviousSort => model_sort(n, scale)?,
        QueryClass::HiddenBoundedPath => model_bounded_path(n, scale)?,
    };
    build_cell(query_class, n, scale, Integrity::Unchecked, comm)
}

/// Build ONE matrix cell of the protocols with IT-MACs. A query class that has no such
/// protocol in this crate is refused, not modelled.
pub fn tamper_evident_cell(
    query_class: QueryClass,
    n: usize,
    scale: usize,
) -> Result<MatrixCell, MpcError> {
    let t = ShamirBackend::new(n)?.threshold();
    let comm = match query_class {
        QueryClass::CumulativeSumAggregate => model_aggregate_tamper_evident(n, t)?,
        QueryClass::HiddenValueEquiJoin => model_hidden_join_tamper_evident(n, t, scale)?,
        QueryClass::ObliviousShuffle
        | QueryClass::ObliviousSort
        | QueryClass::HiddenBoundedPath => {
            return Err(MpcError::not_yet(
                &format!("a protocol with IT-MACs for {}", query_class.id()),
                "sq-km34",
            ))
        }
    };
    build_cell(query_class, n, scale, Integrity::TamperEvident, comm)
}

fn build_cell(
    query_class: QueryClass,
    n: usize,
    scale: usize,
    integrity: Integrity,
    comm: CommCounter,
) -> Result<MatrixCell, MpcError> {
    // Read the ACTUAL per-operator security at this (n, t) off a fresh production
    // backend (no RNG drawn — `operator_descriptor` is pure). This is the honest
    // security axis: never a requested model.
    let backend = ShamirBackend::new(n)?;
    let security = CellSecurity::read(&backend, query_class.operator_class());
    Ok(MatrixCell {
        query_class,
        parties: n,
        threshold: backend.threshold(),
        scale,
        security,
        integrity,
        comm,
        declared_preprocessing: backend.info().requires_preprocessing,
    })
}

/// Run the full matrix over the given party counts and per-class scales, emitting
/// every cell, with [`DEFAULT_NETWORKS`]. Scales are CAPPED small (the in-process counting tier; the heavy
/// scale-out is the EC2 bead sq-hoaj). The hidden join uses `scale²` equalities,
/// so its scale is deliberately the smallest.
///
/// The aggregate takes NO scale parameter — `N` itself is its scale dimension
/// (each party deals one secret), so it is always recorded at `scale = 1`.
/// `join_scale` caps the hidden-value join's rows/holder and `shuffle_scale` caps
/// the oblivious shuffle/sort cells.
pub fn run_matrix(
    party_counts: &[usize],
    join_scale: usize,
    shuffle_scale: usize,
) -> Result<MatrixResults, MpcError> {
    let mut cells = Vec::new();
    for &n in party_counts {
        // The aggregate runs for every N (N is its scale dimension → scale=1).
        cells.push(cell(QueryClass::CumulativeSumAggregate, n, 1)?);
        // The hidden-value join needs n >= 2t+1 for the equality test — always
        // true at t = ⌊(n−1)/2⌋, so every N is covered.
        cells.push(cell(QueryClass::HiddenValueEquiJoin, n, join_scale)?);
        // The same two operations with IT-MACs, for the cost of the checks.
        cells.push(tamper_evident_cell(
            QueryClass::CumulativeSumAggregate,
            n,
            1,
        )?);
        cells.push(tamper_evident_cell(
            QueryClass::HiddenValueEquiJoin,
            n,
            join_scale,
        )?);
        cells.push(cell(QueryClass::ObliviousShuffle, n, shuffle_scale)?);
        cells.push(cell(QueryClass::ObliviousSort, n, shuffle_scale)?);
        // The hidden bounded property path (sq-py8h.5): models |E| = shuffle_scale
        // secret edges at the fixed public bound k = BOUNDED_PATH_K, B = scale.
        cells.push(cell(QueryClass::HiddenBoundedPath, n, shuffle_scale)?);
    }
    Ok(MatrixResults {
        party_counts: party_counts.to_vec(),
        networks: DEFAULT_NETWORKS.to_vec(),
        cells,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each `check_*` harness runs the REAL protocol over an operator-chosen
    /// `scale`, so each caps that size at the top. The refusal has to come before
    /// the synthetic table is built and before the column is dealt, which is what
    /// the keystream shows: a refused call must leave the dealer untouched, so a
    /// legal run taken afterwards matches one taken from a fresh dealer of the same
    /// seed. The legal runs are kept small and are asserted to succeed, so the
    /// caps are not refusing everything.
    #[test]
    fn every_bench_harness_refuses_an_over_cap_scale_before_dealing() {
        use crate::oblivious::MAX_NETWORK_WIDTH;
        use crate::oblivious_join::MAX_OUTPUT_BOUND;

        let backend = ShamirBackend::new_seeded(5, 0xBE0C).unwrap();
        let t = backend.threshold();

        // `scale^2` over the cap, with `scale` itself far below it.
        let join_scale = 1usize << 10;
        assert!(join_scale < MAX_OUTPUT_BOUND);
        let err = check_hidden_join(&backend, join_scale)
            .expect_err("an over-cap pair count must be refused");
        assert!(
            matches!(&err, MpcError::Protocol(m) if m.contains("MAX_OUTPUT_BOUND")),
            "check_hidden_join: {:?}",
            err
        );
        assert_eq!(
            check_hidden_join(&backend, 6).expect("a legal scale runs"),
            6
        );

        // The two network harnesses: an over-cap width is refused with the dealer
        // left untouched.
        let reference = {
            let mut d = backend.dealer();
            check_shuffle(&mut d, t, 8).expect("a legal scale runs")
        };
        assert!(reference, "the legal shuffle must actually verify");
        for scale in [MAX_NETWORK_WIDTH + 1, usize::MAX] {
            let mut dealer = backend.dealer();
            let err = check_shuffle(&mut dealer, t, scale)
                .expect_err("an over-cap scale must be refused");
            assert!(
                matches!(&err, MpcError::Protocol(m) if m.contains("MAX_NETWORK_WIDTH")),
                "check_shuffle scale={}: {:?}",
                scale,
                err
            );
            assert_eq!(
                check_shuffle(&mut dealer, t, 8).expect("still usable"),
                reference,
                "check_shuffle scale={}: the refusal dealt before refusing",
                scale
            );

            let mut dealer = backend.dealer();
            let err =
                check_sort(&mut dealer, t, scale).expect_err("an over-cap scale must be refused");
            assert!(
                matches!(&err, MpcError::Protocol(m) if m.contains("MAX_NETWORK_WIDTH")),
                "check_sort scale={}: {:?}",
                scale,
                err
            );
        }
        let mut d = backend.dealer();
        assert!(check_sort(&mut d, t, 8).expect("a legal scale runs"));

        // The bounded-path harness derives `Σ_ℓ scale^ℓ` over `ℓ = 1..=K`, so a
        // modest `scale` already exceeds the output cap.
        let path_scale = 1usize << 7;
        assert!(path_scale.saturating_pow(BOUNDED_PATH_K as u32) > MAX_OUTPUT_BOUND);
        let err = check_bounded_path(&backend, path_scale)
            .expect_err("an over-cap derived bound must be refused");
        assert!(
            matches!(&err, MpcError::Protocol(m) if m.contains("MAX_OUTPUT_BOUND")),
            "check_bounded_path: {:?}",
            err
        );
        check_bounded_path(&backend, 4).expect("a legal scale runs");
    }

    // --- The matrix builds and is deterministic. ---------------------------
    #[test]
    fn matrix_builds_over_all_party_counts() {
        let r = run_matrix(DEFAULT_PARTIES, 4, 8).unwrap();
        // 5 query classes (aggregate, hidden join, shuffle, sort, bounded path)
        // and the first two again with IT-MACs, for each party count.
        assert_eq!(r.cells.len(), DEFAULT_PARTIES.len() * 7);
        // Every party count present.
        for &n in DEFAULT_PARTIES {
            assert!(r.cells.iter().any(|c| c.parties == n));
        }
    }

    #[test]
    fn matrix_is_deterministic() {
        let a = run_matrix(DEFAULT_PARTIES, 4, 8).unwrap();
        let b = run_matrix(DEFAULT_PARTIES, 4, 8).unwrap();
        assert_eq!(a.cells, b.cells, "same matrix inputs → identical cells");
        assert_eq!(a.to_json(), b.to_json());
    }

    // --- AXIS-1 honesty: the security guarantee is the ACTUAL per-operator one. ---
    #[test]
    fn equality_join_is_semi_honest_only_at_n_eq_2t_plus_1() {
        // Odd N (n = 2t+1) → degree-2t open has ZERO RS redundancy → semi-honest-only.
        for &n in &[3usize, 5, 7] {
            let c = cell(QueryClass::HiddenValueEquiJoin, n, 2).unwrap();
            assert_eq!(
                c.security.malicious_security,
                MaliciousSecurity::SemiHonestOnly,
                "n={n}: equality open at n=2t+1 must be semi-honest-only"
            );
            assert_eq!(c.security.trust_model, TrustModel::HonestMajority);
        }
    }

    #[test]
    fn aggregate_is_at_least_abort_for_odd_n_ge_3() {
        // The degree-t aggregate carries RS redundancy for n >= 3 (odd) → not
        // semi-honest-only (abort or robust).
        for &n in &[3usize, 5, 7] {
            let c = cell(QueryClass::CumulativeSumAggregate, n, 1).unwrap();
            assert_ne!(
                c.security.malicious_security,
                MaliciousSecurity::SemiHonestOnly,
                "n={n}: degree-t aggregate has redundancy → at least abort"
            );
        }
    }

    // --- Cost SHAPE assertions (the scaling the protocol predicts). ---------
    #[test]
    fn aggregate_pays_zero_multiplications_and_one_open() {
        for &n in DEFAULT_PARTIES {
            let c = cell(QueryClass::CumulativeSumAggregate, n, 1).unwrap();
            assert_eq!(
                c.multiplications(),
                0,
                "linear aggregate is multiplication-free"
            );
            assert_eq!(c.comm.field_elements_opened, 1, "one open: the sum");
            // n deals × n parties = n² shared field elements.
            assert_eq!(c.comm.field_elements_shared, (n * n) as u64);
        }
    }

    #[test]
    fn hidden_join_opens_grow_as_scale_squared() {
        // For fixed N, doubling the rows/holder quadruples the equality opens
        // (the |L|·|R| all-pairs cost center).
        let n = 5;
        let c2 = cell(QueryClass::HiddenValueEquiJoin, n, 2).unwrap();
        let c4 = cell(QueryClass::HiddenValueEquiJoin, n, 4).unwrap();
        assert_eq!(c2.comm.field_elements_opened, 4); // 2² = 4
        assert_eq!(c4.comm.field_elements_opened, 16); // 4² = 16
        assert_eq!(c4.multiplications(), 4 * c2.multiplications());
    }

    #[test]
    fn aggregate_bytes_per_party_grows_with_n() {
        // The aggregate's wire field elements = n² shared (n deals × n parties) +
        // the single open broadcast as n shares = n² + n, so bytes-per-party =
        // (n² + n)·8 / n = (n + 1)·8 — grows LINEARLY with N, exactly as the
        // protocol predicts (each added holder deals one more secret).
        let mut prev = 0u64;
        for &n in DEFAULT_PARTIES {
            let c = cell(QueryClass::CumulativeSumAggregate, n, 1).unwrap();
            let bpp = c.bytes_per_party().unwrap();
            assert!(
                bpp > prev,
                "n={n}: bytes/party must grow with N (got {bpp}, prev {prev})"
            );
            // bytes/party = (n + 1)·FIELD_BYTES: (n² shared + n open) / n parties × 8.
            assert_eq!(bpp, (n as u64 + 1) * crate::metrics::FIELD_BYTES as u64);
            prev = bpp;
        }
    }

    #[test]
    fn hidden_join_batched_rounds_below_sequential() {
        // The all-pairs equalities are independent → the batched logical rounds are far
        // below the sequential upper bound (the design record's round-batching point).
        let c = cell(QueryClass::HiddenValueEquiJoin, 5, 4).unwrap();
        assert!(
            c.rounds_batched().unwrap() < c.rounds_sequential().unwrap(),
            "independent equality tests must batch below the sequential round count"
        );
    }

    #[test]
    fn oblivious_sort_costs_more_rounds_than_shuffle_at_same_scale() {
        // Sort is O(log² n) depth vs shuffle's O(log n) — sort has more rounds.
        let n = 3;
        let scale = 8;
        let shuf = cell(QueryClass::ObliviousShuffle, n, scale).unwrap();
        let sort = cell(QueryClass::ObliviousSort, n, scale).unwrap();
        assert!(
            sort.comm.mult_rounds >= shuf.comm.mult_rounds,
            "Batcher sort depth >= Waksman shuffle depth at the same scale"
        );
    }

    /// The openings, gates, checks and dealt shares of the two models with IT-MACs, against
    /// counters kept by the dealer and the session while the real protocol runs. The largest
    /// scale needs a check midway. The run keeps no count of rounds, so those are not compared.
    #[test]
    fn the_tamper_evident_models_count_what_the_protocol_does() {
        type Protocol = fn(&mut MacSession, usize) -> usize;
        let sum: Protocol = |session, n| {
            let values: Vec<u64> = (1..=n as u64).collect();
            tamper_evident_sum(session, &values).unwrap() as usize
        };
        let join: Protocol = |session, scale| tamper_evident_matches(session, scale).unwrap();
        for n in [2usize, 3, 5, 7] {
            let mut runs = vec![
                (QueryClass::CumulativeSumAggregate, n, sum, n * (n + 1) / 2),
                (QueryClass::HiddenValueEquiJoin, 1, join, 1),
                (QueryClass::HiddenValueEquiJoin, 4, join, 4),
            ];
            if n == 3 {
                runs.push((QueryClass::HiddenValueEquiJoin, 91, join, 91));
            }
            for (class, scale, protocol, expected) in runs {
                let backend = ShamirBackend::new_seeded(n, 0x7A3).unwrap();
                let mut dealer = backend.dealer();
                let mut session = dealer.new_mac_session();
                assert_eq!(protocol(&mut session, scale), expected);
                let multiplied = session.multiplied as u64;
                let checks = session.values_checked_and_opened_for_test();
                drop(session);

                let model = tamper_evident_cell(class, n, scale).unwrap().comm;
                let case = format!("{class:?} n={n} scale={scale}");
                if scale == 91 {
                    assert_eq!(checks, [(8192, 8192), (89, 89)], "{case}");
                } else {
                    assert_eq!(checks.len(), 1, "{case}");
                }
                assert_eq!(model.coin_tosses, checks.len() as u64, "{case}");
                let opened: usize = checks.iter().map(|&(_, opened)| 2 + opened).sum();
                assert_eq!(model.field_elements_opened, opened as u64, "{case}");
                assert_eq!(model.open_rounds, opened as u64, "{case}");
                // Two per gate, and the check's own `s·σ`.
                assert_eq!(
                    model.multiplications,
                    2 * multiplied + checks.len() as u64,
                    "{case}"
                );
                // The dealer counts the re-sharings of a reduction as sharings.
                assert_eq!(
                    model.field_elements_shared + model.field_elements_reshared,
                    (dealer.dealt * n) as u64,
                    "{case}"
                );
            }
        }
    }

    /// The semi-honest join model against the same dealer counter.
    #[test]
    fn the_unchecked_join_model_deals_what_the_protocol_deals() {
        for n in [2usize, 3, 5, 7] {
            let backend = ShamirBackend::new_seeded(n, 0x7A4).unwrap();
            let join = HiddenValueJoin::new(backend.clone());
            let mut dealer = backend.dealer();
            for (a, b) in [(1, 1), (1, 2), (2, 1), (2, 2)] {
                join.secure_equal(&mut dealer, Fp::new(a), Fp::new(b))
                    .unwrap();
            }
            let model = cell(QueryClass::HiddenValueEquiJoin, n, 2).unwrap().comm;
            assert_eq!(model.field_elements_shared, (dealer.dealt * n) as u64);
            assert_eq!((model.field_elements_reshared, model.coin_tosses), (0, 0));
        }
    }

    #[test]
    fn the_tamper_evident_references_agree_with_the_plaintext_and_cap_their_scale() {
        let backend = ShamirBackend::new_seeded(5, 0x7A5).unwrap();
        assert_eq!(
            check_aggregate_tamper_evident(&backend, &[10, 20, 30]).unwrap(),
            60
        );
        assert_eq!(check_hidden_join_tamper_evident(&backend, 6).unwrap(), 6);
        let err = check_hidden_join_tamper_evident(&backend, 1 << 10).unwrap_err();
        assert!(matches!(&err, MpcError::Protocol(m) if m.contains("MAX_OUTPUT_BOUND")));
        assert!(tamper_evident_cell(QueryClass::HiddenValueEquiJoin, 5, 1 << 10).is_err());
    }

    /// Each nonempty chunk takes seven batched rounds. A class without a checked
    /// protocol gets no cell.
    #[test]
    fn checked_rounds_follow_the_chunks_and_only_existing_protocols_are_modelled() {
        for &n in DEFAULT_PARTIES {
            for (scale, checks) in [
                (0usize, 0),
                (1, 1),
                (16, 1),
                (90, 1),
                (91, 2),
                (128, 2),
                (129, 3),
            ] {
                let plain = cell(QueryClass::HiddenValueEquiJoin, n, scale).unwrap();
                let checked =
                    tamper_evident_cell(QueryClass::HiddenValueEquiJoin, n, scale).unwrap();
                assert_eq!(checked.rounds_batched().unwrap(), 7 * checks);
                assert_eq!(
                    checked.rounds_sequential().unwrap(),
                    2 * (scale * scale) as u64 + 5 * checks
                );
                assert_eq!(checked.comm.coin_tosses, checks);
                assert_eq!(
                    checked.comm.open_rounds,
                    (scale * scale) as u64 + 2 * checks
                );
                assert!(checked.bytes_per_party().unwrap() > plain.bytes_per_party().unwrap());
                // The registry's answer for the operator, not a claim for the checked form.
                assert_eq!(checked.security, plain.security);
            }
        }
        for class in [
            QueryClass::ObliviousShuffle,
            QueryClass::ObliviousSort,
            QueryClass::HiddenBoundedPath,
        ] {
            assert!(matches!(
                tamper_evident_cell(class, 3, 4),
                Err(MpcError::NotYetImplemented { .. })
            ));
        }
    }

    /// What `research/mpc-malicious-security-design.md` says about traffic: the checked join
    /// sends more than twice the bytes from three parties on, and the ratio grows with `t`.
    #[test]
    fn the_checked_join_sends_more_than_twice_the_bytes_from_three_parties() {
        for scale in [8usize, 16, 64] {
            let ratio = |n| {
                let class = QueryClass::HiddenValueEquiJoin;
                let plain = cell(class, n, scale).unwrap();
                let checked = tamper_evident_cell(class, n, scale).unwrap();
                checked.bytes_per_party().unwrap() as f64 / plain.bytes_per_party().unwrap() as f64
            };
            assert!(ratio(2) < 2.0 && 2.0 < ratio(3));
            assert!(ratio(3) < ratio(5) && ratio(5) < ratio(7));
        }
    }

    // --- JSON schema is well-formed and carries the honest tier label. -----
    #[test]
    fn json_carries_honest_tier_label_and_cells() {
        let r = run_matrix(&[3], 2, 4).unwrap();
        let json = r.to_json().unwrap();
        assert!(json.contains("in-process-counting"));
        assert!(json.contains("network cost MODELLED not measured"));
        assert!(json.contains("\"offline_bytes\": 0"));
        assert!(json.contains("hidden_value_equi_join"));
        assert!(json.contains("\"field_bytes\": 8"));
        assert_eq!(json.matches("\"integrity\": \"unchecked\"").count(), 5);
        let checked = "\"integrity\": \"experimental-tamper-evident\"";
        assert_eq!(json.matches(checked).count(), 2);
        assert_eq!(json.matches("\"coin_tosses\": 1,").count(), 2);
    }

    /// The aggregate and the join, against the time model written out: a delay per round, and the
    /// bytes of one party at the rate. One kbit/s is one bit per millisecond.
    #[test]
    fn the_modelled_time_is_the_delay_of_the_rounds_and_the_sending_of_the_bytes() {
        let network = NetemProfile {
            delay_ms: 7,
            rate_kbit: 8,
            ..NetemProfile::wan()
        };
        let matrix = run_matrix(DEFAULT_PARTIES, 4, 8).unwrap();
        let mut modelled = 0;
        for c in &matrix.cells {
            let complete = matches!(
                c.query_class,
                QueryClass::CumulativeSumAggregate | QueryClass::HiddenValueEquiJoin
            );
            let time = c.modelled_network_time(&network).unwrap();
            assert_eq!(time.is_some(), complete, "{c:?}");
            let Some(time) = time else { continue };
            modelled += 1;
            let sending = c.bytes_per_party().unwrap();
            let millis = |rounds| Duration::from_millis(7 * rounds + sending);
            if c.query_class == QueryClass::HiddenValueEquiJoin
                && c.integrity == Integrity::Unchecked
            {
                assert_eq!(time.batched, millis(1));
                assert_eq!(time.sequential, millis(16));
            } else {
                assert_eq!(time.batched, millis(c.rounds_batched().unwrap()));
                assert_eq!(time.sequential, millis(c.rounds_sequential().unwrap()));
            }
            let nothing = c.modelled_network_time(&NetemProfile::loopback());
            assert_eq!(nothing.unwrap(), None);
        }
        assert_eq!(modelled, 4 * DEFAULT_PARTIES.len());
    }

    #[test]
    fn wan_join_delay_counts_only_message_rounds() {
        let class = QueryClass::HiddenValueEquiJoin;
        let unchecked = cell(class, 3, 4).unwrap();
        let checked = tamper_evident_cell(class, 3, 4).unwrap();
        assert_eq!(unchecked.rounds_batched().unwrap(), 2);
        assert_eq!(unchecked.rounds_sequential().unwrap(), 32);

        // Sixteen pairs. The checked join adds one five-round check to its products and opens.
        for (join, batched_ms, sequential_ms) in [
            (unchecked, 50, 800),
            (checked, 350, 1850),
            (cell(class, 3, 0).unwrap(), 0, 0),
        ] {
            let time = join
                .modelled_network_time(&NetemProfile::wan())
                .unwrap()
                .unwrap();
            // The WAN profile sends one byte in 80 ns.
            let sending = Duration::from_nanos(80 * join.bytes_per_party().unwrap());
            assert_eq!(time.batched, Duration::from_millis(batched_ms) + sending);
            assert_eq!(time.sequential, Duration::from_millis(sequential_ms) + sending);
        }
    }

    #[test]
    fn custom_network_ids_are_escaped_in_profiles_and_cell_times() {
        let mut matrix = run_matrix(&[3], 2, 4).unwrap();
        matrix.networks = vec![NetemProfile {
            id: "a\"b\\c\n",
            ..NetemProfile::lan()
        }];
        let json = matrix.to_json().unwrap();
        let escaped = r#""a\"b\\c\u000a""#;
        assert!(json.contains(&format!("\"id\": {escaped},")));
        let entry = format!("\"network\": {escaped},");
        assert_eq!(json.matches(&entry).count(), matrix.cells.len());
    }

    #[test]
    fn delay_and_rate_can_each_be_modelled_alone() {
        let cell = cell(QueryClass::CumulativeSumAggregate, 3, 1).unwrap();
        let mut profile = NetemProfile::loopback();
        profile.delay_ms = 7;
        let delay = cell.modelled_network_time(&profile).unwrap().unwrap();
        assert_eq!(delay.batched, Duration::from_millis(7));
        profile.delay_ms = 0;
        profile.rate_kbit = 8;
        let sending = cell.modelled_network_time(&profile).unwrap().unwrap();
        // Three input deals and one opening, each one field element per party.
        let bytes = 4 * crate::metrics::FIELD_BYTES as u64;
        assert_eq!(sending.batched, Duration::from_millis(bytes));
    }

    /// The modelled times stand under a name of their own, one entry per network.
    #[test]
    fn the_output_names_every_modelled_time_as_modelled() {
        let mut matrix = run_matrix(&[3], 2, 4).unwrap();
        matrix.networks = vec![NetemProfile::wan()];
        let time = matrix.cells[0]
            .modelled_network_time(&NetemProfile::wan())
            .unwrap()
            .unwrap();
        let json = matrix.to_json().unwrap();
        assert!(json.contains(
            "\"networks\": [{\"id\": \"wan\", \"one_way_delay_ms\": 50, \"rate_kbit\": 100000}]"
        ));
        let entry = "\"modelled_network_time\": [{\"basis\": \"modelled\", \"network\": \"wan\", ";
        assert_eq!(json.matches(entry).count(), matrix.cells.len());
        assert!(json.contains(&format!(
            "{entry}\"batched_us\": {}, \"sequential_us\": {}}}]}}",
            time.batched.as_micros(),
            time.sequential.as_micros()
        )));
        let unknown = format!("{entry}\"batched_us\": null, \"sequential_us\": null}}]}}");
        assert_eq!(json.matches(&unknown).count(), 3);

        let table = matrix.to_table().unwrap();
        let (_, modelled) = table.split_once("MODELLED network time").unwrap();
        assert!(modelled.contains("nothing was timed): WAN"));
        assert!(modelled.contains("batched time"));
        assert!(modelled.contains("sequential time"));
        // Four of the seven cells.
        assert_eq!(modelled.matches(" ms\n").count(), 4);

        matrix.networks.clear();
        assert!(matrix
            .to_json()
            .unwrap()
            .contains("\"modelled_network_time\": []"));
    }

    #[test]
    fn matrix_rows_declare_zero_preprocessing_for_current_backends() {
        // Shamir is currently the only concrete backend; cover every matrix cell.
        let r = run_matrix(DEFAULT_PARTIES, 4, 8).unwrap();
        for c in &r.cells {
            assert_eq!(c.declared_preprocessing, PreprocessingCost::None);
        }
        let json = r.to_json().unwrap();
        let rows: Vec<_> = json
            .lines()
            .filter(|line| line.contains("\"query_class\""))
            .collect();
        assert_eq!(rows.len(), DEFAULT_PARTIES.len() * 7);
        for row in rows {
            assert!(row.contains("\"declared_preprocessing\": {\"basis\": \"declared-model\", \"items\": 0, \"bytes_per_party\": 0}"));
            assert!(row.contains("\"offline_bytes\": 0,"));
        }
    }

    #[test]
    fn declared_preprocessing_uses_cell_multiplications_and_comparisons() {
        let cost = PreprocessingCost::PerOperation {
            items_per_multiplication: 2,
            items_per_comparison: 3,
            bytes_per_item_per_party: Some(7),
        };
        // Four join equalities use four multiplications; a four-row sort has
        // five compare-exchanges, each modeled as a multiplication + comparison.
        for (query, scale, expected) in [
            (QueryClass::CumulativeSumAggregate, 1, (0, 0, 0)),
            (QueryClass::HiddenValueEquiJoin, 2, (8, 56, 168)),
            (QueryClass::ObliviousSort, 4, (25, 175, 525)),
        ] {
            let mut c = cell(query, 3, scale).unwrap();
            c.declared_preprocessing = cost;
            let json = MatrixResults {
                party_counts: vec![3],
                networks: Vec::new(),
                cells: vec![c],
            }
            .to_json()
            .unwrap();
            assert!(json.contains(&format!(
                "\"declared_preprocessing\": {{\"basis\": \"declared-model\", \"items\": {}, \"bytes_per_party\": {}}}",
                expected.0, expected.1,
            )), "{json}");
            assert!(json.contains(&format!("\"offline_bytes\": {},", expected.2)));
        }
    }

    #[test]
    fn declared_preprocessing_unknown_bytes_serialize_as_null_even_without_items() {
        for (query, scale, items) in [
            (QueryClass::CumulativeSumAggregate, 1, 0),
            (QueryClass::ObliviousSort, 4, 25),
        ] {
            let mut c = cell(query, 3, scale).unwrap();
            c.declared_preprocessing = PreprocessingCost::PerOperation {
                items_per_multiplication: 2,
                items_per_comparison: 3,
                bytes_per_item_per_party: None,
            };
            let json = MatrixResults {
                party_counts: vec![3],
                networks: Vec::new(),
                cells: vec![c],
            }
            .to_json()
            .unwrap();
            assert!(json.contains(&format!(
                "\"declared_preprocessing\": {{\"basis\": \"declared-model\", \"items\": {items}, \"bytes_per_party\": null}}",
            )), "{json}");
            assert!(json.contains("\"offline_bytes\": null,"));
        }
    }

    #[test]
    fn declared_preprocessing_overflow_is_unknown() {
        let cost = PreprocessingCost::PerOperation {
            items_per_multiplication: 2,
            items_per_comparison: 3,
            bytes_per_item_per_party: Some(u64::MAX),
        };
        assert_eq!(cost.estimate_items(u64::MAX, 0), None);
        assert_eq!(cost.estimate_items(0, u64::MAX), None);
        assert_eq!(cost.estimate_items(u64::MAX / 2, 1), None);
        assert_eq!(cost.estimate_bytes_per_party(1, 0), None);
        assert_eq!(
            PreprocessingCost::None.estimate_items(u64::MAX, u64::MAX),
            Some(0)
        );
        assert_eq!(
            PreprocessingCost::None.estimate_bytes_per_party(u64::MAX, u64::MAX),
            Some(0)
        );
    }
}
