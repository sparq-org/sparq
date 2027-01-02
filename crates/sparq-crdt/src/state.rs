//! The replicated value: an add-wins set of quads (`CRDT-STATE-1`), its join
//! (`CRDT-JOIN-1`), and the origin-side compilation of local edits
//! (`CRDT-MUT-1..3`).
//!
//! A quad is visible while at least one *live* dot asserts it. The causal
//! context holds every dot ever observed, live or removed, so it is what stops
//! a delayed add from reviving a removed quad: there are no tombstones.

use crate::envelope::{Admission, DeltaEnvelope, DottedAdd, Limits, ObservedRemove};
use crate::id::{next_after, Dot, EnvelopeId};
use crate::journal::Snapshot;
use crate::quad::CanonicalQuad;
use crate::summary::CausalSummary;
use crate::CrdtError;
use std::collections::{BTreeMap, BTreeSet};

/// The live dot store plus causal context of one replicated dataset.
///
/// Every reachable value satisfies `CRDT-STATE-1`: live dots are in the
/// context, each asserts one quad, and no quad has an empty dot set. `==`
/// compares the live store and the *denoted* context.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DatasetState {
    store: BTreeMap<CanonicalQuad, BTreeSet<Dot>>,
    /// The inverse of `store`.
    live: BTreeMap<Dot, CanonicalQuad>,
    context: CausalSummary,
}

/// Local edits compiled against one observed [`DatasetState`], ready for
/// [`crate::Replica::commit`] or [`LocalDelta::seal`]. Dots and the journal
/// sequence are allocated only there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalDelta {
    pub(crate) basis: CausalSummary,
    pub(crate) adds: BTreeSet<CanonicalQuad>,
    pub(crate) removes: Vec<ObservedRemove>,
}

impl LocalDelta {
    /// True iff committing would change nothing and only record that the
    /// request ran.
    pub fn is_empty(&self) -> bool {
        self.adds.is_empty() && self.removes.is_empty()
    }

    /// Builds the envelope that carries this edit as `id`, and checks that peers
    /// with the same `limits` accept it. It changes nothing: afterwards
    /// [`DatasetState::apply`] the envelope to `state`.
    ///
    /// This is for a caller that keeps envelopes in its own durable storage. It
    /// has these duties:
    ///
    /// * **Never use an `id` twice**, not even after a crash, for envelopes that
    ///   differ. Store the envelope durably before anyone else sees it.
    /// * **Never mint a dot twice** (`CRDT-DOT-1`). Each added quad gets a fresh
    ///   one, counted on from the largest counter of `id`'s replica in the
    ///   context of `state`, or from `last_counter` if that is larger. If `state`
    ///   can lose envelopes that were sealed earlier, remember the largest
    ///   counter ever used and pass it. Otherwise pass 0.
    /// * **Commit nothing for a SPARQL Update request without effect**
    ///   (`CRDT-UPD-1`), unless it has an idempotency key. Check
    ///   [`LocalDelta::is_empty`] first: an empty edit seals to an empty envelope.
    ///
    /// [`crate::Replica::commit`] takes care of the first two itself.
    ///
    /// Fails if the edit was prepared against a state that `state` does not
    /// include, or exceeds `limits`.
    pub fn seal(
        self,
        state: &DatasetState,
        admission: &Admission,
        id: &EnvelopeId,
        last_counter: u64,
        limits: &Limits,
    ) -> Result<DeltaEnvelope, CrdtError> {
        if !state.context.includes(&self.basis) {
            return Err(CrdtError::Invalid {
                what: "local delta",
                reason: "was prepared against a state that is not included in this one".into(),
            });
        }
        let mut counter = last_counter.max(state.context.max_counter(id.replica()));
        let mut adds = Vec::with_capacity(self.adds.len());
        for quad in self.adds {
            counter = next_after(counter)?;
            let dot = Dot::new(id.replica().clone(), counter)?;
            adds.push(DottedAdd { quad, dot });
        }
        seal_parts(state, admission, id, limits, self.basis, adds, self.removes)
    }
}

/// Builds and validates an envelope as its origin.
pub(crate) fn seal_parts(
    state: &DatasetState,
    admission: &Admission,
    id: &EnvelopeId,
    limits: &Limits,
    basis: CausalSummary,
    adds: Vec<DottedAdd>,
    removes: Vec<ObservedRemove>,
) -> Result<DeltaEnvelope, CrdtError> {
    let Admission { dataset, epoch } = admission.clone();
    let (origin, sequence) = (id.replica().clone(), id.counter());
    let envelope = DeltaEnvelope::new(dataset, epoch, origin, sequence, basis, adds, removes)?;
    state.check(&envelope)?;
    // What decodes here, peers under the same limits can decode too.
    DeltaEnvelope::decode(&envelope.encode(), admission, limits)
}

impl DatasetState {
    /// The empty state.
    pub fn new() -> Self {
        DatasetState::default()
    }

    /// Number of visible quads.
    pub fn len(&self) -> usize {
        self.store.len()
    }

    /// True iff no quad is visible. The context may still be non-empty.
    pub fn is_empty(&self) -> bool {
        self.store.is_empty()
    }

    /// True iff the quad is visible.
    pub fn contains(&self, quad: &CanonicalQuad) -> bool {
        self.store.contains_key(quad)
    }

    /// The visible quads (`CRDT-STATE-2`), in canonical-line order.
    pub fn quads(&self) -> impl ExactSizeIterator<Item = &CanonicalQuad> {
        self.store.keys()
    }

    /// The live dots asserting `quad`, or `None` when it is not visible.
    pub fn dots(&self, quad: &CanonicalQuad) -> Option<&BTreeSet<Dot>> {
        self.store.get(quad)
    }

    /// The quad asserted by `dot`, or `None` if the dot is unknown or was removed.
    pub fn live_quad(&self, dot: &Dot) -> Option<&CanonicalQuad> {
        self.live.get(dot)
    }

    /// Every visible quad with its non-empty set of live dots.
    pub fn store(&self) -> &BTreeMap<CanonicalQuad, BTreeSet<Dot>> {
        &self.store
    }

    /// Every dot observed so far, live or removed.
    pub fn context(&self) -> &CausalSummary {
        &self.context
    }

    /// Compiles one local edit against this state (`CRDT-MUT-1..3`). Each
    /// distinct quad in `adds` asks for one fresh dot, and each quad in either
    /// set gives up exactly the dots live here under it. An added quad thus
    /// ends up visible under its fresh dot only, whether or not it is also in
    /// `removes`; removing a quad that is not visible does nothing.
    pub fn prepare(
        &self,
        adds: impl IntoIterator<Item = CanonicalQuad>,
        removes: impl IntoIterator<Item = CanonicalQuad>,
    ) -> LocalDelta {
        let adds: BTreeSet<CanonicalQuad> = adds.into_iter().collect();
        let mut observed = adds.clone();
        observed.extend(removes);
        LocalDelta {
            basis: self.context.clone(),
            adds,
            removes: observed
                .into_iter()
                .filter_map(|quad| {
                    let dots = self.store.get(&quad)?.iter().cloned().collect();
                    Some(ObservedRemove { quad, dots })
                })
                .collect(),
        }
    }

    /// Joins another state into this one (`CRDT-JOIN-1`).
    ///
    /// Fails, changing nothing, if a dot is live under different quads on the
    /// two sides: honest replicas never mint one dot twice (`CRDT-DOT-1`).
    pub fn join(&mut self, other: &DatasetState) -> Result<(), CrdtError> {
        for (dot, quad) in &other.live {
            self.check_live_quad(dot, quad)?;
        }
        // A dot live on one side only survives iff the other never observed it.
        let removed: Vec<Dot> = self
            .live
            .keys()
            .filter(|dot| other.context.contains(dot) && !other.live.contains_key(dot))
            .cloned()
            .collect();
        for dot in &removed {
            self.drop_live(dot);
        }
        for (dot, quad) in &other.live {
            if !self.context.contains(dot) {
                self.insert_live(quad, dot);
            }
        }
        self.context.union(&other.context);
        Ok(())
    }

    /// Joins the delta of one envelope: the same result as
    /// `self.join(&DatasetState::from(envelope))`, at a cost that depends on
    /// the envelope rather than on this state.
    ///
    /// Fails, changing nothing, if a dot in the envelope is live here under
    /// another quad (`CRDT-WIRE-4`). An add whose dot was already observed is
    /// absorbed. The envelope's dataset and epoch are **not** compared with
    /// anything: [`DeltaEnvelope::decode`] does that.
    pub fn apply(&mut self, envelope: &DeltaEnvelope) -> Result<(), CrdtError> {
        self.check(envelope)?;
        self.absorb(envelope);
        Ok(())
    }

    /// The validation half of [`DatasetState::apply`].
    pub(crate) fn check(&self, envelope: &DeltaEnvelope) -> Result<(), CrdtError> {
        for DottedAdd { quad, dot } in envelope.adds() {
            self.check_live_quad(dot, quad)?;
        }
        for ObservedRemove { quad, dots } in envelope.removes() {
            for dot in dots {
                self.check_live_quad(dot, quad)?;
            }
        }
        Ok(())
    }

    /// The mutation half of [`DatasetState::apply`], after
    /// [`DatasetState::check`] accepted the same envelope.
    pub(crate) fn absorb(&mut self, envelope: &DeltaEnvelope) {
        for dot in envelope.removes().iter().flat_map(|remove| &remove.dots) {
            self.drop_live(dot);
            self.context.insert(dot.clone());
        }
        for DottedAdd { quad, dot } in envelope.adds() {
            if !self.context.contains(dot) {
                self.insert_live(quad, dot);
                self.context.insert(dot.clone());
            }
        }
    }

    /// Rejects `dot` if it is live under a quad other than `quad`.
    fn check_live_quad(&self, dot: &Dot, quad: &CanonicalQuad) -> Result<(), CrdtError> {
        match self.live.get(dot) {
            Some(known) if known != quad => Err(CrdtError::DuplicateDot {
                replica: dot.replica().to_base64url(),
                counter: dot.counter(),
            }),
            _ => Ok(()),
        }
    }

    fn insert_live(&mut self, quad: &CanonicalQuad, dot: &Dot) {
        self.store
            .entry(quad.clone())
            .or_default()
            .insert(dot.clone());
        self.live.insert(dot.clone(), quad.clone());
    }

    fn drop_live(&mut self, dot: &Dot) {
        let Some(quad) = self.live.remove(dot) else {
            return;
        };
        let dots = self.store.get_mut(&quad).expect("live inverts store");
        dots.remove(dot);
        if dots.is_empty() {
            self.store.remove(&quad);
        }
    }
}

/// The state a [`Snapshot`] checkpoints. Infallible because
/// [`Snapshot::new`] has enforced `CRDT-STATE-1`.
impl From<&Snapshot> for DatasetState {
    fn from(snapshot: &Snapshot) -> Self {
        let mut state = DatasetState {
            context: snapshot.context().clone(),
            ..DatasetState::default()
        };
        for (quad, dots) in snapshot.store() {
            for dot in dots {
                state.insert_live(quad, dot);
            }
        }
        state
    }
}

/// The delta state an envelope denotes: its adds are live, and its context is
/// exactly the added and removed dots. The basis is not part of it.
impl From<&DeltaEnvelope> for DatasetState {
    fn from(envelope: &DeltaEnvelope) -> Self {
        let mut state = DatasetState::new();
        state.absorb(envelope);
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::{DatasetId, ReplicaId};

    fn dot(replica: u8, counter: u64) -> Dot {
        Dot::new(ReplicaId::new([replica]).unwrap(), counter).unwrap()
    }

    fn quad(n: u64) -> CanonicalQuad {
        CanonicalQuad::parse(&format!("<https://ex/{n}> <https://ex/p> \"v\" ."), 1024).unwrap()
    }

    /// An envelope from `replica` adding and removing the given `(quad, dot)`s.
    fn envelope(replica: u8, adds: &[(u64, Dot)], removes: &[(u64, Dot)]) -> DeltaEnvelope {
        let mut basis = CausalSummary::new();
        let mut grouped: BTreeMap<CanonicalQuad, Vec<Dot>> = BTreeMap::new();
        for (q, d) in removes {
            basis.insert(d.clone());
            grouped.entry(quad(*q)).or_default().push(d.clone());
        }
        DeltaEnvelope::new(
            DatasetId::new("https://ex/d").unwrap(),
            0,
            ReplicaId::new([replica]).unwrap(),
            1,
            basis,
            adds.iter()
                .map(|(q, d)| DottedAdd {
                    quad: quad(*q),
                    dot: d.clone(),
                })
                .collect(),
            grouped
                .into_iter()
                .map(|(quad, dots)| ObservedRemove { quad, dots })
                .collect(),
        )
        .unwrap()
    }

    fn state(envelopes: &[DeltaEnvelope]) -> DatasetState {
        let mut state = DatasetState::new();
        for envelope in envelopes {
            state.apply(envelope).unwrap();
        }
        state
    }

    fn joined(a: &DatasetState, b: &DatasetState) -> DatasetState {
        let mut out = a.clone();
        out.join(b).unwrap();
        out
    }

    /// `CRDT-JOIN-1` transcribed quad by quad, with no reverse index.
    fn join_by_the_equations(a: &DatasetState, b: &DatasetState) -> DatasetState {
        let none = BTreeSet::new();
        let mut out = DatasetState::new();
        let quads: BTreeSet<_> = a.store.keys().chain(b.store.keys()).collect();
        for quad in quads {
            let sa = a.store.get(quad).unwrap_or(&none);
            let sb = b.store.get(quad).unwrap_or(&none);
            for dot in sa.union(sb) {
                let both = sa.contains(dot) && sb.contains(dot);
                let only_a_new = sa.contains(dot) && !b.context.contains(dot);
                let only_b_new = sb.contains(dot) && !a.context.contains(dot);
                if both || only_a_new || only_b_new {
                    out.insert_live(quad, dot);
                }
            }
        }
        out.context = a.context.clone();
        out.context.union(&b.context);
        out
    }

    /// Asserts `CRDT-STATE-1` and that the reverse index is the inverse.
    fn assert_well_formed(state: &DatasetState) {
        let mut live = BTreeMap::new();
        for (quad, dots) in &state.store {
            assert!(!dots.is_empty());
            for dot in dots {
                assert!(state.context.contains(dot));
                assert!(live.insert(dot.clone(), quad.clone()).is_none());
            }
        }
        assert_eq!(live, state.live);
    }

    /// Envelopes over three replicas and a few quads. Dot `(r, c)` always
    /// asserts the same quad, as with honest origins; otherwise anything goes,
    /// including removes that arrive before the adds they observed.
    fn random_envelopes(seed: u64, count: usize) -> Vec<DeltaEnvelope> {
        let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut below = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let quad_of = |r: u8, c: u64| (u64::from(r) * 7 + c * c) % 4;
        (0..count)
            .map(|_| {
                let origin = below(3) as u8;
                let adds: BTreeSet<u64> = (0..below(3)).map(|_| below(6) + 1).collect();
                let removes: BTreeSet<(u8, u64)> = (0..below(4))
                    .map(|_| (below(3) as u8, below(6) + 1))
                    .filter(|(r, c)| *r != origin || !adds.contains(c))
                    .collect();
                let adds: Vec<_> = adds
                    .into_iter()
                    .map(|c| (quad_of(origin, c), dot(origin, c)))
                    .collect();
                let removes: Vec<_> = removes
                    .into_iter()
                    .map(|(r, c)| (quad_of(r, c), dot(r, c)))
                    .collect();
                envelope(origin, &adds, &removes)
            })
            .collect()
    }

    #[test]
    fn add_remove_and_views() {
        let mut s = state(&[envelope(1, &[(1, dot(1, 1)), (2, dot(1, 2))], &[])]);
        assert_eq!(s.len(), 2);
        assert!(s.contains(&quad(1)));
        assert_eq!(s.quads().collect::<Vec<_>>(), [&quad(1), &quad(2)]);
        assert_eq!(s.dots(&quad(1)), Some(&BTreeSet::from([dot(1, 1)])));
        assert_eq!(s.store().len(), 2);
        s.apply(&envelope(2, &[], &[(1, dot(1, 1)), (2, dot(1, 2))]))
            .unwrap();
        assert!(s.is_empty());
        assert_eq!(s.dots(&quad(1)), None);
        assert!(s.context().contains(&dot(1, 1)));
        assert_ne!(s, DatasetState::new());
    }

    #[test]
    fn live_quad_tracks_each_dot_until_it_is_removed() {
        let mut s = state(&[envelope(1, &[(1, dot(1, 1)), (2, dot(1, 2))], &[])]);
        assert_eq!(s.live_quad(&dot(1, 1)), Some(&quad(1)));
        assert_eq!(s.live_quad(&dot(1, 3)), None);
        s.apply(&envelope(2, &[], &[(1, dot(1, 1))])).unwrap();
        assert!(s.context().contains(&dot(1, 1)));
        assert_eq!(s.live_quad(&dot(1, 1)), None);
        assert_eq!(s.live_quad(&dot(1, 2)), Some(&quad(2)));
    }

    #[test]
    fn concurrent_add_survives_a_remove_in_both_orders() {
        let base = envelope(1, &[(1, dot(1, 1))], &[]);
        let remove = envelope(1, &[], &[(1, dot(1, 1))]);
        let add = envelope(2, &[(1, dot(2, 1))], &[]);
        let a = state(&[base.clone(), remove.clone(), add.clone()]);
        let b = state(&[add, remove, base]);
        assert_eq!(a, b);
        assert_eq!(a.dots(&quad(1)), Some(&BTreeSet::from([dot(2, 1)])));
    }

    #[test]
    fn an_observed_dot_is_absorbed_whatever_quad_it_arrives_under() {
        let remove = envelope(2, &[], &[(1, dot(1, 1))]);
        let mut s = state(&[remove]);
        let before = s.clone();
        s.apply(&envelope(1, &[(1, dot(1, 1))], &[])).unwrap();
        assert_eq!(s, before);
        s.apply(&envelope(1, &[(9, dot(1, 1))], &[])).unwrap();
        assert_eq!(s, before);
    }

    #[test]
    fn a_dot_live_under_another_quad_is_rejected_without_any_change() {
        let mut s = state(&[envelope(1, &[(1, dot(1, 1)), (3, dot(1, 3))], &[])]);
        let before = s.clone();
        // Valid parts on either side of the conflict must not be applied.
        for bad in [
            envelope(
                1,
                &[(0, dot(1, 5)), (2, dot(1, 1)), (4, dot(1, 6))],
                &[(3, dot(1, 3))],
            ),
            envelope(2, &[(0, dot(2, 1))], &[(2, dot(1, 1)), (3, dot(1, 3))]),
        ] {
            assert!(matches!(
                s.apply(&bad),
                Err(CrdtError::DuplicateDot { counter: 1, .. })
            ));
            assert_eq!(s, before);
        }
        let other = state(&[envelope(
            1,
            &[(2, dot(1, 1)), (7, dot(1, 7))],
            &[(3, dot(1, 3))],
        )]);
        assert!(matches!(
            s.join(&other),
            Err(CrdtError::DuplicateDot { counter: 1, .. })
        ));
        assert_eq!(s, before);
    }

    #[test]
    fn join_and_apply_match_the_equations_on_generated_states() {
        for seed in 1..400 {
            let envelopes = random_envelopes(seed, 8);
            let a = state(&envelopes[..4]);
            let b = state(&envelopes[4..]);
            let ab = joined(&a, &b);
            assert_well_formed(&ab);
            assert_eq!(ab, join_by_the_equations(&a, &b), "seed {seed}");
            assert_eq!(ab, state(&envelopes), "seed {seed}");
            assert_eq!(ab, joined(&b, &a), "seed {seed}");
            assert_eq!(joined(&ab, &b), ab, "seed {seed}");
            assert_eq!(joined(&a, &a), a, "seed {seed}");
            let mut applied = a.clone();
            for envelope in &envelopes[4..] {
                let delta = DatasetState::from(envelope);
                assert_well_formed(&delta);
                let expected = join_by_the_equations(&applied, &delta);
                applied.apply(envelope).unwrap();
                assert_well_formed(&applied);
                assert_eq!(applied, expected, "seed {seed}");
            }
            let c = state(&random_envelopes(seed + 1000, 4));
            assert_eq!(joined(&ab, &c), joined(&a, &joined(&b, &c)), "seed {seed}");
        }
    }

    #[test]
    fn prepare_observes_exactly_the_live_dots_and_dedupes() {
        let s = state(&[
            envelope(1, &[(1, dot(1, 1))], &[]),
            envelope(2, &[(1, dot(2, 1)), (2, dot(2, 2))], &[]),
        ]);
        let delta = s.prepare([quad(2), quad(2), quad(5)], [quad(1), quad(1), quad(9)]);
        assert_eq!(delta.adds, BTreeSet::from([quad(2), quad(5)]));
        assert_eq!(
            delta.removes,
            [
                ObservedRemove {
                    quad: quad(1),
                    dots: vec![dot(1, 1), dot(2, 1)]
                },
                ObservedRemove {
                    quad: quad(2),
                    dots: vec![dot(2, 2)]
                },
            ]
        );
        assert_eq!(&delta.basis, s.context());
        assert!(!delta.is_empty() && !s.is_empty());
        assert!(s.prepare([], [quad(9)]).is_empty());
    }

    #[test]
    fn snapshot_round_trip_preserves_the_state() {
        for seed in 1..50 {
            let s = state(&random_envelopes(seed, 6));
            let snapshot = Snapshot::new(
                DatasetId::new("https://ex/d").unwrap(),
                0,
                s.context().clone(),
                s.store().clone(),
                CausalSummary::new(),
                CausalSummary::new(),
            )
            .unwrap();
            let back = DatasetState::from(&snapshot);
            assert_well_formed(&back);
            assert_eq!(back, s);
        }
    }
}
