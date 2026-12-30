// #3533, #6116. Design in research/mpc-distributed-randomness-design.md §3 and §4a.
//! Checked sharing of an owner's values with a symmetric bivariate polynomial.
//!
//! The `n` receivers have points `1..=n` and threshold `t = ⌊(n − 1)/2⌋`. For each secret
//! `s` the owner draws a symmetric `F(x, y)` of degree at most `t` in each variable with
//! `F(0, 0) = s`. Receiver `i` will use `f_i(0)` as its share, where `f_i(y) = F(i, y)`.
//!
//! 1. The owner broadcasts one salted commitment per pair `i < j`, covering `F(i, j)`
//!    for **all** the values. It sends each receiver its rows of coefficients and just
//!    the salts for its own pairs over a private channel.
//! 2. Each receiver broadcasts acceptance if it got exactly `t + 1` coefficients per
//!    value and every `f_i(j)` opens the corresponding commitment. Otherwise it broadcasts
//!    a complaint with no details.
//! 3. Only for one to `t` complaints, the owner broadcasts the complainants' rows and
//!    salts. Everyone repeats the check. Each complainant takes the published row.
//!
//! A missing or wrongly sized commitment list, more than `t` complaints, or a missing
//! or invalid answer implicates the owner. A silent receiver is named separately and
//! gets no answer. A single corrupted receiver can stop an honest owner's sharing only
//! by withholding its verdict. [`run`] is the only place the simulated parties meet.
//!
//! ## Assumptions and guarantees
//!
//! Rounds are synchronous, with private authenticated channels and authenticated
//! broadcast. At most `t` receivers are corrupted. An outside owner may also be corrupt.
//! Secrecy and consistency rely on SHA-256 as a random oracle for hiding and binding.
//! The rest of the argument is information-theoretic given fresh randomness.
//!
//! Binding makes the honest rows agree at every pair. Interpolating any `t + 1` of them
//! fixes one symmetric `F`, and each further honest row agrees with it at `t + 1` points.
//! With an honest owner, `t` rows leave the secret free and the other commitments hide
//! their openings. Only corrupted receivers can complain then, and they already have
//! every row and salt that gets published. An honest complaint implies owner deviation.
//!
//! Feldman and Pedersen commitments would need a group of order `p = 2^61 − 1`, too
//! small for discrete-log security, or proofs linking a larger group to this field.
//! Salted hashes avoid that machinery while introducing the assumption above.
//!
//! This checks neither the choice of input nor later uses of a share. The simulation
//! runs in one process and has had no external review (sq-qhy4).

use crate::field::Fp;
use crate::partial::MpcError;
use crate::rng::MpcRng;
use crate::shamir::{eval_poly, Share};
use sha2::{Digest, Sha256};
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
    /// index the caller does not know. Used in the commitment and for attribution.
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

    /// Bound the coefficient matrices and the private rows held in this process.
    pub(crate) fn max_values(n: usize) -> usize {
        MAX_VSS_MESSAGES / (n * n)
    }

    fn receivers(&self) -> std::ops::RangeInclusive<u64> {
        1..=self.n as u64
    }

    fn peers(self, i: u64) -> impl Iterator<Item = u64> {
        self.receivers().filter(move |&j| j != i)
    }

    fn pair_count(self) -> usize {
        self.n * (self.n - 1) / 2
    }

    /// In order of the larger point, then the smaller one.
    fn pairs(self) -> impl Iterator<Item = (u64, u64)> {
        (2..=self.n as u64).flat_map(|j| (1..j).map(move |i| (i, j)))
    }
}

/// There are `1 + … + (b − 2)` pairs before column `b`.
fn pair_index(i: u64, j: u64) -> usize {
    let (a, b) = (i.min(j), i.max(j));
    ((b - 2) * (b - 1) / 2 + a - 1) as usize
}

/// One fresh seed per sharing. The raw words come from a separate call from the
/// coefficient draws, which the exact distribution tests script as field elements.
fn pair_salts(params: VssParams, rng: &mut dyn MpcRng) -> Zeroizing<Vec<[u8; 32]>> {
    let mut seed = Zeroizing::new([0u8; 32]);
    for word in seed.chunks_exact_mut(8) {
        word.copy_from_slice(&rng.next_u64().to_be_bytes());
    }
    let mut salts = Zeroizing::new(Vec::with_capacity(params.pair_count()));
    for (i, j) in params.pairs() {
        let mut h = Sha256::new();
        h.update(b"sparq-mpc/vss/salt/v1");
        h.update(seed.as_slice());
        h.update(i.to_be_bytes());
        h.update(j.to_be_bytes());
        salts.push(h.finalize().into());
    }
    salts
}

/// Owner broadcast, one digest in each position of [`VssParams::pairs`].
pub(crate) struct Commitments(Vec<[u8; 32]>);

/// Private to receiver `i`. Coefficients start at the constant term and salts
/// follow the other receivers in increasing order.
pub(crate) struct Row {
    coefficients: Zeroizing<Vec<Vec<Fp>>>,
    salts: Zeroizing<Vec<[u8; 32]>>,
}

impl Row {
    /// Both endpoints hash the same ordered pair. All integers and field elements
    /// are eight bytes, big endian. Point zero stands for an outside owner.
    fn commitment(&self, params: VssParams, i: u64, j: u64, salt: &[u8; 32]) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"sparq-mpc/vss/commitment/v1");
        for word in [
            params.n as u64,
            params.t as u64,
            params.values as u64,
            params.owner.unwrap_or(0),
            i.min(j),
            i.max(j),
        ] {
            h.update(word.to_be_bytes());
        }
        h.update(salt);
        for polynomial in self.coefficients.iter() {
            h.update(eval_poly(polynomial, Fp::new(j)).value().to_be_bytes());
        }
        h.finalize().into()
    }

    /// The same check on a private row and a published answer.
    fn verifies(&self, params: VssParams, i: u64, commitments: &Commitments) -> bool {
        self.coefficients.len() == params.values
            && self.coefficients.iter().all(|p| p.len() == params.t + 1)
            && self.salts.len() == params.n - 1
            && params.peers(i).zip(self.salts.iter()).all(|(j, salt)| {
                self.commitment(params, i, j, salt) == commitments.0[pair_index(i, j)]
            })
    }
}

/// Each receiver broadcasts just one bit.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Accept,
    Complain,
}

/// The owner's broadcast for one complainant.
pub(crate) struct PublishedRow(Row);

/// The party that shares values it holds.
pub(crate) struct Owner {
    params: VssParams,
    /// One symmetric `(t + 1) × (t + 1)` coefficient matrix for each value, row by row.
    matrices: Zeroizing<Vec<Vec<Fp>>>,
    salts: Zeroizing<Vec<[u8; 32]>>,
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
        let salts = pair_salts(params, rng);
        Ok(Owner {
            params,
            matrices,
            salts,
        })
    }

    fn row(&self, to: u64) -> Row {
        let k = self.params.t + 1;
        let x = Fp::new(to);
        let coefficients = self
            .matrices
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
            .collect();
        let salts = self
            .params
            .peers(to)
            .map(|j| self.salts[pair_index(to, j)])
            .collect();
        Row {
            coefficients: Zeroizing::new(coefficients),
            salts: Zeroizing::new(salts),
        }
    }

    /// Round 1. Commit once per pair using the smaller endpoint's row.
    fn commit_and_send(&self) -> (Commitments, Vec<Row>) {
        let rows: Vec<_> = self.params.receivers().map(|i| self.row(i)).collect();
        let commitments = self
            .params
            .pairs()
            .zip(self.salts.iter())
            .map(|((i, j), salt)| rows[i as usize - 1].commitment(self.params, i, j, salt))
            .collect();
        (Commitments(commitments), rows)
    }

    /// Round 3. Decide the limit before preparing even the first public row.
    fn answer(&self, broadcasts: &Broadcasts) -> Vec<(u64, PublishedRow)> {
        if broadcasts.commitments.is_none() || broadcasts.complaints.len() > self.params.t {
            return Vec::new();
        }
        broadcasts
            .complaints
            .iter()
            .map(|&i| (i, PublishedRow(self.row(i))))
            .collect()
    }
}

/// Public messages. Only a complete list of commitments is admitted. Answers are
/// indexed by receiver so a silent receiver can never be mistaken for a complainant.
struct Broadcasts {
    commitments: Option<Commitments>,
    complaints: Vec<u64>,
    silent: Vec<u64>,
    answers: Vec<Option<PublishedRow>>,
}

impl Broadcasts {
    fn owner_fault(&self, params: VssParams) -> Option<&'static str> {
        let Some(commitments) = &self.commitments else {
            return Some("missing or wrongly sized commitment list");
        };
        if self.complaints.len() > params.t {
            return Some("more than t complaints");
        }
        for &i in &self.complaints {
            let Some(answer) = &self.answers[i as usize - 1] else {
                return Some("missing published row");
            };
            if !answer.0.verifies(params, i, commitments) {
                return Some("invalid published row");
            }
        }
        None
    }

    /// All receivers can decide from the broadcasts alone. An owner who also
    /// withheld its verdict appears only once, before the other silent receivers.
    fn check(&self, params: VssParams) -> Result<(), MpcError> {
        let mut cheaters = Vec::new();
        let mut reasons = Vec::new();
        if let Some(fault) = self.owner_fault(params) {
            let owner = match params.owner {
                Some(i) => {
                    cheaters.push(i);
                    format!("party {i}")
                }
                None => "the owner".to_owned(),
            };
            reasons.push(format!("{owner} ({fault})"));
        }
        for &i in &self.silent {
            if !cheaters.contains(&i) {
                cheaters.push(i);
                reasons.push(format!("party {i} (no verdict)"));
            } else {
                reasons[0].push_str(" and no verdict");
            }
        }
        if reasons.is_empty() {
            Ok(())
        } else {
            Err(MpcError::Tampered {
                detail: format!("verifiable sharing rejected due to {}", reasons.join(", ")),
                cheaters,
            })
        }
    }
}

struct Receiver {
    params: VssParams,
    index: u64,
    row: Option<Row>,
}

impl Receiver {
    /// Round 2. A complaint says nothing about which check failed.
    fn verdict(&self, commitments: Option<&Commitments>) -> Verdict {
        match (&self.row, commitments) {
            (Some(row), Some(c)) if row.verifies(self.params, self.index, c) => Verdict::Accept,
            _ => Verdict::Complain,
        }
    }

    /// Check every public answer and take the published row in preference to the
    /// private one. The owner never needs to know which private checks failed.
    fn finish(&self, broadcasts: &Broadcasts) -> Result<Vec<Share>, MpcError> {
        broadcasts.check(self.params)?;
        let row = broadcasts.answers[self.index as usize - 1]
            .as_ref()
            .map(|answer| &answer.0)
            .or(self.row.as_ref());
        Ok((0..self.params.values)
            .map(|k| {
                // Only a corrupt receiver could have accepted without a constant term.
                // It can choose its own share. Use zero for that local choice.
                let y = row
                    .and_then(|r| r.coefficients.get(k))
                    .and_then(|p| p.first())
                    .copied()
                    .unwrap_or_else(Fp::zero);
                Share { x: self.index, y }
            })
            .collect())
    }
}

/// Each broadcast passes through once. A missing message is `None`.
pub(crate) trait Wire {
    fn commitments(&mut self, message: Commitments) -> Option<Commitments> {
        Some(message)
    }
    fn row(&mut self, _to: u64, message: Row) -> Option<Row> {
        Some(message)
    }
    fn verdict(&mut self, _from: u64, message: Verdict) -> Option<Verdict> {
        Some(message)
    }
    fn answer(&mut self, _for_receiver: u64, message: PublishedRow) -> Option<PublishedRow> {
        Some(message)
    }
}

/// The honest channels deliver each message unchanged.
pub(crate) struct IdealWire;

impl Wire for IdealWire {}

/// Play one sharing. Only this function sees all the parties' private states.
pub(crate) fn run(owner: &Owner, wire: &mut dyn Wire) -> Result<Vec<Vec<Share>>, MpcError> {
    let params = owner.params;
    let (commitments, rows) = owner.commit_and_send();
    let commitments = wire
        .commitments(commitments)
        .filter(|c| c.0.len() == params.pair_count());
    let receivers: Vec<_> = params
        .receivers()
        .zip(rows)
        .map(|(index, row)| Receiver {
            params,
            index,
            row: wire.row(index, row),
        })
        .collect();

    let mut broadcasts = Broadcasts {
        commitments,
        complaints: Vec::new(),
        silent: Vec::new(),
        answers: params.receivers().map(|_| None).collect(),
    };
    for receiver in &receivers {
        let i = receiver.index;
        match wire.verdict(i, receiver.verdict(broadcasts.commitments.as_ref())) {
            Some(Verdict::Accept) => {}
            Some(Verdict::Complain) => broadcasts.complaints.push(i),
            None => broadcasts.silent.push(i),
        }
    }

    for (i, answer) in owner.answer(&broadcasts) {
        broadcasts.answers[i as usize - 1] = wire.answer(i, answer);
    }
    let mut sharings = vec![Vec::with_capacity(params.n); params.values];
    for receiver in receivers {
        for (sharing, share) in sharings.iter_mut().zip(receiver.finish(&broadcasts)?) {
            sharing.push(share);
        }
    }
    Ok(sharings)
}

/// Exact statements about the linear field elements in receivers' rows. Salts and
/// hashes of unopened pairs are outside this statement. Hiding there relies on SHA-256.
#[cfg(test)]
pub(crate) mod exact {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Script just the field draws. A salt seed consumes no coefficients.
    pub(crate) struct Scripted(pub(crate) std::vec::IntoIter<Fp>);

    impl MpcRng for Scripted {
        fn next_u64(&mut self) -> u64 {
            0
        }

        fn next_fp(&mut self) -> Fp {
            self.0.next().unwrap_or_else(Fp::zero)
        }
    }

    /// The coefficients received by members of `corrupted`.
    pub(crate) struct Recorder {
        pub(crate) corrupted: Vec<u64>,
        pub(crate) seen: Rc<RefCell<Vec<Fp>>>,
    }

    impl Wire for Recorder {
        fn row(&mut self, to: u64, message: Row) -> Option<Row> {
            if self.corrupted.contains(&to) {
                self.seen
                    .borrow_mut()
                    .extend(message.coefficients.iter().flatten());
            }
            Some(message)
        }
    }

    /// The receiver's share of the first value.
    pub(crate) fn first_share(row: &Row) -> Fp {
        row.coefficients[0][0]
    }

    /// What one corrupted owner or receiver does wrong in one sharing.
    #[derive(Clone, Copy, Debug)]
    pub(crate) enum Deviation {
        /// The owner sends this receiver a row that does not fit its commitments.
        WrongRow(u64),
        /// The owner sends this receiver polynomials of a higher degree.
        LongRow(u64),
        /// The owner sends this receiver nothing.
        NoRow(u64),
        /// The owner sends this receiver a wrong salt.
        WrongSalt(u64),
        /// This receiver complains without a reason.
        Complaint(u64),
        /// The owner broadcasts no commitments.
        NoCommitments,
        /// The owner broadcasts a wrong commitment for the first pair.
        WrongCommitment,
        /// The owner sends this receiver nothing and does not answer its complaint.
        NoAnswer(u64),
        /// The owner sends this receiver a wrong row and publishes the same one.
        WrongAnswer(u64),
        /// This receiver broadcasts no verdict.
        NoVerdict(u64),
    }

    impl Deviation {
        /// The owner's answer makes up for these, and the sharing is accepted.
        pub(crate) fn is_repaired(self) -> bool {
            use Deviation::*;
            matches!(
                self,
                WrongRow(_) | LongRow(_) | NoRow(_) | WrongSalt(_) | Complaint(_)
            )
        }
    }

    pub(crate) fn shift(row: &mut Row) {
        for p in row.coefficients.iter_mut() {
            p[0] = p[0].add(Fp::one());
        }
    }

    impl Wire for Deviation {
        fn commitments(&mut self, mut message: Commitments) -> Option<Commitments> {
            match self {
                Deviation::NoCommitments => return None,
                Deviation::WrongCommitment => message.0[0][0] ^= 1,
                _ => {}
            }
            Some(message)
        }

        fn row(&mut self, to: u64, mut message: Row) -> Option<Row> {
            match *self {
                Deviation::WrongRow(x) | Deviation::WrongAnswer(x) if x == to => {
                    shift(&mut message)
                }
                Deviation::LongRow(x) if x == to => {
                    let longer = message.coefficients.iter_mut();
                    longer.for_each(|p| p.push(Fp::one()));
                }
                Deviation::NoRow(x) | Deviation::NoAnswer(x) if x == to => return None,
                Deviation::WrongSalt(x) if x == to => message.salts[0][0] ^= 1,
                _ => {}
            }
            Some(message)
        }

        fn verdict(&mut self, from: u64, message: Verdict) -> Option<Verdict> {
            match *self {
                Deviation::Complaint(x) if x == from => Some(Verdict::Complain),
                Deviation::NoVerdict(x) if x == from => None,
                _ => Some(message),
            }
        }

        fn answer(&mut self, to: u64, mut message: PublishedRow) -> Option<PublishedRow> {
            match *self {
                Deviation::NoAnswer(x) if x == to => return None,
                Deviation::WrongAnswer(x) if x == to => shift(&mut message.0),
                _ => {}
            }
            Some(message)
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
    use super::exact::{matrix, rank, shift, subsets, Deviation, Recorder, Scripted};
    use super::*;
    use crate::rng::InsecureTestRng;
    use crate::robust::reconstruct_strict;
    use std::collections::BTreeSet;

    fn owner_of(n: usize, secrets: &[u64], who: Option<u64>, seed: u64) -> Owner {
        let params = VssParams::new(n, secrets.len(), who).unwrap();
        let secrets: Vec<Fp> = secrets.iter().map(|&s| Fp::new(s)).collect();
        Owner::new(params, &secrets, &mut InsecureTestRng::new(seed)).unwrap()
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

    /// One seed for the whole sharing, drawn separately from the coefficients.
    #[test]
    fn the_owner_commits_to_every_value_at_both_endpoints() {
        struct Draws {
            raw: u64,
            field: u64,
        }
        impl MpcRng for Draws {
            fn next_u64(&mut self) -> u64 {
                self.raw += 1;
                self.raw
            }
            fn next_fp(&mut self) -> Fp {
                self.field += 1;
                Fp::new(self.field)
            }
        }

        let params = VssParams::new(3, 2, Some(2)).unwrap();
        let mut draws = Draws { raw: 0, field: 1 };
        let owner = Owner::new(params, &[Fp::new(7), Fp::new(11)], &mut draws).unwrap();
        assert_eq!((draws.raw, draws.field), (4, 5));
        let (commitments, rows) = owner.commit_and_send();
        assert_eq!(commitments.0.len(), 3);
        assert!(rows.iter().all(|row| row.salts.len() == 2));
        // Pair (2, 3) uses the last salt at each endpoint, with seed words 1..=4.
        // The polynomials 7 + 2(x+y) + 3xy and 11 + 4(x+y) + 5xy give 35 and 61.
        let hex = |word: &[u8; 32]| word.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(rows[1].salts[1], rows[2].salts[1]);
        assert_eq!(
            hex(&rows[1].salts[1]),
            "2bc9fcc2f3240ca7b7e5df5dc11175ad7f11a2e71c0901a101a534bf10c5fb3b"
        );
        assert_eq!(
            hex(&commitments.0[2]),
            "9622b5a731993db60726042d119c0c8130a1022ff3d26abf3b6a2c4a352738a3"
        );
    }

    /// The degree is `t` and not less: `t` shares do not fix the value.
    #[test]
    fn the_sharing_has_full_degree() {
        for n in [3, 5, 7] {
            let sharing = &run(&owner_of(n, &[9], None, 3), &mut IdealWire).unwrap()[0];
            assert!(reconstruct_strict(sharing, (n - 1) / 2 - 1).is_err());
        }
    }

    /// The field elements known to this coalition. With an honest owner, any
    /// published rows only repeat rows the coalition already received.
    fn view(n: usize, coalition: &[u64], inputs: Vec<Fp>) -> Vec<Fp> {
        let params = VssParams::new(n, 1, None).unwrap();
        let (secret, coins) = inputs.split_first().unwrap();
        let mut rng = Scripted(Vec::from(coins).into_iter());
        let owner = Owner::new(params, &[*secret], &mut rng).unwrap();
        assert!(rng.0.next().is_none(), "the owner did not use all coins");
        let mut recorder = Recorder {
            corrupted: coalition.to_vec(),
            seen: Default::default(),
        };
        run(&owner, &mut recorder).unwrap();
        let seen = recorder.seen.take();
        assert_eq!(seen.len(), coalition.len() * (params.t + 1));
        seen
    }

    /// Exact secrecy of the row coefficients. The view is `s·a + M·c` for uniform coins `c`. Its distribution is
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

    /// Several corrupted parties at once. Each function replaces the messages of one kind.
    struct Cheat<'a> {
        commitments: Box<dyn FnMut(Commitments) -> Option<Commitments> + 'a>,
        row: Box<dyn FnMut(u64, Row) -> Option<Row> + 'a>,
        verdict: Box<dyn FnMut(u64, Verdict) -> Option<Verdict> + 'a>,
        answer: Box<dyn FnMut(u64, PublishedRow) -> Option<PublishedRow> + 'a>,
        /// The receivers whose rows the owner published.
        published: Vec<u64>,
    }

    impl Default for Cheat<'_> {
        fn default() -> Self {
            Cheat {
                commitments: Box::new(Some),
                row: Box::new(|_, m| Some(m)),
                verdict: Box::new(|_, m| Some(m)),
                answer: Box::new(|_, m| Some(m)),
                published: Vec::new(),
            }
        }
    }

    impl Wire for Cheat<'_> {
        fn commitments(&mut self, message: Commitments) -> Option<Commitments> {
            (self.commitments)(message)
        }
        fn row(&mut self, to: u64, message: Row) -> Option<Row> {
            (self.row)(to, message)
        }
        fn verdict(&mut self, from: u64, message: Verdict) -> Option<Verdict> {
            (self.verdict)(from, message)
        }
        fn answer(&mut self, to: u64, message: PublishedRow) -> Option<PublishedRow> {
            self.published.push(to);
            (self.answer)(to, message)
        }
    }

    /// The text of the abort and the parties that it names.
    fn rejected(owner: &Owner, wire: &mut dyn Wire) -> (String, Vec<u64>) {
        match run(owner, wire) {
            Err(MpcError::Tampered { detail, cheaters }) => (detail, cheaters),
            other => panic!("expected a rejected sharing, got {other:?}"),
        }
    }

    /// Up to `t` complaints are answered, with or without a reason. Every receiver then has
    /// the same share as in an honest run, and only the rows of the complainers are public.
    #[test]
    fn complaints_are_answered_and_the_shares_stay_the_same() {
        for n in 3..=7 {
            let owner = owner_of(n, &[42, 7], Some(1), 5);
            let honest = run(&owner, &mut IdealWire).unwrap();
            for size in 1..=(n - 1) / 2 {
                for who in subsets(n, size) {
                    let bad = |x: u64| who.contains(&x);
                    for kind in 0..5 {
                        let mut wire = Cheat {
                            row: Box::new(|to, mut m| {
                                match kind {
                                    0 if bad(to) => shift(&mut m),
                                    1 if bad(to) => m.coefficients[1].push(Fp::zero()),
                                    2 if bad(to) => return None,
                                    3 if bad(to) => m.salts[0][31] ^= 1,
                                    _ => {}
                                }
                                Some(m)
                            }),
                            verdict: Box::new(|from, m| {
                                Some(if kind == 4 && bad(from) {
                                    Verdict::Complain
                                } else {
                                    m
                                })
                            }),
                            ..Default::default()
                        };
                        let shares = run(&owner, &mut wire).unwrap();
                        assert_eq!(shares, honest, "n = {n}, {who:?}, kind {kind}");
                        assert_eq!(wire.published, who);
                    }
                }
            }
        }
    }

    /// With more than `t` complaints one comes from an honest receiver. The owner is named,
    /// and no row becomes public, because `t + 1` rows would show the secret.
    #[test]
    fn more_than_t_complaints_name_the_owner_and_publish_nothing() {
        for n in 2..=7 {
            for who in subsets(n, (n - 1) / 2 + 1) {
                for owner in [Some(2), None] {
                    let mut wire = Cheat {
                        verdict: Box::new(|from, m| {
                            Some(if who.contains(&from) {
                                Verdict::Complain
                            } else {
                                m
                            })
                        }),
                        ..Default::default()
                    };
                    let (text, named) = rejected(&owner_of(n, &[1], owner, 6), &mut wire);
                    assert!(text.contains("more than t complaints"), "{text}");
                    assert_eq!(named, Vec::from_iter(owner));
                    assert!(wire.published.is_empty());
                }
            }
        }
    }

    #[test]
    fn a_wrong_list_of_commitments_names_the_owner() {
        type Change = fn(Commitments) -> Option<Commitments>;
        let missing: Change = |_| None;
        let short: Change = |mut c| c.0.pop().map(|_| c);
        let long: Change = |mut c| {
            c.0.push([0; 32]);
            Some(c)
        };
        for change in [missing, short, long] {
            let mut wire = Cheat {
                commitments: Box::new(change),
                ..Default::default()
            };
            let (text, named) = rejected(&owner_of(5, &[1], Some(3), 7), &mut wire);
            assert!(text.contains("commitment list"), "{text}");
            assert_eq!(named, [3]);
            assert!(wire.published.is_empty());
        }
        // One wrong commitment: both receivers of the pair complain, and no answer opens it.
        for n in 3..=6 {
            let owner = owner_of(n, &[1], Some(3), 7);
            assert_eq!(rejected(&owner, &mut Deviation::WrongCommitment).1, [3]);
        }
    }

    /// Rows and commitments that agree everywhere, but with polynomials of a higher degree or
    /// with one value too few. Every honest receiver sees that in its own row.
    #[test]
    fn a_consistent_sharing_of_another_shape_names_the_owner() {
        let params = VssParams::new(5, 2, Some(3)).unwrap();
        let higher = VssParams { t: 3, ..params };
        let higher = Owner::new(higher, &[Fp::one(); 2], &mut InsecureTestRng::new(1)).unwrap();
        let mut fewer = owner_of(5, &[1, 2], Some(3), 1);
        fewer.matrices.pop();
        for other in [higher, fewer] {
            let list = params
                .pairs()
                .zip(other.salts.iter())
                .map(|((i, j), salt)| other.row(i).commitment(params, i, j, salt))
                .collect();
            let mut list = Some(Commitments(list));
            let mut wire = Cheat {
                commitments: Box::new(|_| list.take()),
                row: Box::new(|to, _| Some(other.row(to))),
                ..Default::default()
            };
            let owner = owner_of(5, &[1, 2], Some(3), 1);
            let (text, named) = rejected(&owner, &mut wire);
            assert!(text.contains("more than t complaints"), "{text}");
            assert_eq!(named, [3]);
        }
    }

    /// The published row goes through the same check as a private one.
    #[test]
    fn a_missing_or_wrong_answer_names_the_owner() {
        type Change = fn(PublishedRow) -> Option<PublishedRow>;
        let missing: Change = |_| None;
        let shifted: Change = |mut a| {
            shift(&mut a.0);
            Some(a)
        };
        let second_value: Change = |mut a| {
            a.0.coefficients[1][2] = a.0.coefficients[1][2].add(Fp::one());
            Some(a)
        };
        let longer: Change = |mut a| {
            a.0.coefficients[0].push(Fp::zero());
            Some(a)
        };
        let fewer_values: Change = |mut a| a.0.coefficients.pop().map(|_| a);
        let wrong_salt: Change = |mut a| {
            a.0.salts[3][0] ^= 1;
            Some(a)
        };
        let fewer_salts: Change = |mut a| a.0.salts.pop().map(|_| a);
        for (i, change) in [
            missing,
            shifted,
            second_value,
            longer,
            fewer_values,
            wrong_salt,
            fewer_salts,
        ]
        .into_iter()
        .enumerate()
        {
            for owner in [Some(2), None] {
                let mut wire = Cheat {
                    verdict: Box::new(|from, m| {
                        Some(if from == 4 { Verdict::Complain } else { m })
                    }),
                    answer: Box::new(move |_, a| change(a)),
                    ..Default::default()
                };
                let (text, named) = rejected(&owner_of(5, &[1, 2], owner, 8), &mut wire);
                assert!(text.contains("published row"), "change {i}: {text}");
                assert_eq!(named, Vec::from_iter(owner), "change {i}");
                assert_eq!(wire.published, [4]);
            }
        }
        // The answer to one receiver is no answer to another one.
        let owner = owner_of(5, &[1, 2], Some(2), 8);
        let mut wire = Cheat {
            verdict: Box::new(|from, m| Some(if from == 4 { Verdict::Complain } else { m })),
            answer: Box::new(|_, _| Some(PublishedRow(owner.row(5)))),
            ..Default::default()
        };
        assert_eq!(rejected(&owner, &mut wire).1, [2]);
    }

    /// Silence is no complaint: the row of a silent receiver stays private.
    #[test]
    fn a_silent_receiver_is_named_and_its_row_is_not_published() {
        let owner = owner_of(5, &[1], Some(2), 9);
        let mut wire = Cheat {
            verdict: Box::new(|from, m| match from {
                3 => None,
                4 => Some(Verdict::Complain),
                _ => Some(m),
            }),
            ..Default::default()
        };
        assert_eq!(rejected(&owner, &mut wire).1, [3]);
        assert_eq!(wire.published, [4]);

        // The owner is at fault as well. It comes first, and once if it is itself silent.
        let mut wire = Cheat {
            commitments: Box::new(|_| None),
            verdict: Box::new(|from, m| (from > 3).then_some(m)),
            ..Default::default()
        };
        assert_eq!(rejected(&owner, &mut wire).1, [2, 1, 3]);
        assert!(wire.published.is_empty());
    }

    /// Random corrupted parties, with or without the owner. Whatever they send: accepted
    /// shares of honest receivers lie on one polynomial, an abort names somebody and only
    /// corrupted parties, and without the owner they stop the sharing only by silence.
    #[test]
    fn random_adversaries_break_no_guarantee() {
        let mut rng = InsecureTestRng::new(77);
        let (mut accepted, mut stopped) = (0, 0);
        for round in 0..4000u64 {
            let n = 3 + (rng.next_u64() % 5) as usize;
            let t = (n - 1) / 2;
            let mut corrupted = BTreeSet::new();
            while corrupted.len() < t {
                corrupted.insert(1 + rng.next_u64() % n as u64);
            }
            let sharer = match rng.next_u64() % 3 {
                0 => corrupted.first().copied(),
                1 => None,
                _ => (1..=n as u64).find(|i| !corrupted.contains(i)),
            };
            // An owner that is no receiver is corrupted in half of the rounds.
            let bad_owner = match sharer {
                Some(i) => corrupted.contains(&i),
                None => round % 2 == 0,
            };
            let owner = owner_of(n, &[9, 10], sharer, round);
            let choices: Vec<u64> = (0..64).map(|_| rng.next_u64()).collect();
            let mut next = choices.iter().copied().cycle();
            let mut draw = move |sides: u64| next.next().unwrap() % sides;
            let (mut draw_row, mut draw_verdict, mut draw_answer) =
                (draw.clone(), draw.clone(), draw.clone());
            draw_row(2);
            draw_answer(7);
            let bad = corrupted.clone();
            let silent = std::cell::Cell::new(false);
            fn damage(row: &mut Row, how: u64) {
                match how {
                    0 => shift(row),
                    1 => row.coefficients[0].push(Fp::one()),
                    2 => row.salts[0][0] ^= 1,
                    3 => {
                        row.coefficients.pop();
                    }
                    _ => {}
                }
            }
            let mut wire = Cheat {
                commitments: Box::new(move |mut m| {
                    if bad_owner && draw(3) == 0 {
                        let at = draw(m.0.len() as u64) as usize;
                        m.0[at][0] ^= 1;
                    }
                    Some(m)
                }),
                row: Box::new(move |_, mut m| {
                    if bad_owner {
                        match draw_row(12) {
                            11 => return None,
                            how => damage(&mut m, how),
                        }
                    }
                    Some(m)
                }),
                verdict: Box::new(|from, m| match (bad.contains(&from), draw_verdict(8)) {
                    (true, 0) => {
                        silent.set(true);
                        None
                    }
                    (true, 1..=3) => Some(Verdict::Complain),
                    (true, 4..=6) => Some(Verdict::Accept),
                    _ => Some(m),
                }),
                answer: Box::new(move |_, mut m| {
                    if bad_owner {
                        match draw_answer(20) {
                            19 => return None,
                            how => damage(&mut m.0, how),
                        }
                    }
                    Some(m)
                }),
                published: Vec::new(),
            };
            let result = run(&owner, &mut wire);
            assert!(wire.published.len() <= t);
            match result {
                Ok(sharings) => {
                    accepted += 1;
                    for (sharing, secret) in sharings.iter().zip([9, 10]) {
                        let honest: Vec<Share> = sharing
                            .iter()
                            .filter(|s| !corrupted.contains(&s.x))
                            .copied()
                            .collect();
                        let value = reconstruct_strict(&honest, t).unwrap();
                        assert!(bad_owner || value == Fp::new(secret));
                    }
                }
                Err(MpcError::Tampered { detail, cheaters }) => {
                    stopped += 1;
                    let named: BTreeSet<u64> = cheaters.iter().copied().collect();
                    assert!(named.is_subset(&corrupted), "{detail}");
                    assert!(
                        !named.is_empty() || detail.contains("the owner"),
                        "{detail}"
                    );
                    assert!(bad_owner || silent.get(), "{detail}");
                }
                Err(other) => panic!("{other:?}"),
            }
        }
        assert!(accepted > 500 && stopped > 500, "{accepted} {stopped}");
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
