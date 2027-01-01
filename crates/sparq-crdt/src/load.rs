//! How much room a causal summary takes, kept as a running total so that a
//! [`crate::Replica`] can check its limits at a cost that depends on the
//! envelope and not on the summary.

use crate::id::{Dot, ReplicaId};
use crate::summary::CausalSummary;
use std::collections::BTreeSet;

/// `"":"",` and the longest counter.
const CLOCK_ENTRY_OVERHEAD: usize = 6 + 20;
/// `["",""],`.
const CLOUD_ENTRY_OVERHEAD: usize = 8;

fn id_len(replica: &ReplicaId) -> usize {
    (replica.as_bytes().len() * 4).div_ceil(3)
}

fn clock_entry(replica: &ReplicaId) -> usize {
    id_len(replica) + CLOCK_ENTRY_OVERHEAD
}

fn cloud_entry(dot: &Dot) -> usize {
    let digits = dot.counter().ilog10() as usize + 1;
    id_len(dot.replica()) + CLOUD_ENTRY_OVERHEAD + digits
}

/// The load of one summary at the replica `own`, given the journal frontier
/// `members`: whoever occurs there has had an envelope accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Load {
    /// Replicas that have or may come to need a clock entry: `own`, the members,
    /// and all that the summary knows, cloud-only ones included.
    pub(crate) replicas: usize,
    /// Cloud dots.
    pub(crate) cloud: usize,
    /// An upper bound on the encoded length, which charges each of `replicas` a
    /// clock entry with the longest counter. So it does not rise when `own` or a
    /// member adds its next dot, and falls when that dot closes a gap.
    pub(crate) bytes: usize,
    /// Those of `replicas` that are known only from removals of their dots.
    pub(crate) strangers: usize,
    /// The part of `bytes` due to the cloud and to strangers. An envelope whose
    /// causes have all arrived never adds to it.
    pub(crate) loose: usize,
}

impl Load {
    /// Measures all of `summary`.
    pub(crate) fn of(summary: &CausalSummary, own: &ReplicaId, members: &CausalSummary) -> Self {
        let mut load = Load {
            replicas: 0,
            cloud: 0,
            bytes: "{\"clock\":{},\"cloud\":[]}".len(),
            strangers: 0,
            loose: 0,
        };
        let mut replicas = BTreeSet::from([own]);
        for summary in [summary, members] {
            replicas.extend(summary.clock().keys());
            replicas.extend(summary.cloud().iter().map(Dot::replica));
        }
        for replica in replicas {
            load.add_replica(replica, replica == own || members.knows(replica));
        }
        for dot in summary.cloud() {
            load.add_gapped(dot);
        }
        load
    }

    /// The load once `summary`, whose load this is, has observed `dots` through
    /// an envelope of `origin`, which that makes a member.
    pub(crate) fn after(
        mut self,
        summary: &CausalSummary,
        own: &ReplicaId,
        members: &CausalSummary,
        origin: &ReplicaId,
        dots: &BTreeSet<Dot>,
    ) -> Self {
        let is_member = |replica| replica == own || members.knows(replica);
        if !is_member(origin) {
            if summary.knows(origin) {
                self.strangers -= 1;
                self.loose -= clock_entry(origin);
            } else {
                self.add_replica(origin, true);
            }
        }
        let mut new = dots.iter().filter(|dot| !summary.contains(dot)).peekable();
        while let Some(first) = new.peek() {
            let replica = first.replica();
            if replica != origin && !is_member(replica) && !summary.knows(replica) {
                self.add_replica(replica, false);
            }
            let mut end = summary.clock().get(replica).copied().unwrap_or(0);
            let mut gapped = summary.replica_cloud(replica).peekable();
            while let Some(dot) = new.next_if(|dot| dot.replica() == replica) {
                if dot.counter() - 1 != end {
                    self.add_gapped(dot);
                    continue;
                }
                end = dot.counter();
                // The run may now reach dots that were in the cloud.
                while let Some(absorbed) = gapped.next_if(|next| next.counter() - 1 == end) {
                    end = absorbed.counter();
                    self.cloud -= 1;
                    self.bytes -= cloud_entry(absorbed);
                    self.loose -= cloud_entry(absorbed);
                }
            }
        }
        self
    }

    /// Charges a replica that has not been charged so far.
    fn add_replica(&mut self, replica: &ReplicaId, member: bool) {
        self.replicas += 1;
        self.bytes += clock_entry(replica);
        if !member {
            self.strangers += 1;
            self.loose += clock_entry(replica);
        }
    }

    fn add_gapped(&mut self, dot: &Dot) {
        self.cloud += 1;
        self.bytes += cloud_entry(dot);
        self.loose += cloud_entry(dot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::write_summary;
    use proptest::prelude::*;

    fn rid(bytes: &[u8]) -> ReplicaId {
        ReplicaId::new(bytes).unwrap()
    }

    fn encoded(summary: &CausalSummary) -> usize {
        let mut out = String::new();
        write_summary(&mut out, summary);
        out.len()
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        /// The running total equals a fresh measurement, and bounds the
        /// encoding whatever this replica and the known ones mint next.
        #[test]
        fn running_loads_match_a_fresh_measurement(
            envelopes in prop::collection::vec(
                (0..5u8, prop::collection::btree_set((0..6u8, 1..9u64), 0..8)),
                1..12,
            ),
        ) {
            // Identifiers of different encoded lengths; the first is `own`.
            let id = |n: u8| rid(&vec![n + 1; usize::from(n) + 1]);
            let own = id(0);
            let (mut context, mut frontier) = (CausalSummary::new(), CausalSummary::new());
            let mut load = Load::of(&context, &own, &frontier);
            let mut sequence = 0;
            for (origin, dots) in envelopes {
                let origin = id(origin);
                let dots = dots.into_iter().map(|(r, n)| Dot::new(id(r), n).unwrap()).collect();
                load = load.after(&context, &own, &frontier, &origin, &dots);
                for dot in dots {
                    context.insert(dot);
                }
                sequence += 1;
                frontier.insert(Dot::new(origin, sequence).unwrap());
                prop_assert_eq!(load, Load::of(&context, &own, &frontier));

                let mut clock = context.clock().clone();
                clock.insert(own.clone(), u64::MAX);
                clock.values_mut().for_each(|n| *n = u64::MAX);
                let cloud = context.cloud().iter();
                let cloud = cloud.filter(|dot| !clock.contains_key(dot.replica()));
                let cloud = cloud.cloned().collect();
                let latest = CausalSummary::from_parts(clock, cloud).unwrap();
                prop_assert!(encoded(&context) <= load.bytes);
                prop_assert!(encoded(&latest) <= load.bytes);
            }
        }
    }

    #[test]
    fn an_entry_counts_what_it_takes_in_the_encoding() {
        for id in [&b"a"[..], b"ab", b"abc", b"abcd"].map(rid) {
            let text = id.to_base64url();
            let clock = format!("\"{text}\":\"{}\",", u64::MAX);
            assert_eq!(clock_entry(&id), clock.len());
            for n in [1, 9, 10, 99, 100, u64::MAX] {
                let cloud = format!("[\"{text}\",\"{n}\"],");
                assert_eq!(cloud_entry(&Dot::new(id.clone(), n).unwrap()), cloud.len());
            }
        }
    }

    #[test]
    fn the_longest_entries_are_bounded_and_closing_gaps_only_shrinks_the_load() {
        let (own, member) = (rid(b"own"), rid(&[7; crate::id::MAX_REPLICA_ID_BYTES]));
        let dot = |n| Dot::new(member.clone(), n).unwrap();
        let mut frontier = CausalSummary::new();
        frontier.insert(dot(1));
        let mut summary = CausalSummary::new();
        for n in [2, 4, u64::MAX] {
            summary.insert(dot(n));
        }
        let mut load = Load::of(&summary, &own, &frontier);
        assert!(encoded(&summary) <= load.bytes);
        for n in [1, 3, 5, 6] {
            let next = load.after(
                &summary,
                &own,
                &frontier,
                &member,
                &BTreeSet::from([dot(n)]),
            );
            summary.insert(dot(n));
            assert!(next.bytes <= load.bytes && next.loose <= load.loose);
            load = next;
        }
        assert_eq!((load.replicas, load.cloud), (2, 1));
        assert_eq!(load.strangers, 0);
    }
}
