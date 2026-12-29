// #3533: verifiable secret sharing without a trusted dealer. Design:
// research/mpc-distributed-randomness-design.md §3 / §4a.
//! Verifiable secret sharing (VSS): the owner of a value shares it, and the receivers check
//! the sharing among themselves.
//!
//! With plain Shamir sharing a receiver sees one number and cannot tell whether the numbers
//! sent to the others fit the same polynomial. This module is the bivariate scheme of
//! Ben-Or, Goldwasser and Wigderson (STOC 1988) with a symmetric polynomial, used to
//! **detect, localise and abort**. The party that shares a value is called the *owner* here.
//! It is whoever holds the value, not a trusted third party.
//!
//! ## The protocol
//!
//! There are `n` receivers at the points `1..=n`, and `t = ⌊(n − 1)/2⌋`. To share `s`, the
//! owner draws a random symmetric polynomial `F(x, y)` of degree at most `t` in each
//! variable with `F(0, 0) = s`.
//!
//! 1. **Rows** (private, owner to each receiver). Receiver `i` gets the polynomial
//!    `f_i(y) = F(i, y)` as exactly `t + 1` coefficients ([`Owner::row`],
//!    [`Receiver::receive_row`]). A row of any other length is not a row.
//! 2. **Cross-checks** (private, each pair of receivers). `i` sends `f_i(j)` to `j`. In an
//!    honest sharing `f_i(j) = f_j(i)`, because `F` is symmetric.
//! 3. **Verdicts** (broadcast). Every receiver names the peers whose value did not match, or
//!    says that it holds no row ([`Verdict`]). If nobody complains, the share of receiver
//!    `i` is `f_i(0) = F(i, 0)`, a point on the degree-`t` polynomial `F(x, 0)`.
//! 4. **Evidence** (broadcast, only after a complaint). For each disputed pair `{i, j}`,
//!    `i`, `j` and the owner broadcast what they hold at `F(i, j)`. Everybody computes the
//!    same [`DisputeReport`] from the broadcasts, and the run aborts.
//!
//! Each step is a method on the state of **one** party, and its arguments are the messages
//! that party receives. The types therefore show who sees what: [`Row`] and [`CrossCheck`]
//! are private messages, and [`Verdict`], [`Testimony`] and [`OwnerAnswer`] are broadcasts.
//! [`run`] plays all parties in one process and is the only place where they meet.
//!
//! ## What it rests on
//!
//! - **Channels.** Private, authenticated channels between the owner and each receiver and
//!   between each two receivers; an authenticated broadcast channel; and synchronous rounds,
//!   so that a missing message counts as missing for everybody. Nothing here builds these
//!   channels. The simulation supplies them trivially, and [`crate::transport`] does not
//!   carry these messages.
//! - **Corruption.** At most `t` corrupted receivers, plus the owner. No computational
//!   assumption is made beyond the quality of the owner's random numbers.
//!
//! ## What it gives
//!
//! - **Secrecy.** With an honest owner, the messages that `t` receivers see have the same
//!   distribution for every `s`: `t` rows of a random symmetric polynomial leave
//!   `F(0, 0)` free. A cross-check from an honest receiver repeats a value that the
//!   recipient can compute from its own row. Evidence is published only for a pair that one
//!   of its own members complained about; with an honest owner such a pair has a corrupted
//!   member, who already knows `F(i, j)`. A test computes this exactly for small `n`.
//! - **Consistency.** If the run accepts, the shares of **all** honest receivers lie on one
//!   polynomial of degree at most `t`, whatever the owner did. No honest pair complained, so
//!   the rows of the honest receivers agree pairwise. There are at least `t + 1` of them,
//!   and `t + 1` pairwise consistent rows of degree `t` fix a symmetric `F`; every further
//!   honest row agrees with `F` at `t + 1` points and is therefore on it.
//! - **Agreement on abort.** The decision is a function of broadcasts, so the honest
//!   receivers accept together or abort together.
//! - **Blame.** Two honest parties never dispute each other. So a disputed pair has **at
//!   least one** corrupted member, and the report does not say which. A party is called
//!   *proved* corrupted only if it broadcast nothing, broadcast something malformed or
//!   contradicted itself, or if it is in dispute with more than `t` others, which cannot all
//!   be corrupted. These conclusions fail if more than `t` receivers are corrupted.
//!
//! ## What it does not give
//!
//! - **No completion after a complaint**, at any `n`. One corrupted receiver can stop a run
//!   by complaining, and is then in a disputed pair. With `n ≥ 3t + 1` the BGW protocol can
//!   finish in spite of `t` corrupted parties; with `n = 2t + 1` that takes a different
//!   scheme with an error probability. Neither is built. Under `t = ⌊(n − 1)/2⌋` only
//!   `n = 2` and `n = 4` satisfy `n ≥ 3t + 1`.
//! - **No check of the value.** An owner can share any field element. A bound on inputs is
//!   checked by the owner on its own value, before it shares.
//! - **No check of later steps.** A receiver can still send a wrong share when a value is
//!   opened ([`crate::robust`]), or share a wrong number in a degree reduction.
//! - With exactly `t` corrupted receivers and `n = 2t + 1`, the `t + 1` honest shares fit
//!   some polynomial of degree `t` even without a check. The check matters when more
//!   receivers are honest than that: then plain shares can disagree among honest parties.
//!
//! Discrete-logarithm commitments (Feldman, Pedersen) were not used. They need a group of
//! prime order `p = 2^61 − 1`, which is too small for discrete logarithms to be hard, or a
//! larger second group and proofs that link it to this field; and they would make secrecy or
//! consistency computational. The bivariate scheme needs neither, at a cost of `O(n²)` field
//! elements for each shared value.
//!
//! This code runs in one process and has had no external review (sq-qhy4).

use crate::field::Fp;
use crate::partial::MpcError;
use crate::rng::MpcRng;
use crate::shamir::{eval_poly, Share};
use std::collections::{BTreeMap, BTreeSet};
use zeroize::Zeroizing;

/// The largest receiver count a sharing accepts.
///
/// One process plays every party, so a joint random value costs about `n⁴` field operations.
/// This cap bounds that work. It is a limit of the simulation, not of the protocol.
pub const MAX_VSS_PARTIES: usize = 64;

/// Bounds the memory of one sharing: `n² · values` is at most this.
const MAX_VSS_MESSAGES: usize = 1 << 22;

/// The public parameters of one sharing. Every party knows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VssParams {
    n: usize,
    t: usize,
    /// How many values the owner shares at once, each under its own polynomial.
    values: usize,
    /// Which receiver the owner is, or `None` for an owner that is not a receiver or whose
    /// index the caller does not know. It only affects blame.
    owner: Option<u64>,
}

impl VssParams {
    pub(crate) fn new(n: usize, values: usize, owner: Option<u64>) -> Result<Self, MpcError> {
        if !(2..=MAX_VSS_PARTIES).contains(&n) {
            return Err(MpcError::Protocol(format!(
                "verifiable sharing: {n} parties is outside 2..={MAX_VSS_PARTIES}"
            )));
        }
        if values > Self::max_values(n) {
            return Err(MpcError::Protocol(format!(
                "verifiable sharing: {values} values at once is more than {} for {n} parties",
                Self::max_values(n)
            )));
        }
        if owner.is_some_and(|o| o == 0 || o > n as u64) {
            return Err(MpcError::Protocol(format!(
                "verifiable sharing: the owner is not one of the parties 1..={n}"
            )));
        }
        Ok(VssParams {
            n,
            t: (n - 1) / 2,
            values,
            owner,
        })
    }

    /// The most values that one sharing carries. Each value takes a message between each two
    /// parties, and this process holds all of them at once.
    pub(crate) fn max_values(n: usize) -> usize {
        MAX_VSS_MESSAGES / (n * n)
    }

    fn receivers(&self) -> std::ops::RangeInclusive<u64> {
        1..=self.n as u64
    }
}

/// Private, owner to receiver `i`: the coefficients of `f_i(y) = F(i, y)`, constant term
/// first, one polynomial for each shared value.
pub(crate) struct Row(Zeroizing<Vec<Vec<Fp>>>);

impl Row {
    /// Exactly `t + 1` coefficients for each value, so that a row cannot carry a polynomial
    /// of a higher degree.
    fn well_formed(&self, params: &VssParams) -> bool {
        self.0.len() == params.values && self.0.iter().all(|p| p.len() == params.t + 1)
    }

    fn at(&self, y: u64) -> Vec<Fp> {
        self.0.iter().map(|p| eval_poly(p, Fp::new(y))).collect()
    }
}

/// Private, receiver `i` to receiver `j`: `f_i(j)` for each shared value.
#[derive(PartialEq, Eq)]
pub(crate) struct CrossCheck(Zeroizing<Vec<Fp>>);

/// Broadcast by every receiver after the cross-checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The owner sent no row, or a malformed one.
    NoRow,
    /// The peers whose cross-check was missing or did not match. Empty means "accept".
    Checked { mismatched: BTreeSet<u64> },
}

/// What one receiver holds about one disputed pair that it belongs to.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PairEvidence {
    /// Its own row at the peer's point.
    held: Vec<Fp>,
    /// The cross-check it received from the peer.
    received: Option<Vec<Fp>>,
}

/// Broadcast by a receiver after a complaint: its evidence, by peer.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Testimony(BTreeMap<u64, PairEvidence>);

/// Broadcast by the owner after a complaint: `F(i, j)` for every disputed pair `(i, j)`,
/// `i < j`.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct OwnerAnswer(BTreeMap<(u64, u64), Vec<Fp>>);

/// The party that shares values it holds.
pub(crate) struct Owner {
    params: VssParams,
    /// One symmetric `(t + 1) × (t + 1)` coefficient matrix for each value, row by row.
    matrices: Zeroizing<Vec<Vec<Fp>>>,
}

impl Owner {
    /// Draw the random polynomials for `secrets` from the owner's own randomness.
    pub(crate) fn new(
        params: VssParams,
        secrets: &[Fp],
        rng: &mut dyn MpcRng,
    ) -> Result<Self, MpcError> {
        if secrets.len() != params.values {
            return Err(MpcError::Protocol(format!(
                "verifiable sharing: {} values announced, {} supplied",
                params.values,
                secrets.len()
            )));
        }
        let k = params.t + 1;
        let mut matrices = Zeroizing::new(Vec::with_capacity(secrets.len()));
        for &secret in secrets {
            let mut m = vec![Fp::zero(); k * k];
            for a in 0..k {
                for b in a..k {
                    let c = if (a, b) == (0, 0) {
                        secret
                    } else {
                        rng.next_fp()
                    };
                    m[a * k + b] = c;
                    m[b * k + a] = c;
                }
            }
            matrices.push(m);
        }
        Ok(Owner { params, matrices })
    }

    /// Round 1: the private message for receiver `to`.
    pub(crate) fn row(&self, to: u64) -> Row {
        let k = self.params.t + 1;
        let x = Fp::new(to);
        Row(Zeroizing::new(
            self.matrices
                .iter()
                .map(|m| {
                    (0..k)
                        .map(|b| {
                            // Horner in x over column b.
                            (0..k)
                                .rev()
                                .fold(Fp::zero(), |acc, a| acc.mul(x).add(m[a * k + b]))
                        })
                        .collect()
                })
                .collect(),
        ))
    }

    /// Round 4: publish `F(i, j)` for the disputed pairs, and only for those.
    pub(crate) fn answer(&self, verdicts: &[Option<Verdict>]) -> OwnerAnswer {
        let Complaints { pairs, .. } = Complaints::read(&self.params, verdicts);
        OwnerAnswer(
            pairs
                .into_iter()
                .map(|(i, j)| ((i, j), self.row(i).at(j)))
                .collect(),
        )
    }
}

/// Receiver `index` before it has received anything.
pub(crate) struct Receiver {
    params: VssParams,
    index: u64,
}

/// A receiver that has its row, or knows that it has none, and waits for the cross-checks.
pub(crate) struct CheckingReceiver {
    params: VssParams,
    index: u64,
    row: Option<Row>,
}

/// A receiver that has broadcast its verdict and waits for the others'.
pub(crate) struct VotingReceiver {
    params: VssParams,
    index: u64,
    row: Option<Row>,
    received: BTreeMap<u64, CrossCheck>,
    sent: Verdict,
}

/// How a receiver leaves the verdict round.
pub(crate) enum Decision {
    /// Nobody complained: this receiver's share of each value.
    Accept(Vec<Share>),
    /// Somebody complained. The sharing is dead; what is left is to say why.
    Dispute(DisputingReceiver),
}

/// A receiver of a rejected sharing.
pub(crate) struct DisputingReceiver {
    params: VssParams,
    index: u64,
    row: Option<Row>,
    received: BTreeMap<u64, CrossCheck>,
    verdicts: Vec<Option<Verdict>>,
}

impl Receiver {
    pub(crate) fn new(params: VssParams, index: u64) -> Self {
        Receiver { params, index }
    }

    /// Round 1: take the row from the owner. `None` is a message that did not arrive.
    pub(crate) fn receive_row(self, row: Option<Row>) -> CheckingReceiver {
        let row = row.filter(|r| r.well_formed(&self.params));
        CheckingReceiver {
            params: self.params,
            index: self.index,
            row,
        }
    }
}

impl CheckingReceiver {
    /// Round 2: the private message for receiver `to`. Without a row there is none.
    pub(crate) fn cross_check(&self, to: u64) -> Option<CrossCheck> {
        self.row
            .as_ref()
            .map(|r| CrossCheck(Zeroizing::new(r.at(to))))
    }

    /// Compare the cross-checks, by sender, with this receiver's own row, and state the
    /// verdict to broadcast.
    pub(crate) fn judge(self, mut received: BTreeMap<u64, CrossCheck>) -> VotingReceiver {
        received.retain(|_, c| c.0.len() == self.params.values);
        let sent = match &self.row {
            None => Verdict::NoRow,
            Some(row) => Verdict::Checked {
                mismatched: self
                    .params
                    .receivers()
                    .filter(|&peer| peer != self.index)
                    .filter(|peer| received.get(peer).map(|c| &*c.0) != Some(&row.at(*peer)))
                    .collect(),
            },
        };
        VotingReceiver {
            params: self.params,
            index: self.index,
            row: self.row,
            received,
            sent,
        }
    }
}

impl VotingReceiver {
    /// Round 3: the broadcast.
    pub(crate) fn verdict(&self) -> Verdict {
        self.sent.clone()
    }

    /// Accept if and only if every receiver broadcast an empty complaint list.
    pub(crate) fn decide(self, verdicts: &[Option<Verdict>]) -> Result<Decision, MpcError> {
        if verdicts.len() != self.params.n
            || verdicts[self.index as usize - 1].as_ref() != Some(&self.sent)
        {
            return Err(MpcError::Protocol(format!(
                "verifiable sharing: the broadcast channel did not carry the verdict of party \
                 {} as sent; aborting",
                self.index
            )));
        }
        let unanimous = verdicts
            .iter()
            .all(|v| matches!(v, Some(Verdict::Checked { mismatched }) if mismatched.is_empty()));
        if !unanimous {
            return Ok(Decision::Dispute(DisputingReceiver {
                params: self.params,
                index: self.index,
                row: self.row,
                received: self.received,
                verdicts: verdicts.to_vec(),
            }));
        }
        let row = self.row.ok_or_else(|| {
            MpcError::Protocol(format!(
                "verifiable sharing: party {} accepted without a row",
                self.index
            ))
        })?;
        Ok(Decision::Accept(
            row.0
                .iter()
                .map(|p| Share {
                    x: self.index,
                    y: p[0],
                })
                .collect(),
        ))
    }
}

impl DisputingReceiver {
    /// Round 4: publish this receiver's evidence on the disputed pairs that it belongs to,
    /// and on no others.
    pub(crate) fn testify(&self) -> Testimony {
        let Complaints { pairs, .. } = Complaints::read(&self.params, &self.verdicts);
        let Some(row) = &self.row else {
            return Testimony(BTreeMap::new());
        };
        Testimony(
            pairs
                .into_iter()
                .filter_map(|(i, j)| match self.index {
                    x if x == i => Some(j),
                    x if x == j => Some(i),
                    _ => None,
                })
                .map(|peer| {
                    let evidence = PairEvidence {
                        held: row.at(peer),
                        received: self.received.get(&peer).map(|c| c.0.to_vec()),
                    };
                    (peer, evidence)
                })
                .collect(),
        )
    }

    /// Compute the report from the broadcasts alone.
    pub(crate) fn report(
        self,
        testimonies: &[Option<Testimony>],
        answer: Option<&OwnerAnswer>,
    ) -> DisputeReport {
        DisputeReport::compute(&self.params, &self.verdicts, testimonies, answer)
    }
}

/// The public reading of the verdict round.
struct Complaints {
    /// Pairs `(i, j)`, `i < j`, in which one member complained about the other and both say
    /// that they hold a row.
    pairs: BTreeSet<(u64, u64)>,
    /// Receivers that say they got no row.
    without_row: BTreeSet<u64>,
    /// Receivers that broadcast nothing, or a complaint that no honest receiver can make.
    invalid: BTreeSet<u64>,
}

impl Complaints {
    fn read(params: &VssParams, verdicts: &[Option<Verdict>]) -> Self {
        let mut out = Complaints {
            pairs: BTreeSet::new(),
            without_row: BTreeSet::new(),
            invalid: BTreeSet::new(),
        };
        let mut holders: BTreeMap<u64, &BTreeSet<u64>> = BTreeMap::new();
        for (party, verdict) in params.receivers().zip(verdicts) {
            match verdict {
                Some(Verdict::NoRow) => {
                    out.without_row.insert(party);
                }
                Some(Verdict::Checked { mismatched })
                    if mismatched
                        .iter()
                        .all(|p| params.receivers().contains(p) && *p != party) =>
                {
                    holders.insert(party, mismatched);
                }
                _ => {
                    out.invalid.insert(party);
                }
            }
        }
        for (&party, mismatched) in &holders {
            for &peer in mismatched.iter() {
                if holders.contains_key(&peer) {
                    out.pairs.insert((party.min(peer), party.max(peer)));
                }
            }
        }
        out
    }
}

/// A party named in a [`DisputeReport`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Party {
    /// The owner of the shared value.
    Owner,
    /// The receiver at this point.
    Receiver(u64),
}

impl std::fmt::Display for Party {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Party::Owner => write!(f, "the owner"),
            Party::Receiver(x) => write!(f, "party {x}"),
        }
    }
}

/// Why a sharing was rejected, computed from broadcasts only. It contains no values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DisputeReport {
    owner: Option<u64>,
    /// Pairs whose statements contradict each other. With at most `t` corrupted receivers,
    /// each pair has at least one corrupted member.
    pub(crate) disputed: BTreeSet<(Party, Party)>,
    /// Parties that no honest behaviour explains, given at most `t` corrupted receivers.
    pub(crate) proved: BTreeSet<Party>,
}

impl DisputeReport {
    fn compute(
        params: &VssParams,
        verdicts: &[Option<Verdict>],
        testimonies: &[Option<Testimony>],
        answer: Option<&OwnerAnswer>,
    ) -> Self {
        let mut report = DisputeReport {
            owner: params.owner,
            disputed: BTreeSet::new(),
            proved: BTreeSet::new(),
        };
        let complaints = Complaints::read(params, verdicts);
        for &party in &complaints.invalid {
            report.prove(Party::Receiver(party));
        }
        for &party in &complaints.without_row {
            report.dispute(Party::Owner, Party::Receiver(party));
        }
        let evidence = |party: u64, peer: u64| {
            testimonies
                .get(party as usize - 1)
                .and_then(Option::as_ref)
                .and_then(|t| t.0.get(&peer))
                .filter(|e| e.held.len() == params.values)
        };
        let complained = |party: u64, peer: u64| {
            matches!(
                verdicts.get(party as usize - 1),
                Some(Some(Verdict::Checked { mismatched })) if mismatched.contains(&peer)
            )
        };
        for &(i, j) in &complaints.pairs {
            let owners = answer
                .and_then(|a| a.0.get(&(i, j)))
                .filter(|v| v.len() == params.values);
            if owners.is_none() {
                report.prove(Party::Owner);
            }
            for (party, peer) in [(i, j), (j, i)] {
                let Some(mine) = evidence(party, peer) else {
                    report.prove(Party::Receiver(party));
                    continue;
                };
                // The complaint and the evidence must tell the same story.
                if complained(party, peer) != (mine.received.as_ref() != Some(&mine.held)) {
                    report.prove(Party::Receiver(party));
                }
                if owners.is_some_and(|v| *v != mine.held) {
                    report.dispute(Party::Owner, Party::Receiver(party));
                }
                if let Some(theirs) = evidence(peer, party) {
                    if mine.received.as_ref() != Some(&theirs.held) {
                        report.dispute(Party::Receiver(party), Party::Receiver(peer));
                    }
                }
            }
        }
        report.prove_by_count(params);
        report
    }

    /// An owner that is also a receiver is one party, not two.
    fn same(&self, p: Party) -> Party {
        match (p, self.owner) {
            (Party::Receiver(x), Some(o)) if x == o => Party::Owner,
            _ => p,
        }
    }

    fn prove(&mut self, p: Party) {
        let p = self.same(p);
        self.proved.insert(p);
    }

    fn dispute(&mut self, a: Party, b: Party) {
        let (a, b) = (self.same(a), self.same(b));
        if a == b {
            // A party that disagrees with itself.
            self.proved.insert(a);
        } else {
            self.disputed.insert((a.min(b), a.max(b)));
        }
    }

    /// An honest party is only ever in dispute with corrupted ones. An owner outside the
    /// receivers is not one of the `t`, so it does not count towards them.
    fn prove_by_count(&mut self, params: &VssParams) {
        let parties: BTreeSet<Party> = self.disputed.iter().flat_map(|&(a, b)| [a, b]).collect();
        for p in parties {
            let opponents = self
                .disputed
                .iter()
                .filter_map(|&(a, b)| match p {
                    x if x == a => Some(b),
                    x if x == b => Some(a),
                    _ => None,
                })
                .filter(|q| *q != Party::Owner || self.owner.is_some())
                .count();
            if opponents > params.t {
                self.proved.insert(p);
            }
        }
    }

    /// The abort. `cheaters` lists the receivers that are proved corrupted; the disputed
    /// pairs are in the text, because no single member of them can be named.
    pub(crate) fn into_error(self) -> MpcError {
        let owner = match self.owner {
            Some(o) => format!("party {o}"),
            None => "the owner".to_string(),
        };
        let name = |p: &Party| match p {
            Party::Owner => owner.clone(),
            other => other.to_string(),
        };
        let pairs: Vec<String> = self
            .disputed
            .iter()
            .map(|(a, b)| format!("{{{}, {}}}", name(a), name(b)))
            .collect();
        let proved: Vec<String> = self.proved.iter().map(name).collect();
        MpcError::Tampered {
            detail: format!(
                "verifiable sharing by {owner} rejected; disputed pairs, each with at least one \
                 corrupted member: [{}]; proved corrupted: [{}] (both assume at most t corrupted \
                 parties)",
                pairs.join(", "),
                proved.join(", ")
            ),
            cheaters: self
                .proved
                .iter()
                .filter_map(|p| match p {
                    Party::Receiver(x) => Some(*x),
                    Party::Owner => self.owner,
                })
                .collect(),
        }
    }
}

/// The channels between the parties. Every method hands on one message; `None` is a message
/// that was not sent.
///
/// [`IdealWire`] delivers everything unchanged. The tests replace what corrupted parties
/// send, which is all that a corrupted party can do to the others. A broadcast passes
/// through once, so every receiver gets the same one.
pub(crate) trait Wire {
    fn row(&mut self, _to: u64, message: Row) -> Option<Row> {
        Some(message)
    }
    fn cross_check(
        &mut self,
        _from: u64,
        _to: u64,
        message: Option<CrossCheck>,
    ) -> Option<CrossCheck> {
        message
    }
    fn verdict(&mut self, _from: u64, message: Verdict) -> Option<Verdict> {
        Some(message)
    }
    fn testimony(&mut self, _from: u64, message: Testimony) -> Option<Testimony> {
        Some(message)
    }
    fn answer(&mut self, message: OwnerAnswer) -> Option<OwnerAnswer> {
        Some(message)
    }
}

/// Private and authenticated channels, and a broadcast channel, that never fail.
pub(crate) struct IdealWire;

impl Wire for IdealWire {}

/// Why [`play`] returned no shares.
enum Abort {
    /// The receivers rejected the sharing.
    Rejected(DisputeReport),
    /// The simulation itself was used wrongly.
    Protocol(MpcError),
}

impl From<MpcError> for Abort {
    fn from(e: MpcError) -> Self {
        Abort::Protocol(e)
    }
}

/// Play one sharing for all parties. Returns, for each value, the shares of the receivers
/// `1..=n` in order, or the abort that every receiver computes.
pub(crate) fn run(owner: &Owner, wire: &mut dyn Wire) -> Result<Vec<Vec<Share>>, MpcError> {
    play(owner, wire).map_err(|abort| match abort {
        Abort::Rejected(report) => report.into_error(),
        Abort::Protocol(e) => e,
    })
}

fn play(owner: &Owner, wire: &mut dyn Wire) -> Result<Vec<Vec<Share>>, Abort> {
    let params = owner.params;
    let checking: Vec<CheckingReceiver> = params
        .receivers()
        .map(|i| Receiver::new(params, i).receive_row(wire.row(i, owner.row(i))))
        .collect();

    let mut inboxes: Vec<BTreeMap<u64, CrossCheck>> =
        params.receivers().map(|_| BTreeMap::new()).collect();
    for sender in &checking {
        for to in params.receivers().filter(|&to| to != sender.index) {
            if let Some(c) = wire.cross_check(sender.index, to, sender.cross_check(to)) {
                inboxes[to as usize - 1].insert(sender.index, c);
            }
        }
    }

    let voting: Vec<VotingReceiver> = checking
        .into_iter()
        .zip(inboxes)
        .map(|(r, inbox)| r.judge(inbox))
        .collect();
    let verdicts: Vec<Option<Verdict>> = voting
        .iter()
        .map(|r| wire.verdict(r.index, r.verdict()))
        .collect();

    let mut accepted: Vec<Vec<Share>> = vec![Vec::with_capacity(params.n); params.values];
    let mut disputing = Vec::new();
    for (mut receiver, on_air) in voting.into_iter().zip(&verdicts) {
        // A corrupted receiver's verdict is whatever it broadcast.
        let Some(v) = on_air else { continue };
        receiver.sent = v.clone();
        match receiver.decide(&verdicts)? {
            Decision::Accept(shares) => {
                for (sharing, share) in accepted.iter_mut().zip(shares) {
                    sharing.push(share);
                }
            }
            Decision::Dispute(d) => disputing.push(d),
        }
    }
    if disputing.is_empty() && verdicts.iter().all(Option::is_some) {
        return Ok(accepted);
    }

    let mut testimonies: Vec<Option<Testimony>> = vec![None; params.n];
    for d in &disputing {
        testimonies[d.index as usize - 1] = wire.testimony(d.index, d.testify());
    }
    let answer = wire.answer(owner.answer(&verdicts));
    let mut reports = disputing
        .into_iter()
        .map(|d| d.report(&testimonies, answer.as_ref()));
    let first = reports.next().ok_or_else(|| {
        MpcError::Protocol("verifiable sharing: no receiver reached a decision".into())
    })?;
    if reports.any(|r| r != first) {
        return Err(Abort::Protocol(MpcError::Protocol(
            "verifiable sharing: two receivers computed different reports; aborting".into(),
        )));
    }
    Err(Abort::Rejected(first))
}

/// Tools for exact statements about what a set of parties sees. Everything a party receives
/// is a linear function of the secrets and the random numbers, so its matrix describes the
/// whole distribution.
#[cfg(test)]
pub(crate) mod exact {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Returns the given field elements in order, then zeros.
    pub(crate) struct Scripted(pub(crate) std::vec::IntoIter<Fp>);

    impl MpcRng for Scripted {
        fn next_u64(&mut self) -> u64 {
            self.0.next().map_or(0, Fp::value)
        }
    }

    /// Records every private message that a member of `corrupted` receives.
    pub(crate) struct Recorder {
        pub(crate) corrupted: Vec<u64>,
        pub(crate) seen: Rc<RefCell<Vec<Fp>>>,
    }

    impl Wire for Recorder {
        fn row(&mut self, to: u64, message: Row) -> Option<Row> {
            if self.corrupted.contains(&to) {
                self.seen.borrow_mut().extend(message.0.iter().flatten());
            }
            Some(message)
        }
        fn cross_check(
            &mut self,
            _from: u64,
            to: u64,
            message: Option<CrossCheck>,
        ) -> Option<CrossCheck> {
            if let (true, Some(m)) = (self.corrupted.contains(&to), &message) {
                self.seen.borrow_mut().extend(m.0.iter());
            }
            message
        }
    }

    /// The first number in a row: the receiver's share of the first value.
    pub(crate) fn first_share(row: &Row) -> Fp {
        row.0[0][0]
    }

    /// One wrong message of a corrupted owner or receiver.
    #[derive(Clone, Copy, Debug)]
    pub(crate) enum Deviation {
        /// The owner sends this receiver a row that does not fit the others.
        WrongRow(u64),
        /// The owner sends this receiver a polynomial of a higher degree.
        LongRow(u64),
        /// The owner sends this receiver nothing.
        NoRow(u64),
        /// The first receiver sends the second one a wrong cross-check.
        WrongCheck(u64, u64),
        /// The first receiver sends the second one no cross-check.
        NoCheck(u64, u64),
        /// The first receiver complains about the second without a reason.
        Complaint(u64, u64),
        /// This receiver broadcasts no verdict.
        NoVerdict(u64),
    }

    impl Wire for Deviation {
        fn row(&mut self, to: u64, mut message: Row) -> Option<Row> {
            match *self {
                Deviation::WrongRow(x) if x == to => {
                    for p in message.0.iter_mut() {
                        p[0] = p[0].add(Fp::one());
                    }
                }
                Deviation::LongRow(x) if x == to => {
                    message.0.iter_mut().for_each(|p| p.push(Fp::one()));
                }
                Deviation::NoRow(x) if x == to => return None,
                _ => {}
            }
            Some(message)
        }
        fn cross_check(
            &mut self,
            from: u64,
            to: u64,
            mut message: Option<CrossCheck>,
        ) -> Option<CrossCheck> {
            match *self {
                Deviation::WrongCheck(a, b) if (a, b) == (from, to) => {
                    for x in message.iter_mut().flat_map(|m| m.0.iter_mut()) {
                        *x = x.add(Fp::one());
                    }
                }
                Deviation::NoCheck(a, b) if (a, b) == (from, to) => return None,
                _ => {}
            }
            message
        }
        fn verdict(&mut self, from: u64, message: Verdict) -> Option<Verdict> {
            match *self {
                Deviation::Complaint(a, b) if a == from => Some(Verdict::Checked {
                    mismatched: BTreeSet::from([b]),
                }),
                Deviation::NoVerdict(a) if a == from => None,
                _ => Some(message),
            }
        }
    }

    /// The matrix of a linear function of `inputs` field elements, one row for each output.
    pub(crate) fn matrix(inputs: usize, f: impl Fn(Vec<Fp>) -> Vec<Fp>) -> Vec<Vec<Fp>> {
        let columns: Vec<Vec<Fp>> = (0..inputs)
            .map(|i| {
                let mut unit = vec![Fp::zero(); inputs];
                unit[i] = Fp::one();
                f(unit)
            })
            .collect();
        let m: Vec<Vec<Fp>> = (0..columns[0].len())
            .map(|out| columns.iter().map(|c| c[out]).collect())
            .collect();
        // The function really is this matrix, on an input that is not a unit vector.
        let probe: Vec<Fp> = (0..inputs as u64).map(|i| Fp::new(i * i + 7)).collect();
        let expected: Vec<Fp> = m
            .iter()
            .map(|row| {
                row.iter()
                    .zip(&probe)
                    .fold(Fp::zero(), |acc, (a, b)| acc.add(a.mul(*b)))
            })
            .collect();
        assert_eq!(f(probe), expected, "the view is not linear");
        m
    }

    pub(crate) fn rank(mut m: Vec<Vec<Fp>>) -> usize {
        let mut rank = 0;
        for col in 0..m.first().map_or(0, Vec::len) {
            let Some(pivot) = (rank..m.len()).find(|&r| m[r][col] != Fp::zero()) else {
                continue;
            };
            m.swap(rank, pivot);
            let inv = m[rank][col].inv();
            let top = m[rank].clone();
            for row in m.iter_mut().skip(rank + 1) {
                let factor = row[col].mul(inv);
                for (x, y) in row.iter_mut().zip(&top) {
                    *x = x.sub(factor.mul(*y));
                }
            }
            rank += 1;
        }
        rank
    }

    /// All subsets of `1..=n` with `k` members.
    pub(crate) fn subsets(n: usize, k: usize) -> Vec<Vec<u64>> {
        (0u32..1 << n)
            .filter(|m| m.count_ones() as usize == k)
            .map(|m| (1..=n as u64).filter(|i| m >> (i - 1) & 1 == 1).collect())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::exact::{matrix, rank, subsets, Scripted};
    use super::*;
    use crate::rng::InsecureTestRng;
    use crate::robust::reconstruct_strict;

    /// What corrupted parties do instead of following the protocol. Unset means honest.
    #[derive(Default)]
    #[allow(clippy::type_complexity)]
    struct Cheat<'a> {
        row: Option<Box<dyn FnMut(u64, Row) -> Option<Row> + 'a>>,
        cross: Option<Box<dyn FnMut(u64, u64, CrossCheck) -> Option<CrossCheck> + 'a>>,
        verdict: Option<Box<dyn FnMut(u64, Verdict) -> Option<Verdict> + 'a>>,
        testimony: Option<Box<dyn FnMut(u64, Testimony) -> Option<Testimony> + 'a>>,
        answer: Option<Box<dyn FnMut(OwnerAnswer) -> Option<OwnerAnswer> + 'a>>,
    }

    impl Wire for Cheat<'_> {
        fn row(&mut self, to: u64, m: Row) -> Option<Row> {
            match &mut self.row {
                Some(f) => f(to, m),
                None => Some(m),
            }
        }
        fn cross_check(&mut self, from: u64, to: u64, m: Option<CrossCheck>) -> Option<CrossCheck> {
            match &mut self.cross {
                Some(f) => m.and_then(|m| f(from, to, m)),
                None => m,
            }
        }
        fn verdict(&mut self, from: u64, m: Verdict) -> Option<Verdict> {
            match &mut self.verdict {
                Some(f) => f(from, m),
                None => Some(m),
            }
        }
        fn testimony(&mut self, from: u64, m: Testimony) -> Option<Testimony> {
            match &mut self.testimony {
                Some(f) => f(from, m),
                None => Some(m),
            }
        }
        fn answer(&mut self, m: OwnerAnswer) -> Option<OwnerAnswer> {
            match &mut self.answer {
                Some(f) => f(m),
                None => Some(m),
            }
        }
    }

    fn owner_of(n: usize, secrets: &[u64], who: Option<u64>, seed: u64) -> Owner {
        let params = VssParams::new(n, secrets.len(), who).unwrap();
        let secrets: Vec<Fp> = secrets.iter().map(|&s| Fp::new(s)).collect();
        Owner::new(params, &secrets, &mut InsecureTestRng::new(seed)).unwrap()
    }

    fn rejected(owner: &Owner, mut wire: Cheat<'_>) -> DisputeReport {
        match play(owner, &mut wire) {
            Err(Abort::Rejected(report)) => report,
            Err(Abort::Protocol(e)) => panic!("expected a rejection, got {e}"),
            Ok(_) => panic!("expected a rejection, but the sharing was accepted"),
        }
    }

    fn pairs(list: &[(Party, Party)]) -> BTreeSet<(Party, Party)> {
        list.iter().copied().collect()
    }

    const O: Party = Party::Owner;
    fn r(x: u64) -> Party {
        Party::Receiver(x)
    }

    fn complain(about: &[u64]) -> Verdict {
        Verdict::Checked {
            mismatched: about.iter().copied().collect(),
        }
    }

    #[test]
    fn an_honest_sharing_is_accepted_and_has_the_value() {
        for n in 2..=9 {
            let owner = owner_of(n, &[42, 0, crate::field::P - 1], None, n as u64);
            let sharings = run(&owner, &mut IdealWire).unwrap();
            for (sharing, secret) in sharings.iter().zip([42, 0, crate::field::P - 1]) {
                let xs: Vec<u64> = sharing.iter().map(|s| s.x).collect();
                assert_eq!(xs, (1..=n as u64).collect::<Vec<_>>());
                let opened = reconstruct_strict(sharing, (n - 1) / 2).unwrap();
                assert_eq!(opened, Fp::new(secret), "n = {n}");
            }
        }
    }

    /// The degree is `t` and not less: `t` shares do not fix the value.
    #[test]
    fn the_sharing_has_full_degree() {
        for n in [3, 5, 7] {
            let sharing = &run(&owner_of(n, &[9], None, 3), &mut IdealWire).unwrap()[0];
            assert!(reconstruct_strict(sharing, (n - 1) / 2 - 1).is_err());
        }
    }

    /// An owner that gives one receiver a row of another polynomial. Plain Shamir receivers
    /// could not see this, and two quorums would open two values.
    #[test]
    fn inconsistent_rows_are_rejected_and_blamed_on_the_owner_or_the_receiver() {
        let honest = owner_of(5, &[7], None, 1);
        let other = owner_of(5, &[8], None, 2);
        let report = rejected(
            &honest,
            Cheat {
                row: Some(Box::new(|to, m| {
                    Some(if to == 2 { other.row(to) } else { m })
                })),
                ..Cheat::default()
            },
        );
        assert_eq!(report.disputed, pairs(&[(O, r(2))]));
        assert!(report.proved.is_empty(), "one dispute proves nothing");

        // The shares themselves: quorums {1, 2, 3} and {3, 4, 5} disagree.
        let shares: Vec<Share> = (1..=5)
            .map(|x| Share {
                x,
                y: if x == 2 { &other } else { &honest }.row(x).0[0][0],
            })
            .collect();
        assert_ne!(
            reconstruct_strict(&shares[..3], 2).unwrap(),
            reconstruct_strict(&shares[2..], 2).unwrap()
        );
    }

    /// Rows that put the shares on a polynomial of degree `t + 1`, in the shape of proper
    /// rows.
    #[test]
    fn shares_of_too_high_degree_are_rejected() {
        for n in [3usize, 4, 5, 6, 7] {
            let t = (n - 1) / 2;
            let report = rejected(
                &owner_of(n, &[7], None, 1),
                Cheat {
                    row: Some(Box::new(move |to, mut m| {
                        let bump = Fp::new(to).pow_vartime(t as u64 + 1);
                        m.0[0][0] = m.0[0][0].add(bump);
                        Some(m)
                    })),
                    ..Cheat::default()
                },
            );
            // The owner contradicts every receiver, which is more than t of them.
            assert_eq!(report.proved, [O].into(), "n = {n}");
        }
    }

    /// A row that is itself of too high degree, or too short, is no row.
    #[test]
    fn a_row_of_the_wrong_length_is_rejected() {
        for longer in [true, false] {
            let report = rejected(
                &owner_of(5, &[7, 8], Some(1), 1),
                Cheat {
                    row: Some(Box::new(move |to, mut m| {
                        if to == 4 && longer {
                            m.0[1].push(Fp::zero());
                        } else if to == 4 {
                            m.0[1].pop();
                        }
                        Some(m)
                    })),
                    ..Cheat::default()
                },
            );
            assert_eq!(report.disputed, pairs(&[(O, r(4))]));
        }
    }

    /// The report cannot tell who lied in a cross-check: the sender that sent a wrong value,
    /// or the receiver that claims it got one.
    #[test]
    fn a_lie_in_the_cross_check_names_the_pair_and_not_the_liar() {
        let owner = owner_of(5, &[7], None, 1);
        let shift = |m: &mut CrossCheck| m.0[0] = m.0[0].add(Fp::one());
        let sender_lies = rejected(
            &owner,
            Cheat {
                cross: Some(Box::new(|from, to, mut m| {
                    if (from, to) == (3, 1) {
                        shift(&mut m);
                    }
                    Some(m)
                })),
                ..Cheat::default()
            },
        );
        let receiver_lies = rejected(
            &owner,
            Cheat {
                verdict: Some(Box::new(|from, v| {
                    Some(if from == 1 { complain(&[3]) } else { v })
                })),
                testimony: Some(Box::new(|from, mut t| {
                    if from == 1 {
                        let e = t.0.get_mut(&3).unwrap();
                        e.received = Some(vec![e.held[0].add(Fp::one())]);
                    }
                    Some(t)
                })),
                ..Cheat::default()
            },
        );
        assert_eq!(sender_lies.disputed, pairs(&[(r(1), r(3))]));
        assert!(sender_lies.proved.is_empty());
        assert_eq!(sender_lies, receiver_lies);
    }

    /// A complaint that its own evidence does not support convicts the complainer.
    #[test]
    fn an_unsupported_complaint_proves_its_author_corrupted() {
        let owner = owner_of(5, &[7], None, 1);
        let report = rejected(
            &owner,
            Cheat {
                verdict: Some(Box::new(|from, v| {
                    Some(if from == 1 { complain(&[3]) } else { v })
                })),
                ..Cheat::default()
            },
        );
        assert_eq!(report.proved, [r(1)].into());
        assert!(report.disputed.is_empty());
        // So does a complaint about itself, or about a party that does not exist.
        for about in [1, 0, 6] {
            let report = rejected(
                &owner,
                Cheat {
                    verdict: Some(Box::new(move |from, v| {
                        Some(if from == 1 { complain(&[about]) } else { v })
                    })),
                    ..Cheat::default()
                },
            );
            assert_eq!(report.proved, [r(1)].into(), "complaint about {about}");
        }
    }

    /// A receiver in dispute with more than `t` others cannot be honest.
    #[test]
    fn more_than_t_disputes_prove_corruption() {
        for (victims, proved) in [(2, false), (3, true)] {
            let report = rejected(
                &owner_of(5, &[7], None, 1),
                Cheat {
                    cross: Some(Box::new(move |from, to, mut m| {
                        if from == 5 && to <= victims {
                            m.0[0] = m.0[0].add(Fp::one());
                        }
                        Some(m)
                    })),
                    ..Cheat::default()
                },
            );
            assert_eq!(report.disputed.len(), victims as usize);
            assert_eq!(report.proved.contains(&r(5)), proved);
        }
    }

    /// An owner that is not a receiver is not one of the `t`: a receiver in dispute with it
    /// and with `t` others can still be honest. An owner that is a receiver does count.
    #[test]
    fn an_outside_owner_does_not_count_towards_t() {
        for (who, proved) in [(None, false), (Some(4), true)] {
            let owner = owner_of(5, &[7], who, 1);
            let report = rejected(
                &owner,
                Cheat {
                    // 3 and 5 send receiver 1 wrong values, and the owner denies its row.
                    cross: Some(Box::new(|from, to, mut m| {
                        if to == 1 && (from == 5 || from == 3) {
                            m.0[0] = m.0[0].add(Fp::one());
                        }
                        Some(m)
                    })),
                    answer: Some(Box::new(|mut a| {
                        for v in a.0.values_mut() {
                            v[0] = v[0].add(Fp::new(5));
                        }
                        Some(a)
                    })),
                    ..Cheat::default()
                },
            );
            assert!(report.disputed.contains(&(O, r(1))));
            assert_eq!(report.proved.contains(&r(1)), proved, "{report:?}");
        }
    }

    /// Every kind of missing message stops the run and is blamed as far as it can be.
    #[test]
    fn a_withheld_message_aborts() {
        let owner = owner_of(5, &[7], Some(2), 1);
        let no_row = rejected(
            &owner,
            Cheat {
                row: Some(Box::new(|to, m| (to != 4).then_some(m))),
                ..Cheat::default()
            },
        );
        assert_eq!(no_row.disputed, pairs(&[(O, r(4))]));

        let no_cross = rejected(
            &owner,
            Cheat {
                cross: Some(Box::new(|from, to, m| ((from, to) != (3, 1)).then_some(m))),
                ..Cheat::default()
            },
        );
        assert_eq!(no_cross.disputed, pairs(&[(r(1), r(3))]));
        assert!(no_cross.proved.is_empty());

        let no_verdict = rejected(
            &owner,
            Cheat {
                verdict: Some(Box::new(|from, m| (from != 3).then_some(m))),
                ..Cheat::default()
            },
        );
        assert_eq!(no_verdict.proved, [r(3)].into());

        let lie = |from: u64, to: u64, mut m: CrossCheck| {
            if (from, to) == (3, 1) {
                m.0[0] = m.0[0].add(Fp::one());
            }
            Some(m)
        };
        let no_testimony = rejected(
            &owner,
            Cheat {
                cross: Some(Box::new(lie)),
                testimony: Some(Box::new(|from, m| (from != 3).then_some(m))),
                ..Cheat::default()
            },
        );
        assert_eq!(no_testimony.proved, [r(3)].into());

        let no_answer = rejected(
            &owner,
            Cheat {
                cross: Some(Box::new(lie)),
                answer: Some(Box::new(|_| None)),
                ..Cheat::default()
            },
        );
        assert_eq!(no_answer.proved, [O].into());
        // The owner is party 2, and the error says so.
        match no_answer.into_error() {
            MpcError::Tampered { detail, cheaters } => {
                assert_eq!(cheaters, [2]);
                assert!(detail.contains("{party 1, party 3}"), "{detail}");
            }
            other => panic!("expected Tampered, got {other:?}"),
        }
    }

    /// A receiver refuses to go on if the broadcast shows another verdict than it sent.
    #[test]
    fn a_receiver_checks_its_own_broadcast() {
        let params = VssParams::new(3, 1, None).unwrap();
        let voting = || {
            Receiver::new(params, 1)
                .receive_row(None)
                .judge(BTreeMap::new())
        };
        assert!(voting().verdict() == Verdict::NoRow);
        let ok = Some(complain(&[]));
        assert!(voting()
            .decide(&[ok.clone(), ok.clone(), ok.clone()])
            .is_err());
        assert!(voting()
            .decide(&[Some(Verdict::NoRow), ok.clone()])
            .is_err());
        assert!(matches!(
            voting().decide(&[Some(Verdict::NoRow), ok.clone(), ok.clone()]),
            Ok(Decision::Dispute(_))
        ));
        // With a row, a complaint that was lost on the way would turn into an acceptance.
        let owner = owner_of(3, &[7], None, 1);
        let complaining = Receiver::new(params, 1)
            .receive_row(Some(owner.row(1)))
            .judge(BTreeMap::new());
        assert!(complaining.verdict() == complain(&[2, 3]));
        assert!(complaining.decide(&[ok.clone(), ok.clone(), ok]).is_err());
    }

    /// Nothing about a pair of honest receivers is published, however the others complain.
    #[test]
    fn a_complaint_opens_only_pairs_of_the_complainer() {
        let owner = owner_of(5, &[7], None, 1);
        let verdicts: Vec<Option<Verdict>> = [
            complain(&[]),
            complain(&[]),
            complain(&[]),
            complain(&[1, 2]),
            complain(&[2]),
        ]
        .into_iter()
        .map(Some)
        .collect();
        let opened: Vec<(u64, u64)> = owner.answer(&verdicts).0.into_keys().collect();
        assert_eq!(opened, [(1, 4), (2, 4), (2, 5)]);
    }

    /// Random misbehaviour of random coalitions, including an owner outside the receivers.
    /// Whatever they do, an accepted sharing is consistent for all honest receivers, and the
    /// blame never falls on honest parties alone.
    #[test]
    fn random_adversaries_never_break_consistency_or_frame_an_honest_party() {
        use std::cell::RefCell;
        let (mut accepted, mut reported, mut convicted) = (0, 0, 0);
        for seed in 0..6000u64 {
            let rng = RefCell::new(InsecureTestRng::new(seed));
            let below = |k: u64| rng.borrow_mut().next_u64() % k;
            let n = 2 + below(6) as usize;
            let t = (n - 1) / 2;
            let mut corrupted = BTreeSet::new();
            let size = t - below(t as u64 + 1) as usize;
            while corrupted.len() < size {
                corrupted.insert(1 + below(n as u64));
            }
            let who = (below(2) == 0).then(|| 1 + below(n as u64));
            let bad_owner = match who {
                Some(o) => corrupted.contains(&o),
                None => below(2) == 0,
            };
            // How often a corrupted party deviates in a message.
            let rate = 1 + below(12);
            let deviate = || below(rate) == 0;
            let noise = |v: &mut Vec<Fp>| {
                let at = below(v.len() as u64) as usize;
                v[at] = v[at].add(Fp::new(1 + below(3)));
            };
            let owner = owner_of(n, &[70, 71], who, seed ^ 0xABCD);
            let bad = |x: u64| corrupted.contains(&x);
            let mut wire = Cheat {
                row: Some(Box::new(|_, mut m| {
                    if !bad_owner || !deviate() {
                        return Some(m);
                    }
                    match below(4) {
                        0 => return None,
                        1 => m.0[0].push(Fp::one()),
                        _ => noise(&mut m.0[1]),
                    }
                    Some(m)
                })),
                cross: Some(Box::new(|from, _, mut m| {
                    if bad(from) && deviate() {
                        if below(3) == 0 {
                            return None;
                        }
                        noise(&mut m.0);
                    }
                    Some(m)
                })),
                verdict: Some(Box::new(|from, m| {
                    if !bad(from) || m == Verdict::NoRow || !deviate() {
                        return Some(m);
                    }
                    match below(5) {
                        0 => None,
                        1 => Some(Verdict::NoRow),
                        2 => Some(complain(&[1 + below(n as u64)])),
                        _ => Some(complain(&[])),
                    }
                })),
                testimony: Some(Box::new(|from, mut m| {
                    if bad(from) && deviate() {
                        if below(6) == 0 {
                            return None;
                        }
                        for e in m.0.values_mut() {
                            match below(3) {
                                0 => noise(&mut e.held),
                                1 => e.received = Some(e.held.clone()),
                                _ => e.received = None,
                            }
                        }
                    }
                    Some(m)
                })),
                answer: Some(Box::new(|mut m| {
                    if bad_owner && deviate() {
                        if below(6) == 0 {
                            return None;
                        }
                        for v in m.0.values_mut() {
                            noise(v);
                        }
                    }
                    Some(m)
                })),
            };
            let outcome = play(&owner, &mut wire);
            drop(wire);
            match outcome {
                Ok(sharings) => {
                    accepted += 1;
                    for (sharing, secret) in sharings.iter().zip([70, 71]) {
                        let honest: Vec<Share> =
                            sharing.iter().filter(|s| !bad(s.x)).copied().collect();
                        let value = reconstruct_strict(&honest, t)
                            .unwrap_or_else(|e| panic!("seed {seed}: {e}"));
                        if !bad_owner {
                            assert_eq!(value, Fp::new(secret), "seed {seed}");
                        }
                    }
                }
                Err(Abort::Rejected(report)) => {
                    reported += 1;
                    let guilty = |p: &Party| match p {
                        Party::Owner => bad_owner,
                        Party::Receiver(x) => bad(*x),
                    };
                    assert!(
                        !report.disputed.is_empty() || !report.proved.is_empty(),
                        "seed {seed}: an abort must name somebody"
                    );
                    for (a, b) in &report.disputed {
                        assert!(guilty(a) || guilty(b), "seed {seed}: {report:?}");
                    }
                    assert!(report.proved.iter().all(guilty), "seed {seed}: {report:?}");
                    convicted += usize::from(!report.proved.is_empty());
                }
                Err(Abort::Protocol(e)) => panic!("seed {seed}: {e}"),
            }
        }
        // All three outcomes are really exercised.
        assert!(accepted > 500 && reported > 500 && convicted > 200);
    }

    /// Everything that `coalition` can receive when it follows the protocol up to the
    /// verdicts and then complains about everybody: its rows, the cross-checks, the honest
    /// receivers' evidence and the owner's answer.
    fn view(n: usize, coalition: &[u64], inputs: Vec<Fp>) -> Vec<Fp> {
        let params = VssParams::new(n, 1, None).unwrap();
        let (secret, coins) = inputs.split_first().unwrap();
        let mut rng = Scripted(Vec::from(coins).into_iter());
        let owner = Owner::new(params, &[*secret], &mut rng).unwrap();
        assert!(rng.0.next().is_none(), "the owner did not use all coins");
        let mut seen = Vec::new();
        for &i in coalition {
            seen.extend(owner.row(i).0.iter().flatten());
        }
        let checking: Vec<CheckingReceiver> = (1..=n as u64)
            .map(|i| Receiver::new(params, i).receive_row(Some(owner.row(i))))
            .collect();
        let verdicts: Vec<Option<Verdict>> = (1..=n as u64)
            .map(|i| {
                Some(if coalition.contains(&i) {
                    let others: Vec<u64> = (1..=n as u64).filter(|&j| j != i).collect();
                    complain(&others)
                } else {
                    complain(&[])
                })
            })
            .collect();
        seen.extend(owner.answer(&verdicts).0.values().flatten());
        for receiver in &checking {
            if coalition.contains(&receiver.index) {
                continue;
            }
            for &i in coalition {
                seen.extend(receiver.cross_check(i).unwrap().0.iter());
            }
        }
        for receiver in checking {
            if coalition.contains(&receiver.index) {
                continue;
            }
            let index = receiver.index;
            let inbox = (1..=n as u64)
                .filter(|&j| j != index)
                .map(|j| (j, CrossCheck(Zeroizing::new(owner.row(j).at(index)))))
                .collect();
            match receiver.judge(inbox).decide(&verdicts).unwrap() {
                Decision::Dispute(d) => {
                    for e in d.testify().0.into_values() {
                        seen.extend(e.held);
                        seen.extend(e.received.unwrap());
                    }
                }
                Decision::Accept(_) => panic!("there were complaints"),
            }
        }
        seen
    }

    /// Exact secrecy. The view is `s·a + M·c` for uniform coins `c`. Its distribution is
    /// uniform on a coset of the column space of `M`, and it is the same for every `s` if
    /// and only if `a` is in that space. That holds for every coalition of `t` receivers and
    /// for none of `t + 1`.
    #[test]
    fn t_receivers_see_the_same_distribution_for_every_secret() {
        for n in 3..=6 {
            let t = (n - 1) / 2;
            let coins = (t + 1) * (t + 2) / 2 - 1;
            for (size, hidden) in [(t, true), (t + 1, false)] {
                for coalition in subsets(n, size) {
                    let whole = matrix(1 + coins, |x| view(n, &coalition, x));
                    let random: Vec<Vec<Fp>> = whole.iter().map(|r| r[1..].to_vec()).collect();
                    assert_eq!(
                        rank(random) == rank(whole),
                        hidden,
                        "n = {n}, coalition {coalition:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn parameters_out_of_range_are_refused() {
        assert!(VssParams::new(1, 1, None).is_err());
        assert!(VssParams::new(MAX_VSS_PARTIES + 1, 1, None).is_err());
        assert!(VssParams::new(MAX_VSS_PARTIES, 1, None).is_ok());
        assert!(VssParams::new(3, 1, Some(0)).is_err());
        for n in [2, 3, MAX_VSS_PARTIES] {
            let most = VssParams::max_values(n);
            assert!(most >= 1024 && VssParams::new(n, most, None).is_ok());
            assert!(VssParams::new(n, most + 1, None).is_err());
        }
        assert!(VssParams::new(3, 1, Some(4)).is_err());
        let params = VssParams::new(3, 2, None).unwrap();
        assert!(Owner::new(params, &[Fp::one()], &mut InsecureTestRng::new(1)).is_err());
    }
}
